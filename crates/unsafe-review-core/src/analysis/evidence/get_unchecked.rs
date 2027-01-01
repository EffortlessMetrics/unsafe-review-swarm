use super::boolean_condition::has_top_level_disjunction;
use super::{
    any_compact_if_condition, any_marker_occurrence, any_marker_tail,
    branch_still_open_at_operation, compact_code, condition_has_top_level_conjunct,
    contains_assignment_to_target, contains_executable_return, is_runtime_assert_at,
    match_some_branch_after_marker, matching_call_argument_end, matching_code_block_end,
    receiver_before_marker, strip_block_comments_and_literals,
};
use ra_ap_syntax::{Edition, ast, ast::HasArgList};

pub(super) fn get_unchecked_receiver_and_index(expression: &str) -> Option<(String, String)> {
    let compact = compact_code(&expression.to_ascii_lowercase());
    for marker in [".get_unchecked_mut(", ".get_unchecked("] {
        let Some(receiver) = receiver_before_marker(&compact, marker) else {
            continue;
        };
        let call_pos = compact.find(marker)? + marker.len();
        let argument_text = &compact[call_pos..];
        let argument_end = matching_call_argument_end(argument_text)?;
        let index = &argument_text[..argument_end];
        if !receiver.is_empty() && !index.is_empty() {
            return Some((receiver.to_string(), index.to_string()));
        }
    }
    None
}

pub(super) fn has_get_unchecked_bounds_guard(lower: &str, receiver: &str, index: &str) -> bool {
    let compact = compact_code(&strip_block_comments_and_literals(lower));
    let receiver = compact_code(&receiver.to_ascii_lowercase());
    let index = compact_code(&index.to_ascii_lowercase());
    if receiver.is_empty() || index.is_empty() {
        return false;
    }
    let context = GetUncheckedBoundsApplicability::from_before_operation(&compact, receiver, index);

    has_get_unchecked_bounds_predicate(&context, &context.index_lt_len_predicate())
        || has_get_unchecked_bounds_predicate(&context, &context.len_gt_index_predicate())
        || has_get_unchecked_bounds_early_return(&context, &context.index_gte_len_predicate())
        || has_get_unchecked_bounds_early_return(&context, &context.len_lte_index_predicate())
        || has_get_unchecked_get_probe_guard(&context)
}

// Bounds evidence for get_unchecked must target the same slice receiver and
// index as the unsafe operation, and those targets must stay fresh until the
// call.
struct GetUncheckedBoundsApplicability<'a> {
    before_operation: &'a str,
    same_slice_target: String,
    same_index_target: String,
    same_slice_len_expr: String,
    same_slice_get_probe_expr: String,
}

impl<'a> GetUncheckedBoundsApplicability<'a> {
    fn from_before_operation(
        before_operation: &'a str,
        operation_receiver: String,
        operation_index: String,
    ) -> Self {
        let same_slice_len_expr = format!("{operation_receiver}.len()");
        let same_slice_get_probe_expr = format!("{operation_receiver}.get({operation_index})");
        Self {
            before_operation,
            same_slice_target: operation_receiver,
            same_index_target: operation_index,
            same_slice_len_expr,
            same_slice_get_probe_expr,
        }
    }

    fn index_lt_len_predicate(&self) -> String {
        format!("{}<{}", self.same_index_target, self.same_slice_len_expr)
    }

    fn len_gt_index_predicate(&self) -> String {
        format!("{}>{}", self.same_slice_len_expr, self.same_index_target)
    }

    fn index_gte_len_predicate(&self) -> String {
        format!("{}>={}", self.same_index_target, self.same_slice_len_expr)
    }

    fn len_lte_index_predicate(&self) -> String {
        format!("{}<={}", self.same_slice_len_expr, self.same_index_target)
    }

    fn has_stale_target_assignment(&self, text: &str) -> bool {
        contains_assignment_to_target(text, &self.same_slice_target)
            || contains_assignment_to_target(text, &self.same_index_target)
    }

    fn target_stays_fresh_after(&self, evidence: &str) -> bool {
        !self.has_stale_target_assignment(evidence)
    }

    fn open_branch_marker_preserves_applicability(&self, marker: &str) -> bool {
        any_marker_tail(self.before_operation, marker, |after_guard| {
            self.open_branch_preserves_applicability(after_guard)
        })
    }

    fn returning_marker_preserves_applicability(&self, marker: &str) -> bool {
        any_marker_tail(self.before_operation, marker, |after_guard| {
            let (guard_body, after_guard_body) = matching_code_block_end(after_guard)
                .map_or((after_guard, ""), |body_end| {
                    (&after_guard[..body_end], &after_guard[body_end + 1..])
                });
            self.returning_guard_preserves_applicability(guard_body, after_guard_body)
        })
    }

    fn open_branch_preserves_applicability(&self, after_guard: &str) -> bool {
        branch_still_open_at_operation(after_guard) && self.target_stays_fresh_after(after_guard)
    }

    fn returning_guard_preserves_applicability(
        &self,
        guard_body: &str,
        after_guard_body: &str,
    ) -> bool {
        contains_executable_return(guard_body) && self.target_stays_fresh_after(after_guard_body)
    }
}

fn has_get_unchecked_bounds_predicate(
    context: &GetUncheckedBoundsApplicability<'_>,
    predicate: &str,
) -> bool {
    has_get_unchecked_open_bounds_branch(context, predicate)
        || has_get_unchecked_bounds_assertion(context, predicate)
}

fn has_get_unchecked_open_bounds_branch(
    context: &GetUncheckedBoundsApplicability<'_>,
    predicate: &str,
) -> bool {
    any_compact_if_condition(context.before_operation, |condition, after_guard| {
        condition_has_top_level_conjunct(condition, predicate)
            && !has_top_level_disjunction(condition)
            && context.open_branch_preserves_applicability(after_guard)
    })
}

fn has_get_unchecked_bounds_assertion(
    context: &GetUncheckedBoundsApplicability<'_>,
    predicate: &str,
) -> bool {
    let marker = format!("assert!({predicate}");
    any_marker_occurrence(context.before_operation, &marker, |start, after_bound| {
        if !is_runtime_assert_at(context.before_operation, start) {
            return false;
        }
        let Some(end) = matching_call_argument_end(after_bound) else {
            return false;
        };
        assertion_requires_bound(&after_bound[..end])
            && context.target_stays_fresh_after(after_bound)
    })
}

fn assertion_requires_bound(tail: &str) -> bool {
    if tail.is_empty() || tail.starts_with(',') {
        return true;
    }
    // Reject extensions of the comparison (e.g. `+ 1`) and direct bypasses.
    if !tail.starts_with("&&") {
        return false;
    }
    if !tail.contains("||") {
        return true;
    }
    // Parse mixed expressions as a call with the matched bound replaced by
    // `true`. Rust distinguishes comparison and generic commas, so an `||`
    // inside a nested term or a format argument cannot bypass the bound.
    let Ok(ast::Expr::CallExpr(call)) =
        ast::Expr::parse(&format!("check(true{tail})"), Edition::CURRENT).ok()
    else {
        return false;
    };
    let Some(ast::Expr::BinExpr(condition)) = call.arg_list().and_then(|args| args.args().next())
    else {
        return false;
    };
    condition.op_kind() == Some(ast::BinaryOp::LogicOp(ast::LogicOp::And))
}

fn has_get_unchecked_bounds_early_return(
    context: &GetUncheckedBoundsApplicability<'_>,
    predicate: &str,
) -> bool {
    let guard = format!("if{predicate}{{");
    context.returning_marker_preserves_applicability(&guard)
}

fn has_get_unchecked_get_probe_guard(context: &GetUncheckedBoundsApplicability<'_>) -> bool {
    has_get_unchecked_get_probe_open_branch(context)
        || has_get_unchecked_get_probe_early_return(context)
        || has_get_unchecked_get_probe_if_let_branch(context)
        || has_get_unchecked_get_probe_let_else(context)
        || has_get_unchecked_get_probe_match_branch(context)
}

fn has_get_unchecked_get_probe_open_branch(context: &GetUncheckedBoundsApplicability<'_>) -> bool {
    let marker = format!("if{}.is_some(){{", context.same_slice_get_probe_expr);
    context.open_branch_marker_preserves_applicability(&marker)
}

fn has_get_unchecked_get_probe_early_return(context: &GetUncheckedBoundsApplicability<'_>) -> bool {
    let marker = format!("if{}.is_none(){{", context.same_slice_get_probe_expr);
    context.returning_marker_preserves_applicability(&marker)
}

fn has_get_unchecked_get_probe_if_let_branch(
    context: &GetUncheckedBoundsApplicability<'_>,
) -> bool {
    let marker = format!("ifletsome(_)={}{{", context.same_slice_get_probe_expr);
    context.open_branch_marker_preserves_applicability(&marker)
}

fn has_get_unchecked_get_probe_let_else(context: &GetUncheckedBoundsApplicability<'_>) -> bool {
    let marker = format!("letsome(_)={}else{{", context.same_slice_get_probe_expr);
    context.returning_marker_preserves_applicability(&marker)
}

fn has_get_unchecked_get_probe_match_branch(context: &GetUncheckedBoundsApplicability<'_>) -> bool {
    let marker = format!("match{}{{", context.same_slice_get_probe_expr);
    any_marker_tail(context.before_operation, &marker, |after_match| {
        if let Some(branch_after_marker) = match_some_branch_after_marker(after_match)
            && context.open_branch_preserves_applicability(branch_after_marker)
        {
            return true;
        }
        false
    })
}

#[cfg(test)]
mod tests {
    use super::has_get_unchecked_bounds_guard;

    #[test]
    fn get_unchecked_requires_the_bound_on_every_admitted_path() {
        for guard in [
            "assert!(index < values.len());",
            "assert!(values.len() > index, \"retry: {}\", allow || retry);",
            "assert!(index < values.len() && (allow || retry), \"invalid\");",
            "assert!(index < values.len() && other.len() < 2, \"{}\", allow || retry);",
            "if (allow || retry) && index < values.len() {",
        ] {
            assert!(
                has_get_unchecked_bounds_guard(guard, "values", "index"),
                "{guard}"
            );
        }
        for guard in [
            "assert!(index < values.len() || allow);",
            "assert!(index < values.len() || allow, \"out of range\");",
            "assert!(values.len() > index && allow || retry);",
            "assert!(index < values.len() && extra::<u8, u16>() || allow, \"bad\");",
            "assert!(index < values.len() + 1);",
            "assert!(index < values.len() && { index += 1; true });",
            "assert!(index < values.len()); index += 1;",
            "debug_assert!(index < values.len());",
            "assert!(index < other.len());",
            "if (index < values.len() && allow || retry) {",
            "if retry || allow && index < values.len() {",
        ] {
            assert!(
                !has_get_unchecked_bounds_guard(guard, "values", "index"),
                "{guard}"
            );
        }
    }
}

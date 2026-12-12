use crate::api::AnalyzeOutput;
use crate::api::Scope;
use crate::domain::{OperationFamily, ReviewCard};
use crate::output::confirmation::{
    build_this_first, confirmation_step, hypothesis_to_confirm, minimal_repro,
    unreached_command_owner,
};
use crate::output::declaration_summary::{self, DeclarationGroup};
use crate::output::target_feature_summary::{self, TargetFeatureGroup};
use crate::output::{
    NO_CHANGED_GAPS_LIMITATION, NO_CHANGED_GAPS_MESSAGE, REVIEWCARD_TRUST_BOUNDARY, UNKNOWN_OWNER,
};
use crate::output::{agent, repair_queue};
use crate::util::path_display;
use std::collections::{BTreeMap, BTreeSet};

const DEFAULT_REVIEW_ROUTE: &str = "human-deep-review";
const REPAIR_QUEUE_BUCKET_ORDER: [&str; 6] = [
    "repairable_by_guard",
    "repairable_by_safety_docs",
    "repairable_by_test",
    "requires_witness_receipt",
    "requires_human_review",
    "do_not_auto_repair",
];

pub(crate) fn render(output: &AnalyzeOutput) -> String {
    if matches!(output.scope, Scope::Repo) {
        return render_repo_posture(output);
    }
    let mut out = String::new();
    out.push_str("# unsafe-review\n\n");
    out.push_str(&format!(
        "{} changed/repo unsafe seam card(s) found.\n\n",
        output.summary.cards
    ));
    out.push_str("## Recommended next action\n\n");
    if let Some(card) = output.cards.first() {
        out.push_str(&card.next_action.summary);
        out.push_str("\n\n");
        if let Some(cmd) = card.next_action.verify_commands.first() {
            if let Some(owner) = unreached_command_owner(card) {
                out.push_str(&format!(
                    "No test reaches `{owner}` yet; write or identify a focused test for `{owner}` first, then:\n\n"
                ));
            }
            push_bash_block(&mut out, cmd);
            out.push('\n');
        }
    } else {
        render_no_changed_gaps(&mut out);
    }
    out.push_str("## Cards\n\n");
    out.push_str(
        "| ID | Class | Proof path | Operation | Hazard | Missing | Route | Next action |\n",
    );
    out.push_str("|---|---|---|---|---|---|---|---|\n");
    for card in &output.cards {
        let hazard = card.hazards.first().map_or("unknown", |h| h.as_str());
        let missing = card.missing.first().map_or("", |m| m.kind.as_str());
        let route = diff_primary_route(card);
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | `{}` | `{}` | `{}` | `{}` | {} |\n",
            md_cell(&card.id.to_string()),
            card.class.as_str(),
            card.proof_path.as_str(),
            md_cell(&one_line(&card.operation.expression)),
            hazard,
            missing,
            route,
            md_cell(&card.next_action.summary)
        ));
    }
    out.push_str("\n## Trust boundary\n\n");
    push_reviewcard_trust_boundary(&mut out);
    out
}

fn render_repo_posture(output: &AnalyzeOutput) -> String {
    let mut out = String::new();
    out.push_str("# unsafe-review repo posture\n\n");
    out.push_str("Static repo-scope unsafe-review evidence projected from ReviewCards.\n\n");
    out.push_str("## Summary\n\n");
    out.push_str("| Cards | Open gaps | Contract missing | Guard missing | Guarded unwitnessed | Requires Loom | Miri unsupported | Static unknown |\n");
    out.push_str("|---:|---:|---:|---:|---:|---:|---:|---:|\n");
    out.push_str(&format!(
        "| {} | {} | {} | {} | {} | {} | {} | {} |\n\n",
        output.summary.cards,
        output.summary.open_actionable_gaps,
        output.summary.contract_missing,
        output.summary.guard_missing,
        output.summary.guarded_unwitnessed,
        output.summary.requires_loom,
        output.summary.miri_unsupported,
        output.summary.static_unknown
    ));
    if output.summary.open_actionable_gaps == 0 {
        render_no_changed_gaps(&mut out);
    }

    out.push_str("## Top classes\n\n");
    render_counts_table(&mut out, "Class", class_counts(output));

    out.push_str("## Top operation families\n\n");
    render_counts_table(&mut out, "Operation family", operation_counts(output));

    out.push_str("## Witness routes\n\n");
    render_counts_table(&mut out, "Route", route_counts(output));

    render_related_sink_clusters(&mut out, output);
    render_declaration_summary(&mut out, output);
    render_target_feature_summary(&mut out, output);

    out.push_str("## Cards\n\n");
    if output.cards.is_empty() {
        out.push_str("No repo-scope unsafe-review cards found.\n\n");
    } else {
        out.push_str(
            "| ID | Class | Proof path | Location | Operation family | Operation | Missing evidence | Route | Next action |\n",
        );
        out.push_str("|---|---|---|---|---|---|---|---|---|\n");
        for card in &output.cards {
            let route = repo_primary_route(card);
            out.push_str(&format!(
                "| `{}` | `{}` | `{}` | {} | `{}` | `{}` | {} | `{}` | {} |\n",
                md_cell(&card.id.to_string()),
                card.class.as_str(),
                card.proof_path.as_str(),
                md_cell(&card_location(card)),
                card.operation.family.as_str(),
                md_cell(&one_line(&card.operation.expression)),
                md_cell(&missing_summary(card)),
                route,
                md_cell(&card.next_action.summary)
            ));
        }
        out.push('\n');
    }

    out.push_str("## Trust boundary\n\n");
    out.push_str("This is static repo posture evidence from unsafe-review cards. It counts open review gaps, not raw unsafe usage. It is ");
    out.push_str(REVIEWCARD_TRUST_BOUNDARY);
    out.push('\n');
    out
}

fn card_location(card: &ReviewCard) -> String {
    format!(
        "{}:{}",
        path_display(&card.site.location.file),
        card.site.location.line
    )
}

fn count_by<F>(output: &AnalyzeOutput, mut value_for_card: F) -> BTreeMap<String, usize>
where
    F: FnMut(&ReviewCard) -> String,
{
    let mut counts = BTreeMap::new();
    for card in &output.cards {
        *counts.entry(value_for_card(card)).or_default() += 1;
    }
    counts
}

fn class_counts(output: &AnalyzeOutput) -> BTreeMap<String, usize> {
    count_by(output, |card| card.class.as_str().to_string())
}

fn operation_counts(output: &AnalyzeOutput) -> BTreeMap<String, usize> {
    count_by(output, |card| card.operation.family.as_str().to_string())
}

fn route_counts(output: &AnalyzeOutput) -> BTreeMap<String, usize> {
    count_by(output, |card| repo_primary_route(card).to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RelatedSinkCluster {
    file: String,
    owner: String,
    line_span: String,
    card_ids: Vec<String>,
    families: Vec<String>,
    classes: Vec<String>,
    routes: Vec<String>,
}

fn render_related_sink_clusters(out: &mut String, output: &AnalyzeOutput) {
    out.push_str("## Related sink clusters\n\n");
    out.push_str("Grouped from existing ReviewCards by source file and inferred owner/helper. This is a report-only triage view, not a call graph and not proof of a shared root cause.\n\n");

    let clusters = related_sink_clusters(output);
    if clusters.is_empty() {
        out.push_str("No multi-card file/owner clusters found.\n\n");
        return;
    }

    out.push_str(
        "| File | Owner/helper | Lines | Cards | Operation families | Classes | Routes |\n",
    );
    out.push_str("|---|---|---:|---|---|---|---|\n");
    for cluster in clusters {
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | {} | {} | {} | {} |\n",
            md_cell(&cluster.file),
            md_cell(&cluster.owner),
            md_cell(&cluster.line_span),
            render_backtick_string_list(&cluster.card_ids, 4),
            render_backtick_string_list(&cluster.families, 4),
            render_backtick_string_list(&cluster.classes, 4),
            render_backtick_string_list(&cluster.routes, 4)
        ));
    }
    out.push('\n');
}

fn related_sink_clusters(output: &AnalyzeOutput) -> Vec<RelatedSinkCluster> {
    let mut grouped: BTreeMap<(String, String), Vec<&ReviewCard>> = BTreeMap::new();
    for card in &output.cards {
        let file = path_display(&card.site.location.file);
        let owner = card
            .site
            .owner
            .as_deref()
            .unwrap_or(UNKNOWN_OWNER)
            .to_string();
        grouped.entry((file, owner)).or_default().push(card);
    }

    let mut clusters = Vec::new();
    for ((file, owner), mut cards) in grouped {
        if cards.len() < 2 {
            continue;
        }
        cards.sort_by(|left, right| {
            left.site
                .location
                .line
                .cmp(&right.site.location.line)
                .then_with(|| left.id.0.cmp(&right.id.0))
        });
        clusters.push(RelatedSinkCluster {
            file,
            owner,
            line_span: related_line_span(&cards),
            card_ids: cards.iter().map(|card| card.id.to_string()).collect(),
            families: unique_cluster_values(&cards, |card| card.operation.family.as_str()),
            classes: unique_cluster_values(&cards, |card| card.class.as_str()),
            routes: unique_cluster_values(&cards, repo_primary_route),
        });
    }

    clusters.sort_by(|left, right| {
        right
            .card_ids
            .len()
            .cmp(&left.card_ids.len())
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.owner.cmp(&right.owner))
    });
    clusters
}

fn related_line_span(cards: &[&ReviewCard]) -> String {
    let start = cards
        .iter()
        .map(|card| card.site.location.line)
        .min()
        .unwrap_or(0);
    let end = cards
        .iter()
        .map(|card| card.site.location.line)
        .max()
        .unwrap_or(0);
    if start == end {
        start.to_string()
    } else {
        format!("{start}-{end}")
    }
}

fn unique_cluster_values<F>(cards: &[&ReviewCard], value_for_card: F) -> Vec<String>
where
    F: Fn(&ReviewCard) -> &str,
{
    let values = cards
        .iter()
        .map(|card| value_for_card(card).to_string())
        .collect::<BTreeSet<_>>();
    values.into_iter().collect()
}

fn render_backtick_string_list(values: &[String], limit: usize) -> String {
    if values.is_empty() {
        return "`none`".to_string();
    }
    let mut rendered = values
        .iter()
        .take(limit)
        .map(|value| format!("`{}`", md_cell(value)))
        .collect::<Vec<_>>();
    if values.len() > limit {
        rendered.push(format!("+{} more", values.len() - limit));
    }
    rendered.join(", ")
}

fn diff_primary_route(card: &ReviewCard) -> &str {
    card.routes
        .first()
        .map_or(DEFAULT_REVIEW_ROUTE, |route| route.kind.as_str())
}

fn repo_primary_route(card: &ReviewCard) -> &str {
    card.routes
        .first()
        .map_or(DEFAULT_REVIEW_ROUTE, |route| route.kind.as_str())
}

fn agent_handoff_summary(card: &ReviewCard) -> String {
    let projection = agent::repair_queue_projection(card);
    let buckets = repair_queue_buckets(&projection.repair_queue.buckets);
    let bucket_reasons = buckets
        .iter()
        .map(|bucket| repair_queue::bucket_reason(bucket))
        .collect::<Vec<_>>();
    format!(
        "Agent handoff: `{}`; buckets: {}; bucket reasons: {}; readiness reasons: {}",
        projection.agent_readiness.state,
        render_backtick_list(&buckets),
        render_backtick_list(&bucket_reasons),
        projection.agent_readiness.reasons.join("; ")
    )
}

fn repair_queue_buckets(buckets: &[&'static str]) -> Vec<&'static str> {
    REPAIR_QUEUE_BUCKET_ORDER
        .into_iter()
        .filter(|bucket| {
            buckets.iter().any(|candidate| {
                if *candidate == "review_only" {
                    *bucket == "do_not_auto_repair"
                } else {
                    candidate == bucket
                }
            })
        })
        .collect()
}

fn render_backtick_list(values: &[&str]) -> String {
    if values.is_empty() {
        return "`none`".to_string();
    }
    values
        .iter()
        .map(|value| format!("`{value}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn render_counts_table(out: &mut String, label: &str, counts: BTreeMap<String, usize>) {
    if counts.is_empty() {
        out.push_str("No cards to summarize.\n\n");
        return;
    }
    out.push_str(&format!("| {label} | Count |\n"));
    out.push_str("|---|---:|\n");
    for (value, count) in counts {
        out.push_str(&format!("| `{}` | {} |\n", md_cell(&value), count));
    }
    out.push('\n');
}

pub(crate) fn render_pr_summary(output: &AnalyzeOutput) -> String {
    let ranked = confirmation_ranked_cards(output);
    let mut out = String::new();
    render_pr_summary_header(&mut out, output);
    render_pr_summary_build_this_first_lead(&mut out, ranked.first().copied());
    render_pr_summary_reviewer_cockpit(&mut out, ranked.first().copied());
    render_pr_summary_card_table(&mut out, &ranked);
    render_declaration_summary(&mut out, output);
    render_target_feature_summary(&mut out, output);
    render_pr_summary_witness_plan(&mut out, &ranked);
    render_pr_summary_trust_boundary(&mut out);
    out
}

/// Bounded, deterministic volume summary for `unsafe_declaration`-family
/// owner/contract cards (issue #1895).
///
/// This is a presentation-only grouping projected from the same
/// `ReviewCard`/`CoverageBlock` data as every other surface -- it does not
/// mutate, drop, or reclassify a card, and it is not a second truth surface.
/// The complete per-declaration inventory (every id and its metadata) stays in
/// `cards.json`; the card table above already groups owner/contract cards, so it
/// is not the full per-declaration listing. Renders nothing when there are no
/// `unsafe_declaration` cards, so quiet PRs stay quiet.
fn render_declaration_summary(out: &mut String, output: &AnalyzeOutput) {
    let groups = declaration_summary::declaration_groups(output);
    if groups.is_empty() {
        return;
    }

    out.push_str("\n## Declaration summary\n\n");
    out.push_str(
        "Grouped from existing `unsafe_declaration` ReviewCards by source file. This is a report-only volume summary, not a new classifier and not a discharge -- every declaration keeps its own card, class, and policy status in `cards.json` (the complete per-declaration inventory). Files with a new or worsened declaration are always listed ahead of inherited-only files.\n\n",
    );
    out.push_str(
        "| File | Total | New/worsened | Inherited | Contract missing/weak | Contract present | Representative cards |\n",
    );
    out.push_str("|---|---:|---:|---:|---:|---:|---|\n");
    for group in &groups {
        out.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {} | {} |\n",
            md_cell(&group.module_or_file),
            group.total,
            group.new_or_worsened,
            group.inherited,
            group.contract_missing,
            group.contract_present,
            render_declaration_representatives(group),
        ));
    }
    out.push('\n');
}

/// Render a group's bounded representative card IDs plus a "+N more" pointer
/// to the full membership when the group exceeds the representative cap.
/// Never dumps the complete `underlying_card_ids` list inline.
fn render_declaration_representatives(group: &DeclarationGroup) -> String {
    if group.representatives.is_empty() {
        return "`none`".to_string();
    }
    let mut rendered = group
        .representatives
        .iter()
        .map(|id| format!("`{}`", md_cell(id)))
        .collect::<Vec<_>>();
    let remaining = group.total.saturating_sub(group.representatives.len());
    if remaining > 0 {
        rendered.push(format!("+{remaining} more (see `cards.json`)"));
    }
    rendered.join(", ")
}

/// Bounded, deterministic grouping summary for `target_feature`-family
/// `ReviewCard`s (issue #1894).
///
/// This is a presentation-only projection derived from the same
/// `ReviewCard`/`CoverageBlock` data as every other surface -- it does not
/// mutate, drop, or reclassify a card, and it is not a second truth surface.
/// The complete per-site inventory (every id, class, and policy status)
/// stays in `cards.json`. Renders nothing when there are no `target_feature`
/// cards, so quiet PRs stay quiet. Grouping is report-only volume reduction:
/// it is not a classifier, not a discharge, and not a soundness claim about
/// the grouped sites -- architecture/feature literals are metadata, not
/// group identity, and cards whose obligation, class, movement, baseline
/// state, receipt state, or next action differ never collapse together.
fn render_target_feature_summary(out: &mut String, output: &AnalyzeOutput) {
    let groups = target_feature_summary::target_feature_groups(output);
    if groups.is_empty() {
        return;
    }

    out.push_str("\n## Target-feature summary\n\n");
    out.push_str(
        "Grouped from existing `target_feature` ReviewCards by source file, review class, and a normalized attribute shape (architecture/feature literals such as `avx2` or `neon` are metadata, not group identity). This is a report-only volume summary, not a new classifier and not a discharge -- every site keeps its own card, class, and policy status in `cards.json` (the complete per-site inventory). Cards whose obligation, class, movement, baseline state, receipt state, or next action differ never collapse into the same group.\n\n",
    );
    out.push_str("| File | Class | Sites | Feature variants | Representative cards |\n");
    out.push_str("|---|---|---:|---|---|\n");
    for group in &groups {
        out.push_str(&format!(
            "| `{}` | `{}` | {} | {} | {} |\n",
            md_cell(&group.module_or_file),
            group.class,
            group.total,
            render_backtick_string_list(&group.features, 4),
            render_target_feature_representatives(group),
        ));
    }
    out.push('\n');
}

/// Render a group's bounded representative card IDs plus a "+N more" pointer
/// to the full membership when the group exceeds the representative cap.
/// Never dumps the complete `underlying_card_ids` list inline.
fn render_target_feature_representatives(group: &TargetFeatureGroup) -> String {
    if group.representatives.is_empty() {
        return "`none`".to_string();
    }
    let mut rendered = group
        .representatives
        .iter()
        .map(|id| format!("`{}`", md_cell(id)))
        .collect::<Vec<_>>();
    let remaining = group.total.saturating_sub(group.representatives.len());
    if remaining > 0 {
        rendered.push(format!("+{remaining} more (see `cards.json`)"));
    }
    rendered.join(", ")
}

/// Presentation-only ranking for pr-summary: cards that are one executable
/// command away from credible confirmation evidence (an available command and
/// a `pending`/`executed` confirmation state) sort first; everything else,
/// including cards that already carry a `confirmed`/`not_reproduced` verdict,
/// keeps the existing priority order behind them. Card identity, cards.json
/// ordering, and comment-plan selection are unchanged.
fn confirmation_ranked_cards(output: &AnalyzeOutput) -> Vec<&ReviewCard> {
    let mut cards = output.cards.iter().collect::<Vec<_>>();
    cards.sort_by_key(|card| confirmation_rank(card));
    cards
}

fn confirmation_rank(card: &ReviewCard) -> u8 {
    let has_command = !card.next_action.verify_commands.is_empty()
        || card
            .routes
            .first()
            .is_some_and(|route| route.command.is_some());
    if has_command && matches!(card.witness.confirmation_state(), "pending" | "executed") {
        0
    } else {
        1
    }
}

fn confirmation_state_label(card: &ReviewCard) -> String {
    let state = card.witness.confirmation_state();
    if state == "not_reproduced" {
        return format!("`{state}` (single run; not a safety claim)");
    }
    format!("`{state}`")
}

fn render_pr_summary_build_this_first_lead(out: &mut String, card: Option<&ReviewCard>) {
    let Some(card) = card else {
        return;
    };
    out.push_str(&format!(
        "BUILD THIS FIRST: {} (cards are ranked by cheapest credible confirmation; this is a confirmation cue, not a verdict)\n\n",
        top_card_build_this_first(card)
    ));
}

/// Maximum words in the completed GitHub job summary, including CLI handoffs.
pub const GITHUB_SUMMARY_WORD_LIMIT: usize = 750;

/// Bounded summary fragment suitable for `GITHUB_STEP_SUMMARY`.
///
/// Renders the same scope/cards/policy bullets and top-card section as
/// `render_pr_summary` but omits the (potentially large) card table and
/// witness plan, drops the inner H1 since the fragment is embedded under
/// another heading, and points reviewers at the full advisory bundle
/// uploaded as a workflow artifact.
///
/// The top-card selection uses the same `confirmation_ranked_cards` ordering as
/// `render_pr_summary` so both surfaces always name the same headline card.
pub(crate) fn render_github_summary(output: &AnalyzeOutput) -> String {
    let summary = github_summary(output, false);
    if summary.split_whitespace().count() > GITHUB_SUMMARY_WORD_LIMIT {
        return render_compact_github_summary(output);
    }
    summary
}

/// Leave room for handoffs by referring to the same card in `pr-summary.md`
/// instead of repeating its operation and reproduction steps.
pub fn render_compact_github_summary(output: &AnalyzeOutput) -> String {
    github_summary(output, true)
}

fn github_summary(output: &AnalyzeOutput, compact: bool) -> String {
    let ranked = confirmation_ranked_cards(output);
    let mut out = String::new();
    out.push_str("## unsafe-review advisory summary\n\n");
    render_pr_summary_header_bullets(&mut out, output, compact);
    render_pr_summary_top_card(&mut out, ranked.first().copied(), compact);
    render_github_summary_open_next(&mut out);
    out.push_str("---\n\n");
    out.push_str(
        "Full advisory bundle (review-kit.json, cards.json, pr-summary.md, github-summary.md, cards.sarif, comment-plan.json, witness-plan.md, receipt-audit.md, policy-report.json, policy-report.md, manual-candidates.json, manual-repair-queue.json, tokmd-packets.json, lsp.json, repair-queue.json) is attached as the workflow artifact.\n\n",
    );
    out.push_str("> Trust boundary: ");
    out.push_str(REVIEWCARD_TRUST_BOUNDARY);
    out.push('\n');
    out.push_str(
        "> Execution boundary: unsafe-review did not run witnesses, post comments, edit source, run an agent, or enforce blocking policy.\n",
    );
    out
}

fn render_github_summary_open_next(out: &mut String) {
    out.push_str("## Open next\n\n");
    out.push_str("- Review kit manifest: `review-kit.json`\n");
    out.push_str("- Full reviewer cockpit: `pr-summary.md`\n");
    out.push_str("- Machine-readable ReviewCards: `cards.json`\n");
    out.push_str("- Witness routes: `witness-plan.md`\n");
    out.push_str("- Receipt audit: `receipt-audit.md` checks saved receipt metadata only; no witness was run.\n");
    out.push_str(
        "- Policy report: `policy-report.md`; ReviewCard-only; manual candidates are not policy inputs.\n",
    );
    out.push_str("- Manual candidate index: `manual-candidates.json` lists imported advisory candidates separately from ReviewCards.\n");
    out.push_str("- Tokmd packets: `tokmd-packets.json`; tokmd not run.\n");
    out.push_str("- Agent repair queue: `repair-queue.json` is copy-only; no agent was run.\n");
    out.push_str(
        "- Comment budget: `comment-plan.json` is plan-only; no comments were posted.\n\n",
    );
}

fn render_pr_summary_header_bullets(out: &mut String, output: &AnalyzeOutput, compact: bool) {
    out.push_str(&format!(
        "- Scope: `{}`\n",
        match output.scope {
            crate::api::Scope::Diff => "diff",
            crate::api::Scope::Repo => "repo",
        }
    ));
    render_diff_scope_bullet(out, output, compact);
    out.push_str(&format!("- Review cards: {}\n", output.summary.cards));
    out.push_str(&format!(
        "- Open actionable gaps: {}\n",
        output.summary.open_actionable_gaps
    ));
    // A capped run understates every count above it, so the disclosure is rendered
    // adjacent to the counts rather than in a footer a reader can miss.
    if let Some(notice) = output.summary.capped_scan_notice() {
        out.push_str(&format!("- {notice}\n"));
    }
    // Render coverage movement when any movement signal is present.
    let s = &output.summary;
    let has_movement = s.new_gaps > 0
        || s.worsened_gaps > 0
        || s.improved_gaps > 0
        || s.resolved_gaps > 0
        || s.inherited_gaps > 0;
    if has_movement {
        out.push_str(&format!(
            "- Coverage movement: {} new, {} worsened, {} improved (evidence coverage improved; still advisory), {} resolved, {} inherited\n",
            s.new_gaps, s.worsened_gaps, s.improved_gaps, s.resolved_gaps, s.inherited_gaps
        ));
    }
    out.push_str(&format!("- Policy mode: `{}`\n\n", output.policy.as_str()));
    if compact {
        // Manual candidates can supply commands even without any ReviewCards.
        out.push_str("Run commands without `--root` from the reviewed repository root. Rerun standalone commands with `--format pr-summary` for details.\n\n");
    } else if !output.cards.is_empty() {
        // Saved summaries travel between checkouts. Keep machine-specific paths
        // out of the commands, but make the working directory explicit.
        out.push_str(
            "Run commands without `--root` from the reviewed repository root. If a command includes a relative `--root`, run it from the directory where you generated this bundle or replace the path with an absolute one.\n\n",
        );
    }
}

fn render_diff_scope_bullet(out: &mut String, output: &AnalyzeOutput, compact: bool) {
    if output.summary.changed_files == 0 {
        return;
    }

    out.push_str(&format!(
        "- Diff scope: {} {} changed ({} Rust, {} non-Rust)\n",
        output.summary.changed_files,
        file_word(output.summary.changed_files),
        output.summary.changed_rust_files,
        output.summary.changed_non_rust_files,
    ));
    // Changed files the run could not resolve under the analysis root were
    // not scanned at all. Name them adjacent to the scope counts so a quiet
    // review is never mistaken for a fully-scoped one.
    let files = |paths: &BTreeSet<std::path::PathBuf>| {
        if compact && paths.len() > 3 {
            return format!("{} (paths in `pr-summary.md`)", paths.len());
        }
        let names = paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        if compact && names.split_whitespace().count() > 24 {
            format!("{} (paths in `pr-summary.md`)", paths.len())
        } else {
            names
        }
    };
    if !output.unresolved_diff_files.is_empty() {
        let names = files(&output.unresolved_diff_files);
        out.push_str(&format!(
            "- Unresolved changed files (not scanned; check `--root`): {}\n",
            names
        ));
    }
    if !output.rejected_diff_files.is_empty() {
        let names = files(&output.rejected_diff_files);
        out.push_str(&format!(
            "- Refused changed files (never resolved by design): {}\n",
            names
        ));
    }
}

fn file_word(count: usize) -> &'static str {
    if count == 1 { "file" } else { "files" }
}

fn render_pr_summary_header(out: &mut String, output: &AnalyzeOutput) {
    out.push_str("# unsafe-review PR summary\n\n");
    render_pr_summary_header_bullets(out, output, false);
}

/// Capped related-test exemplars behind a reach count, so a reviewer can judge
/// in one screen whether the count is signal (calls that execute the owner)
/// or noise (a common function name matched in unrelated tests). The agent
/// packet and LSP surfaces already project the full list; the JSON card keeps
/// only the summary so fixture goldens do not churn on exemplar text.
const REACH_EXEMPLAR_CAP: usize = 3;

fn reach_exemplars(card: &ReviewCard) -> Option<String> {
    if card.related_tests.is_empty() {
        return None;
    }
    let shown = card
        .related_tests
        .iter()
        .take(REACH_EXEMPLAR_CAP)
        .map(|test| format!("{}:{} ({})", test.file, test.line, test.name))
        .collect::<Vec<_>>()
        .join(", ");
    if card.related_tests.len() > REACH_EXEMPLAR_CAP {
        Some(format!(
            "{shown} (+{} more)",
            card.related_tests.len() - REACH_EXEMPLAR_CAP
        ))
    } else {
        Some(shown)
    }
}

fn render_pr_summary_reviewer_cockpit(out: &mut String, top_card: Option<&ReviewCard>) {
    out.push_str("## Reviewer cockpit\n\n");
    if let Some(card) = top_card {
        out.push_str(&format!("- Top card: `{}`\n", card.id));
        out.push_str(&format!("- Class: `{}`\n", card.class.as_str()));
        out.push_str(&format!(
            "- Location: {}:{}\n",
            path_display(&card.site.location.file),
            card.site.location.line
        ));
        out.push_str(&format!(
            "- Operation: `{}`\n",
            one_line(&card.operation.expression)
        ));
        out.push_str(&format!(
            "- Operation family: `{}`\n",
            card.operation.family.as_str()
        ));
        out.push_str(&format!(
            "- Obligation: {}\n",
            primary_obligation_summary(card)
        ));
        out.push_str(&format!("- Proof path: `{}`\n", card.proof_path.as_str()));
        out.push_str(&format!(
            "- Hypothesis to confirm: {}\n",
            top_card_hypothesis(card)
        ));
        out.push_str(&format!(
            "- Build/run this first: {}\n",
            top_card_build_this_first(card)
        ));
        render_minimal_repro_cue(out, card, "- Minimal repro cue:", "  ");
        out.push_str("- Evidence found:\n");
        out.push_str(&format!("  - Contract: {}\n", card.contract.summary));
        out.push_str(&format!(
            "  - Guard/discharge: {}\n",
            card.discharge.summary
        ));
        out.push_str(&format!("  - Reach: {}\n", card.reach.summary));
        if let Some(examples) = reach_exemplars(card) {
            out.push_str(&format!("  - Reach examples: {examples}\n"));
        }
        out.push_str(&format!("  - Witness: {}\n", card.witness.summary));
        out.push_str(&format!(
            "- Confirmation state: {}\n",
            confirmation_state_label(card)
        ));
        out.push_str(&format!(
            "- Missing/weak evidence: {}\n",
            missing_summary(card)
        ));
        out.push_str(&format!(
            "- Next reviewer action: {}\n",
            card.next_action.summary
        ));
        out.push_str(&format!(
            "- Confirmation step: {}\n",
            top_card_confirmation_step(card)
        ));
        if let Some(route) = card.routes.first() {
            out.push_str(&format!(
                "- Witness route: `{}` because {}\n",
                route.kind.as_str(),
                route.reason
            ));
            if let Some(command) = &route.command {
                out.push_str("  - Suggested command:\n\n");
                push_bash_block(out, command);
            }
        } else {
            out.push_str("- Witness route: no focused witness route was selected; route this to human review.\n");
        }
        out.push_str(
            "- Receipt audit: `receipt-audit.md` checks saved receipt metadata only; no witness was run.\n",
        );
        out.push_str(&format!("- Explain: `unsafe-review explain {}`\n", card.id));
        out.push_str(&format!(
            "- Agent context: `unsafe-review context {} --json`\n",
            card.id
        ));
        out.push_str(&format!("- {}\n", agent_handoff_summary(card)));
        out.push_str("- Trust boundary: ");
        out.push_str(REVIEWCARD_TRUST_BOUNDARY);
        out.push_str("\n\n");
    } else {
        render_no_changed_gaps(out);
        out.push_str(
            "- Receipt audit: `receipt-audit.md` checks saved receipt metadata only; no witness was run.\n\n",
        );
    }
}

/// A long expression or file path can exhaust the GitHub budget by itself.
/// Show both ends and mark the omitted middle. Preserve short paths verbatim.
pub fn github_summary_preview(value: &str, field: &str) -> String {
    let words = value.split_whitespace().collect::<Vec<_>>();
    if words.len() <= 64 {
        return value.to_owned();
    }
    format!(
        "{} … [full {field} in pr-summary.md] … {}",
        words[..24].join(" "),
        words[words.len() - 24..].join(" ")
    )
}

fn render_pr_summary_top_card(out: &mut String, top_card: Option<&ReviewCard>, compact: bool) {
    out.push_str("## Top card\n\n");
    if let Some(card) = top_card {
        out.push_str(&format!("- ID: `{}`\n", card.id));
        out.push_str(&format!("- Class: `{}`\n", card.class.as_str()));
        let mut path = path_display(&card.site.location.file);
        let mut operation = one_line(&card.operation.expression);
        if compact {
            path = github_summary_preview(&path, "path");
            operation = github_summary_preview(&operation, "operation");
        }
        out.push_str(&format!("- Location: {path}:{}\n", card.site.location.line));
        out.push_str(&format!("- Operation: `{operation}`\n"));
        out.push_str(&format!(
            "- Operation family: `{}`\n",
            card.operation.family.as_str()
        ));
        out.push_str(&format!("- Proof path: `{}`\n", card.proof_path.as_str()));
        if compact {
            out.push_str(&format!(
                "- Hypothesis to confirm: static `{}` ReviewCard. Confirm with external evidence before claiming observed runtime behavior.\n",
                card.class.as_str()
            ));
            out.push_str(&format!(
                "- Minimal repro cue: See `pr-summary.md` for build steps and limitations for `{}`.\n",
                card.id
            ));
        } else {
            out.push_str(&format!(
                "- Hypothesis to confirm: {}\n",
                top_card_hypothesis(card)
            ));
            out.push_str(&format!(
                "- Build/run this first: {}\n",
                top_card_build_this_first(card)
            ));
            render_minimal_repro_cue(out, card, "- Minimal repro cue:", "  ");
        }
        out.push_str(&format!("- Missing evidence: {}\n", missing_summary(card)));
        if let Some(route) = card.routes.first() {
            out.push_str(&format!(
                "- Primary route: `{}` because {}\n",
                route.kind.as_str(),
                route.reason
            ));
            if let Some(command) = &route.command {
                out.push('\n');
                push_bash_block(out, command);
            }
        }
        out.push_str(&format!("- Next action: {}\n", card.next_action.summary));
        out.push_str(&format!(
            "- Confirmation step: {}\n",
            top_card_confirmation_step(card)
        ));
        out.push_str(&format!("- Explain: `unsafe-review explain {}`\n", card.id));
        out.push_str(&format!(
            "- Agent context: `unsafe-review context {} --json`\n",
            card.id
        ));
        out.push_str(&format!("- {}\n\n", agent_handoff_summary(card)));
    } else {
        render_no_changed_gaps(out);
    }
}

fn top_card_hypothesis(card: &ReviewCard) -> String {
    hypothesis_to_confirm(card)
}

fn top_card_build_this_first(card: &ReviewCard) -> String {
    build_this_first(card).summary
}

fn top_card_confirmation_step(card: &ReviewCard) -> String {
    if let Some(command) = card.next_action.verify_commands.first()
        && unreached_command_owner(card).is_none()
    {
        return format!(
            "build/run `{}` first for this card, then attach a matching receipt if it confirms the route",
            command
        );
    }
    confirmation_step(card)
}

fn render_minimal_repro_cue(out: &mut String, card: &ReviewCard, label: &str, indent: &str) {
    let cue = minimal_repro(card);
    out.push_str(label);
    out.push('\n');
    for step in cue.steps() {
        out.push_str(indent);
        out.push_str("- ");
        out.push_str(step);
        out.push('\n');
    }
    out.push_str(indent);
    out.push_str("- Limitation: ");
    out.push_str(cue.limitation());
    out.push('\n');
}

fn render_pr_summary_card_table(out: &mut String, ranked_cards: &[&ReviewCard]) {
    out.push_str("## Card table\n\n");

    // Split into specific-operation cards and owner-contract cards.
    // Owner cards are grouped into a summary line to keep the table focused on
    // actionable operation cards. All cards remain in cards.json and in evidence
    // counts; this is a presentation-only grouping.
    let specific_cards: Vec<&&ReviewCard> = ranked_cards
        .iter()
        .filter(|card| !is_owner_contract_card(card))
        .collect();
    let owner_cards: Vec<&&ReviewCard> = ranked_cards
        .iter()
        .filter(|card| is_owner_contract_card(card))
        .collect();

    if specific_cards.is_empty() && owner_cards.is_empty() {
        return;
    }

    out.push_str(
        "| ID | Class | Proof path | Location | Operation family | Operation | Missing evidence | Route | Next action | Confirmation state |\n",
    );
    out.push_str("|---|---|---|---|---|---|---|---|---|---|\n");
    for card in &specific_cards {
        let route = repo_primary_route(card);
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | {} | `{}` | `{}` | {} | `{}` | {} | {} |\n",
            md_cell(&card.id.to_string()),
            card.class.as_str(),
            card.proof_path.as_str(),
            md_cell(&format!(
                "{}:{}",
                path_display(&card.site.location.file),
                card.site.location.line
            )),
            card.operation.family.as_str(),
            md_cell(&one_line(&card.operation.expression)),
            md_cell(&missing_summary(card)),
            route,
            md_cell(&card.next_action.summary),
            confirmation_state_label(card)
        ));
    }

    // Render owner-contract cards as a grouped summary row so the table stays
    // focused on the actionable operation cards. The full list is in cards.json.
    if !owner_cards.is_empty() {
        let unsafe_fn_count = owner_cards.len();
        let location_list: Vec<String> = owner_cards
            .iter()
            .map(|card| {
                format!(
                    "{}:{}",
                    path_display(&card.site.location.file),
                    card.site.location.line
                )
            })
            .collect();
        let location_summary = if location_list.len() <= 3 {
            location_list.join(", ")
        } else {
            format!(
                "{} and {} more",
                location_list[..3].join(", "),
                location_list.len() - 3
            )
        };
        let family_summary = grouped_family_summary(&owner_cards);
        out.push_str(&format!(
            "| (grouped) | owner_contract | — | {} | `{}` | {} owner-contract obligation{} across {} unsafe declaration {} — see `cards.json` for full list | — | — | — | — |\n",
            md_cell(&location_summary),
            md_cell(&family_summary),
            unsafe_fn_count,
            if unsafe_fn_count == 1 { "" } else { "s" },
            unsafe_fn_count,
            if unsafe_fn_count == 1 { "site" } else { "sites" },
        ));
    }
}

fn is_owner_contract_card(card: &ReviewCard) -> bool {
    matches!(
        card.operation.family,
        OperationFamily::UnsafeDeclaration | OperationFamily::Unknown
    )
}

fn grouped_family_summary(owner_cards: &[&&ReviewCard]) -> String {
    let families = owner_cards
        .iter()
        .map(|card| card.operation.family.as_str())
        .collect::<BTreeSet<_>>();
    families.into_iter().collect::<Vec<_>>().join(", ")
}

fn render_pr_summary_witness_plan(out: &mut String, ranked_cards: &[&ReviewCard]) {
    out.push_str("\n## Witness plan\n\n");
    if ranked_cards.is_empty() {
        out.push_str("No witness route is recommended because no review cards were emitted.\n\n");
        return;
    }

    // Split into specific-operation cards and owner-contract cards.
    // Owner cards are grouped into a summary entry. Their full details are in cards.json.
    let specific_cards: Vec<&&ReviewCard> = ranked_cards
        .iter()
        .filter(|card| !is_owner_contract_card(card))
        .collect();
    let owner_cards: Vec<&&ReviewCard> = ranked_cards
        .iter()
        .filter(|card| is_owner_contract_card(card))
        .collect();

    for card in &specific_cards {
        out.push_str(&format!(
            "- `{}` hypothesis: {}\n",
            card.id,
            top_card_hypothesis(card)
        ));
        out.push_str(&format!(
            "  - Confirmation state: {}\n",
            confirmation_state_label(card)
        ));
        out.push_str(&format!(
            "  - Confirmation step: {}\n",
            top_card_confirmation_step(card)
        ));
        out.push_str(&format!(
            "  - Build/run this first: {}\n",
            top_card_build_this_first(card)
        ));
        render_minimal_repro_cue(out, card, "  - Minimal repro cue:", "    ");
        if let Some(route) = card.routes.first() {
            out.push_str(&format!(
                "  - Route: `{}` because {}\n",
                route.kind.as_str(),
                route.reason
            ));
            if let Some(command) = &route.command {
                out.push_str("\n```bash\n");
                out.push_str(command);
                out.push_str("\n```\n");
            } else {
                out.push_str(
                    "  - No automatic command is available; route this to human review.\n",
                );
            }
        } else {
            out.push_str("  - Route: no witness route was selected; route this to human review.\n");
        }
    }

    // Group owner-contract cards into a single summary entry so the witness plan
    // stays focused on executable witness routes. Full details are in cards.json.
    if !owner_cards.is_empty() {
        out.push_str(&format!(
            "- (grouped) {} owner-contract obligation{} across {} unsafe declaration {} — see `cards.json` for full list\n",
            owner_cards.len(),
            if owner_cards.len() == 1 { "" } else { "s" },
            owner_cards.len(),
            if owner_cards.len() == 1 { "site" } else { "sites" },
        ));
        out.push_str(
            "  - Route: `human-deep-review` — add a `# Safety` section naming caller obligations for each site.\n",
        );
    }

    out.push('\n');
}

fn render_pr_summary_trust_boundary(out: &mut String) {
    out.push_str("## Trust boundary\n\n");
    out.push_str("This artifact projects existing unsafe-review cards for PR review. It is ");
    out.push_str(REVIEWCARD_TRUST_BOUNDARY);
    out.push('\n');
}

fn render_no_changed_gaps(out: &mut String) {
    out.push_str(NO_CHANGED_GAPS_MESSAGE);
    out.push('\n');
    out.push_str(NO_CHANGED_GAPS_LIMITATION);
    out.push_str("\n\n");
}

pub(crate) fn render_card_detail(card: &ReviewCard) -> String {
    let mut out = String::new();
    out.push_str(&format!("# unsafe-review card `{}`\n\n", card.id));
    out.push_str(&format!("**Class:** `{}`\n\n", card.class.as_str()));
    out.push_str(&format!(
        "**Location:** {}:{}\n\n",
        path_display(&card.site.location.file),
        card.site.location.line
    ));
    out.push_str(&format!(
        "**Operation:** `{}`\n\n",
        card.operation.expression
    ));
    out.push_str(&format!(
        "**Operation family:** `{}`\n\n",
        card.operation.family.as_str()
    ));
    out.push_str(&format!(
        "**Proof path:** `{}`\n\n",
        card.proof_path.as_str()
    ));

    out.push_str("## Why this card exists\n\n");
    out.push_str(&format!(
        "The changed code contains a `{}` unsafe operation that unsafe-review classifies as `{}`.\n\n",
        card.operation.family.as_str(),
        card.class.as_str()
    ));
    if !card.hazards.is_empty() {
        out.push_str("Relevant hazard families:\n\n");
        for hazard in &card.hazards {
            out.push_str(&format!("- `{}`\n", hazard.as_str()));
        }
        out.push('\n');
    }

    out.push_str("## Required safety conditions\n\n");
    for obligation in &card.obligations {
        out.push_str(&format!("- {}\n", obligation.description));
    }

    out.push_str("\n## Evidence found\n\n");
    out.push_str(&format!("- Contract: {}\n", card.contract.summary));
    out.push_str(&format!("- Guard/discharge: {}\n", card.discharge.summary));
    out.push_str(&format!("- Reach: {}\n", card.reach.summary));
    if let Some(examples) = reach_exemplars(card) {
        out.push_str(&format!("- Reach examples: {examples}\n"));
    }
    out.push_str("- Reach note: static reach evidence only; it does not prove site execution.\n");
    out.push_str(&format!("- Witness: {}\n", card.witness.summary));
    if !card.obligation_evidence.is_empty() {
        out.push_str("\nObligation evidence matrix:\n\n");
        for evidence in &card.obligation_evidence {
            out.push_str(&format!(
                "- `{}`: contract `{}`, guard `{}`, reach `{}`, witness `{}`\n",
                evidence.obligation.key,
                evidence.contract.state,
                evidence.discharge.state,
                evidence.reach.state,
                evidence.witness.state
            ));
        }
    }

    out.push_str("\n## Evidence missing\n\n");
    if card.missing.is_empty() {
        out.push_str("- No missing evidence recorded for this card.\n");
    } else {
        for missing in &card.missing {
            out.push_str(&format!("- {}\n", missing.message));
        }
    }

    render_resolution_guidance(&mut out, card);
    render_non_resolution_guidance(&mut out);
    render_witness_routes(&mut out, card);
    out.push_str("\n## Trust boundary\n\n");
    push_reviewcard_trust_boundary(&mut out);
    out
}

fn push_reviewcard_trust_boundary(out: &mut String) {
    out.push_str("This is ");
    out.push_str(REVIEWCARD_TRUST_BOUNDARY);
    out.push('\n');
}

fn render_resolution_guidance(out: &mut String, card: &ReviewCard) {
    out.push_str("\n## What would resolve this\n\n");
    out.push_str(&format!("- {}\n", card.next_action.summary));
    if card.next_action.verify_commands.is_empty() {
        out.push_str(
            "- Keep the static limitation explicit if no focused witness route is available.\n",
        );
    } else {
        out.push_str(
            "- Then attach a matching witness receipt only after running a focused command such as:\n",
        );
        for command in &card.next_action.verify_commands {
            out.push('\n');
            push_bash_block(out, command);
        }
    }
}

fn render_non_resolution_guidance(out: &mut String) {
    out.push_str("\n## What would not resolve this\n\n");
    out.push_str("- A `SAFETY:` comment alone does not discharge missing guard evidence.\n");
    out.push_str("- A related test mention is not proof that this unsafe site executed.\n");
    out.push_str("- Do not claim witness proof unless a matching receipt exists.\n");
    out.push_str("- Do not widen unsafe scope, suppress the card, or change unrelated unsafe code to silence this review item.\n");
}

fn render_witness_routes(out: &mut String, card: &ReviewCard) {
    out.push_str("\n## Witness route\n\n");
    if card.routes.is_empty() {
        out.push_str("- No focused witness route was selected; route this to human review.\n");
        return;
    }
    for route in &card.routes {
        out.push_str(&format!("- `{}`: {}\n", route.kind.as_str(), route.reason));
        if let Some(command) = &route.command {
            out.push('\n');
            push_bash_block(out, command);
            out.push('\n');
        }
    }
}

fn push_bash_block(out: &mut String, command: &str) {
    out.push_str("```bash\n");
    out.push_str(command);
    out.push_str("\n```\n");
}

fn missing_summary(card: &ReviewCard) -> String {
    if card.missing.is_empty() {
        return "No missing evidence recorded".to_string();
    }
    card.missing
        .iter()
        .map(|missing| missing.message.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

fn primary_obligation_summary(card: &ReviewCard) -> &str {
    card.obligations
        .first()
        .map_or("No safety obligation recorded", |obligation| {
            obligation.description.as_str()
        })
}

fn md_cell(value: &str) -> String {
    one_line(value).replace('|', "\\|")
}

fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{AnalysisMode, AnalyzeInput, DiffSource, PolicyMode, Scope, analyze};
    use crate::domain::MissingEvidence;
    use std::path::PathBuf;

    #[test]
    fn markdown_report_projects_operation_and_next_action() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let rendered = render(&output);

        assert!(rendered.contains("# unsafe-review"));
        assert!(rendered.contains(
            "| ID | Class | Proof path | Operation | Hazard | Missing | Route | Next action |"
        ));
        assert!(rendered.contains("`source_route_only`"));
        assert!(rendered.contains("unsafe { ptr.cast::<Header>().read() }"));
        assert!(rendered.contains("Add or expose local guards"));
        assert!(rendered.contains("not memory-safety proof"));
        Ok(())
    }

    #[test]
    fn count_by_builds_expected_frequency_map() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let counts = count_by(&output, |card| card.class.as_str().to_string());

        assert_eq!(counts.values().sum::<usize>(), output.cards.len());
        assert!(counts.values().all(|count| *count > 0));
        Ok(())
    }

    #[test]
    fn card_detail_explains_conditions_missing_evidence_and_routes() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let card = output
            .cards
            .first()
            .ok_or_else(|| "raw pointer fixture should emit a card".to_string())?;
        let rendered = render_card_detail(card);

        assert!(rendered.contains("## Why this card exists"));
        assert!(rendered.contains("## Required safety conditions"));
        assert!(rendered.contains("**Operation:** `unsafe { ptr.cast::<Header>().read() }`"));
        assert!(rendered.contains("**Proof path:** `source_route_only`"));
        assert!(rendered.contains("pointer is aligned for the accessed type"));
        assert!(rendered.contains("## Evidence found"));
        assert!(rendered.contains("Guard/discharge:"));
        assert!(rendered.contains("Obligation evidence matrix:"));
        assert!(rendered.contains("## Evidence missing"));
        assert!(rendered.contains("Missing visible local guard"));
        assert!(rendered.contains("## Witness route"));
        assert!(rendered.contains("Pure-Rust UB-adjacent hazard"));
        assert!(rendered.contains("**Operation family:** `raw_pointer_read`"));
        assert!(rendered.contains("cargo +nightly miri test read_header"));
        assert!(rendered.contains("## What would resolve this"));
        assert!(rendered.contains(
            "Add or expose local guards for these `raw_pointer_read` safety obligations:"
        ));
        assert!(rendered.contains("## What would not resolve this"));
        assert!(
            rendered
                .contains("A `SAFETY:` comment alone does not discharge missing guard evidence.")
        );
        assert!(
            rendered
                .contains("A related test mention is not proof that this unsafe site executed.")
        );
        assert!(rendered.contains("Do not claim witness proof unless a matching receipt exists."));
        assert!(rendered.contains("does not prove site execution"));
        assert!(rendered.contains("## Trust boundary"));
        assert!(rendered.contains("not UB-free status"));
        Ok(())
    }

    #[test]
    fn pr_summary_projects_cards_with_witness_plan_and_trust_boundary() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let rendered = render_pr_summary(&output);
        let card = output
            .cards
            .first()
            .ok_or_else(|| "raw pointer fixture should emit a card".to_string())?;

        assert!(rendered.contains("# unsafe-review PR summary"));
        assert!(rendered.contains(&format!(
            "BUILD THIS FIRST: {}",
            top_card_build_this_first(card)
        )));
        assert!(rendered.contains("this is a confirmation cue, not a verdict"));
        assert!(rendered.contains("- Confirmation state: `pending`"));
        assert!(rendered.contains("  - Confirmation state: `pending`"));
        assert!(rendered.contains("| Next action | Confirmation state |"));
        assert!(rendered.contains("## Reviewer cockpit"));
        assert!(rendered.contains("- Diff scope: 1 file changed (1 Rust, 0 non-Rust)"));
        assert!(rendered.contains(&format!("- Top card: `{}`", card.id)));
        assert!(rendered.contains("## Card table"));
        assert!(rendered.contains("- Operation: `unsafe { ptr.cast::<Header>().read() }`"));
        assert!(rendered.contains("- Operation family: `raw_pointer_read`"));
        assert!(rendered.contains("- Proof path: `source_route_only`"));
        assert!(rendered.contains("- Hypothesis to confirm: static `guard_missing` ReviewCard"));
        assert!(rendered.contains(
            "confirm with external evidence before treating it as observed runtime behavior"
        ));
        assert!(rendered.contains(
            "- Build/run this first: Build/run `cargo +nightly miri test read_header` first for this card"
        ));
        assert!(rendered.contains("- Minimal repro cue:"));
        assert!(rendered.contains(&format!(
            "Confirm ReviewCard `{}` still maps to `unsafe {{ ptr.cast::<Header>().read() }}` at `src/lib.rs:8:5` before upgrading confidence.",
            card.id
        )));
        assert!(
            rendered.contains("Minimal repro cue only; unsafe-review did not run this command")
        );
        assert!(rendered.contains("- Obligation:"));
        assert!(rendered.contains("- Evidence found:"));
        assert!(rendered.contains("  - Guard/discharge:"));
        assert!(rendered.contains("- Missing/weak evidence: Missing visible local guard"));
        assert!(rendered.contains("- Next reviewer action: Add or expose local guards"));
        assert!(rendered.contains(
            "- Confirmation step: build/run `cargo +nightly miri test read_header` first"
        ));
        assert!(rendered.contains("- Witness route: `miri` because Pure-Rust UB-adjacent hazard"));
        assert!(
            rendered
                .contains("| ID | Class | Proof path | Location | Operation family | Operation |")
        );
        assert!(rendered.contains("| `source_route_only` |"));
        assert!(rendered.contains("unsafe { ptr.cast::<Header>().read() }"));
        assert!(rendered.contains("| `raw_pointer_read` |"));
        assert!(rendered.contains("## Witness plan"));
        assert!(rendered.contains(&format!(
            "- `{}` hypothesis: static `guard_missing` ReviewCard",
            card.id
        )));
        assert!(rendered.contains(
            "  - Confirmation step: build/run `cargo +nightly miri test read_header` first"
        ));
        assert!(rendered.contains(
            "  - Build/run this first: Build/run `cargo +nightly miri test read_header` first for this card"
        ));
        assert!(rendered.contains("Open actionable gaps: 1"));
        assert!(rendered.contains("Missing visible local guard"));
        assert!(rendered.contains("cargo +nightly miri test read_header"));
        assert!(rendered.contains(&format!("- Explain: `unsafe-review explain {}`", card.id)));
        assert!(rendered.contains(&format!(
            "- Agent context: `unsafe-review context {} --json`",
            card.id
        )));
        assert!(rendered.contains(
            "- Agent handoff: `ready_for_agent`; buckets: `repairable_by_guard`, `requires_witness_receipt`; bucket reasons: `guard_evidence_missing`, `witness_receipt_missing`; readiness reasons: specific operation family"
        ));
        assert!(rendered.contains("- Receipt audit: `receipt-audit.md`"));
        assert!(rendered.contains("no witness was run"));
        assert!(rendered.contains("not Miri-clean status"));
        assert!(rendered.contains("not a site-execution claim"));
        assert!(rendered.contains("not memory-safety proof"));
        Ok(())
    }

    #[test]
    fn pr_summary_ranks_cards_by_cheapest_credible_confirmation() -> Result<(), String> {
        use crate::domain::WitnessEvidence;

        let mut output = fixture_output("duplicate_raw_pointer_reads")?;
        if output.cards.len() < 2 {
            return Err("duplicate fixture should emit at least two cards".to_string());
        }
        // Give the first card a runtime receipt verdict; it already has
        // evidence, so the still-pending second card should rank first.
        output.cards[0].witness = WitnessEvidence::present("miri receipt imported")
            .with_runtime_executed(true)
            .with_verdict(Some("not_reproduced".to_string()));
        let pending_id = output.cards[1].id.to_string();
        let evidenced_id = output.cards[0].id.to_string();

        let rendered = render_pr_summary(&output);

        assert!(rendered.contains(&format!("- Top card: `{pending_id}`")));
        assert!(rendered.contains("- Confirmation state: `pending`"));
        assert!(
            rendered.contains("`not_reproduced` (single run; not a safety claim)"),
            "not_reproduced lines must carry the single-run qualifier: {rendered}"
        );
        let pending_row = rendered
            .find(&format!("| `{pending_id}` |"))
            .ok_or("pending row missing")?;
        let evidenced_row = rendered
            .find(&format!("| `{evidenced_id}` |"))
            .ok_or("evidenced row missing")?;
        assert!(
            pending_row < evidenced_row,
            "pending card with an executable command must rank before the card with evidence"
        );
        // Presentation-only: cards.json ordering is untouched.
        assert_eq!(output.cards[0].id.to_string(), evidenced_id);
        Ok(())
    }

    #[test]
    fn pr_summary_empty_state_is_sparse_and_nonblocking() -> Result<(), String> {
        let output = fixture_output("safe_code_no_cards")?;
        let rendered = render_pr_summary(&output);

        assert!(rendered.contains("Review cards: 0"));
        assert!(rendered.contains("Open actionable gaps: 0"));
        assert!(rendered.contains(NO_CHANGED_GAPS_MESSAGE));
        assert!(rendered.contains(NO_CHANGED_GAPS_LIMITATION));
        assert!(rendered.contains("No witness route is recommended"));
        assert!(rendered.contains("- Receipt audit: `receipt-audit.md`"));
        assert!(rendered.contains("no witness was run"));
        assert!(rendered.contains("not UB-free status"));
        assert!(!rendered.contains("All clear"));
        Ok(())
    }

    #[test]
    fn github_summary_bounds_long_operations_and_unscanned_file_lists() -> Result<(), String> {
        let mut output = fixture_output("raw_pointer_alignment")?;
        let expression = format!(
            "unsafe {{ ptr.{}read() }}",
            "wrapping_add(0 + 0).".repeat(500)
        );
        output
            .cards
            .first_mut()
            .ok_or("expected a card")?
            .operation
            .expression = expression.clone();
        let summary = render_github_summary(&output);
        assert!(summary.split_whitespace().count() <= GITHUB_SUMMARY_WORD_LIMIT);
        assert!(summary.contains("- Operation: `unsafe { ptr.wrapping_add"));
        assert!(summary.contains("[full operation in pr-summary.md]"));
        assert!(summary.contains("read() }`"));
        assert!(render_pr_summary(&output).contains(&expression));

        let mut output = fixture_output("raw_pointer_alignment")?;
        output.unresolved_diff_files = (0..900)
            .map(|i| PathBuf::from(format!("file-{i}.rs")))
            .collect();
        output
            .rejected_diff_files
            .insert(PathBuf::from("../outside.rs"));
        let summary = render_github_summary(&output);
        assert!(summary.split_whitespace().count() <= GITHUB_SUMMARY_WORD_LIMIT);
        assert!(summary.contains("not scanned; check `--root`): 900 (paths in `pr-summary.md`)"));
        assert!(summary.contains("never resolved by design): ../outside.rs"));
        assert!(summary.contains("Rerun standalone commands with `--format pr-summary`"));
        let full = render_pr_summary(&output);
        assert!(full.contains("file-899.rs") && full.contains("../outside.rs"));
        Ok(())
    }

    #[test]
    fn github_summary_keeps_the_filename_and_line_for_long_paths() -> Result<(), String> {
        let mut output = fixture_output("raw_pointer_alignment")?;
        let path = format!("src/{}lib.rs", "directory with spaces/".repeat(300));
        output
            .cards
            .first_mut()
            .ok_or("expected a card")?
            .site
            .location
            .file = path.clone().into();
        let summary = render_github_summary(&output);
        assert!(summary.split_whitespace().count() <= GITHUB_SUMMARY_WORD_LIMIT);
        let location = summary
            .lines()
            .find(|line| line.starts_with("- Location:"))
            .ok_or("missing location")?;
        assert!(location.contains("[full path in pr-summary.md]"));
        assert!(location.ends_with("lib.rs:8"));
        assert!(render_pr_summary(&output).contains(&path));
        assert_eq!(
            github_summary_preview("src/two  spaces.rs", "path"),
            "src/two  spaces.rs"
        );
        Ok(())
    }

    #[test]
    fn github_summary_points_to_artifacts_without_full_dump() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let rendered = render_github_summary(&output);
        let card = output
            .cards
            .first()
            .ok_or_else(|| "raw pointer fixture should emit a card".to_string())?;

        assert!(rendered.contains("## unsafe-review advisory summary"));
        assert!(rendered.contains("- Diff scope: 1 file changed (1 Rust, 0 non-Rust)"));
        assert!(rendered.contains("## Top card"));
        assert!(rendered.contains(&format!("- ID: `{}`", card.id)));
        assert!(rendered.contains("- Proof path: `source_route_only`"));
        assert!(rendered.contains("- Hypothesis to confirm: static `guard_missing` ReviewCard"));
        assert!(rendered.contains(
            "- Build/run this first: Build/run `cargo +nightly miri test read_header` first for this card"
        ));
        assert!(rendered.contains("- Minimal repro cue:"));
        assert!(rendered.contains(
            "- Confirmation step: build/run `cargo +nightly miri test read_header` first"
        ));
        assert!(rendered.contains(&format!("- Explain: `unsafe-review explain {}`", card.id)));
        assert!(rendered.contains(&format!(
            "- Agent context: `unsafe-review context {} --json`",
            card.id
        )));
        assert!(rendered.contains("## Open next"));
        assert!(rendered.contains("- Review kit manifest: `review-kit.json`"));
        assert!(rendered.contains("- Full reviewer cockpit: `pr-summary.md`"));
        assert!(rendered.contains("- Machine-readable ReviewCards: `cards.json`"));
        assert!(rendered.contains("- Witness routes: `witness-plan.md`"));
        assert!(rendered.contains("- Receipt audit: `receipt-audit.md`"));
        assert!(rendered.contains("no witness was run"));
        assert!(rendered.contains("`comment-plan.json` is plan-only"));
        assert!(rendered.contains("Full advisory bundle"));
        assert!(rendered.contains("receipt-audit.md"));
        assert!(rendered.contains("unsafe-review did not run witnesses"));
        assert!(rendered.contains("post comments"));
        assert!(rendered.contains("edit source"));
        assert!(rendered.contains("enforce blocking policy"));
        assert!(!rendered.contains("# unsafe-review PR summary"));
        assert!(!rendered.contains("## Card table"));
        assert!(!rendered.contains("## Witness plan"));
        Ok(())
    }

    #[test]
    fn github_summary_uses_ranked_top_card_matching_pr_summary() -> Result<(), String> {
        use crate::domain::WitnessEvidence;

        let mut output = fixture_output("duplicate_raw_pointer_reads")?;
        if output.cards.len() < 2 {
            return Err("duplicate fixture should emit at least two cards".to_string());
        }
        // Give cards[0] a runtime receipt verdict so the still-pending cards[1]
        // ranks first under confirmation_ranked_cards.  Both render_pr_summary
        // and render_github_summary must name the same ranked headline card.
        output.cards[0].witness = WitnessEvidence::present("miri receipt imported")
            .with_runtime_executed(true)
            .with_verdict(Some("not_reproduced".to_string()));
        let ranked_id = output.cards[1].id.to_string();
        let unranked_id = output.cards[0].id.to_string();

        let github = render_github_summary(&output);
        let pr = render_pr_summary(&output);

        // github-summary must name the ranked card in its Top card section.
        assert!(
            github.contains(&format!("- ID: `{ranked_id}`")),
            "github-summary Top card must name ranked card `{ranked_id}`, got:\n{github}"
        );
        assert!(
            !github.contains(&format!("- ID: `{unranked_id}`")),
            "github-summary must not name unranked card `{unranked_id}` as top card"
        );
        // pr-summary Reviewer cockpit names the same ranked card.
        assert!(
            pr.contains(&format!("- Top card: `{ranked_id}`")),
            "pr-summary cockpit must also name ranked card `{ranked_id}`"
        );
        Ok(())
    }

    #[test]
    fn repo_posture_markdown_counts_open_gaps_without_safety_claim() -> Result<(), String> {
        let output = repo_fixture_output("raw_pointer_alignment")?;
        let rendered = render(&output);

        assert!(rendered.contains("# unsafe-review repo posture"));
        assert!(rendered.contains("## Summary"));
        assert!(rendered.contains("| 1 | 1 | 0 | 1 | 0 | 0 | 0 | 0 |"));
        assert!(rendered.contains("## Top classes"));
        assert!(rendered.contains("| `guard_missing` | 1 |"));
        assert!(rendered.contains("## Top operation families"));
        assert!(rendered.contains("| `raw_pointer_read` | 1 |"));
        assert!(rendered.contains("## Witness routes"));
        assert!(rendered.contains("## Related sink clusters"));
        assert!(rendered.contains("No multi-card file/owner clusters found."));
        assert!(rendered.contains(
            "| ID | Class | Proof path | Location | Operation family | Operation | Missing evidence | Route | Next action |"
        ));
        assert!(rendered.contains("| `source_route_only` |"));
        assert!(rendered.contains("src/lib.rs:8"));
        assert!(rendered.contains("unsafe { ptr.cast::<Header>().read() }"));
        assert!(rendered.contains("Add or expose local guards"));
        assert!(rendered.contains("## Trust boundary"));
        assert!(rendered.contains("not raw unsafe usage"));
        assert!(rendered.contains("not UB-free status"));
        Ok(())
    }

    #[test]
    fn repo_posture_markdown_groups_related_sink_clusters() -> Result<(), String> {
        let output = repo_fixture_output("duplicate_raw_pointer_reads")?;
        let rendered = render(&output);

        assert!(rendered.contains("## Related sink clusters"));
        assert!(rendered.contains("report-only triage view"));
        assert!(rendered.contains("not a call graph"));
        assert!(rendered.contains("| File | Owner/helper | Lines | Cards |"));
        assert!(rendered.contains("| `src/lib.rs` | `read_two_headers` | `7-9` |"));
        assert!(rendered.contains("`raw_pointer_read`"));
        assert!(rendered.contains("`guard_missing`"));
        assert!(rendered.contains("`miri`"));
        assert!(rendered.contains("-c1`"));
        assert!(rendered.contains("-c2`"));
        Ok(())
    }

    #[test]
    fn repo_posture_markdown_avoids_score_or_all_clear_wording() -> Result<(), String> {
        for fixture in ["raw_pointer_alignment", "safe_code_no_cards"] {
            let output = repo_fixture_output(fixture)?;
            let rendered = render(&output);
            let lower = rendered.to_ascii_lowercase();

            assert!(rendered.contains("# unsafe-review repo posture"));
            assert!(rendered.contains("open review gaps"));
            assert!(rendered.contains("not raw unsafe usage"));
            assert!(
                !lower.contains("score"),
                "repo posture must report review gaps, not scores: {rendered}"
            );
            for forbidden in [
                "all clear",
                "verified",
                "policy-ready",
                "blocking-ready",
                "safe to use",
                "repo is safe",
                "repository is safe",
            ] {
                assert!(
                    !lower.contains(forbidden),
                    "repo posture must not contain overclaim wording {forbidden:?}: {rendered}"
                );
            }
        }

        Ok(())
    }

    /// Drift-lock: a routeless card renders the same fallback route label on both the
    /// diff markdown table (`diff_primary_route`) and the repo-posture table
    /// (`repo_primary_route`).  Previously diff fell back to `"human"` while repo used
    /// the shared `DEFAULT_REVIEW_ROUTE` const (`"human-deep-review"`).
    #[test]
    fn diff_and_repo_route_fallback_are_identical_for_routeless_card() -> Result<(), String> {
        let mut output = fixture_output("raw_pointer_alignment")?;
        let card = output
            .cards
            .first_mut()
            .ok_or_else(|| "fixture should emit one card".to_string())?;
        // Strip all routes so both helpers reach their fallback branch.
        card.routes.clear();

        // Diff table — look for the Route column entry in the card row.
        let diff_rendered = render(&output);
        // Repo table — same card rendered in repo scope.
        let mut repo_output = output.clone();
        repo_output.scope = Scope::Repo;
        let repo_rendered = render(&repo_output);

        // Both should contain DEFAULT_REVIEW_ROUTE ("human-deep-review") as the route.
        assert!(
            diff_rendered.contains(DEFAULT_REVIEW_ROUTE),
            "diff markdown route column must fall back to DEFAULT_REVIEW_ROUTE ({DEFAULT_REVIEW_ROUTE:?}) for a routeless card; rendered:\n{diff_rendered}"
        );
        assert!(
            repo_rendered.contains(DEFAULT_REVIEW_ROUTE),
            "repo-posture markdown route column must fall back to DEFAULT_REVIEW_ROUTE ({DEFAULT_REVIEW_ROUTE:?}) for a routeless card"
        );
        // Explicitly verify neither surface falls back to the old "human" string
        // (which would be a regression to the pre-fix behavior).
        assert!(
            !diff_rendered.contains("| `human` |"),
            "diff markdown must not use bare 'human' fallback for routeless card"
        );
        Ok(())
    }

    /// PR summary groups owner cards into a summary line in the
    /// card table and witness plan, rather than listing each one individually.
    /// The operation cards are still listed individually. cards.json is untouched.
    ///
    /// The `attributed_unsafe_fn_no_duplicate` fixture produces both an owner card
    /// (unsafe_declaration-family) and a specific operation card (RawPointerWrite) so both
    /// grouping and individual listing can be validated in the same render.
    #[test]
    fn pr_summary_groups_owner_cards_in_card_table_and_witness_plan() -> Result<(), String> {
        let output = fixture_output("attributed_unsafe_fn_no_duplicate")?;
        let rendered = render_pr_summary(&output);

        // Operation card is listed individually in the card table.
        assert!(
            rendered.contains("| `raw_pointer_write` |"),
            "operation card must be listed individually in the card table; rendered:\n{rendered}"
        );

        // Owner card is NOT listed individually in the CARD TABLE — it is
        // grouped there. The owner card's card ID must not appear as a
        // standalone table row within that section (it appears in the
        // grouped summary row instead). We check the owner card ID is absent
        // as an individual row entry rather than checking for the family
        // name, which legitimately appears in the grouped row. Scoped to the
        // "## Card table" section only: the "## Declaration summary" section
        // (issue #1895) legitimately prints the same owner card ID as a
        // bounded representative, which is a different, intentional surface.
        let owner_card_id = output
            .cards
            .iter()
            .find(|c| is_owner_contract_card(c))
            .map(|c| c.id.to_string())
            .ok_or_else(|| "fixture must have an owner card".to_string())?;
        let card_table_section = rendered
            .split("## Card table")
            .nth(1)
            .and_then(|rest| rest.split("\n## ").next())
            .ok_or_else(|| {
                "rendered pr-summary must contain a ## Card table section".to_string()
            })?;
        assert!(
            !card_table_section.contains(&format!("| `{owner_card_id}` |")),
            "owner card must not appear as an individual table row in the card table; card table section:\n{card_table_section}"
        );

        // The grouped summary line must be present in the card table.
        assert!(
            rendered.contains("owner-contract obligation"),
            "card table must contain grouped owner-contract summary line; rendered:\n{rendered}"
        );
        assert!(
            rendered.contains("see `cards.json` for full list"),
            "grouped row must reference cards.json; rendered:\n{rendered}"
        );

        // The witness plan must show the grouped owner-contract entry.
        assert!(
            rendered.contains("(grouped)"),
            "witness plan must contain grouped owner card entry; rendered:\n{rendered}"
        );
        assert!(
            rendered.contains("human-deep-review"),
            "grouped owner entry must reference human-deep-review route; rendered:\n{rendered}"
        );

        // The count of cards in the summary header is unchanged (all cards still counted).
        let owner_count = output
            .cards
            .iter()
            .filter(|c| is_owner_contract_card(c))
            .count();
        assert!(
            owner_count > 0,
            "fixture must produce at least one owner card for this test to be meaningful"
        );

        Ok(())
    }

    /// Guardrail: owner cards are still present in cards.json and in the evidence
    /// count — they are not deleted by the grouping. Only the pr-summary card table
    /// and witness plan presentation changes.
    #[test]
    fn pr_summary_grouping_does_not_delete_owner_cards_from_output() -> Result<(), String> {
        let output = fixture_output("attributed_unsafe_fn_no_duplicate")?;

        let owner_cards: Vec<_> = output
            .cards
            .iter()
            .filter(|c| is_owner_contract_card(c))
            .collect();
        let operation_cards: Vec<_> = output
            .cards
            .iter()
            .filter(|c| !is_owner_contract_card(c))
            .collect();

        assert!(
            !owner_cards.is_empty(),
            "fixture must produce at least one owner card"
        );
        assert!(
            !operation_cards.is_empty(),
            "fixture must produce at least one specific operation card"
        );

        // All cards are still present in output.cards (the structured artifact source).
        assert_eq!(
            output.cards.len(),
            owner_cards.len() + operation_cards.len(),
            "all cards must remain in output.cards; none deleted by grouping"
        );

        // The pr-summary is presentation-only: it groups the human display but
        // does not remove cards from the structured output.
        let rendered = render_pr_summary(&output);
        // The operation card is still individually described in the cockpit (top card).
        assert!(
            rendered.contains("raw_pointer_write"),
            "operation card family must appear in pr-summary cockpit; rendered:\n{rendered}"
        );

        Ok(())
    }

    // issue #1895 review (CodeRabbit): the calibration case only asserts the
    // per-card inventory, which cannot fail if the grouping or markdown rendering
    // disappears. This ties the `unsafe_declaration_volume_summary` fixture to the
    // rendered grouped projection end-to-end so a regression in either surface is
    // caught.
    #[test]
    fn declaration_volume_summary_renders_grouped_projection_for_the_fixture() -> Result<(), String>
    {
        let pr = render_pr_summary(&fixture_output("unsafe_declaration_volume_summary")?);
        assert!(
            pr.contains("## Declaration summary"),
            "pr-summary must render the declaration summary section:\n{pr}"
        );
        // Exact grouped row: 4 declaration cards in src/lib.rs, all new/worsened,
        // 2 contract-missing + 2 contract-present.
        assert!(
            pr.contains("| `src/lib.rs` | 4 | 4 | 0 | 2 | 2 |"),
            "grouped src/lib.rs row must report totals 4/4/0 and contract 2/2:\n{pr}"
        );
        // The group exceeds the representative cap, so the bounded inventory
        // pointer must appear rather than a full dump of every card id.
        assert!(
            pr.contains("+1 more (see `cards.json`)"),
            "over-cap group must render the inventory pointer:\n{pr}"
        );

        // The same projection appears on the repo-posture surface.
        let repo = render_repo_posture(&repo_fixture_output("unsafe_declaration_volume_summary")?);
        assert!(
            repo.contains("## Declaration summary"),
            "repo posture must render the declaration summary section:\n{repo}"
        );

        // Quiet PRs (no unsafe_declaration cards) must not gain the section.
        let quiet = render_pr_summary(&fixture_output("raw_pointer_alignment")?);
        assert!(
            !quiet.contains("## Declaration summary"),
            "a fixture with no declaration cards must not render the section:\n{quiet}"
        );
        Ok(())
    }

    // issue #1894: ties the `target_feature_simd_dispatch_repetition` fixture
    // to the rendered grouped projection AND the comment-plan's
    // `grouped_repetition` selection end-to-end, so a regression in either
    // surface (or in the post-eligibility representative-selection refactor,
    // finding 1) is caught by a real run rather than only by synthetic unit
    // fixtures.
    #[test]
    fn target_feature_summary_renders_grouped_projection_for_the_fixture() -> Result<(), String> {
        let pr = render_pr_summary(&fixture_output("target_feature_simd_dispatch_repetition")?);
        assert!(
            pr.contains("## Target-feature summary"),
            "pr-summary must render the target-feature summary section:\n{pr}"
        );
        // Three undocumented arch variants (avx2/sse2/neon) share file, class,
        // coverage state, and normalized shape -> one grouped row, 3 sites.
        assert!(
            pr.contains("| `src/lib.rs` | `contract_missing` | 3 |"),
            "grouped contract_missing row must report 3 sites:\n{pr}"
        );
        for feature in ["avx2", "sse2", "neon"] {
            assert!(
                pr.contains(feature),
                "feature-variant metadata must list `{feature}`:\n{pr}"
            );
        }
        // The documented avx512 site has a different class (unsafe_unreached)
        // and a satisfied obligation; it must never collapse into the
        // contract_missing group.
        assert!(
            pr.contains("| `src/lib.rs` | `unsafe_unreached` | 1 |"),
            "the differently-classed site must render its own singleton row:\n{pr}"
        );
        assert!(
            pr.contains("avx512f"),
            "the singleton row must list its own feature variant:\n{pr}"
        );

        let repo = render_repo_posture(&repo_fixture_output(
            "target_feature_simd_dispatch_repetition",
        )?);
        assert!(
            repo.contains("## Target-feature summary"),
            "repo posture must render the target-feature summary section:\n{repo}"
        );

        let quiet = render_pr_summary(&fixture_output("raw_pointer_alignment")?);
        assert!(
            !quiet.contains("## Target-feature summary"),
            "a fixture with no target_feature cards must not render the section:\n{quiet}"
        );

        // Issue #1894 finding 1: grouping is applied strictly after
        // eligibility, on the eligible members' importance-rank order --
        // exactly one representative (avx2, the only tiebreak-relevant
        // ordering here is line order since priority/confidence/coverage
        // are tied) is selected; the other two equivalent sites are
        // recorded `grouped_repetition`; the differently-classed avx512
        // site is excluded for its own unrelated reason.
        let output = fixture_output("target_feature_simd_dispatch_repetition")?;
        let plan_json = crate::output::comment_plan::render(&output);
        let plan: serde_json::Value = serde_json::from_str(&plan_json)
            .map_err(|err| format!("comment-plan JSON parse failed: {err}"))?;
        let comments = plan["comments"]
            .as_array()
            .ok_or_else(|| "comments should be an array".to_string())?;
        assert_eq!(
            comments.len(),
            1,
            "exactly one representative must be selected: {plan_json}"
        );
        assert!(
            comments[0]["operation"]
                .as_str()
                .unwrap_or("")
                .contains("avx2"),
            "the representative must be the avx2 site: {}",
            comments[0]
        );
        let not_selected = plan["not_selected"]
            .as_array()
            .ok_or_else(|| "not_selected should be an array".to_string())?;
        let grouped: Vec<&serde_json::Value> = not_selected
            .iter()
            .filter(|card| card["reason_code"] == "grouped_repetition")
            .collect();
        assert_eq!(
            grouped.len(),
            2,
            "sse2 and neon must be recorded grouped_repetition, and nothing else: {not_selected:?}"
        );
        for entry in &grouped {
            let operation = entry["operation"].as_str().unwrap_or("");
            assert!(
                operation.contains("sse2") || operation.contains("neon"),
                "unexpected grouped_repetition entry: {entry}"
            );
        }
        let avx512_entry = not_selected
            .iter()
            .find(|card| {
                card["operation"]
                    .as_str()
                    .is_some_and(|op| op.contains("avx512"))
            })
            .ok_or_else(|| "avx512 site must be in not_selected".to_string())?;
        assert_ne!(
            avx512_entry["reason_code"], "grouped_repetition",
            "the differently-classed avx512 site must never be tagged grouped_repetition: {avx512_entry}"
        );

        Ok(())
    }

    /// Phrases that would strengthen the advisory boundary into a safety,
    /// UB-freedom, Miri-cleanliness, or site-execution claim. A renderer may
    /// narrow the boundary; it may never assert any of these.
    ///
    /// Kept lowercase and matched against lowercased render output by
    /// [`assert_no_claim_strengthening`], so a capitalized or title-cased
    /// overclaim cannot slip past the scan. This list covers common
    /// inflections of each prohibited claim class; it is the cheap half of
    /// the check, and [`assert_claim_tokens_stay_negated`] covers rewordings
    /// the list cannot anticipate.
    const CLAIM_STRENGTHENING_PHRASES: [&str; 17] = [
        // Safety claims.
        "proven safe",
        "guaranteed safe",
        "verified safe",
        "this code is safe",
        "proves safety",
        "proves memory safety",
        "proof of memory safety",
        "is memory-safety proof",
        // UB-freedom claims.
        "is ub-free",
        "free of ub",
        "free of undefined behavior",
        "no undefined behavior",
        // Miri-cleanliness claims.
        "is miri-clean",
        "miri verified",
        "miri-verified",
        "verified by miri",
        // Site-execution claims.
        "proves site execution",
    ];

    /// Claim tokens that may appear in a render only inside a negation.
    ///
    /// A denylist of exact phrases cannot anticipate every rewording, and the
    /// most dangerous rewording is to the shared boundary constant itself:
    /// dropping one `not` turns the disclaimer into the claim while every
    /// phrase in [`CLAIM_STRENGTHENING_PHRASES`] still passes. These tokens
    /// are therefore checked positionally instead — each occurrence must sit
    /// inside a negating clause.
    const NEGATION_REQUIRED_CLAIM_TOKENS: [&str; 4] = [
        "memory-safety proof",
        "ub-free",
        "miri-clean",
        "site-execution claim",
    ];

    /// Clause separators. The negation must appear in the claim token's own
    /// clause: the advisory boundary is a comma-separated list of negated
    /// items, so a fixed-width lookback would happily borrow the `not` from
    /// the item before and pass a boundary that had lost its own.
    const CLAUSE_SEPARATORS: [char; 5] = [';', ',', '.', '\n', ':'];

    /// Case-insensitive assertion that `rendered` strengthens no claim.
    fn assert_no_claim_strengthening(label: &str, rendered: &str) {
        let lowered = rendered.to_lowercase();
        for forbidden in CLAIM_STRENGTHENING_PHRASES {
            assert!(
                !lowered.contains(forbidden),
                "{label} must not strengthen the advisory boundary with `{forbidden}` (matched case-insensitively):\n{rendered}"
            );
        }
        assert_claim_tokens_stay_negated(label, rendered);
    }

    /// Assert every occurrence of a prohibited claim token is negated.
    fn assert_claim_tokens_stay_negated(label: &str, rendered: &str) {
        let lowered = rendered.to_lowercase();
        for token in NEGATION_REQUIRED_CLAIM_TOKENS {
            let mut search_from = 0usize;
            while let Some(offset) = lowered[search_from..].find(token) {
                let at = search_from + offset;
                let clause_start = lowered[..at]
                    .rfind(CLAUSE_SEPARATORS)
                    .map_or(0, |sep| sep + 1);
                let clause = &lowered[clause_start..at];
                assert!(
                    clause.contains("not") || clause.contains("never"),
                    "{label} may state `{token}` only inside a negation, and the negation must be in the token's own clause; it is asserted here:\n  ...[{clause}][{token}]...\nfull render:\n{rendered}"
                );
                search_from = at + token.len();
            }
        }
    }

    // ------------------------------------------------------------------
    // issue #2119: direct `--format markdown` ReviewCard field parity.
    //
    // These lock the direct-markdown consumer on its own, separately from
    // the human, PR-summary, and GitHub-summary renderers. They assert the
    // whole emitted row rather than isolated substrings, so a column
    // reorder, a dropped column, or a silently substituted producer fails
    // here instead of drifting. Scope-dependent omissions stay asserted as
    // omissions: proving what diff scope does *not* emit is what keeps the
    // consumer honestly `partial` rather than mistaken for full parity.
    // ------------------------------------------------------------------

    // The expected rows below are an independent oracle: they are built from
    // raw `ReviewCard` fields with test-local formatting, and deliberately do
    // NOT call the renderer's `md_cell`, `one_line`, `card_location`,
    // `missing_summary`, or route-selection helpers. Reusing those would move
    // both sides of the comparison together whenever a helper drifted, so the
    // lock could not see the drift it exists to catch.

    /// Test-local restatement of the table-cell contract: collapse every run
    /// of whitespace to one space, then escape pipes so a card value cannot
    /// forge a column.
    fn oracle_cell(value: &str) -> String {
        value
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace('|', "\\|")
    }

    /// Test-local restatement of the rendered location contract.
    fn oracle_location(card: &ReviewCard) -> String {
        format!(
            "{}:{}",
            path_display(&card.site.location.file),
            card.site.location.line
        )
    }

    /// Test-local restatement of the joined missing-evidence contract.
    fn oracle_missing_summary(card: &ReviewCard) -> String {
        if card.missing.is_empty() {
            return "No missing evidence recorded".to_string();
        }
        card.missing
            .iter()
            .map(|missing| missing.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Test-local restatement of primary-route selection: the first recorded
    /// route, else the default review route.
    fn oracle_primary_route(card: &ReviewCard) -> &str {
        card.routes
            .first()
            .map_or(DEFAULT_REVIEW_ROUTE, |route| route.kind.as_str())
    }

    /// Exact diff-scope card row, rebuilt from raw `ReviewCard` fields.
    fn expected_diff_card_row(card: &ReviewCard) -> String {
        format!(
            "| `{}` | `{}` | `{}` | `{}` | `{}` | `{}` | `{}` | {} |",
            oracle_cell(&card.id.to_string()),
            card.class.as_str(),
            card.proof_path.as_str(),
            oracle_cell(&card.operation.expression),
            card.hazards.first().map_or("unknown", |h| h.as_str()),
            card.missing.first().map_or("", |m| m.kind.as_str()),
            oracle_primary_route(card),
            oracle_cell(&card.next_action.summary)
        )
    }

    /// Exact repo-scope card row, rebuilt from raw `ReviewCard` fields.
    fn expected_repo_card_row(card: &ReviewCard) -> String {
        format!(
            "| `{}` | `{}` | `{}` | {} | `{}` | `{}` | {} | `{}` | {} |",
            oracle_cell(&card.id.to_string()),
            card.class.as_str(),
            card.proof_path.as_str(),
            oracle_cell(&oracle_location(card)),
            card.operation.family.as_str(),
            oracle_cell(&card.operation.expression),
            oracle_cell(&oracle_missing_summary(card)),
            oracle_primary_route(card),
            oracle_cell(&card.next_action.summary)
        )
    }

    #[test]
    fn direct_markdown_diff_scope_projects_every_canonical_card_row() -> Result<(), String> {
        for fixture in [
            "raw_pointer_alignment",
            "attributed_unsafe_fn_no_duplicate",
            "unsafe_declaration_volume_summary",
        ] {
            let output = fixture_output(fixture)?;
            assert!(
                !output.cards.is_empty(),
                "fixture `{fixture}` must emit at least one card to lock parity"
            );
            let rendered = render(&output);
            for card in &output.cards {
                let row = expected_diff_card_row(card);
                assert!(
                    rendered.contains(&row),
                    "diff-scope direct markdown must project card `{}` from `{fixture}` as the canonical row\n  expected: {row}\n  rendered:\n{rendered}",
                    card.id
                );
                // Identity and class/code are the two fields the issue calls
                // out for both scopes; assert them unwrapped as well so a
                // change to row assembly cannot hide their loss.
                assert!(
                    rendered.contains(&card.id.to_string()),
                    "diff-scope direct markdown must carry canonical card identity `{}`",
                    card.id
                );
                assert!(
                    rendered.contains(card.class.as_str()),
                    "diff-scope direct markdown must carry canonical class/code `{}`",
                    card.class.as_str()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn direct_markdown_repo_scope_projects_every_canonical_card_row() -> Result<(), String> {
        for fixture in [
            "raw_pointer_alignment",
            "attributed_unsafe_fn_no_duplicate",
            "unsafe_declaration_volume_summary",
        ] {
            let output = repo_fixture_output(fixture)?;
            assert!(
                !output.cards.is_empty(),
                "repo fixture `{fixture}` must emit at least one card to lock parity"
            );
            assert!(
                matches!(output.scope, Scope::Repo),
                "repo fixture `{fixture}` must analyze in repo scope"
            );
            let rendered = render(&output);
            for card in &output.cards {
                let row = expected_repo_card_row(card);
                assert!(
                    rendered.contains(&row),
                    "repo-scope direct markdown must project card `{}` from `{fixture}` as the canonical row\n  expected: {row}\n  rendered:\n{rendered}",
                    card.id
                );
                assert!(
                    rendered.contains(&card.id.to_string()),
                    "repo-scope direct markdown must carry canonical card identity `{}`",
                    card.id
                );
                assert!(
                    rendered.contains(card.class.as_str()),
                    "repo-scope direct markdown must carry canonical class/code `{}`",
                    card.class.as_str()
                );
                assert!(
                    rendered.contains(card.operation.family.as_str()),
                    "repo-scope direct markdown must carry canonical operation family `{}`",
                    card.operation.family.as_str()
                );
            }
        }
        Ok(())
    }

    /// The two scopes emit different column sets on purpose. This asserts the
    /// omissions directly so they stay a recorded limitation instead of
    /// quietly becoming complete coverage (or quietly getting worse).
    #[test]
    fn direct_markdown_scope_dependent_omissions_stay_explicit() -> Result<(), String> {
        let mut output = fixture_output("raw_pointer_alignment")?;
        let card = output
            .cards
            .first_mut()
            .ok_or_else(|| "fixture should emit one card".to_string())?;
        // Give the card a second missing-evidence entry so the diff-scope
        // "first kind only" narrowing is observable rather than incidental.
        let first_kind = card
            .missing
            .first()
            .map(|missing| missing.kind.clone())
            .ok_or_else(|| "fixture card should record missing evidence".to_string())?;
        card.missing.push(MissingEvidence::new(
            "second_missing_kind",
            "Second missing evidence message for parity coverage",
        ));
        let card_missing_summary = oracle_missing_summary(card);

        let diff_rendered = render(&output);
        let mut repo_output = output.clone();
        repo_output.scope = Scope::Repo;
        let repo_rendered = render(&repo_output);

        // Diff scope has no Location or Operation family column; repo does.
        assert!(
            diff_rendered.contains(
                "| ID | Class | Proof path | Operation | Hazard | Missing | Route | Next action |"
            ),
            "diff-scope header must stay the recorded narrower column set:\n{diff_rendered}"
        );
        assert!(
            !diff_rendered.contains("| Location |"),
            "diff-scope direct markdown must not gain a Location column without re-mapping the consumer:\n{diff_rendered}"
        );
        assert!(
            !diff_rendered.contains("| Operation family |"),
            "diff-scope direct markdown must not gain an Operation family column without re-mapping the consumer:\n{diff_rendered}"
        );
        assert!(
            repo_rendered.contains(
                "| ID | Class | Proof path | Location | Operation family | Operation | Missing evidence | Route | Next action |"
            ),
            "repo-scope header must keep location and operation family:\n{repo_rendered}"
        );

        // Missing evidence: diff scope emits only the first kind, repo scope
        // emits the joined canonical summary.
        assert!(
            diff_rendered.contains(&format!("| `{first_kind}` |")),
            "diff-scope direct markdown must emit the first missing kind `{first_kind}`:\n{diff_rendered}"
        );
        assert!(
            !diff_rendered.contains("second_missing_kind"),
            "diff-scope direct markdown emits only the first missing kind; a second kind means the recorded omission changed:\n{diff_rendered}"
        );
        assert!(
            repo_rendered.contains(&oracle_cell(&card_missing_summary)),
            "repo-scope direct markdown must emit the joined canonical missing-evidence summary:\n{repo_rendered}"
        );
        Ok(())
    }

    /// Repo scope additionally projects the declaration and target-feature
    /// aggregates. Assert they match their canonical producers row for row.
    #[test]
    fn direct_markdown_repo_scope_projects_canonical_group_aggregates() -> Result<(), String> {
        let declaration_output = repo_fixture_output("unsafe_declaration_volume_summary")?;
        let declaration_rendered = render(&declaration_output);
        let declaration_groups = declaration_summary::declaration_groups(&declaration_output);
        assert!(
            !declaration_groups.is_empty(),
            "declaration fixture must produce canonical groups"
        );
        assert!(
            declaration_rendered.contains("## Declaration summary"),
            "repo-scope direct markdown must render the declaration summary section:\n{declaration_rendered}"
        );
        for group in &declaration_groups {
            let row = format!(
                "| `{}` | {} | {} | {} | {} | {} | {} |",
                oracle_cell(&group.module_or_file),
                group.total,
                group.new_or_worsened,
                group.inherited,
                group.contract_missing,
                group.contract_present,
                render_declaration_representatives(group),
            );
            assert!(
                declaration_rendered.contains(&row),
                "repo-scope direct markdown must project the canonical declaration group row\n  expected: {row}\n  rendered:\n{declaration_rendered}"
            );
        }

        let feature_output = repo_fixture_output("target_feature_simd_dispatch_repetition")?;
        let feature_rendered = render(&feature_output);
        let feature_groups = target_feature_summary::target_feature_groups(&feature_output);
        assert!(
            !feature_groups.is_empty(),
            "target-feature fixture must produce canonical groups"
        );
        assert!(
            feature_rendered.contains("## Target-feature summary"),
            "repo-scope direct markdown must render the target-feature summary section:\n{feature_rendered}"
        );
        for group in &feature_groups {
            let row = format!(
                "| `{}` | `{}` | {} | {} | {} |",
                oracle_cell(&group.module_or_file),
                group.class,
                group.total,
                render_backtick_string_list(&group.features, 4),
                render_target_feature_representatives(group),
            );
            assert!(
                feature_rendered.contains(&row),
                "repo-scope direct markdown must project the canonical target-feature group row\n  expected: {row}\n  rendered:\n{feature_rendered}"
            );
        }

        // Quiet inputs must not gain either aggregate section.
        let quiet = render(&repo_fixture_output("raw_pointer_alignment")?);
        assert!(
            !quiet.contains("## Declaration summary"),
            "a repo scan with no declaration cards must not render the declaration section:\n{quiet}"
        );
        assert!(
            !quiet.contains("## Target-feature summary"),
            "a repo scan with no target-feature cards must not render the target-feature section:\n{quiet}"
        );
        Ok(())
    }

    /// The direct-markdown consumer is locked on its own. It must not become
    /// an alias of the human, PR-summary, or GitHub-summary renderer, and it
    /// must not silently absorb their consumer-specific sections.
    #[test]
    fn direct_markdown_is_locked_separately_from_the_other_consumers() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let direct = render(&output);
        let pr_summary = render_pr_summary(&output);
        let github_summary = render_github_summary(&output);
        let human = crate::output::human::render(&output);

        assert_ne!(
            direct, pr_summary,
            "direct markdown must stay a distinct consumer from the PR summary"
        );
        assert_ne!(
            direct, github_summary,
            "direct markdown must stay a distinct consumer from the GitHub summary"
        );
        assert_ne!(
            direct, human,
            "direct markdown must stay a distinct consumer from the human renderer"
        );

        assert!(
            direct.starts_with("# unsafe-review\n"),
            "direct markdown keeps its own document header:\n{direct}"
        );
        for foreign_section in [
            "# unsafe-review PR summary",
            "## Reviewer cockpit",
            "## Card table",
            "BUILD THIS FIRST",
        ] {
            assert!(
                !direct.contains(foreign_section),
                "direct markdown must not absorb the PR-summary section `{foreign_section}`:\n{direct}"
            );
        }

        // Repo scope is the same consumer, not a fourth one.
        let repo = render(&repo_fixture_output("raw_pointer_alignment")?);
        assert!(
            repo.starts_with("# unsafe-review repo posture\n"),
            "repo-scope direct markdown keeps its own document header:\n{repo}"
        );
        assert!(
            !repo.contains("## Reviewer cockpit"),
            "repo-scope direct markdown must not absorb PR-summary sections:\n{repo}"
        );
        Ok(())
    }

    #[test]
    fn direct_markdown_carries_the_advisory_trust_boundary_in_both_scopes() -> Result<(), String> {
        let diff = render(&fixture_output("raw_pointer_alignment")?);
        let repo = render(&repo_fixture_output("raw_pointer_alignment")?);

        for (label, rendered) in [("diff", &diff), ("repo", &repo)] {
            assert!(
                rendered.contains("## Trust boundary"),
                "{label}-scope direct markdown must render the trust boundary section:\n{rendered}"
            );
            assert!(
                rendered.contains(REVIEWCARD_TRUST_BOUNDARY),
                "{label}-scope direct markdown must carry the canonical advisory boundary verbatim:\n{rendered}"
            );
            // The renderer may narrow the boundary; it must never strengthen
            // it into a safety, UB-free, Miri, or execution claim.
            assert_no_claim_strengthening(&format!("{label}-scope direct markdown"), rendered);
        }
        Ok(())
    }

    /// The parity rows above are assembled with the same `md_cell`/`one_line`
    /// helpers the renderer uses, so helper drift would move both sides
    /// together. These two tests pin the helpers' contract independently, with
    /// hardcoded expectations, so that drift fails here instead of silently
    /// passing everywhere.
    #[test]
    fn md_cell_and_one_line_normalize_table_hostile_text() {
        // `one_line` collapses every run of whitespace, including newlines
        // and tabs, into single spaces and trims the ends.
        assert_eq!(one_line("  alpha \n\t beta   gamma  "), "alpha beta gamma");
        assert_eq!(one_line(""), "");
        assert_eq!(one_line("   "), "");
        assert_eq!(one_line("single"), "single");

        // `md_cell` collapses the same way and additionally escapes the pipe
        // so a card value can never forge a table column.
        assert_eq!(md_cell("alpha | beta"), "alpha \\| beta");
        assert_eq!(md_cell("a|b|c"), "a\\|b\\|c");
        assert_eq!(md_cell("alpha\n| beta"), "alpha \\| beta");
        assert_eq!(md_cell("no pipes here"), "no pipes here");
    }

    /// End-to-end version of the same contract, asserted against the rendered
    /// table with literal expectations rather than through the helpers: a card
    /// value carrying a pipe and a newline must not break the row's shape.
    #[test]
    fn direct_markdown_row_shape_survives_table_hostile_card_text() -> Result<(), String> {
        let mut output = fixture_output("raw_pointer_alignment")?;
        let card = output
            .cards
            .first_mut()
            .ok_or_else(|| "fixture should emit one card".to_string())?;
        card.next_action.summary = "alpha | beta\n  gamma".to_string();

        let rendered = render(&output);
        // Only the table row is escaped; the prose "Recommended next action"
        // section legitimately emits the summary verbatim.
        let row = rendered
            .lines()
            .find(|line| line.starts_with("| `") && line.contains("gamma"))
            .ok_or_else(|| format!("rendered output should contain the card row:\n{rendered}"))?;
        assert!(
            row.contains("alpha \\| beta gamma"),
            "the pipe must be escaped and the newline collapsed in the rendered row:\n{row}"
        );
        assert!(
            !row.contains("alpha | beta"),
            "an unescaped pipe would forge a table column:\n{row}"
        );

        let mut unescaped_pipes = 0usize;
        let mut previous = ' ';
        for current in row.chars() {
            if current == '|' && previous != '\\' {
                unescaped_pipes += 1;
            }
            previous = current;
        }
        assert_eq!(
            unescaped_pipes, 9,
            "the diff-scope card row must keep exactly eight columns; row was:\n{row}"
        );
        Ok(())
    }

    // ------------------------------------------------------------------
    // issue #2120: `explain --format markdown` ReviewCard parity.
    //
    // `render_card_detail` is a distinct, richer single-card projection. It
    // stays its own consumer: these lock the canonical fields it shares with
    // the map, plus the obligation/evidence/route material it emits straight
    // from the selected card. Fields with no canonical row here remain
    // parked under the shared owner rather than being invented as new rows.
    // ------------------------------------------------------------------

    #[test]
    fn cockpit_and_explain_show_related_test_exemplars() -> Result<(), String> {
        let output = fixture_output("copy_nonoverlapping")?;
        let card = output
            .cards
            .iter()
            .find(|card| !card.related_tests.is_empty())
            .ok_or_else(|| {
                "copy_nonoverlapping should emit a card with related tests".to_string()
            })?;
        let exemplar = &card.related_tests[0];
        let cockpit = render_pr_summary(&output);
        assert!(
            cockpit.contains("- Reach examples:"),
            "cockpit must name related tests behind the reach count:\n{cockpit}"
        );
        assert!(
            cockpit.contains(&format!(
                "{}:{} ({})",
                exemplar.file, exemplar.line, exemplar.name
            )),
            "cockpit exemplar must identify the test file, line, and name:\n{cockpit}"
        );
        let detail = render_card_detail(card);
        assert!(
            detail.contains("- Reach examples:"),
            "explain must name related tests behind the reach count:\n{detail}"
        );
        Ok(())
    }

    #[test]
    fn reach_examples_absent_when_no_related_tests() -> Result<(), String> {
        for fixture in ["alignment_other_pointer_not_guard", "raw_pointer_alignment"] {
            let output = fixture_output(fixture)?;
            for card in &output.cards {
                if !card.related_tests.is_empty() {
                    continue;
                }
                let detail = render_card_detail(card);
                assert!(
                    !detail.contains("- Reach examples:"),
                    "explain must not invent exemplars for `{}`:\n{detail}",
                    card.id
                );
            }
            // The cockpit renders one of the output cards: with no related
            // tests anywhere it cannot name exemplars either.
            if output
                .cards
                .iter()
                .all(|card| card.related_tests.is_empty())
            {
                let cockpit = render_pr_summary(&output);
                assert!(
                    !cockpit.contains("- Reach examples:"),
                    "cockpit must not invent exemplars in {fixture}:\n{cockpit}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn explain_markdown_projects_canonical_card_fields() -> Result<(), String> {
        for fixture in ["raw_pointer_alignment", "attributed_unsafe_fn_no_duplicate"] {
            let output = fixture_output(fixture)?;
            for card in &output.cards {
                let rendered = render_card_detail(card);

                assert!(
                    rendered.starts_with(&format!("# unsafe-review card `{}`\n", card.id)),
                    "explain markdown must lead with the canonical card identity `{}`:\n{rendered}",
                    card.id
                );
                assert!(
                    rendered.contains(&format!("**Class:** `{}`", card.class.as_str())),
                    "explain markdown must project the canonical class/code `{}`:\n{rendered}",
                    card.class.as_str()
                );
                assert!(
                    rendered.contains(&format!(
                        "**Location:** {}:{}",
                        path_display(&card.site.location.file),
                        card.site.location.line
                    )),
                    "explain markdown must project the canonical site location:\n{rendered}"
                );
                assert!(
                    rendered.contains(&format!("**Operation:** `{}`", card.operation.expression)),
                    "explain markdown must project the operation text from the selected card:\n{rendered}"
                );
                assert!(
                    rendered.contains(&format!(
                        "**Operation family:** `{}`",
                        card.operation.family.as_str()
                    )),
                    "explain markdown must project the canonical operation family:\n{rendered}"
                );
                assert!(
                    rendered.contains(&format!("**Proof path:** `{}`", card.proof_path.as_str())),
                    "explain markdown must project the proof path from the selected card:\n{rendered}"
                );
                assert!(
                    rendered.contains(&format!("- {}\n", card.next_action.summary)),
                    "explain markdown must project the canonical next action:\n{rendered}"
                );
                for hazard in &card.hazards {
                    assert!(
                        rendered.contains(&format!("- `{}`\n", hazard.as_str())),
                        "explain markdown must project hazard `{}` from the selected card:\n{rendered}",
                        hazard.as_str()
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn explain_markdown_projects_obligations_and_evidence_without_reclassification()
    -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let card = output
            .cards
            .first()
            .ok_or_else(|| "fixture should emit one card".to_string())?;
        let rendered = render_card_detail(card);

        assert!(
            !card.obligations.is_empty(),
            "fixture card must carry obligations for this lock to mean anything"
        );
        for obligation in &card.obligations {
            assert!(
                rendered.contains(&format!("- {}\n", obligation.description)),
                "explain markdown must project obligation description verbatim:\n{rendered}"
            );
        }

        // Evidence summaries come straight from the card's evidence blocks.
        for (label, summary) in [
            ("Contract", card.contract.summary.as_str()),
            ("Guard/discharge", card.discharge.summary.as_str()),
            ("Reach", card.reach.summary.as_str()),
            ("Witness", card.witness.summary.as_str()),
        ] {
            assert!(
                rendered.contains(&format!("- {label}: {summary}\n")),
                "explain markdown must project the `{label}` evidence summary from the card:\n{rendered}"
            );
        }
        assert!(
            rendered.contains(
                "- Reach note: static reach evidence only; it does not prove site execution."
            ),
            "explain markdown must keep reach evidence short of an execution claim:\n{rendered}"
        );

        assert!(
            !card.obligation_evidence.is_empty(),
            "fixture card must carry an obligation-evidence matrix for this lock"
        );
        assert!(
            rendered.contains("Obligation evidence matrix:"),
            "explain markdown must render the obligation-evidence matrix:\n{rendered}"
        );
        for evidence in &card.obligation_evidence {
            let row = format!(
                "- `{}`: contract `{}`, guard `{}`, reach `{}`, witness `{}`\n",
                evidence.obligation.key,
                evidence.contract.state,
                evidence.discharge.state,
                evidence.reach.state,
                evidence.witness.state
            );
            assert!(
                rendered.contains(&row),
                "explain markdown must project obligation-evidence states unchanged\n  expected: {row}  rendered:\n{rendered}"
            );
        }
        Ok(())
    }

    #[test]
    fn explain_markdown_projects_next_action_commands_and_witness_routes() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let card = output
            .cards
            .first()
            .ok_or_else(|| "fixture should emit one card".to_string())?;
        let rendered = render_card_detail(card);

        assert!(
            !card.next_action.verify_commands.is_empty(),
            "fixture card must carry verify commands for this lock"
        );
        assert!(
            rendered.contains(
                "- Then attach a matching witness receipt only after running a focused command such as:"
            ),
            "explain markdown must keep verify commands behind the receipt precondition:\n{rendered}"
        );
        for command in &card.next_action.verify_commands {
            assert!(
                rendered.contains(&format!("```bash\n{command}\n```")),
                "explain markdown must project verify command `{command}` from the card:\n{rendered}"
            );
        }

        assert!(
            !card.routes.is_empty(),
            "fixture card must carry witness routes for this lock"
        );
        for route in &card.routes {
            assert!(
                rendered.contains(&format!("- `{}`: {}\n", route.kind.as_str(), route.reason)),
                "explain markdown must project witness route `{}` from the card:\n{rendered}",
                route.kind.as_str()
            );
            if let Some(command) = &route.command {
                assert!(
                    rendered.contains(&format!("```bash\n{command}\n```")),
                    "explain markdown must project the route command `{command}`:\n{rendered}"
                );
            }
        }

        // Route-less and command-less cards fall back to explicit statements
        // rather than emitting an empty section or inventing a route.
        let mut bare = card.clone();
        bare.routes.clear();
        bare.next_action.verify_commands.clear();
        let bare_rendered = render_card_detail(&bare);
        assert!(
            bare_rendered
                .contains("- No focused witness route was selected; route this to human review.\n"),
            "a route-less card must state the absence explicitly:\n{bare_rendered}"
        );
        assert!(
            bare_rendered.contains(
                "- Keep the static limitation explicit if no focused witness route is available.\n"
            ),
            "a command-less card must keep the static limitation explicit:\n{bare_rendered}"
        );
        Ok(())
    }

    #[test]
    fn explain_markdown_missing_evidence_paths_are_explicit() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let card = output
            .cards
            .first()
            .ok_or_else(|| "fixture should emit one card".to_string())?;
        let rendered = render_card_detail(card);

        assert!(
            !card.missing.is_empty(),
            "fixture card must record missing evidence for this lock"
        );
        // Unlike diff-scope direct markdown, explain emits every missing
        // message, not just the first kind.
        for missing in &card.missing {
            assert!(
                rendered.contains(&format!("- {}\n", missing.message)),
                "explain markdown must project missing-evidence message `{}`:\n{rendered}",
                missing.message
            );
        }

        let mut cleared = card.clone();
        cleared.missing.clear();
        let cleared_rendered = render_card_detail(&cleared);
        assert!(
            cleared_rendered.contains("- No missing evidence recorded for this card.\n"),
            "a card with no missing evidence must say so rather than rendering an empty section:\n{cleared_rendered}"
        );
        Ok(())
    }

    #[test]
    fn explain_markdown_stays_distinct_from_every_other_consumer() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let card = output
            .cards
            .first()
            .ok_or_else(|| "fixture should emit one card".to_string())?;
        let detail = render_card_detail(card);
        let direct = render(&output);

        for (label, other) in [
            ("direct markdown", &direct),
            ("the PR summary", &render_pr_summary(&output)),
            ("the GitHub summary", &render_github_summary(&output)),
            ("the human renderer", &crate::output::human::render(&output)),
        ] {
            assert_ne!(
                &detail, other,
                "explain markdown must stay a distinct consumer from {label}"
            );
        }
        // Detail-only sections that direct markdown deliberately does not emit.
        for detail_section in [
            "## Why this card exists",
            "## Required safety conditions",
            "## Evidence found",
            "## Evidence missing",
            "## What would resolve this",
            "## What would not resolve this",
            "## Witness route",
        ] {
            assert!(
                detail.contains(detail_section),
                "explain markdown must render `{detail_section}`:\n{detail}"
            );
            assert!(
                !direct.contains(detail_section),
                "direct markdown must not absorb the explain-only section `{detail_section}`:\n{direct}"
            );
        }
        // Direct markdown's card table has no place in a single-card detail.
        assert!(
            !detail.contains("| ID | Class | Proof path |"),
            "explain markdown must not render the direct-markdown card table:\n{detail}"
        );
        Ok(())
    }

    #[test]
    fn explain_markdown_keeps_the_advisory_boundary_and_non_resolution_guidance()
    -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let card = output
            .cards
            .first()
            .ok_or_else(|| "fixture should emit one card".to_string())?;
        let rendered = render_card_detail(card);

        assert!(
            rendered.contains("## Trust boundary"),
            "explain markdown must render the trust boundary section:\n{rendered}"
        );
        assert!(
            rendered.contains(REVIEWCARD_TRUST_BOUNDARY),
            "explain markdown must carry the canonical advisory boundary verbatim:\n{rendered}"
        );
        for guidance in [
            "- A `SAFETY:` comment alone does not discharge missing guard evidence.\n",
            "- A related test mention is not proof that this unsafe site executed.\n",
            "- Do not claim witness proof unless a matching receipt exists.\n",
        ] {
            assert!(
                rendered.contains(guidance),
                "explain markdown must keep the obligation-level non-resolution guidance:\n{rendered}"
            );
        }
        assert_no_claim_strengthening("explain markdown", &rendered);
        Ok(())
    }

    #[test]
    fn pr_summary_shows_specific_asm_contradiction_in_missing_column() -> Result<(), String> {
        let output = fixture_output("asm_options_contradiction")?;
        let rendered = render_pr_summary(&output);
        assert!(
            rendered.contains("asm template addresses memory while options declare nomem"),
            "Markdown PR summary must show asm_nomem contradiction:\n{rendered}"
        );
        assert!(
            rendered.contains("asm template writes memory through its destination operand while options declare readonly"),
            "Markdown PR summary must show asm_readonly contradiction:\n{rendered}"
        );
        Ok(())
    }

    #[test]
    fn pr_summary_generic_guard_missing_stays_byte_identical() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let card = output
            .cards
            .first()
            .ok_or_else(|| "fixture should produce a card".to_string())?;
        let guard = card
            .missing
            .iter()
            .find(|missing| missing.kind == "guard")
            .ok_or_else(|| "card should have guard missing evidence".to_string())?;
        assert_eq!(
            guard.message,
            "Missing visible local guard for inferred safety obligations"
        );
        let rendered = render_pr_summary(&output);
        assert!(rendered.contains("Missing visible local guard for inferred safety obligations"));
        assert!(!rendered.contains("asm template addresses memory"));
        Ok(())
    }

    fn fixture_output(name: &str) -> Result<AnalyzeOutput, String> {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name);
        analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Diff,
            diff: DiffSource::File(root.join("change.diff")),
            mode: AnalysisMode::Draft,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })
    }

    fn repo_fixture_output(name: &str) -> Result<AnalyzeOutput, String> {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name);
        analyze(AnalyzeInput {
            root,
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })
    }
}

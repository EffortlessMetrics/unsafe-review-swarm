use ra_ap_syntax::{AstNode, Edition, SourceFile, SyntaxKind, SyntaxNode};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedSource<'src> {
    pub(crate) text: &'src str,
    pub(crate) parse_errors: Vec<String>,
    pub(crate) nodes: Vec<SyntaxNodeFact<'src>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SyntaxNodeFact<'src> {
    pub(crate) kind: SyntaxKind,
    pub(crate) scope: UnsafeScope,
    pub(crate) leading_line_comment: bool,
    /// Exact parsed name of the innermost function, if present.
    pub(crate) function: Option<&'src str>,
    /// Byte length before an unsafe function body, otherwise the full node.
    pub(crate) header_len: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) line: usize,
    pub(crate) column: usize,
    pub(crate) snippet: &'src str,
}

/// The nearest enclosing unsafe context, including the current node.
/// A block is identified by its byte offset regardless of whitespace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnsafeScope {
    Outside,
    Function,
    Block(usize),
}

#[derive(Default)]
struct Scopes<'src> {
    active: Vec<(usize, UnsafeScope, Option<&'src str>)>,
}

impl<'src> Scopes<'src> {
    // The syntax tree yields parents before children in source order. Expire
    // scopes at their exclusive end. A nested function always starts over.
    fn for_node(
        &mut self,
        node: &SyntaxNode,
        text: &'src str,
        start: usize,
        end: usize,
    ) -> (UnsafeScope, Option<&'src str>, usize) {
        while self
            .active
            .last()
            .is_some_and(|(until, ..)| start >= *until)
        {
            self.active.pop();
        }
        let has_unsafe = || {
            node.children_with_tokens()
                .any(|child| child.kind() == SyntaxKind::UNSAFE_KW)
        };
        let (parent, mut function) = self
            .active
            .last()
            .map_or((UnsafeScope::Outside, None), |&(_, scope, owner)| {
                (scope, owner)
            });
        let mut header_len = end - start;
        let scope = match node.kind() {
            SyntaxKind::FN => {
                function = None;
                let is_unsafe = has_unsafe();
                for child in node.children() {
                    let range = child.text_range();
                    match child.kind() {
                        SyntaxKind::NAME => {
                            function = text.get(
                                text_size_to_usize(range.start())..text_size_to_usize(range.end()),
                            );
                            if !is_unsafe {
                                break;
                            }
                        }
                        SyntaxKind::BLOCK_EXPR => {
                            header_len = text_size_to_usize(range.start()).saturating_sub(start);
                            break;
                        }
                        _ => {}
                    }
                }
                if is_unsafe {
                    UnsafeScope::Function
                } else {
                    UnsafeScope::Outside
                }
            }
            SyntaxKind::BLOCK_EXPR if has_unsafe() => UnsafeScope::Block(start),
            _ => return (parent, function, header_len),
        };
        self.active.push((end, scope, function));
        (scope, function, header_len)
    }
}

// Only these kinds participate in site detection, syntax-error disposition,
// or source span checks. Keep spans into the file instead of cloning the
// full subtree text for every nested syntax node.
fn needs_fact(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::SOURCE_FILE
            | SyntaxKind::ERROR
            | SyntaxKind::FN
            | SyntaxKind::TRAIT
            | SyntaxKind::IMPL
            | SyntaxKind::EXTERN_BLOCK
            | SyntaxKind::STATIC
            | SyntaxKind::BLOCK_EXPR
            | SyntaxKind::PREFIX_EXPR
            | SyntaxKind::CALL_EXPR
            | SyntaxKind::METHOD_CALL_EXPR
            | SyntaxKind::MACRO_EXPR
    )
}

pub(crate) fn parse_source(text: &str) -> ParsedSource<'_> {
    let line_starts = line_starts(text);
    let parse = SourceFile::parse(text, Edition::CURRENT);
    let parse_errors = parse
        .errors()
        .iter()
        .map(std::string::ToString::to_string)
        .collect::<Vec<_>>();
    let tree = parse.tree();
    let mut scopes = Scopes::default();
    let nodes = tree
        .syntax()
        .descendants()
        .filter(|node| needs_fact(node.kind()))
        .map(|node| {
            let range = node.text_range();
            // Leading comments are attached to a function by the parser.
            // They are evidence for its header, never the declaration site.
            let leading_line_comment = text[text_size_to_usize(range.start())..].starts_with("//");
            let first = if node.kind() == SyntaxKind::FN && leading_line_comment {
                node.children_with_tokens()
                    .find(|child| !child.kind().is_trivia())
                    .map_or(range.start(), |child| child.text_range().start())
            } else {
                range.start()
            };
            let start = text_size_to_usize(first);
            let end = text_size_to_usize(range.end());
            let position = line_column(text, start, &line_starts);
            let (scope, function, header_len) = scopes.for_node(&node, text, start, end);
            SyntaxNodeFact {
                kind: node.kind(),
                scope,
                function,
                header_len,
                leading_line_comment,
                start,
                end,
                line: position.line,
                column: position.column,
                snippet: text.get(start..end).unwrap_or_default(),
            }
        })
        .collect();

    ParsedSource {
        text,
        parse_errors,
        nodes,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LineColumn {
    line: usize,
    column: usize,
}

fn line_column(text: &str, offset: usize, line_starts: &[usize]) -> LineColumn {
    let offset = clamp_to_char_boundary(text, offset.min(text.len()));
    let line_idx = line_starts
        .partition_point(|line_start| *line_start <= offset)
        .saturating_sub(1);
    let line_start = line_starts.get(line_idx).copied().unwrap_or(0);
    let line = line_idx + 1;

    let column = text
        .get(line_start..offset)
        .unwrap_or_default()
        .chars()
        .count()
        + 1;

    LineColumn { line, column }
}

fn clamp_to_char_boundary(text: &str, offset: usize) -> usize {
    if text.is_char_boundary(offset) {
        return offset;
    }

    let mut candidate = offset;
    while candidate > 0 && !text.is_char_boundary(candidate) {
        candidate -= 1;
    }
    candidate
}

fn text_size_to_usize(size: ra_ap_syntax::TextSize) -> usize {
    u32::from(size) as usize
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    starts.extend(
        text.char_indices()
            .filter_map(|(idx, ch)| (ch == '\n').then_some(idx + ch.len_utf8())),
    );
    starts
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn parses_complete_rust_source_without_errors() {
        let parsed = parse_source("pub fn answer() -> usize {\n    42\n}\n");

        assert!(parsed.parse_errors.is_empty());
        assert!(
            parsed
                .nodes
                .iter()
                .any(|node| node.kind == SyntaxKind::FN && node.snippet.contains("answer"))
        );
    }

    #[test]
    fn facts_borrow_only_scanner_relevant_source_ranges() {
        let source = String::from("fn sample(x: usize) { let y = (x + 1, 2); consume(y); }");
        let parsed = parse_source(&source);
        let kinds = parsed
            .nodes
            .iter()
            .map(|node| node.kind)
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                SyntaxKind::SOURCE_FILE,
                SyntaxKind::FN,
                SyntaxKind::BLOCK_EXPR,
                SyntaxKind::CALL_EXPR
            ]
        );
        for fact in parsed.nodes {
            assert!(std::ptr::eq(fact.snippet, &source[fact.start..fact.end]));
        }
    }

    #[test]
    fn records_line_column_and_snippet_for_nested_nodes() -> Result<(), String> {
        let parsed =
            parse_source("fn outer() {\n    unsafe { core::ptr::read(0 as *const u8); }\n}\n");

        let Some(call) = parsed.nodes.iter().find(|node| {
            node.kind == SyntaxKind::CALL_EXPR && node.snippet.contains("core::ptr::read")
        }) else {
            return Err("expected a nested call expression node".to_string());
        };

        assert_eq!(call.line, 2);
        assert_eq!(call.column, 14);
        assert_eq!(call.snippet, "core::ptr::read(0 as *const u8)");
        Ok(())
    }

    #[test]
    fn line_column_clamps_non_boundary_offsets() {
        let text = "a\u{e9}z";
        let line_starts = line_starts(text);

        let position = line_column(text, 2, &line_starts);

        assert_eq!(position.line, 1);
        assert_eq!(position.column, 2);
    }

    #[test]
    fn reports_parse_errors_without_discarding_tree() {
        let parsed = parse_source("pub fn broken( {\n");

        assert!(!parsed.parse_errors.is_empty());
        assert!(
            parsed
                .nodes
                .iter()
                .any(|node| node.kind == SyntaxKind::SOURCE_FILE)
        );
    }

    fn unicode_line() -> impl Strategy<Value = String> {
        proptest::collection::vec(
            any::<char>().prop_filter("generated lines must not include newlines", |ch| {
                *ch != '\n'
            }),
            0..24,
        )
        .prop_map(|chars| chars.into_iter().collect())
    }

    proptest! {
        #[test]
        fn line_column_tracks_ascii_newlines(lines in proptest::collection::vec("[ -~]{0,24}", 1..30)) {
            let text = lines.join("\n");
            let line_starts = line_starts(&text);
            let mut line_start = 0usize;

            for (line_index, line) in lines.iter().enumerate() {
                for column_offset in 0..=line.len() {
                    let position = line_column(&text, line_start + column_offset, &line_starts);
                    prop_assert_eq!(position.line, line_index + 1);
                    prop_assert_eq!(position.column, column_offset + 1);
                }
                line_start = line_start.saturating_add(line.len()).saturating_add(1);
            }
        }

        #[test]
        fn line_column_tracks_unicode_columns_and_clamps_inside_scalars(
            lines in proptest::collection::vec(unicode_line(), 1..30),
        ) {
            let text = lines.join("\n");
            let line_starts = line_starts(&text);
            let mut line_start = 0usize;

            for (line_index, line) in lines.iter().enumerate() {
                for (char_index, (byte_offset, ch)) in line.char_indices().enumerate() {
                    let absolute_offset = line_start + byte_offset;
                    let position = line_column(&text, absolute_offset, &line_starts);
                    prop_assert_eq!(position.line, line_index + 1);
                    prop_assert_eq!(position.column, char_index + 1);

                    for interior_byte in 1..ch.len_utf8() {
                        let clamped = line_column(&text, absolute_offset + interior_byte, &line_starts);
                        prop_assert_eq!(clamped.line, line_index + 1);
                        prop_assert_eq!(clamped.column, char_index + 1);
                    }
                }

                let line_end = line_start + line.len();
                let end_position = line_column(&text, line_end, &line_starts);
                prop_assert_eq!(end_position.line, line_index + 1);
                prop_assert_eq!(end_position.column, line.chars().count() + 1);

                line_start = line_start.saturating_add(line.len()).saturating_add(1);
            }
        }

        #[test]
        fn parsed_node_spans_are_valid_text_slices(chars in proptest::collection::vec(any::<char>(), 0..512)) {
            let text = chars.into_iter().collect::<String>();
            let parsed = parse_source(&text);

            prop_assert_eq!(parsed.text, text.as_str());
            prop_assert!(!parsed.nodes.is_empty());

            for node in &parsed.nodes {
                prop_assert!(node.start <= node.end);
                prop_assert!(node.snippet.is_char_boundary(node.header_len));
                prop_assert!(node.end <= parsed.text.len());
                prop_assert!(parsed.text.is_char_boundary(node.start));
                prop_assert!(parsed.text.is_char_boundary(node.end));
                prop_assert_eq!(
                    parsed.text.get(node.start..node.end),
                    Some(node.snippet)
                );
                prop_assert!(node.line >= 1);
                prop_assert!(node.column >= 1);
            }
        }
    }
}

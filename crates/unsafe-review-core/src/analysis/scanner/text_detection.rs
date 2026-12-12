#[derive(Clone, Debug)]
pub(super) struct StringDetectionState {
    raw_hashes: Option<usize>,
    escaped: bool,
}

#[derive(Default, Clone)]
pub(crate) struct LineCommentState {
    pub(super) block_depth: usize,
    string: Option<StringDetectionState>,
}

/// Mask once per file in source order so the fallback and JS detectors
/// observe identical multiline string and comment boundaries.
pub(super) fn masked_lines(lines: &[&str]) -> Vec<String> {
    let mut state = LineCommentState::default();
    lines
        .iter()
        .map(|line| line_for_text_detection(line, &mut state))
        .collect()
}

/// Return the code portion of `line` with string/char-literal contents and any
/// line comment removed (see [`split_code_and_comment`]).
pub(crate) fn line_for_text_detection(line: &str, state: &mut LineCommentState) -> String {
    split_code_and_comment(line, state).0
}

/// Split `line` into `(code, line_comment)`.
///
/// `code` is the line with string and char-literal *contents* elided (their
/// delimiters are kept as bare `"` / `'`) and any `//` line comment removed, so
/// text inside a string literal is never mistaken for real code — e.g.
/// `let s = "unsafe { x }";` yields code `let s = "";`. `line_comment` is the
/// `//`-comment tail when the line has a real comment outside any string/char/
/// block context, else `None` — so `let r = "// SAFETY: x";` yields no comment.
/// `state` threads multi-line string/block-comment context across calls.
pub(crate) fn split_code_and_comment(
    line: &str,
    state: &mut LineCommentState,
) -> (String, Option<String>) {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();

    while let Some(ch) = chars.next() {
        if state.block_depth > 0 {
            if ch == '/' && chars.peek() == Some(&'*') {
                state.block_depth += 1;
                let _ = chars.next();
            } else if ch == '*' && chars.peek() == Some(&'/') {
                state.block_depth = state.block_depth.saturating_sub(1);
                let _ = chars.next();
            }
            continue;
        }

        if let Some(string) = &mut state.string {
            let mut closed = false;
            if let Some(raw_hashes) = string.raw_hashes {
                if ch == '"' && raw_string_hashes_at_end(&mut chars, raw_hashes) {
                    closed = true;
                }
            } else if string.escaped {
                string.escaped = false;
            } else if ch == '\\' {
                string.escaped = true;
            } else if ch == '"' {
                closed = true;
            }

            if closed {
                state.string = None;
                out.push('"');
            }
            continue;
        }

        if ch == '/' && chars.peek() == Some(&'/') {
            let mut comment = String::from("//");
            let _ = chars.next();
            comment.extend(chars);
            return (out, Some(comment));
        }
        if ch == '/' && chars.peek() == Some(&'*') {
            state.block_depth += 1;
            let _ = chars.next();
            continue;
        }
        if ch == '\'' && consume_char_literal(&mut chars) {
            out.push('\'');
            continue;
        }
        if ch == 'r'
            && let Some(hashes) = raw_string_hashes_at_start(&mut chars)
        {
            for _ in 0..hashes {
                let _ = chars.next();
            }
            let _ = chars.next();
            state.string = Some(StringDetectionState {
                raw_hashes: Some(hashes),
                escaped: false,
            });
            out.push('"');
            continue;
        }
        if ch == '"' {
            state.string = Some(StringDetectionState {
                raw_hashes: None,
                escaped: false,
            });
            out.push('"');
            continue;
        }
        out.push(ch);
    }

    (out, None)
}

fn consume_char_literal<I>(chars: &mut std::iter::Peekable<I>) -> bool
where
    I: Iterator<Item = char> + Clone,
{
    let mut clone = chars.clone();
    let Some(first) = clone.next() else {
        return false;
    };
    if first == '\n' || first == '\r' {
        return false;
    }
    if first == '\\' {
        let Some(escaped) = clone.next() else {
            return false;
        };
        if escaped == '\n' || escaped == '\r' {
            return false;
        }
    }
    if clone.next() != Some('\'') {
        return false;
    }

    while chars.next() != Some('\'') {}
    true
}

fn raw_string_hashes_at_start<I>(chars: &mut std::iter::Peekable<I>) -> Option<usize>
where
    I: Iterator<Item = char> + Clone,
{
    let mut clone = chars.clone();
    let mut hashes = 0usize;
    while clone.peek() == Some(&'#') {
        hashes += 1;
        let _ = clone.next();
    }
    (clone.peek() == Some(&'"')).then_some(hashes)
}

fn raw_string_hashes_at_end<I>(chars: &mut std::iter::Peekable<I>, hashes: usize) -> bool
where
    I: Iterator<Item = char> + Clone,
{
    let mut clone = chars.clone();
    for _ in 0..hashes {
        if clone.next() != Some('#') {
            return false;
        }
    }
    for _ in 0..hashes {
        let _ = chars.next();
    }
    true
}

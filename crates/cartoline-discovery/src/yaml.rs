//! A check on committed YAML before serde_norway parses it (HD-07).
//!
//! unsafe-libyaml-norway's scanner keeps one simple-key slot per open flow collection (`[` or
//! `{`) and walks all of them for every token it reads, so the time to parse grows with the
//! number of tokens times the flow depth. 22 KB of nested `{` took over a second; the 1 MB a
//! manifest may be would take hours. serde_norway refuses more than 128 levels of nesting once
//! the scanner is done, so refusing deeper flow nesting first loses nothing it would accept
//! (short of 129 unclosed brackets inside unquoted scalars, which count here).

/// Flow collections nested deeper than this are refused before parsing (serde_norway's own
/// recursion limit).
pub(crate) const MAX_FLOW_DEPTH: usize = 128;

/// Why the text can't be handed to the YAML parser: its 1-based line and a message.
pub(crate) fn too_deep(text: &str) -> Option<(usize, String)> {
    flow_depth_over(text.as_bytes()).map(|line| {
        (
            line,
            format!("flow collections (`[...]` or `{{...}}`) nest deeper than {MAX_FLOW_DEPTH}"),
        )
    })
}

/// The line of the first `[` or `{` that opens a flow collection deeper than [`MAX_FLOW_DEPTH`].
/// Brackets in quoted scalars and comments are text, as they are to libyaml: a quote or `#`
/// counts where a token can start (the start, after a blank, or after a flow indicator).
fn flow_depth_over(s: &[u8]) -> Option<usize> {
    let (mut depth, mut line, mut i) = (0usize, 1usize, 0usize);
    let mut token_start = true;
    while i < s.len() {
        let c = s[i];
        match c {
            b'#' if token_start => {
                while i < s.len() && s[i] != b'\n' && s[i] != b'\r' {
                    i += 1;
                }
                continue;
            }
            b'"' | b'\'' if token_start => {
                i += 1;
                while i < s.len() {
                    match s[i] {
                        b'\\' if c == b'"' => i += 1,
                        b'\'' if c == b'\'' && s.get(i + 1) == Some(&b'\'') => i += 1,
                        q if q == c => break,
                        b'\n' => line += 1,
                        _ => {}
                    }
                    i += 1;
                }
                i += 1;
                token_start = false;
                continue;
            }
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_FLOW_DEPTH {
                    return Some(line);
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            b'\n' => line += 1,
            _ => {}
        }
        token_start = matches!(
            c,
            b' ' | b'\t' | b'\n' | b'\r' | b'[' | b'{' | b']' | b'}' | b','
        ) || (c == b':' && depth > 0);
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_flow_nesting_is_refused_and_shallow_is_not() {
        let at = |n: usize| format!("a: {}x{}\n", "[".repeat(n), "]".repeat(n));
        assert_eq!(too_deep(&at(MAX_FLOW_DEPTH)), None);
        assert_eq!(too_deep(&at(MAX_FLOW_DEPTH + 1)).map(|e| e.0), Some(1));
        assert_eq!(
            too_deep(&format!("a: 1\nb: {}", "{".repeat(200))).map(|e| e.0),
            Some(2)
        );
    }

    #[test]
    fn brackets_in_quotes_and_comments_are_text() {
        let open = "[".repeat(200);
        for text in [
            format!("a: \"{open}\"\n"),
            format!("a: '{open}'\n"),
            format!("a: 'it''s {open}'\n"),
            format!("a: \"\\\"{open}\"\n"),
            format!("a: 1 # {open}\n"),
            format!("# {open}\na: 1\n"),
            format!("a: [\"{open}\", '{open}']\n"),
        ] {
            assert_eq!(too_deep(&text), None, "{text}");
        }
        // A closing bracket in a string doesn't close anything either.
        let text = format!("a: {}\n", "[\"]\", ".repeat(200));
        assert!(too_deep(&text).is_some());
    }
}

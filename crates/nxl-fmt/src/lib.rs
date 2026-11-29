//! Reindenting `.nxl` without rewriting it.
//!
//! The formatter normalises what drifts — the leading whitespace of a line, trailing
//! whitespace, and runs of blank lines — and leaves every other byte where the author put
//! it. That is deliberate: a string literal, an aligned comment and a deliberately short
//! line all survive, and the token stream that comes out is the one that went in, which a
//! test can check.
//!
//! Lines are found through the lexer, so a brace inside a string cannot change the depth and
//! a `'''` string stays one token however many lines it spans.

use nxl_syntax::{SyntaxKind, lex};

/// The indentation one nesting level takes.
const STEP: usize = 2;

fn opens(kind: SyntaxKind) -> bool {
    // An interpolated path or selection opens a brace that `R_BRACE` closes, so it counts
    // as a level of its own; leaving it out would walk the depth down at every `${…}`.
    matches!(
        kind,
        SyntaxKind::L_BRACE
            | SyntaxKind::L_PAREN
            | SyntaxKind::L_BRACKET
            | SyntaxKind::DOLLAR_L_BRACE
    )
}

fn closes(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::R_BRACE | SyntaxKind::R_PAREN | SyntaxKind::R_BRACKET
    )
}

/// The source, with every line indented by its depth.
pub fn format(src: &str) -> String {
    let lexed = lex(src);
    let mut out = String::with_capacity(src.len());
    let mut depth = 0usize;
    // Line breaks seen since the last content: one ends the previous line, two leave a
    // blank line between them, and more are collapsed into that one.
    let mut pending = 0usize;
    for token in &lexed.tokens {
        let text = &src[token.start as usize..token.end as usize];
        if token.kind == SyntaxKind::WHITESPACE {
            let newlines = text.matches('\n').count();
            if newlines == 0 {
                // Intra-line spacing is the author's, and is kept as written.
                if pending == 0 {
                    out.push_str(text);
                }
                continue;
            }
            trim_end(&mut out);
            pending += newlines;
            continue;
        }
        if pending > 0 {
            if !out.is_empty() {
                out.push('\n');
                if pending > 1 {
                    out.push('\n');
                }
            }
            pending = 0;
            let indent = if closes(token.kind) {
                depth.saturating_sub(1)
            } else {
                depth
            };
            for _ in 0..indent * STEP {
                out.push(' ');
            }
            out.push_str(text);
            if opens(token.kind) {
                depth += 1;
            }
            if closes(token.kind) {
                depth = depth.saturating_sub(1);
            }
            continue;
        }
        // Content that follows content on the same line keeps whatever spacing the
        // whitespace branch pushed.
        out.push_str(text);
        if opens(token.kind) {
            depth += 1;
        }
        if closes(token.kind) {
            depth = depth.saturating_sub(1);
        }
    }
    trim_end(&mut out);
    out.push('\n');
    out
}

fn trim_end(out: &mut String) {
    while out.ends_with(' ') || out.ends_with('\t') {
        out.pop();
    }
}

/// The first line that differs from what the formatter would write, if any.
pub fn difference(original: &str, formatted: &str) -> Option<usize> {
    let before: Vec<&str> = original.lines().collect();
    let after: Vec<&str> = formatted.lines().collect();
    for (index, (one, other)) in before.iter().zip(after.iter()).enumerate() {
        if one != other {
            return Some(index + 1);
        }
    }
    (before.len() != after.len()).then(|| before.len().min(after.len()) + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(text: &str) -> Vec<String> {
        lex(text)
            .tokens
            .iter()
            .filter(|token| !token.kind.is_trivia())
            .map(|token| text[token.start as usize..token.end as usize].to_string())
            .collect()
    }

    #[test]
    fn a_body_is_indented_by_two_per_level() {
        let output = format("module(lib, ...) x {\noptions {\na: Int = 1\n}\n}\n");
        assert_eq!(
            output,
            "module(lib, ...) x {\n  options {\n    a: Int = 1\n  }\n}\n"
        );
    }

    #[test]
    fn a_closing_delimiter_returns_to_its_own_level() {
        assert_eq!(
            format("a {\nb {\nc = 1\n}\n}\n"),
            "a {\n  b {\n    c = 1\n  }\n}\n"
        );
    }

    #[test]
    fn the_token_stream_is_unchanged() {
        let source = "module(lib, ...) x {\n  // a note\n  emit a = { x = 1 b = \"two\" }\n}\n";
        let output = format(source);
        assert_eq!(tokens(source), tokens(&output), "{output}");
    }

    #[test]
    fn intra_line_spacing_is_left_alone() {
        let source = "a = 1\nb  =  { x = 1 }\n";
        assert_eq!(format(source), source);
    }

    #[test]
    fn a_multiline_string_keeps_its_own_indentation() {
        let source = "x {\na = \"\"\"\nraw   text\n\"\"\"\n}\n";
        let output = format(source);
        assert!(output.contains("\nraw   text\n"), "{output}");
        assert_eq!(tokens(source), tokens(&output), "{output}");
    }

    #[test]
    fn trailing_whitespace_goes_and_a_blank_line_is_kept_once() {
        assert_eq!(format("a = 1   \n\n\n\nb = 2\n\n\n"), "a = 1\n\nb = 2\n");
    }

    #[test]
    fn an_interpolated_path_does_not_lose_a_level() {
        let source = "a {\nlet x = pkgs.${name}.src\nemit b = 1\n}\n";
        assert_eq!(
            format(source),
            "a {\n  let x = pkgs.${name}.src\n  emit b = 1\n}\n"
        );
    }

    #[test]
    fn idempotent() {
        let source = "module(lib, ...) x {\n    options {\n  a: Int = 1\n }\n}\n";
        let once = format(source);
        assert_eq!(format(&once), once);
    }

    #[test]
    fn difference_names_the_first_changed_line() {
        assert_eq!(difference("a\nb\n", "a\nc\n"), Some(2));
        assert_eq!(difference("a\n", "a\n"), None);
        assert_eq!(difference("a\n", "a\nb\n"), Some(2));
    }

    #[test]
    fn a_use_with_a_root_anchored_path_keeps_its_shape() {
        let source = "package demo {\nuse @/modules/mixins/cargo.nxl { }\n}\n";
        let formatted = crate::format(source);
        // The path is one token, so the reindenter must not split it.
        assert!(
            formatted.contains("use @/modules/mixins/cargo.nxl { }"),
            "{formatted}"
        );
    }
}

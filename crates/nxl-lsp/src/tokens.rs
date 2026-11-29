//! Semantic tokens: the token stream the parser read, classified for colouring.
//!
//! The tree is asked rather than the text, so a word the parser used as a name is coloured as
//! a name even when it is spelled like a keyword. A token spanning several lines is split at
//! the newlines, because LSP states one line and one length per token.

use lsp_types::{
    SemanticToken, SemanticTokenType, SemanticTokens, SemanticTokensLegend, SemanticTokensOptions,
    SemanticTokensServerCapabilities,
};
use nxl_syntax::SyntaxKind;

use crate::convert::View;

/// The legend's types, in the order the index below counts them.
const TOKEN_TYPES: [SemanticTokenType; 6] = [
    SemanticTokenType::KEYWORD,
    SemanticTokenType::COMMENT,
    SemanticTokenType::STRING,
    SemanticTokenType::NUMBER,
    SemanticTokenType::VARIABLE,
    SemanticTokenType::PROPERTY,
];

const KEYWORD: u32 = 0;
const COMMENT: u32 = 1;
const STRING: u32 = 2;
const NUMBER: u32 = 3;
const VARIABLE: u32 = 4;
const PROPERTY: u32 = 5;

pub fn capabilities() -> SemanticTokensServerCapabilities {
    SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
        legend: SemanticTokensLegend {
            token_types: TOKEN_TYPES.to_vec(),
            token_modifiers: Vec::new(),
        },
        range: Some(false),
        full: Some(lsp_types::SemanticTokensFullOptions::Bool(true)),
        work_done_progress_options: lsp_types::WorkDoneProgressOptions {
            work_done_progress: None,
        },
    })
}

pub fn of(text: &str, view: &View) -> SemanticTokens {
    let parsed = nxl_syntax::parse(text);
    let mut data: Vec<SemanticToken> = Vec::new();
    let mut previous = (0u32, 0u32);
    for token in parsed
        .syntax()
        .descendants_with_tokens()
        .filter_map(|it| it.into_token())
    {
        let Some(mut token_type) = kind_of(token.kind()) else {
            continue;
        };
        // `pipe` is a word to the lexer, so the tree says which word it is: the form's own
        // `pipe` sits inside `PIPE_EXPR`, while a value of that spelling is read as a name.
        if token_type == VARIABLE
            && token
                .parent()
                .is_some_and(|parent| parent.kind() == SyntaxKind::PIPE_EXPR)
        {
            token_type = KEYWORD;
        }
        let range = token.text_range();
        push(
            &mut data,
            &mut previous,
            text,
            range.start().into(),
            range.end().into(),
            token_type,
            view,
        );
    }
    SemanticTokens {
        result_id: None,
        data,
    }
}

/// One token, split at the newlines it spans so each piece sits on a line of its own.
#[allow(clippy::too_many_arguments)]
fn push(
    data: &mut Vec<SemanticToken>,
    previous: &mut (u32, u32),
    source: &str,
    start: u32,
    end: u32,
    token_type: u32,
    view: &View,
) {
    let mut line_start = start;
    for line in source[start as usize..end as usize].split('\n') {
        let length = line.encode_utf16().count() as u32;
        if length > 0 {
            let at = view.position(line_start);
            let (line, character) = (at.line, at.character);
            let delta_line = line - previous.0;
            let delta_start = if delta_line == 0 {
                character - previous.1
            } else {
                character
            };
            data.push(SemanticToken {
                delta_line,
                delta_start,
                length,
                token_type,
                token_modifiers_bitset: 0,
            });
            *previous = (line, character);
        }
        line_start += line.len() as u32 + 1;
    }
}

fn kind_of(kind: SyntaxKind) -> Option<u32> {
    if kind.keyword_text().is_some() {
        return Some(KEYWORD);
    }
    Some(match kind {
        SyntaxKind::LINE_COMMENT | SyntaxKind::DOC_COMMENT | SyntaxKind::BLOCK_COMMENT => COMMENT,
        SyntaxKind::STRING | SyntaxKind::PATH_LIT => STRING,
        SyntaxKind::INT | SyntaxKind::FLOAT => NUMBER,
        // The parser renames the words it used as names to `NAME`, so a field and a value are
        // told apart without looking at the text again.
        SyntaxKind::IDENT => VARIABLE,
        SyntaxKind::NAME => PROPERTY,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// The tokens as (line, character, length, type), which is what the deltas stand for.
    fn decoded(text: &str) -> Vec<(u32, u32, u32, u32)> {
        let view = View::new(Path::new("/tmp/tokens.nxl"), text);
        let tokens = of(text, &view);
        let mut line = 0;
        let mut character = 0;
        let mut out = Vec::new();
        for token in &tokens.data {
            line += token.delta_line;
            character = if token.delta_line == 0 {
                character + token.delta_start
            } else {
                token.delta_start
            };
            out.push((line, character, token.length, token.token_type));
        }
        out
    }

    #[test]
    fn a_word_the_parser_used_as_a_name_is_a_name() {
        assert_eq!(
            decoded("let a = 1\n"),
            vec![(0, 0, 3, KEYWORD), (0, 4, 1, PROPERTY), (0, 8, 1, NUMBER)]
        );
    }

    #[test]
    fn the_word_that_opens_a_pipe_is_a_keyword() {
        // `pipe` is a word rather than a keyword to the lexer; the node it opens says that it
        // is the form and not a value of that name.
        assert_eq!(
            decoded("let a = pipe b { c }\n"),
            vec![(0, 0, 3, KEYWORD), (0, 4, 1, PROPERTY), (0, 8, 4, KEYWORD)]
        );
    }

    #[test]
    fn a_literal_is_coloured_by_what_it_holds() {
        assert_eq!(
            decoded("\"text\"\n// note\n"),
            vec![(0, 0, 6, STRING), (1, 0, 7, COMMENT)]
        );
    }

    #[test]
    fn a_token_that_spans_lines_is_split_at_them() {
        assert_eq!(
            decoded("/* one\ntwo */\n1\n"),
            vec![(0, 0, 6, COMMENT), (1, 0, 6, COMMENT), (2, 0, 1, NUMBER)]
        );
    }
}

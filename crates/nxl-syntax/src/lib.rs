//! The NXL surface language: lexer, parser and a lossless CST.
//!
//! The tree is the only thing later passes read. No nodes are produced before the parser
//! finishes, so recovery cannot leave a half-written node behind.

pub mod ast;
pub mod error;
pub mod kind;
pub mod lexer;
pub mod listing;
pub mod lower;
pub mod parser;

pub use ast::File as AstFile;
pub use error::ParseError;
pub use kind::{NxlLanguage, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};
pub use lexer::{LexError, Lexed, Token, int_value, lex};
pub use listing::{Listing, NoListing};
pub use lower::{
    Lowered, lower, lower_at, lower_at_with, lower_expression, lower_expression_at, lower_with,
};
pub use parser::{Parse, parse, parse_expression};

impl Parse {
    /// The tree as a typed handle. Cloning the green node is cheap; it is reference counted
    /// and shared.
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }

    /// The whole tree with kinds and token text, for tests and `--debug` output.
    pub fn debug_tree(&self) -> String {
        format!("{:#?}", self.syntax())
    }
}

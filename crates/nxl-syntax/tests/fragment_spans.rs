//! A tree parsed from a fragment keeps the offsets of the file it was cut from: an
//! interpolation is lowered on its own, and its spans have to land back in the literal that
//! holds it.

use std::path::PathBuf;
use std::sync::Arc;

#[test]
fn a_lowered_expression_is_moved_onto_the_literal_that_holds_it() {
    let source = Arc::new(PathBuf::from("/tmp/fragment.nxl"));
    let expression = nxl_syntax::lower_expression_at("10 + x", source, 40).expect("an expression");
    let nxl_syntax::ast::ExprKind::Binary { left, right, .. } = &expression.kind else {
        panic!("a binary expression");
    };
    // The fragment starts at 40: `10` is at 40, `x` at 45.
    assert_eq!((left.span.start, left.span.end), (40, 42));
    assert_eq!((right.span.start, right.span.end), (45, 46));
    assert_eq!(expression.span.end, 46);
}

#[test]
fn a_tree_lowered_at_zero_starts_where_the_file_does() {
    let source = Arc::new(PathBuf::from("/tmp/file.nxl"));
    let parsed = nxl_syntax::parse("let a = 1\n");
    let file = nxl_syntax::lower(parsed.syntax(), source).file;
    assert_eq!(file.span.start, 0);
}

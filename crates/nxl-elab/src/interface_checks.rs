//! What an interface declaration has to say about itself.

use nxl_diagnostics::{Code, Diagnostic};
use nxl_syntax::ast;

/// `type Unit` names a builtin type, so every operation that writes `Unit` would be read as
/// the builtin rather than the abstract member. The two cannot be told apart, so the member
/// has to be renamed.
pub fn check(file: &ast::File) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for item in &file.items {
        let ast::ItemKind::Interface(interface) = &item.kind else {
            continue;
        };
        for member in &interface.members {
            let ast::InterfaceMember::Abstract { name, span, .. } = member else {
                continue;
            };
            if nxl_core::builtin(name, Vec::new()).is_some() {
                diagnostics.push(
                    Diagnostic::error(
                        Code::Name,
                        span.clone(),
                        format!(
                            "`{name}` is a builtin type name; an abstract type member has to use another name"
                        ),
                    )
                    .with_rule("E0442"),
                );
            }
        }
    }
    diagnostics
}

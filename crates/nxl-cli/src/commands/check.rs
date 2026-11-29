//! `nxl check`: what the tree reports, and the object an editor reads.

use std::path::PathBuf;
use std::process::ExitCode;

use nxl_diagnostics::Diagnostic;
use nxl_driver as tree;

use super::style;
use super::{absent_exit, default_library};

pub(crate) fn check(paths: &[PathBuf], library: Option<PathBuf>, json: bool) -> ExitCode {
    if let Some(status) = absent_exit(paths) {
        return status;
    }
    let library = library.or_else(default_library);
    let files = tree::collect(paths);
    // A check reads the tree the way a compile reads it: every file this run walks is a module
    // the others may name, and a file of literals is the value an `import` of it holds. A check
    // without them reports a body it cannot lower while `compile` lowers the same body, and a
    // tree would be one thing to `check` and another to `compile`.
    let mut table = nxl_elab::resolve::ModuleTable::new();
    table.register_all(files.iter().cloned());
    let mut declared = tree::Declared::of(&files);
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for source in &files {
        let compiled = tree::compile_in(source, library.as_deref(), &table, &declared);
        let compiled =
            tree::refresh_value_types(&mut declared, source, compiled, library.as_deref(), &table);
        for diagnostic in &compiled.diagnostics {
            if diagnostic.is_error() {
                errors += 1;
            } else {
                warnings += 1;
            }
            if json {
                println!("{}", as_json(diagnostic));
            } else {
                let text = std::fs::read_to_string(source).unwrap_or_default();
                println!(
                    "{}",
                    style::detail(&diagnostic.render_detail(&text), diagnostic.is_error())
                );
            }
        }
    }
    // A tool reading `--json` reads objects only, so the summary goes to the other stream.
    let summary = format!(
        "{} file(s): {errors} error(s), {warnings} warning(s)",
        files.len()
    );
    if json {
        eprintln!("{summary}");
    } else {
        println!("{summary}");
    }
    if errors > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

pub(crate) fn report(compiled: &tree::Compiled, json: bool, warnings: bool) {
    for diagnostic in &compiled.diagnostics {
        if diagnostic.is_error() || warnings {
            if json {
                println!("{}", as_json(diagnostic));
            } else {
                let text = std::fs::read_to_string(&compiled.source).unwrap_or_default();
                println!(
                    "{}",
                    style::detail(&diagnostic.render_detail(&text), diagnostic.is_error())
                );
            }
        }
    }
}

/// One diagnostic as an object an editor can read: the class and rule it belongs to (so a
/// message links to `nxl explain`), the span, and the fixes it carries.
fn as_json(diagnostic: &Diagnostic) -> String {
    let fixes: Vec<serde_json::Value> = diagnostic
        .fixes
        .iter()
        .map(|fix| {
            serde_json::json!({
                "start": fix.span.start,
                "end": fix.span.end,
                "replacement": fix.replacement,
            })
        })
        .collect();
    serde_json::json!({
        "severity": diagnostic.severity.as_str(),
        "code": diagnostic.code.as_str(),
        "rule": diagnostic.rule,
        "file": diagnostic.span.file().display().to_string(),
        "start": diagnostic.span.start,
        "end": diagnostic.span.end,
        "message": diagnostic.message,
        "fixes": fixes,
    })
    .to_string()
}

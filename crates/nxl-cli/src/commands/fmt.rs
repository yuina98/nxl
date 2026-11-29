//! `nxl fmt` and `nxl fix`: reindenting, and the fixes a diagnostic carries.

use std::path::PathBuf;
use std::process::ExitCode;

use nxl_driver as tree;

use super::{absent_exit, default_library};

/// Reindents each file in place, or names the ones the formatter would change.
pub(crate) fn fmt(paths: &[PathBuf], check: bool) -> ExitCode {
    if let Some(status) = absent_exit(paths) {
        return status;
    }
    let mut status = ExitCode::SUCCESS;
    let mut unformatted = 0usize;
    for source in tree::collect(paths) {
        let before = std::fs::read_to_string(&source).unwrap_or_default();
        // A file that does not parse is not formatted: reindenting it would hide the error
        // from the gate that runs this check.
        let parsed = nxl_syntax::parse(&before);
        if !parsed.errors.is_empty() {
            for error in &parsed.errors {
                let span = nxl_diagnostics::Span::new(
                    std::sync::Arc::new(source.clone()),
                    error.start,
                    error.end,
                );
                let diagnostic = nxl_diagnostics::Diagnostic::error(
                    nxl_diagnostics::Code::Syntax,
                    span,
                    error.message.clone(),
                );
                let detail = diagnostic.render_detail(&before);
                eprintln!("{}", super::style::detail(&detail, true));
            }
            status = ExitCode::FAILURE;
            continue;
        }
        let after = nxl_fmt::format(&before);
        if before == after {
            continue;
        }
        if check {
            let line = nxl_fmt::difference(&before, &after).unwrap_or(1);
            println!("{}:{line}: not formatted", source.display());
            unformatted += 1;
            status = ExitCode::FAILURE;
            continue;
        }
        if let Err(error) = std::fs::write(&source, after) {
            eprintln!("{}: {error}", source.display());
            status = ExitCode::FAILURE;
        }
    }
    if check && unformatted > 0 {
        println!("{unformatted} file(s) not formatted");
    }
    status
}

/// Rewrites each file with the fixes its diagnostics carry.
///
/// A fix is a span and the text that belongs there, so the file is edited from the end
/// backwards and a fix that overlaps one already applied is skipped: two edits of the same
/// characters cannot both hold.
pub(crate) fn fix(paths: &[PathBuf], library: Option<PathBuf>, dry_run: bool) -> ExitCode {
    if let Some(status) = absent_exit(paths) {
        return status;
    }
    let library = library.or_else(default_library);
    let mut status = ExitCode::SUCCESS;
    let mut applied = 0usize;
    for source in tree::collect(paths) {
        let compiled = tree::compile(&source, library.as_deref());
        let mut fixes: Vec<nxl_diagnostics::Fix> = compiled
            .diagnostics
            .iter()
            .flat_map(|diagnostic| diagnostic.fixes.clone())
            .collect();
        if fixes.is_empty() {
            continue;
        }
        fixes.sort_by_key(|fix| fix.span.start);
        let Some(text) = std::fs::read_to_string(&source).ok() else {
            continue;
        };
        let mut rewritten = text.clone();
        let mut boundary = u32::MAX;
        for fix in fixes.iter().rev() {
            if fix.span.end > boundary {
                continue;
            }
            let start = fix.span.start as usize;
            let end = (fix.span.end as usize).min(rewritten.len());
            if start > end {
                continue;
            }
            rewritten.replace_range(start..end, &fix.replacement);
            boundary = fix.span.start;
            applied += 1;
        }
        if rewritten == text {
            continue;
        }
        println!("{}: {} fix(es)", source.display(), fixes.len());
        if dry_run {
            continue;
        }
        if let Err(error) = std::fs::write(&source, rewritten) {
            eprintln!("{}: {error}", source.display());
            status = ExitCode::FAILURE;
        }
    }
    // A dry run applies nothing, and saying otherwise is how a reader comes to believe the
    // tree changed.
    if dry_run {
        println!("{applied} fix(es) would be applied");
    } else {
        println!("{applied} fix(es) applied");
    }
    status
}

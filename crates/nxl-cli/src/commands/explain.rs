//! `nxl explain`: what a diagnostic class, or one rule inside it, means.

use std::process::ExitCode;

/// Prints what a class of diagnostic means, and lists the classes when asked for none.
pub(crate) fn explain(query: Option<&str>) -> ExitCode {
    use nxl_diagnostics::Code;
    let Some(query) = query else {
        for code in Code::ALL {
            println!("{}\t{}", code.as_str(), code.name());
        }
        return ExitCode::SUCCESS;
    };
    // A rule number names one thing inside a class; the class is what explains the rest.
    if let Some((number, code, text)) = Code::rule(query) {
        println!("{number} (in {})\n", code.as_str());
        println!("{text}\n");
        println!("{}", code.explain());
        return ExitCode::SUCCESS;
    }
    let Some(code) = Code::from_query(query) else {
        eprintln!("{query}: no such class");
        for code in Code::ALL {
            println!("{}\t{}", code.as_str(), code.name());
        }
        return ExitCode::FAILURE;
    };
    println!("{} {}\n", code.as_str(), code.name());
    println!("{}", code.explain());
    ExitCode::SUCCESS
}

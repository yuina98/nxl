//! What a terminal adds: the color a severity reads as, and nothing when it cannot take one.

use std::io::IsTerminal;

/// Whether the caller's terminal shows color: it is a terminal, `NO_COLOR` is unset and the
/// terminal does not call itself dumb.
pub(crate) fn color() -> bool {
    use std::sync::OnceLock;
    static COLOR: OnceLock<bool> = OnceLock::new();
    *COLOR.get_or_init(|| {
        std::env::var_os("NO_COLOR").is_none()
            && std::env::var("TERM").is_ok_and(|term| term != "dumb")
            && std::io::stdout().is_terminal()
    })
}

/// One line in the color its severity reads as.
pub(crate) fn line(error: bool, text: &str) -> String {
    if !color() {
        return text.to_string();
    }
    let code = if error { "31" } else { "33" };
    format!("\u{1b}[{code}m{text}\u{1b}[0m")
}

/// A rendered diagnostic with its header and the carets under the span in the severity's
/// color. The rest — the source line, the labels, the notes — stays plain, so a long block
/// does not read as one red wall.
pub(crate) fn detail(detail: &str, error: bool) -> String {
    if !color() {
        return detail.to_string();
    }
    detail
        .lines()
        .enumerate()
        .map(|(index, text)| {
            let carets = text.trim_start().starts_with('^');
            if index == 0 || carets {
                line(error, text)
            } else {
                text.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

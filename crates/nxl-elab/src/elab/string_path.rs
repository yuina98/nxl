//! The two forms that carry text: string interpolation and a literal path.
//!
//! A string is cut into parts here, and a path literal is resolved against the file it is
//! written in, so a later pass never has to re-read either out of a rendered form.

use super::*;

/// Finds the marker without matching a `\${`, which is how a string carries a literal
/// interpolation for the shell inside it.
pub(crate) fn find_unescaped(text: &str, marker: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(index) = text[from..].find(marker) {
        let absolute = from + index;
        if absolute > 0 && text.as_bytes()[absolute - 1] == b'\\' {
            from = absolute + marker.len();
            continue;
        }
        return Some(absolute);
    }
    None
}

pub(crate) fn matching_brace(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                if depth == 0 {
                    return Some(index);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

/// A label for a string expression, used as the path segment's identity: the literal text
/// with each interpolation written as its own placeholder.
pub(crate) fn render_string(parts: &[Part]) -> String {
    let mut label = String::new();
    for part in parts {
        match &part.text {
            Some(text) => label.push_str(text),
            None => label.push_str("${…}"),
        }
    }
    label
}

/// The text between a literal's delimiters, with one delimiter taken from each side.
/// How many bytes of a literal precede its body: a `#`, and one quote or a triple one.
pub(crate) fn opening(raw: &str) -> usize {
    let mut length = 0;
    let mut text = raw;
    if let Some(rest) = text.strip_prefix('#') {
        length += 1;
        text = rest;
    }
    if text.starts_with("\"\"\"") {
        length += 3;
    } else if text.starts_with('"') {
        length += 1;
    }
    length
}

pub(crate) fn strip_delimiters(raw: &str) -> &str {
    let mut text = raw;
    if let Some(rest) = text.strip_prefix('#') {
        text = rest;
    }
    text = text.strip_prefix("\"\"\"").unwrap_or(text);
    text = text.strip_prefix('"').unwrap_or(text);
    for closing in ["\"\"\"#", "\"\"\"", "\""] {
        if let Some(rest) = text.strip_suffix(closing) {
            return rest;
        }
    }
    text
}

/// The text a quoted string holds, once its escapes are read: `\"`, `\\`, `\n`, `\t`, `\r`
/// and `\$`.
pub(crate) fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match characters.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('$') => out.push('$'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// A static attribute path, when every segment is a written name.
pub(crate) fn inner_path(path: &[ast::Segment]) -> Option<Vec<String>> {
    path.iter()
        .map(|segment| match segment {
            ast::Segment::Name(name) => Some(name.clone()),
            ast::Segment::Quoted(name) => Some(name.clone()),
            ast::Segment::Dynamic(_) => None,
        })
        .collect()
}

impl Elaborator<'_> {
    /// Splits a literal into text and interpolations. Each interpolation is source, so it is
    /// parsed and elaborated here; the literal is stage 1 exactly when one of its parts is.
    pub(crate) fn string(&mut self, raw: &str, span: &Span, at: Option<u32>) -> (Vec<Part>, bool) {
        let mut parts = Vec::new();
        let mut dynamic = false;
        // One delimiter on each side comes off. `trim_end_matches` would take every closing
        // quote, including the ones an escape wrote: `"rebuild \"\""` ends in a quote that
        // belongs to the text, not to the literal.
        let body = strip_delimiters(raw);
        let marker = if raw.starts_with('#') { "#{" } else { "${" };
        // An interpolation's source is parsed on its own, so the spans it produces start at
        // zero; `origin` is the file offset its first byte sits at.
        let mut offset = 0usize;
        let origin = at.map(|start| start + opening(raw) as u32);
        // `"…"` and `"""…"""` follow the target language's escapes; `#"""…"""#` takes its text
        // as written, which is why it exists.
        let escapes = !raw.starts_with('#');
        let mut rest = body;
        while let Some(index) = find_unescaped(rest, marker) {
            let (before, after) = rest.split_at(index);
            if !before.is_empty() {
                parts.push(Part {
                    text: Some(if escapes {
                        unescape(before)
                    } else {
                        before.to_string()
                    }),
                    value: None,
                });
            }
            let inner = &after[marker.len()..];
            let end = match matching_brace(inner) {
                Some(end) => end,
                None => break,
            };
            let source = &inner[..end];
            let base = match origin {
                Some(origin) => origin + (offset + index + marker.len()) as u32,
                None => 0,
            };
            offset = offset + index + marker.len() + end + 1;
            let value = match nxl_syntax::lower_expression_at(source, span.file.clone(), base) {
                Some(expression) => self.infer(&expression),
                None => TypedExpr {
                    ty: Type::Error,
                    kind: ExprKind::Error,
                    effects: EffectRow::empty(),
                    span: span.clone(),
                },
            };
            if value.ty.stage() == Stage::Dynamic || value.ty.is_any() || value.ty.is_error() {
                dynamic = true;
            }
            // A string is public: interpolating a secret into one hands it to whatever reads
            // the string, and the target language has no way to take it back.
            if matches!(value.ty.unstage_ref(), Type::Secret(_)) {
                self.error_rule(
                    nxl_diagnostics::Code::Secret,
                    "E0404",
                    value.span.clone(),
                    "a `Secret` value cannot be interpolated into a string: the string is public",
                );
            }
            parts.push(Part {
                text: None,
                value: Some(value),
            });
            rest = &inner[end + 1..];
        }
        if !rest.is_empty() {
            parts.push(Part {
                text: Some(if escapes {
                    unescape(rest)
                } else {
                    rest.to_string()
                }),
                value: None,
            });
        }
        (parts, dynamic)
    }

    /// The path a literal names, when the argument is one.
    pub(crate) fn literal_path(&self, argument: &ast::Expr) -> Option<String> {
        match &argument.kind {
            ast::ExprKind::Path(path) => Some(path.raw.trim_start_matches("@/").to_string()),
            ast::ExprKind::Str(text) => Some(
                text.raw
                    .trim_matches('"')
                    .trim_start_matches("@/")
                    .to_string(),
            ),
            _ => None,
        }
    }
}

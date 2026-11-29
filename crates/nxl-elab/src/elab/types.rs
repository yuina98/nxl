//! Written types are lowered here, together with the literal types and the checks a
//! refinement states.
//!
//! A refinement cannot be checked by the unifier alone — `matches "^v"` is about the text a
//! value will have — so what it constrains is recorded as a contract and the literal default
//! is checked where it is written.

use super::*;

/// The value a written literal names.
pub fn literal_of_written(literal: &ast::Literal) -> nxl_core::Literal {
    match literal {
        ast::Literal::Int(value) => nxl_core::Literal::Int(*value),
        ast::Literal::Float(value) => nxl_core::Literal::Float(*value),
        ast::Literal::Str(text) => nxl_core::Literal::Str(
            text.trim_start_matches('"')
                .trim_end_matches('"')
                .to_string(),
        ),
        ast::Literal::Bool(value) => nxl_core::Literal::Bool(*value),
    }
}

/// The base a literal narrows.
pub fn base_of_literal(literal: &nxl_core::Literal) -> Type {
    match literal {
        nxl_core::Literal::Int(_) => Type::Int,
        nxl_core::Literal::Float(_) => Type::Float,
        nxl_core::Literal::Str(_) => Type::Str,
        nxl_core::Literal::Bool(_) => Type::Bool,
    }
}

pub(crate) fn format_refinement(expr: &ast::Expr) -> String {
    match &expr.kind {
        ast::ExprKind::Int(value) => value.to_string(),
        ast::ExprKind::Float(value) => value.to_string(),
        ast::ExprKind::Str(literal) => literal.raw.clone(),
        ast::ExprKind::Name(name) => name.clone(),
        ast::ExprKind::Field { base, segment } => {
            let segment = match segment {
                ast::Segment::Name(name) | ast::Segment::Quoted(name) => name.clone(),
                ast::Segment::Dynamic(_) => "…".to_string(),
            };
            format!("{}.{segment}", format_refinement(base))
        }
        ast::ExprKind::Binary { op, left, right } => format!(
            "{} {} {}",
            format_refinement(left),
            op_text(*op),
            format_refinement(right)
        ),
        ast::ExprKind::Call { callee, arguments } => {
            let args: Vec<String> = arguments.iter().map(format_refinement).collect();
            format!("{}({})", format_refinement(callee), args.join(", "))
        }
        ast::ExprKind::List(items) => {
            let items: Vec<String> = items.iter().map(format_refinement).collect();
            format!("[{}]", items.join(", "))
        }
        ast::ExprKind::Unary { op, operand } => {
            let sign = match op {
                ast::UnaryOp::Not => "!",
                ast::UnaryOp::Neg => "-",
            };
            format!("{sign}{}", format_refinement(operand))
        }
        _ => "…".to_string(),
    }
}

pub(crate) fn op_text(op: ast::BinaryOp) -> &'static str {
    match op {
        ast::BinaryOp::Pipe => "|>",
        ast::BinaryOp::Range => "..",
        ast::BinaryOp::Or => "||",
        ast::BinaryOp::And => "&&",
        ast::BinaryOp::Eq => "==",
        ast::BinaryOp::Ne => "!=",
        ast::BinaryOp::Lt => "<",
        ast::BinaryOp::Le => "<=",
        ast::BinaryOp::Gt => ">",
        ast::BinaryOp::Ge => ">=",
        ast::BinaryOp::Add => "+",
        ast::BinaryOp::Sub => "-",
        ast::BinaryOp::Concat => "++",
        ast::BinaryOp::Merge => "&",
        ast::BinaryOp::Mul => "*",
        ast::BinaryOp::Div => "/",
        ast::BinaryOp::Mod => "mod",
        ast::BinaryOp::Coalesce => "??",
        ast::BinaryOp::HasAttr => "?",
    }
}

/// A literal default outside its refinement is reported where it is written: the `apply` a
/// refinement becomes would only say so at evaluation.
/// The value a term of a refinement stands for: `self` is the default being checked, and
/// anything else has to be a written literal.
fn written_literal(expr: &ast::Expr) -> Option<nxl_core::Literal> {
    match &expr.kind {
        ast::ExprKind::Int(number) => Some(nxl_core::Literal::Int(*number)),
        ast::ExprKind::Float(number) => Some(nxl_core::Literal::Float(*number)),
        ast::ExprKind::Bool(flag) => Some(nxl_core::Literal::Bool(*flag)),
        ast::ExprKind::Str(text) => Some(nxl_core::Literal::Str(
            text.raw
                .trim_start_matches('"')
                .trim_end_matches('"')
                .to_string(),
        )),
        ast::ExprKind::Unary {
            op: ast::UnaryOp::Neg,
            operand,
        } => match written_literal(operand)? {
            nxl_core::Literal::Int(number) => Some(nxl_core::Literal::Int(-number)),
            nxl_core::Literal::Float(number) => Some(nxl_core::Literal::Float(-number)),
            _ => None,
        },
        // `self > 1 + 1`: the arithmetic terms of the decidable fragment, over written
        // literals. `/` and `mod` are the target language's own arithmetic, so two integers
        // stay integral and the remainder takes the sign of the dividend.
        ast::ExprKind::Binary { op, left, right } => {
            numeric_op(*op, &written_literal(left)?, &written_literal(right)?)
        }
        _ => None,
    }
}

/// One arithmetic operation over two numbers, as a literal. `None` means the operation is not
/// one the fragment decides (a non-number, a zero divisor, another operator).
fn numeric_op(
    op: ast::BinaryOp,
    left: &nxl_core::Literal,
    right: &nxl_core::Literal,
) -> Option<nxl_core::Literal> {
    use nxl_core::Literal;
    match (left, right) {
        (Literal::Int(a), Literal::Int(b)) => match op {
            ast::BinaryOp::Add => Some(Literal::Int(a + b)),
            ast::BinaryOp::Sub => Some(Literal::Int(a - b)),
            ast::BinaryOp::Mul => Some(Literal::Int(a * b)),
            ast::BinaryOp::Div => (*b != 0).then_some(Literal::Int(a / b)),
            // `checked_rem` is the remainder the target language's truncating division
            // leaves, with the sign of the dividend; a zero divisor and the one overflowing
            // pair are left undecided, so evaluation reports them where they happen.
            ast::BinaryOp::Mod => a.checked_rem(*b).map(Literal::Int),
            _ => None,
        },
        (Literal::Int(a), Literal::Float(b)) => {
            Some(Literal::Float(numeric_op_float(op, *a as f64, *b)?))
        }
        (Literal::Float(a), Literal::Int(b)) => {
            Some(Literal::Float(numeric_op_float(op, *a, *b as f64)?))
        }
        (Literal::Float(a), Literal::Float(b)) => {
            Some(Literal::Float(numeric_op_float(op, *a, *b)?))
        }
        _ => None,
    }
}

fn numeric_op_float(op: ast::BinaryOp, a: f64, b: f64) -> Option<f64> {
    Some(match op {
        ast::BinaryOp::Add => a + b,
        ast::BinaryOp::Sub => a - b,
        ast::BinaryOp::Mul => a * b,
        ast::BinaryOp::Div => a / b,
        _ => return None,
    })
}

fn refinement_term(expr: &ast::Expr, value: &nxl_core::Literal) -> Option<nxl_core::Literal> {
    match &expr.kind {
        ast::ExprKind::Name(name) if name == "self" => Some(value.clone()),
        // `self * 2 > 10`: `self` takes part in the arithmetic like a literal.
        ast::ExprKind::Binary { op, left, right } => numeric_op(
            *op,
            &refinement_term(left, value)?,
            &refinement_term(right, value)?,
        ),
        _ => written_literal(expr),
    }
}

/// The fields a written record default states, by name.
fn written_fields(default: &ast::Expr) -> std::collections::BTreeMap<String, ast::Expr> {
    let mut fields = std::collections::BTreeMap::new();
    if let ast::ExprKind::Record(record) = &default.kind {
        for entry in &record.entries {
            if let (ast::RecordKey::Path(path), ast::RecordValue::Expr(value)) =
                (&entry.key, &entry.value)
                && let [ast::Segment::Name(name)] = path.as_slice()
            {
                fields.insert(name.clone(), value.clone());
            }
        }
    }
    fields
}

/// The defaults the record type states for its fields: `{ port: Port = 80 }` fills a field
/// a written default leaves out.
fn type_field_defaults(ty: &ast::Type) -> std::collections::BTreeMap<String, ast::Expr> {
    let mut fields = std::collections::BTreeMap::new();
    let mut ty = ty;
    while let ast::TypeKind::Refined { base, .. } = &ty.kind {
        ty = base;
    }
    if let ast::TypeKind::Record {
        fields: written, ..
    } = &ty.kind
    {
        for field in written {
            if let ast::RecordTypeField::Field {
                name,
                default: Some(value),
                ..
            } = field
            {
                fields.insert(name.clone(), value.clone());
            }
        }
    }
    fields
}

/// A term of a refinement read out of a written record: `self.<field>` is that field's
/// literal, and anything else is a written literal.
fn record_term(
    expr: &ast::Expr,
    fields: &std::collections::BTreeMap<String, ast::Expr>,
) -> Option<nxl_core::Literal> {
    match &expr.kind {
        ast::ExprKind::Field { base, segment } if matches!(&base.kind, ast::ExprKind::Name(name) if name == "self") =>
        {
            let ast::Segment::Name(name) = segment else {
                return None;
            };
            written_literal(fields.get(name)?)
        }
        // `self.port + 1 > 0`: a field takes part in the arithmetic like a literal.
        ast::ExprKind::Binary { op, left, right } => numeric_op(
            *op,
            &record_term(left, fields)?,
            &record_term(right, fields)?,
        ),
        _ => written_literal(expr),
    }
}

/// The comparison a refinement states about fields of a written record default.
fn record_condition(
    expr: &ast::Expr,
    fields: &std::collections::BTreeMap<String, ast::Expr>,
) -> Option<bool> {
    let compare = |op: ast::BinaryOp, left: &nxl_core::Literal, right: &nxl_core::Literal| {
        let ordering = literal_ordering(left, right)?;
        Some(match op {
            ast::BinaryOp::Eq => ordering.is_eq(),
            ast::BinaryOp::Ne => !ordering.is_eq(),
            ast::BinaryOp::Lt => ordering.is_lt(),
            ast::BinaryOp::Le => !ordering.is_gt(),
            ast::BinaryOp::Gt => ordering.is_gt(),
            ast::BinaryOp::Ge => !ordering.is_lt(),
            _ => return None,
        })
    };
    match &expr.kind {
        ast::ExprKind::Binary { op, left, right } => match op {
            ast::BinaryOp::And => {
                Some(record_condition(left, fields)? && record_condition(right, fields)?)
            }
            ast::BinaryOp::Or => {
                Some(record_condition(left, fields)? || record_condition(right, fields)?)
            }
            ast::BinaryOp::Eq
            | ast::BinaryOp::Ne
            | ast::BinaryOp::Lt
            | ast::BinaryOp::Le
            | ast::BinaryOp::Gt
            | ast::BinaryOp::Ge => compare(
                *op,
                &record_term(left, fields)?,
                &record_term(right, fields)?,
            ),
            _ => None,
        },
        ast::ExprKind::Unary {
            op: ast::UnaryOp::Not,
            operand,
        } => Some(!record_condition(operand, fields)?),
        _ => None,
    }
}

/// The comparison a refinement states, when both sides are written literals and the value is
/// one of them. `None` means the fragment does not decide it, so it stays a runtime check.
fn literal_ordering(
    left: &nxl_core::Literal,
    right: &nxl_core::Literal,
) -> Option<std::cmp::Ordering> {
    use nxl_core::Literal;
    match (left, right) {
        (Literal::Int(a), Literal::Int(b)) => (*a as f64).partial_cmp(&(*b as f64)),
        (Literal::Int(a), Literal::Float(b)) => (*a as f64).partial_cmp(b),
        (Literal::Float(a), Literal::Int(b)) => a.partial_cmp(&(*b as f64)),
        (Literal::Float(a), Literal::Float(b)) => a.partial_cmp(b),
        (Literal::Str(a), Literal::Str(b)) => Some(a.cmp(b)),
        (Literal::Bool(a), Literal::Bool(b)) => Some(a.cmp(b)),
        _ => None,
    }
}

pub(crate) fn refinement_holds(expr: &ast::Expr, value: &nxl_core::Literal) -> Option<bool> {
    use nxl_core::Literal;
    let compare = |op: ast::BinaryOp, left: &Literal, right: &Literal| -> Option<bool> {
        let ordering = literal_ordering(left, right)?;
        Some(match op {
            ast::BinaryOp::Eq => ordering.is_eq(),
            ast::BinaryOp::Ne => !ordering.is_eq(),
            ast::BinaryOp::Lt => ordering.is_lt(),
            ast::BinaryOp::Le => !ordering.is_gt(),
            ast::BinaryOp::Gt => ordering.is_gt(),
            ast::BinaryOp::Ge => !ordering.is_lt(),
            _ => return None,
        })
    };
    match &expr.kind {
        ast::ExprKind::Binary { op, left, right } => match op {
            ast::BinaryOp::And => {
                Some(refinement_holds(left, value)? && refinement_holds(right, value)?)
            }
            ast::BinaryOp::Or => {
                Some(refinement_holds(left, value)? || refinement_holds(right, value)?)
            }
            ast::BinaryOp::Eq
            | ast::BinaryOp::Ne
            | ast::BinaryOp::Lt
            | ast::BinaryOp::Le
            | ast::BinaryOp::Gt
            | ast::BinaryOp::Ge => compare(
                *op,
                &refinement_term(left, value)?,
                &refinement_term(right, value)?,
            ),
            // `1..10` in a refinement is the bounds the value has to stay between.
            ast::BinaryOp::Range => {
                let low = refinement_term(left, value)?;
                let high = refinement_term(right, value)?;
                Some(
                    compare(ast::BinaryOp::Ge, value, &low)?
                        && compare(ast::BinaryOp::Le, value, &high)?,
                )
            }
            _ => None,
        },
        ast::ExprKind::Unary {
            op: ast::UnaryOp::Not,
            operand,
        } => Some(!refinement_holds(operand, value)?),
        // `startsWith("x") && matches /…/`: a term joined to another is decided on the text
        // alone, the same way the form its own report uses reads it.
        ast::ExprKind::Call { callee, arguments } => {
            let Literal::Str(text) = value else {
                return None;
            };
            let ast::ExprKind::Name(name) = &callee.kind else {
                return None;
            };
            let [
                ast::Expr {
                    kind: ast::ExprKind::Str(written),
                    ..
                },
            ] = arguments.as_slice()
            else {
                return None;
            };
            let written = written.raw.trim_matches('"');
            match name.as_str() {
                "startsWith" => Some(text.starts_with(written)),
                "endsWith" => Some(text.ends_with(written)),
                "matches" => literal_matches(written, text),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Whether a refinement's own report decides it: a range names the bound a value left, a
/// pattern its text, a prefix the affix, a length the limit. Those wordings are kept, so the
/// general comparison check leaves these forms alone rather than reporting them twice.
fn has_its_own_report(refinement: &ast::Expr) -> bool {
    match &refinement.kind {
        ast::ExprKind::Binary {
            op: ast::BinaryOp::Range,
            ..
        } => true,
        ast::ExprKind::Binary {
            op: ast::BinaryOp::Le,
            left,
            ..
        } => matches!(&left.kind, ast::ExprKind::Name(name) if name == "length"),
        ast::ExprKind::Name(name) => name == "sorted",
        ast::ExprKind::Call { callee, .. } => {
            matches!(&callee.kind, ast::ExprKind::Name(name) if matches!(name.as_str(), "matches" | "startsWith" | "endsWith" | "under" | "all"))
        }
        _ => false,
    }
}

pub(crate) fn assert_literal_default(
    elaborator: &mut Elaborator<'_>,
    key: &str,
    ty: &Type,
    default: &Option<TypedExpr>,
    refinement: &ast::Expr,
    field: &ast::OptionField,
) {
    // `where matches /…/`: a written default is checked with the same matcher the output
    // uses, when the pattern and the text are in the subset both engines read alike.
    if let (ast::ExprKind::Call { callee, arguments }, Some(value)) = (&refinement.kind, default)
        && matches!(&callee.kind, ast::ExprKind::Name(name) if name == "matches")
        && let [
            ast::Expr {
                kind: ast::ExprKind::Str(pattern),
                ..
            },
        ] = arguments.as_slice()
        && let Some(nxl_core::Literal::Str(text)) = literal_of(value)
    {
        let pattern = pattern.raw.trim_start_matches('"').trim_end_matches('"');
        if let Some(matched) = literal_matches(pattern, &text)
            && !matched
        {
            elaborator.error_rule(
                Code::Refinement,
                "E32",
                field.span.clone(),
                format!("{key}: {text:?} does not match /{pattern}/ ({ty})"),
            );
        }
    }
    // `{ port: Port = 80 } where self.port > 0`: the field the condition names is read
    // from the written record, or from the default the record type states for it.
    if let Some(written) = &field.default
        && let Some(holds) = {
            let mut fields = type_field_defaults(&field.ty);
            fields.extend(written_fields(written));
            record_condition(refinement, &fields)
        }
        && !holds
    {
        elaborator.error_rule(
            Code::Refinement,
            "E32",
            field.span.clone(),
            format!(
                "{key} does not satisfy {} ({ty})",
                format_refinement(refinement)
            ),
        );
    }
    // `where sorted = [ … ]`: the written elements have to be in order.
    if let (ast::ExprKind::Name(name), Some(ExprKind::List(items))) =
        (&refinement.kind, default.as_ref().map(|value| &value.kind))
        && name == "sorted"
    {
        let mut previous: Option<nxl_core::Literal> = None;
        let mut out_of_order = None;
        for item in items {
            let Some(literal) = literal_of(item) else {
                break;
            };
            if let Some(before) = &previous
                && let Some(ordering) = literal_ordering(before, &literal)
                && ordering == std::cmp::Ordering::Greater
            {
                out_of_order = Some(literal.written());
                break;
            }
            previous = Some(literal);
        }
        if let Some(written) = out_of_order {
            elaborator.error_rule(
                Code::Refinement,
                "E32",
                field.span.clone(),
                format!("{key}: {written} is out of order ({ty})"),
            );
        }
    }
    // `where startsWith("…") = "…"`: the written default has to begin with it (and end with
    // it, for `endsWith`).
    if let (ast::ExprKind::Call { callee, arguments }, Some(value)) = (&refinement.kind, default)
        && let ast::ExprKind::Name(name) = &callee.kind
        && (name == "startsWith" || name == "endsWith")
        && let [
            ast::Expr {
                kind: ast::ExprKind::Str(affix),
                ..
            },
        ] = arguments.as_slice()
        && let ExprKind::Str(parts) = &value.kind
        && parts.len() == 1
        && let Some(text) = parts[0].text.clone()
    {
        let affix = affix
            .raw
            .trim_start_matches('"')
            .trim_end_matches('"')
            .to_string();
        let holds = if name == "startsWith" {
            text.starts_with(&affix)
        } else {
            text.ends_with(&affix)
        };
        if !holds {
            let phrase = if name == "startsWith" {
                "start with"
            } else {
                "end with"
            };
            elaborator.error_rule(
                Code::Refinement,
                "E32",
                field.span.clone(),
                format!("{key}: {text:?} does not {phrase} {affix:?} ({ty})"),
            );
        }
    }
    // `where all(1..10) = [ … ]`: every written element is asked the inner refinement.
    if let (ast::ExprKind::Call { callee, arguments }, Some(ExprKind::List(items))) =
        (&refinement.kind, default.as_ref().map(|value| &value.kind))
        && matches!(&callee.kind, ast::ExprKind::Name(name) if name == "all")
        && let [inner] = arguments.as_slice()
    {
        for (index, item) in items.iter().enumerate() {
            if let Some(literal) = literal_of(item)
                && let Some(holds) = refinement_holds(inner, &literal)
                && !holds
            {
                elaborator.error_rule(
                    Code::Refinement,
                    "E32",
                    field.span.clone(),
                    format!(
                        "{key}: element {index} does not satisfy {} ({ty})",
                        format_refinement(inner)
                    ),
                );
            }
        }
    }
    // `where self > 0`, `where self != ""`: a comparison of the default with a written
    // literal is decided here, together with boolean combinations of such comparisons. A form
    // with a report of its own below keeps that wording, so it is not decided twice.
    if let Some(literal) = default.as_ref().and_then(literal_of)
        && !has_its_own_report(refinement)
        && let Some(holds) = refinement_holds(refinement, &literal)
        && !holds
    {
        elaborator.error_rule(
            Code::Refinement,
            "E32",
            field.span.clone(),
            format!(
                "{key} does not satisfy {} ({ty})",
                format_refinement(refinement)
            ),
        );
    }
    // `where length <= n`: a written default that is too long is reported here.
    if let (
        ast::ExprKind::Binary {
            op: ast::BinaryOp::Le,
            left,
            right,
        },
        Some(value),
    ) = (&refinement.kind, default)
        && matches!(&left.kind, ast::ExprKind::Name(name) if name == "length")
        && let ast::ExprKind::Int(limit) = &right.kind
    {
        let length = match &value.kind {
            ExprKind::Str(parts) if parts.len() == 1 => {
                parts[0].text.as_ref().map(|text| text.len() as i64)
            }
            ExprKind::List(items) => Some(items.len() as i64),
            _ => None,
        };
        if let Some(length) = length
            && length > *limit
        {
            elaborator.error_rule(
                Code::Refinement,
                "E32",
                field.span.clone(),
                format!("{key}: length {length} exceeds {limit} ({ty})"),
            );
        }
    }
    // `where under("…")`: a written path has to be in the directory.
    if let (ast::ExprKind::Call { callee, arguments }, Some(value)) = (&refinement.kind, default)
        && matches!(&callee.kind, ast::ExprKind::Name(name) if name == "under")
        && let [
            ast::Expr {
                kind: ast::ExprKind::Str(text),
                ..
            },
        ] = arguments.as_slice()
    {
        let directory = text
            .raw
            .trim_start_matches('"')
            .trim_end_matches('"')
            .trim_end_matches('/');
        let written = match &value.kind {
            ExprKind::Str(parts) if parts.len() == 1 => parts[0].text.clone(),
            ExprKind::Path(raw) | ExprKind::ImportNix { path: raw } => {
                Some(raw.literal.trim_matches('"').to_string())
            }
            ExprKind::ImportModule { target_file, .. } => Some(target_file.display().to_string()),
            _ => None,
        };
        if let Some(written) = written
            && !(written == directory || written.starts_with(&format!("{directory}/")))
        {
            elaborator.error_rule(
                Code::Refinement,
                "E32",
                field.span.clone(),
                format!("{key}: {written:?} is not under {directory:?} ({ty})"),
            );
        }
    }
    let (
        ast::ExprKind::Binary {
            op: ast::BinaryOp::Range,
            left,
            right,
        },
        Some(value),
    ) = (&refinement.kind, default)
    else {
        return;
    };
    let bound = |expr: &ast::Expr| match &expr.kind {
        ast::ExprKind::Int(value) => Some(*value),
        _ => None,
    };
    let (Some(lower), Some(upper)) = (bound(left), bound(right)) else {
        return;
    };
    let ExprKind::Int(written) = value.kind else {
        return;
    };
    if written < lower || written > upper {
        elaborator.error_rule(
            Code::Refinement,
            "E32",
            field.span.clone(),
            format!("{key}: {written} is not within {lower}..{upper} ({ty})"),
        );
    }
}

/// Whether a literal satisfies a pattern, when the pattern and the text are in the subset
/// POSIX extended regex and the `regex` crate read alike. Anything else is left to the
/// target language's matcher rather than guessed at.
pub(crate) fn literal_matches(pattern: &str, text: &str) -> Option<bool> {
    if !pattern.is_ascii()
        || !text.is_ascii()
        || pattern.contains('\\')
        || pattern.contains("[[:")
        || pattern.contains("(?")
        || pattern.contains('{')
    {
        return None;
    }
    let anchored = format!("^(?:{pattern})$");
    let regex = regex::Regex::new(&anchored).ok()?;
    Some(regex.is_match(text))
}

/// The types whose argument is a value: `StrMatching("^[a-z]+$")`, `SeparatedString(",")` and
/// `IntBetween(1, 65535)`. Each writes the literal it was given into its name in the target
/// type, so a reader of the generated option sees it too.
pub(crate) fn value_argument_type(name: &str, arguments: &[ast::TypeArgument]) -> Option<Type> {
    let literals: Vec<&ast::Expr> = arguments
        .iter()
        .filter_map(|argument| match argument {
            ast::TypeArgument::Value(value) => Some(value),
            ast::TypeArgument::Type(_) => None,
        })
        .collect();
    let text = |index: usize| match literals.get(index).map(|value| &value.kind) {
        Some(ast::ExprKind::Str(text)) => Some(
            text.raw
                .trim_start_matches('"')
                .trim_end_matches('"')
                .to_string(),
        ),
        _ => None,
    };
    let number = |index: usize| match literals.get(index).map(|value| &value.kind) {
        Some(ast::ExprKind::Int(value)) => Some(*value),
        _ => None,
    };
    match name {
        "StrMatching" => Some(Type::StrMatching(text(0)?)),
        "SeparatedString" => Some(Type::SeparatedString(text(0)?)),
        "IntBetween" => Some(Type::IntBetween {
            low: number(0)?,
            high: number(1)?,
        }),
        _ => None,
    }
}

/// The shapes a runtime contract can check, which are the ones the target language has a
/// predicate for.
pub(crate) fn contractible(ty: &Type) -> bool {
    match ty {
        Type::Int
        | Type::Port
        | Type::Str
        | Type::Bool
        | Type::Float
        | Type::Path
        | Type::Unit
        | Type::Derivation => true,
        // A list's contract is its own shape; the elements are what the checker could not
        // shape, and no predicate describes them either.
        Type::List(_) => true,
        Type::Optional(inner) => contractible(inner),
        _ => false,
    }
}

/// The type a refinement narrows, with the `where` clauses peeled off.
pub(crate) fn base_type(ty: &Type) -> &Type {
    match ty.unstage_ref() {
        Type::Refined { base, .. } => base_type(base),
        other => other,
    }
}

/// The literal an expression is, when it is one: an `Enum`'s members are values, so the only
/// thing the refinement can compare is a written literal.
pub(crate) fn literal_of(expr: &TypedExpr) -> Option<nxl_core::Literal> {
    match &expr.kind {
        ExprKind::Int(value) => Some(nxl_core::Literal::Int(*value)),
        ExprKind::Float(value) => Some(nxl_core::Literal::Float(*value)),
        ExprKind::Bool(value) => Some(nxl_core::Literal::Bool(*value)),
        ExprKind::Str(parts) if parts.len() == 1 => parts
            .first()
            .and_then(|part| part.text.clone())
            .map(nxl_core::Literal::Str),
        // A negative number is written as a negation of its digits, so the default of a
        // comparison is one edit away from the literal it is.
        ExprKind::Unary {
            op: Unary::Neg,
            operand,
        } => match literal_of(operand)? {
            nxl_core::Literal::Int(number) => Some(nxl_core::Literal::Int(-number)),
            nxl_core::Literal::Float(number) => Some(nxl_core::Literal::Float(-number)),
            _ => None,
        },
        _ => None,
    }
}

/// The row a written arrow states. `Empty` is the name of the empty row, so written alone it
/// says the call performs nothing and no body may add an effect to it; written beside another
/// name it is the identity, and the row is the effects the other names give.
fn written_row(names: &[String]) -> EffectRow {
    let effects: Vec<Effect> = names
        .iter()
        .filter_map(|name| match name.as_str() {
            "Config" => Some(Effect::Config),
            "Order" => Some(Effect::Order),
            "Fail" => Some(Effect::Fail),
            "Build" => Some(Effect::Build),
            _ => None,
        })
        .collect();
    if effects.is_empty() && names.iter().any(|name| name == "Empty") {
        EffectRow::exactly_empty()
    } else {
        EffectRow::of(effects)
    }
}

/// A written type, read without an elaborator: enough for an interface.
pub fn type_of(ty: &ast::Type) -> Type {
    Reading::Summary.read(ty)
}

/// One walk over a written type, in one of two readings.
///
/// A signature and a use site want the same thing — the core type the writer stated — and
/// part only where the written type says more than that core type holds, or where reading it
/// needs the elaborator that is checking the file. Both readings share the walk, so a shape
/// is described once.
enum Reading<'e, 'a> {
    /// A signature summed up from the declarations alone: no expression is read and no name
    /// is expanded, which is what a `Summary`, a `ModuleShape` and an `Interface` hold.
    Summary,
    /// A type at a use site, read through the elaborator that is checking it.
    UseSite(&'e mut Elaborator<'a>),
}

impl<'e, 'a> Reading<'e, 'a> {
    /// The elaborator, when this reading has one.
    fn elaborator(&mut self) -> Option<&mut Elaborator<'a>> {
        match self {
            Reading::Summary => None,
            Reading::UseSite(elaborator) => Some(&mut **elaborator),
        }
    }

    /// Whether a written type that says more than the core type keeps what it says. Only a
    /// use site does, because only the checker reads these: a refinement's predicate, the
    /// `Secret` wrapper, an open row's rest and an arrow's parameter names.
    fn at_use_site(&self) -> bool {
        matches!(self, Reading::UseSite(_))
    }

    fn read(&mut self, ty: &ast::Type) -> Type {
        use ast::TypeKind as Source;
        match &ty.kind {
            Source::Named { name, arguments } => {
                if name == "Dynamic" || name == "Raw" || name == "Any" {
                    return Type::Any;
                }
                // A use site elaborates a value argument where it is written, so its
                // diagnostics are reported, and the argument stands for no shape; a summary
                // reads no expression, so the argument is dropped.
                let mut resolved = Vec::new();
                for argument in arguments {
                    match argument {
                        ast::TypeArgument::Type(inner) => resolved.push(self.read(inner)),
                        ast::TypeArgument::Value(value) => {
                            if let Some(elaborator) = self.elaborator() {
                                let _ = elaborator.infer(value);
                                resolved.push(Type::Any);
                            }
                        }
                    }
                }
                if let Some(builtin) = nxl_core::builtin(name, resolved.clone()) {
                    return builtin;
                }
                // `Enum([...])` is a refinement on Str; the checker keeps the name and the
                // refinement pass decides the members. The members say which base the
                // refinement narrows — `Enum([2, 3])` is an `Int`, `Enum(["a"])` a `Str` —
                // and they are kept, because a value outside the list is what the refinement
                // is for.
                if name == "Enum" {
                    let items: &[ast::Expr] = match &arguments.first() {
                        Some(ast::TypeArgument::Value(ast::Expr {
                            kind: ast::ExprKind::List(items),
                            ..
                        })) => items,
                        _ => &[],
                    };
                    let base = match items.first().map(|item| &item.kind) {
                        Some(ast::ExprKind::Int(_)) => Type::Int,
                        Some(ast::ExprKind::Float(_)) => Type::Float,
                        _ => Type::Str,
                    };
                    let members = items
                        .iter()
                        .filter_map(|item| match &item.kind {
                            ast::ExprKind::Int(value) => Some(nxl_core::Literal::Int(*value)),
                            ast::ExprKind::Float(value) => Some(nxl_core::Literal::Float(*value)),
                            ast::ExprKind::Bool(value) => Some(nxl_core::Literal::Bool(*value)),
                            ast::ExprKind::Str(text) => Some(nxl_core::Literal::Str(
                                text.raw
                                    .trim_start_matches('"')
                                    .trim_end_matches('"')
                                    .to_string(),
                            )),
                            _ => None,
                        })
                        .collect();
                    return Type::union(base, members);
                }
                // A constructor whose argument is a value rather than a type: the pattern a
                // string must match, the separator a string is joined with, the bounds an
                // integer stays between. `builtin` sees types, so these are read here.
                if let Some(ty) = value_argument_type(name, arguments) {
                    return ty;
                }
                // A `type` alias is expanded where it is used, with the arguments the use
                // site wrote put in place of the parameters: `Pair<Int, Str>` is the record
                // with `fst: Int` and `snd: Str`. A summary expands nothing, so a declared
                // name stays `Named` with the arguments it read.
                if let Some(expanded) = self.expand_alias(name, arguments) {
                    return expanded;
                }
                if let Some(elaborator) = self.elaborator() {
                    // A name bound to a type variable declares no shape a reader could state.
                    if let Some(Type::Variable(_)) = elaborator.env.lookup(name).cloned() {
                        return Type::Any;
                    }
                    if let Some(declared) = elaborator.env.lookup(name).cloned() {
                        return declared;
                    }
                }
                Type::Named {
                    name: name.clone(),
                    arguments: resolved,
                }
            }
            Source::Optional(inner) => Type::Optional(Box::new(self.read(inner))),
            Source::List(inner) => Type::List(Box::new(self.read(inner))),
            Source::Record { fields, rest } => {
                let mut row = Row::default();
                for field in fields {
                    match field {
                        ast::RecordTypeField::Field {
                            name, ty, default, ..
                        } => {
                            let declared = self.read(ty);
                            // A field the type gives a default may be omitted, which is what
                            // `?T` says; the option's own rendering keeps the written type.
                            let declared = match default {
                                Some(_) => Type::Optional(Box::new(declared)),
                                None => declared,
                            };
                            row.fields.insert(Label::new(name.clone()), declared);
                        }
                        ast::RecordTypeField::Abstract { .. } => {}
                        ast::RecordTypeField::Spread { .. } => {}
                    }
                }
                // `{ a: Int, ..rest }` leaves the row open. The tail is a variable of its
                // own, so what a record adds past the written fields is what its value puts
                // there, and a field a value settled is known to every read of the type. A
                // summary states the fields it read and no rest: nothing it holds reads past
                // them, and a variable it cannot solve would generalize into the reader.
                if rest.is_some()
                    && let Some(elaborator) = self.elaborator()
                {
                    row.rest = Some(Box::new(elaborator.fresh()));
                }
                Type::Record(row)
            }
            Source::Variant(members) => Type::Variant(
                members
                    .iter()
                    .map(|member| nxl_core::VariantMember {
                        name: Label::new(member.name.clone()),
                        payload: member.payload.as_ref().map(|payload| self.read(payload)),
                    })
                    .collect(),
            ),
            Source::Arrow {
                params,
                result,
                effects,
            } => {
                // A use site keeps the name a parameter was written with, which is what the
                // checker reads when it inlines an operation; a summary writes none.
                let names = self.at_use_site();
                Type::Function {
                    params: params
                        .iter()
                        .map(|(name, ty)| {
                            let name = if names { name.clone() } else { None };
                            (name, self.read(ty))
                        })
                        .collect(),
                    result: Box::new(self.read(result)),
                    effects: written_row(effects),
                }
            }
            Source::Static(inner) => self.read(inner),
            Source::Secret(inner) => {
                // The checker keeps the wrapper so it can tell a secret from the plain value;
                // a summary reads the type it wraps.
                let inner = self.read(inner);
                if self.at_use_site() {
                    Type::Secret(Box::new(inner))
                } else {
                    inner
                }
            }
            Source::Dynamic => Type::Any,
            Source::Refined { base, refinement } => {
                let base = self.read(base);
                // The refinement is a predicate over the value's text, which only the checker
                // applies; a summary keeps the base it narrows.
                if self.at_use_site() {
                    Type::Refined {
                        base: Box::new(base),
                        refinement: format_refinement(refinement),
                    }
                } else {
                    base
                }
            }
            // `type Level = 2 | 3`: a literal names a type of one value, and a union of them
            // is the type of exactly those values — the same union `Enum([…])` states.
            Source::Literal(literal) => {
                let member = literal_of_written(literal);
                Type::union(base_of_literal(&member), vec![member])
            }
            Source::Union(parts) => self.union(ty, parts),
            Source::Error => Type::Error,
        }
    }

    /// A name declared as `type` is expanded here, guarding the cycle: a name already being
    /// expanded stays a `Named` type rather than recurring. A summary has no alias to
    /// expand, so it answers `None` as well.
    fn expand_alias(&mut self, name: &str, arguments: &[ast::TypeArgument]) -> Option<Type> {
        let body = {
            let elaborator = self.elaborator()?;
            if elaborator.expanding_aliases.iter().any(|seen| seen == name) {
                return None;
            }
            let alias = elaborator.type_sources.get(name).cloned()?;
            elaborator.instantiate_alias(name, &alias, arguments)
        };
        // The name stays on the stack while the body is read: an alias that names itself is a
        // cycle, not an infinite expansion.
        self.elaborator()?.expanding_aliases.push(name.to_string());
        let expanded = self.read(&body);
        self.elaborator()?.expanding_aliases.pop();
        Some(expanded)
    }

    /// `2 | 3` is the union the values its parts name state. A part that is not a union is a
    /// mistake: a use site reports it, while a summary has no diagnostics and drops it.
    fn union(&mut self, whole: &ast::Type, parts: &[ast::Type]) -> Type {
        let mut members = Vec::new();
        let mut base = None;
        for part in parts {
            match self.read(part) {
                Type::Union {
                    base: part_base,
                    members: part_members,
                } => {
                    base = self.union_base(base, *part_base);
                    members.extend(part_members);
                }
                other => {
                    if let Some(elaborator) = self.elaborator() {
                        elaborator.error_rule(
                            Code::Type,
                            "E0440",
                            whole.span.clone(),
                            format!(
                                "a union names literals, and {other} is not one: write `2 | 3`, not `Int | 3`"
                            ),
                        );
                        base = base.or(Some(other));
                    }
                }
            }
        }
        Type::union(base.unwrap_or(Type::Any), members)
    }

    /// Which part's base a union keeps.
    ///
    /// A use site keeps the first base it reads, which is the one every member has to fit. A
    /// summary overwrites it with each part in written order, so it keeps the last.
    fn union_base(&self, base: Option<Type>, part: Type) -> Option<Type> {
        if self.at_use_site() {
            base.or(Some(part))
        } else {
            Some(part)
        }
    }
}

impl Elaborator<'_> {
    /// Converts a written type. A name the builtins do not know is an abstract type from an
    /// interface, or a type alias declared in this file; both become `Named`.
    pub fn ty(&mut self, ty: &ast::Type) -> Type {
        Reading::UseSite(self).read(ty)
    }

    /// The defaults a record type states for its fields, at every level.
    ///
    /// `Map<Str, Submodule { mode: Str = "0600" }>` declares a default for `mode`, and it
    /// lives in the *type* the source wrote rather than in a value; it is carried beside the
    /// option so the generated submodule can state it too. A field whose own record states
    /// defaults keeps them as its children, which is what a nested submodule renders from.
    pub(crate) fn record_field_defaults(
        &mut self,
        ty: &ast::Type,
    ) -> std::collections::BTreeMap<String, FieldDefault> {
        let mut defaults = std::collections::BTreeMap::new();
        let Some(record) = self.record_type(ty) else {
            return defaults;
        };
        let ast::TypeKind::Record { fields, .. } = &record.kind else {
            return defaults;
        };
        for field in fields {
            let ast::RecordTypeField::Field {
                name,
                ty: field_ty,
                default,
                ..
            } = field
            else {
                continue;
            };
            // The default's type is the one written, so `?T` is only the *omission* the
            // checker allows; the value itself is what it falls back to.
            let value = default.as_ref().map(|default| {
                let expected = self.ty(field_ty);
                self.check(default, Some(&expected))
            });
            let children = self.record_field_defaults(field_ty);
            if value.is_none() && children.is_empty() {
                continue;
            }
            defaults.insert(name.clone(), FieldDefault { value, children });
        }
        defaults
    }

    /// An alias's body with the parameters replaced by the arguments written at the use site.
    fn instantiate_alias(
        &mut self,
        _name: &str,
        alias: &AliasSource,
        arguments: &[ast::TypeArgument],
    ) -> ast::Type {
        let mut written: std::collections::BTreeMap<String, ast::Type> =
            std::collections::BTreeMap::new();
        for (parameter, argument) in alias.generics.iter().zip(arguments.iter()) {
            let ty = match argument {
                ast::TypeArgument::Type(inner) => inner.clone(),
                // `Enum([ … ])`: a constructor applied to a value. The argument is read so
                // its diagnostics are reported, and it stands for no shape here.
                ast::TypeArgument::Value(value) => {
                    let _ = self.infer(value);
                    ast::Type {
                        kind: ast::TypeKind::Dynamic,
                        span: value.span.clone(),
                    }
                }
            };
            written.insert(parameter.clone(), ty);
        }
        substitute_parameters(&alias.body, &written)
    }

    /// The record a written type denotes: the type itself, what a map or a list holds, the
    /// record a `Submodule` names, or what a type alias names.
    pub(crate) fn record_type(&self, ty: &ast::Type) -> Option<ast::Type> {
        let mut current = ty.clone();
        // One alias may name another. A cycle stops at the guard rather than looping, and the
        // shape is then unknown, which is the same as saying the type does not name one.
        for _ in 0..16 {
            match &current.kind {
                ast::TypeKind::Record { .. } => return Some(current),
                ast::TypeKind::List(inner) => current = inner.as_ref().clone(),
                ast::TypeKind::Named { name, arguments } => {
                    if name == "Submodule" {
                        match arguments.first() {
                            Some(ast::TypeArgument::Type(inner)) => current = inner.clone(),
                            _ => return None,
                        }
                    } else if let Some(source) = self.type_sources.get(name).cloned() {
                        // The parameters are put in before the shape is read: a submodule
                        // written as `Entry<T>` needs the fields the use site named.
                        let mut written: std::collections::BTreeMap<String, ast::Type> =
                            std::collections::BTreeMap::new();
                        for (parameter, argument) in source.generics.iter().zip(arguments.iter()) {
                            if let ast::TypeArgument::Type(inner) = argument {
                                written.insert(parameter.clone(), inner.clone());
                            }
                        }
                        current = substitute_parameters(&source.body, &written);
                    } else {
                        match arguments.last() {
                            Some(ast::TypeArgument::Type(inner)) => current = inner.clone(),
                            _ => return None,
                        }
                    }
                }
                _ => return None,
            }
        }
        None
    }
}

/// Replaces the parameters an alias names with the types the use site wrote. A parameter is a
/// bare name: `Pair<A, B>` writes `A`, not `A<…>`.
fn substitute_parameters(
    ty: &ast::Type,
    written: &std::collections::BTreeMap<String, ast::Type>,
) -> ast::Type {
    use ast::TypeArgument as Argument;
    use ast::TypeKind as K;
    let span = ty.span.clone();
    let kind = match &ty.kind {
        K::Named { name, arguments } => match written.get(name) {
            Some(replacement) if arguments.is_empty() => return replacement.clone(),
            _ => K::Named {
                name: name.clone(),
                arguments: arguments
                    .iter()
                    .map(|argument| match argument {
                        Argument::Type(inner) => {
                            Argument::Type(substitute_parameters(inner, written))
                        }
                        Argument::Value(value) => Argument::Value(value.clone()),
                    })
                    .collect(),
            },
        },
        K::Optional(inner) => K::Optional(Box::new(substitute_parameters(inner, written))),
        K::List(inner) => K::List(Box::new(substitute_parameters(inner, written))),
        K::Record { fields, rest } => K::Record {
            fields: fields
                .iter()
                .map(|field| match field {
                    ast::RecordTypeField::Field {
                        name,
                        ty,
                        default,
                        attrs,
                        docs,
                        span,
                    } => ast::RecordTypeField::Field {
                        name: name.clone(),
                        ty: substitute_parameters(ty, written),
                        default: default.clone(),
                        attrs: attrs.clone(),
                        docs: docs.clone(),
                        span: span.clone(),
                    },
                    other => other.clone(),
                })
                .collect(),
            rest: rest.clone(),
        },
        K::Variant(members) => K::Variant(
            members
                .iter()
                .map(|member| ast::VariantMember {
                    name: member.name.clone(),
                    payload: member
                        .payload
                        .as_ref()
                        .map(|payload| substitute_parameters(payload, written)),
                    span: member.span.clone(),
                })
                .collect(),
        ),
        K::Arrow {
            params,
            result,
            effects,
        } => K::Arrow {
            params: params
                .iter()
                .map(|(name, ty)| (name.clone(), substitute_parameters(ty, written)))
                .collect(),
            result: Box::new(substitute_parameters(result, written)),
            effects: effects.clone(),
        },
        K::Static(inner) => K::Static(Box::new(substitute_parameters(inner, written))),
        K::Secret(inner) => K::Secret(Box::new(substitute_parameters(inner, written))),
        K::Refined { base, refinement } => K::Refined {
            base: Box::new(substitute_parameters(base, written)),
            refinement: refinement.clone(),
        },
        K::Union(parts) => K::Union(
            parts
                .iter()
                .map(|part| substitute_parameters(part, written))
                .collect(),
        ),
        K::Dynamic | K::Literal(_) | K::Error => ty.kind.clone(),
    };
    ast::Type { kind, span }
}

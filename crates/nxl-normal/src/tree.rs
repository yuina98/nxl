//! The configuration tree: the shape a body normalizes to, and the walk that produces it.

use std::collections::BTreeMap;

use nxl_core::unit::{Join, Path, Priority, Segment};
use nxl_core::{Effect, EffectRow, Type};
use nxl_diagnostics::Span;
use nxl_elab::core::{Binary, ExprKind, Field, Order, Statement, TypedExpr};

use crate::merge::{is_scalar_conflict, join_conflict_message, render, sort_ordered};
use crate::substitute::{append_expressions, substitute_local, with_key_suffix};

/// A value a cell holds: the typed expression, joined with another at the same path and
/// priority.
///
/// Joining follows the shape the type states — two lists concatenate, two attribute sets
/// merge — which is the same rule Nix applies to an option, written once here so the
/// compiler can tell two scalar writes apart from two list writes.
#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub expr: TypedExpr,
    /// `emit x += v`: the write joins with what is there rather than replacing it.
    pub append: bool,
}

impl Join for Value {
    fn join(&self, other: &Value) -> Value {
        // The lattice form is not what a product is written from, so it names no path; a tree
        // joins through `joined_at`, which does.
        self.joined_at(other, &Path::default())
    }
}

impl Value {
    /// The join of two writes at one path, which a check is written under.
    pub fn joined_at(&self, other: &Value, path: &Path) -> Value {
        Value {
            expr: append_expressions(&self.expr, &other.expr, other.append, path),
            append: self.append,
        }
    }
}

/// The tree a body normalizes to, with the source position of each cell.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tree {
    /// Module-level `let` bindings: a cell may read them, so they are written out with the
    /// tree rather than dropped.
    pub lets: Vec<(Vec<String>, TypedExpr)>,
    /// The keys a dynamic segment stands for, by label: a quoted segment with an
    /// interpolation writes `${…}` in the generated set.
    pub dynamic: BTreeMap<String, TypedExpr>,
    pub cells: BTreeMap<Path, TreeCell>,
    /// Guarded writes, keyed by the condition they share. The expression is kept beside the
    /// key because the lowering needs it, and grouping only needs the key.
    pub guards: BTreeMap<String, Guard>,
    /// `emit xs += { value, id, after […] }`, by the path it writes: the entries of one list,
    /// which the partial order sorts before anything is written.
    pub ordered: BTreeMap<Path, Vec<(Order, TypedExpr)>>,
}

/// Writes that happen only under a condition the target language evaluates.
#[derive(Debug, Clone, PartialEq)]
pub struct Guard {
    pub condition: TypedExpr,
    pub tree: Tree,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TreeCell {
    pub priority: Priority,
    pub value: Value,
    pub origin: Span,
}

/// A problem normalization found, before it becomes a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    /// Two values at one path cannot be merged.
    Merge,
    /// The `before`/`after` constraints cannot be satisfied.
    Order,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub path: Path,
    pub first: Span,
    pub second: Span,
    pub message: String,
    pub kind: ConflictKind,
}

pub struct Normalized {
    pub tree: Tree,
    pub conflicts: Vec<Conflict>,
    /// Shapes the target language cannot express, with the source that asked for them.
    pub unsupported: Vec<(String, Span)>,
    /// Effects the body performed, which the caller compares against what it handles.
    pub effects: EffectRow,
}

/// How deep the compiler follows one call into another. A body that applies itself writes no
/// loop in the target language, so the walk stops and says so.
const APPLICATION_DEPTH: usize = 64;

/// Normalizes one body. `origin` is used for cells whose statement carries no span of its
/// own, such as an implicit `imports`.
pub fn normalize(statements: &[Statement], origin: &Span) -> Normalized {
    let mut normalizer = Normalizer {
        tree: Tree::default(),
        conflicts: Vec::new(),
        unsupported: Vec::new(),
        effects: EffectRow::empty(),
        top_level: true,
        applications: 0,
        depth: 0,
    };
    normalizer.statements(statements, &mut Vec::new(), origin);
    {
        // The ordered entries are sorted once the whole body has been walked: the order is a
        // fact about all of them together, not about one write.
        let ordered = std::mem::take(&mut normalizer.tree.ordered);
        for (path, entries) in ordered {
            let (sorted, cycle) = sort_ordered(entries);
            if let Some((first, second, message)) = cycle {
                normalizer.conflicts.push(Conflict {
                    path: path.clone(),
                    first,
                    second,
                    message,
                    kind: ConflictKind::Order,
                });
            }
            let items: Vec<TypedExpr> = sorted.into_iter().map(|(_, value)| value).collect();
            normalizer.tree.ordered.insert(path.clone(), Vec::new());
            normalizer.write(
                path.0.clone(),
                TypedExpr {
                    ty: Type::List(Box::new(Type::Any)),
                    kind: ExprKind::List(items),
                    effects: EffectRow::empty(),
                    span: origin.clone(),
                },
                Priority::Normal,
                true,
                origin,
            );
        }
    }
    Normalized {
        tree: normalizer.tree,
        conflicts: normalizer.conflicts,
        unsupported: normalizer.unsupported,
        effects: normalizer.effects,
    }
}

struct Normalizer {
    tree: Tree,
    conflicts: Vec<Conflict>,
    unsupported: Vec<(String, Span)>,
    effects: EffectRow,
    /// Whether the statements being walked are the body's own, whose `let`s are hoisted.
    top_level: bool,
    /// How many calls have been applied so far. Each application renames the computed keys
    /// its body wrote, so two calls with different arguments write two keys rather than one.
    applications: usize,
    /// How deeply applications are nested, so a body that applies itself is stopped rather
    /// than walked forever.
    depth: usize,
}

/// The truth of a condition the compiler can settle: a written `true` or `false`, a negation
/// of one, a comparison of two numbers or two written strings, and arithmetic over numbers.
/// A condition that reads a value is `None`, and stays a guard.
fn constant_truth(expr: &TypedExpr, lets: &[(Vec<String>, TypedExpr)]) -> Option<bool> {
    match &expr.kind {
        ExprKind::Bool(value) => Some(*value),
        // `let flag = true` above `if flag { … }`: the binding holds the value, and the
        // innermost binding of a name is the one it reads.
        ExprKind::Local { name, .. } => lets
            .iter()
            .rev()
            .find(|(names, _)| names.len() == 1 && &names[0] == name)
            .and_then(|(_, value)| constant_truth(value, lets)),
        ExprKind::Unary {
            op: nxl_elab::core::Unary::Not,
            operand,
        } => constant_truth(operand, lets).map(|value| !value),
        ExprKind::Binary { op, left, right } => {
            use nxl_elab::core::Binary as Op;
            match op {
                Op::And => match (constant_truth(left, lets), constant_truth(right, lets)) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                },
                Op::Or => match (constant_truth(left, lets), constant_truth(right, lets)) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ => None,
                },
                Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                    let ordering = match (constant_number(left), constant_number(right)) {
                        (Some(one), Some(other)) => one.partial_cmp(&other),
                        _ => match (written_text(left), written_text(right)) {
                            (Some(one), Some(other)) => Some(one.cmp(&other)),
                            _ => None,
                        },
                    }?;
                    Some(match op {
                        Op::Eq => ordering.is_eq(),
                        Op::Ne => ordering.is_ne(),
                        Op::Lt => ordering.is_lt(),
                        Op::Le => ordering.is_le(),
                        Op::Gt => ordering.is_gt(),
                        _ => ordering.is_ge(),
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// The number a written literal names.
fn constant_number(expr: &TypedExpr) -> Option<f64> {
    match &expr.kind {
        ExprKind::Int(value) => Some(*value as f64),
        ExprKind::Float(value) => Some(*value),
        ExprKind::Unary {
            op: nxl_elab::core::Unary::Neg,
            operand,
        } => constant_number(operand).map(|value| -value),
        ExprKind::Binary { op, left, right } => {
            use nxl_elab::core::Binary as Op;
            let one = constant_number(left)?;
            let other = constant_number(right)?;
            match op {
                Op::Add => Some(one + other),
                Op::Sub => Some(one - other),
                Op::Mul => Some(one * other),
                Op::Div if other != 0.0 => Some(one / other),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The text a written string holds, when no interpolation is in it.
fn written_text(expr: &TypedExpr) -> Option<String> {
    match &expr.kind {
        ExprKind::Str(parts) => parts.iter().try_fold(String::new(), |mut text, part| {
            text.push_str(part.text.as_deref()?);
            Some(text)
        }),
        _ => None,
    }
}

impl Normalizer {
    fn statements(&mut self, statements: &[Statement], prefix: &mut Vec<Segment>, origin: &Span) {
        for statement in statements {
            self.statement(statement, prefix, origin);
        }
    }

    fn statement(&mut self, statement: &Statement, prefix: &mut Vec<Segment>, origin: &Span) {
        match statement {
            Statement::Emit {
                path,
                dynamic,
                value,
                append,
                order,
                span,
            } => {
                // A key the compiler can read is written as the name it holds: two writes
                // under one system then meet one path, where the target language would keep
                // two computed keys and refuse to merge them.
                let folded = self.folded_path(path, dynamic);
                let mut full = prefix.clone();
                full.extend(folded.iter().cloned());
                // A poset entry waits beside the others of its path; the sort is what turns
                // them into one list.
                if let Some(order) = order {
                    self.tree
                        .ordered
                        .entry(Path::new(full))
                        .or_default()
                        .push((order.clone(), value.clone()));
                    let _ = span;
                    return;
                }
                self.effects = self.effects.union(&emit_effects(path));
                for (label, expression) in dynamic {
                    let still_computed = folded.iter().any(
                        |segment| matches!(segment, Segment::Dynamic(written) if written == label),
                    );
                    if still_computed {
                        self.tree.dynamic.insert(label.clone(), expression.clone());
                    }
                }
                // A write that says `lib.mkForce v` carries the priority, not the call: the
                // rendering writes the wrapper back once, and keeping it here would nest
                // two of them (`mkForce (mkForce false)`), which the target option reads as
                // a set rather than a value.
                let (value, priority) = match nxl_elab::core::priority_argument(value) {
                    Some(inner) => (inner.clone(), priority_of(value)),
                    None => (value.clone(), Priority::Normal),
                };
                self.write(full, value, priority, *append, span);
            }
            Statement::Expr(expr) => self.expression(expr, prefix, origin),
            Statement::Let {
                names, value, span, ..
            } => self.binding(names, value, span, prefix, origin),
            // A reassigned local is one more binding in the output, under the version's own
            // name: `let x__2 = …; in { … }`. What the body writes is unchanged, so the
            // statement only adds the version.
            Statement::Bind {
                target,
                value,
                span,
                ..
            } => self.binding(&[target.clone()], value, span, prefix, origin),
            // An assertion is a runtime check, so it is written where the target language
            // reads one: the module's `assertions` list.
            Statement::Assert {
                condition,
                message,
                span,
            } => {
                self.effects = self.effects.union(&EffectRow::of([Effect::Fail]));
                let entry = TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Record(vec![
                        Field {
                            name: "assertion".into(),
                            dynamic_name: None,
                            value: condition.clone(),
                            punned: false,
                        },
                        Field {
                            name: "message".into(),
                            dynamic_name: None,
                            value: message.clone().unwrap_or_else(|| TypedExpr {
                                ty: Type::Str,
                                kind: ExprKind::Str(Vec::new()),
                                effects: EffectRow::empty(),
                                span: span.clone(),
                            }),
                            punned: false,
                        },
                    ]),
                    effects: EffectRow::empty(),
                    span: span.clone(),
                };
                // Two writes at one path join, and a list joins by concatenation, so several
                // assertions in one module end up in one list.
                let list = TypedExpr {
                    ty: Type::List(Box::new(Type::Any)),
                    kind: ExprKind::List(vec![entry]),
                    effects: EffectRow::empty(),
                    span: span.clone(),
                };
                self.write(
                    vec![Segment::Name("assertions".into())],
                    list,
                    Priority::Normal,
                    false,
                    span,
                );
            }
            Statement::Opaque { span, .. } => {
                let _ = span;
            }
        }
    }

    /// One binding the body writes: `let x = value` and the version a reassignment leaves are
    /// the same statement in the target language.
    fn binding(
        &mut self,
        names: &[String],
        value: &TypedExpr,
        span: &Span,
        prefix: &mut Vec<Segment>,
        origin: &Span,
    ) {
        // A block written as a `let`'s value still holds statements, and they apply where the
        // binding is written: the value is what the block ends with.
        if let ExprKind::Block { body } = &value.kind {
            self.statements(&body.statements, prefix, origin);
            let ending = body.value.as_deref().cloned().unwrap_or(TypedExpr {
                ty: Type::Any,
                kind: ExprKind::Null,
                effects: EffectRow::empty(),
                span: span.clone(),
            });
            if self.top_level {
                self.tree.lets.push((names.to_vec(), ending));
            }
            return;
        }
        if self.top_level {
            // A body's `let` becomes a `let` in the output: a cell that reads it would
            // otherwise name a free variable. A pattern writes one statement per name, each
            // with the read that reaches it.
            self.tree.lets.push((names.to_vec(), value.clone()));
        }
    }

    /// Walks an expression looking for statements: a block holds them, and an `if` turns
    /// them into a guard when its condition is only known at evaluation time.
    fn expression(&mut self, expr: &TypedExpr, prefix: &mut Vec<Segment>, origin: &Span) {
        match &expr.kind {
            ExprKind::Block { body } => {
                self.statements(&body.statements, prefix, origin);
                // A block in statement position may end in a control expression: the lowering
                // keeps the last expression as the block's value, and for a `Unit` branch that
                // value is a statement too. A block used as a value is handled by
                // `Statement::Let`, which never comes through here.
                if let Some(value) = &body.value {
                    self.expression(value, prefix, origin);
                }
            }
            // `for p in [ … ] { … }` in a configuration body: the target language writes
            // attributes, so the loop is unrolled while compiling, one body per element.
            ExprKind::For {
                bindings,
                iterable,
                body,
            } => {
                let resolved = self.iterable(iterable);
                let Some(ExprKind::List(items)) = resolved.as_ref().map(|list| &list.kind) else {
                    self.unsupported.push((
                        "a `for` in a configuration body repeats a written list: the target \
                         language writes attributes, so the loop is unrolled"
                            .to_string(),
                        iterable.span.clone(),
                    ));
                    return;
                };
                for item in items {
                    // The element is bound once and each name the pattern binds reads its
                    // own path out of it, so the output does not repeat the record at every
                    // place the loop body names it.
                    let fresh = format!("__loop{}", self.tree.lets.len());
                    self.tree.lets.push((vec![fresh.clone()], item.clone()));
                    let element = TypedExpr {
                        ty: item.ty.clone(),
                        kind: ExprKind::Local {
                            id: nxl_core::SymbolId(0),
                            name: fresh.clone(),
                        },
                        effects: EffectRow::empty(),
                        span: item.span.clone(),
                    };
                    // A computed key is keyed by its label in the tree, and every element of
                    // one loop carries the same label: it is renamed per element, so
                    // `"${entry.name}-proxy"` writes one attribute rather than five into one.
                    let mut body: TypedExpr = body.as_ref().clone();
                    for binding in bindings {
                        let read = nxl_elab::elab::with_default(
                            nxl_elab::elab::projected(&element, &binding.path),
                            binding.default.as_deref(),
                        );
                        body = substitute_local(&body, &binding.name, &read);
                    }
                    let body = with_key_suffix(body, &format!("#{fresh}"));
                    self.expression(&body, prefix, origin);
                }
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                if let Some(decided) = constant_truth(condition, &self.tree.lets) {
                    // A condition the compiler can decide is decided here: only the branch it
                    // selects is kept, and that branch may still hold statements.
                    let taken = if decided {
                        Some(then_branch.as_ref())
                    } else {
                        else_branch.as_ref().map(|other| other.as_ref())
                    };
                    if let Some(taken) = taken {
                        self.expression(taken, prefix, origin);
                    }
                    return;
                }
                // A condition Nix evaluates later becomes a guard: the branch's cells stay
                // under the same paths, but the lowering writes them inside `mkIf`.
                let key = render(condition);
                let mut then_tree = Tree::default();
                {
                    let mut nested = Normalizer {
                        tree: std::mem::take(&mut then_tree),
                        conflicts: Vec::new(),
                        unsupported: Vec::new(),
                        effects: EffectRow::empty(),
                        // The guarded statements are the body of that branch, so their
                        // `let`s belong to it and are written inside the guard.
                        top_level: true,
                        applications: self.applications,
                        depth: self.depth,
                    };
                    nested.expression(then_branch, prefix, origin);
                    then_tree = nested.tree;
                    self.conflicts.extend(nested.conflicts);
                    self.unsupported.extend(nested.unsupported);
                    self.effects = self.effects.union(&nested.effects);
                }
                let then_condition = (**condition).clone();
                self.add_guard(key.clone(), then_condition, then_tree);
                if let Some(other) = else_branch {
                    // The `else` branch is the same guard on the opposite condition.
                    let negated = TypedExpr {
                        ty: Type::Bool,
                        kind: ExprKind::Unary {
                            op: nxl_elab::core::Unary::Not,
                            operand: Box::new((**condition).clone()),
                        },
                        effects: EffectRow::empty(),
                        span: condition.span.clone(),
                    };
                    let mut other_tree = Tree::default();
                    {
                        let mut nested = Normalizer {
                            tree: std::mem::take(&mut other_tree),
                            conflicts: Vec::new(),
                            unsupported: Vec::new(),
                            effects: EffectRow::empty(),
                            top_level: true,
                            applications: self.applications,
                            depth: self.depth,
                        };
                        nested.expression(other, prefix, origin);
                        other_tree = nested.tree;
                        self.conflicts.extend(nested.conflicts);
                        self.unsupported.extend(nested.unsupported);
                        self.effects = self.effects.union(&nested.effects);
                    }
                    self.add_guard(format!("!{key}"), negated, other_tree);
                }
            }
            // A function applied where statements go: the body it returns is the body of the
            // call, so its parameters are put in and the result is walked as statements. This
            // is what makes a module a value — `m(ctx)` places what the module writes.
            ExprKind::Call { callee, arguments } => {
                let Some(body) = self.applied(callee, arguments) else {
                    return;
                };
                if self.depth >= APPLICATION_DEPTH {
                    self.unsupported.push((
                        "a call nests deeper than the compiler follows: a body that applies \
                         itself has no written argument to stop it"
                            .to_string(),
                        expr.span.clone(),
                    ));
                    return;
                }
                self.applications += 1;
                let body = with_key_suffix(body, &format!("#apply{}", self.applications));
                self.depth += 1;
                self.expression(&body, prefix, origin);
                self.depth -= 1;
            }
            // `u1 & u2` where both sides write: the join is placing one beside the other, and
            // the cells they share merge at their path.
            ExprKind::Binary {
                op: Binary::Merge,
                left,
                right,
            } if left.ty == Type::Unit && right.ty == Type::Unit => {
                self.expression(left, prefix, origin);
                self.expression(right, prefix, origin);
            }
            _ => {}
        }
    }

    /// The body a call runs, when the callee is a written function: every parameter is put
    /// in, so what comes back is the body the call means.
    fn applied(&mut self, callee: &TypedExpr, arguments: &[TypedExpr]) -> Option<TypedExpr> {
        let callee = self.bound_value(callee, 0)?;
        let ExprKind::Lambda { params, body } = &callee.kind else {
            return None;
        };
        if params.len() != arguments.len() {
            return None;
        }
        // A record argument is a context several names read, so it is bound once and each
        // name reads the binding: the product says `__arg0.system` rather than writing the
        // record out wherever the body used a field of it.
        let mut bound = Vec::with_capacity(arguments.len());
        for argument in arguments {
            if !matches!(argument.kind, ExprKind::Record(_)) {
                bound.push(argument.clone());
                continue;
            }
            let fresh = format!("__arg{}", self.tree.lets.len());
            self.tree.lets.push((vec![fresh.clone()], argument.clone()));
            bound.push(TypedExpr {
                ty: argument.ty.clone(),
                kind: ExprKind::Local {
                    id: nxl_core::SymbolId(0),
                    name: fresh,
                },
                effects: EffectRow::empty(),
                span: argument.span.clone(),
            });
        }
        let mut applied = (**body).clone();
        for (param, argument) in params.iter().zip(&bound) {
            for binding in &param.bindings {
                let read = nxl_elab::elab::with_default(
                    nxl_elab::elab::projected(argument, &binding.path),
                    binding.default.as_deref(),
                );
                applied = substitute_local(&applied, &binding.name, &read);
            }
        }
        Some(applied)
    }

    /// The list a `for` iterates, following a name bound by a module-level `let`.
    fn iterable(&self, expr: &TypedExpr) -> Option<TypedExpr> {
        match &expr.kind {
            ExprKind::List(_) => Some(expr.clone()),
            ExprKind::Local { name, .. } => self
                .tree
                .lets
                .iter()
                .rev()
                .find(|(names, _)| names.len() == 1 && &names[0] == name)
                .and_then(|(_, value)| self.iterable(value)),
            _ => None,
        }
    }

    /// Adds a guarded subtree under `key`, joining with one already there.
    fn add_guard(&mut self, key: String, condition: TypedExpr, tree: Tree) {
        match self.tree.guards.remove(&key) {
            Some(mut existing) => {
                let mut conflicts = Vec::new();
                existing.tree.absorb(tree, &mut conflicts);
                self.conflicts.extend(conflicts);
                self.tree.guards.insert(key, existing);
            }
            None => {
                self.tree.guards.insert(key, Guard { condition, tree });
            }
        }
    }

    /// The segments of one write, with every computed key the compiler can read replaced by
    /// the name it holds. A key that stays computed is left as it is, and the lowering writes
    /// it as `${…}`.
    fn folded_path(&self, path: &[Segment], dynamic: &[(String, TypedExpr)]) -> Vec<Segment> {
        path.iter()
            .map(|segment| match segment {
                Segment::Dynamic(label) => dynamic
                    .iter()
                    .find(|(written, _)| written == label)
                    .and_then(|(_, expression)| self.key_text(expression, 0))
                    .map_or_else(|| segment.clone(), Segment::Name),
                written => written.clone(),
            })
            .collect()
    }

    /// The text a computed key names, when the compiler holds it: a written string, a name
    /// bound to one, or a field read out of a written record.
    fn key_text(&self, expression: &TypedExpr, depth: usize) -> Option<String> {
        if depth > 32 {
            return None;
        }
        let value = self.bound_value(expression, depth)?;
        match &value.kind {
            // `p.name` for an element a loop bound: the record is written, so the field is
            // one of its values.
            ExprKind::Field {
                base,
                name,
                dynamic: None,
            } => {
                let record = self.bound_value(base, depth + 1)?;
                let ExprKind::Record(fields) = &record.kind else {
                    return None;
                };
                let field = fields.iter().find(|field| field.name == *name)?;
                self.key_text(&field.value, depth + 1)
            }
            // `"vm-${host}"`: a written string whose interpolations the compiler can read is
            // the text they spell, so a check named after a host folds like any other key.
            ExprKind::Str(parts) => {
                let mut text = String::new();
                for part in parts {
                    match (&part.text, &part.value) {
                        (Some(written), _) => text.push_str(written),
                        (None, Some(value)) => text.push_str(&self.key_text(value, depth + 1)?),
                        (None, None) => return None,
                    }
                }
                Some(text)
            }
            _ => written_text(&value),
        }
    }

    /// The value a name stands for, when the body bound it: a name is read through the
    /// binding it names, innermost first.
    fn bound_value(&self, expression: &TypedExpr, depth: usize) -> Option<TypedExpr> {
        if depth > 32 {
            return None;
        }
        match &expression.kind {
            ExprKind::Local { name, .. } => self
                .tree
                .lets
                .iter()
                .rev()
                .find(|(names, _)| names.len() == 1 && &names[0] == name)
                .and_then(|(_, value)| self.bound_value(value, depth + 1)),
            _ => Some(expression.clone()),
        }
    }

    fn write(
        &mut self,
        path: Vec<Segment>,
        value: TypedExpr,
        priority: Priority,
        append: bool,
        span: &Span,
    ) {
        let path = Path::new(path);
        match self.tree.cells.get(&path) {
            None => {
                self.tree.cells.insert(
                    path.clone(),
                    TreeCell {
                        priority,
                        value: Value {
                            expr: value,
                            append,
                        },
                        origin: span.clone(),
                    },
                );
            }
            Some(existing) => {
                let incoming = Value {
                    expr: value.clone(),
                    append,
                };
                // Two writes at different priorities never meet: the higher one wins whole, and
                // only the ones at one priority are joined. `mkDefault` and `mkForce` are that
                // rule and nothing else.
                let joined = match existing.priority.cmp(&priority) {
                    std::cmp::Ordering::Less => TreeCell {
                        priority,
                        value: incoming.clone(),
                        origin: existing.origin.clone(),
                    },
                    std::cmp::Ordering::Greater => existing.clone(),
                    std::cmp::Ordering::Equal => TreeCell {
                        priority,
                        value: existing.value.joined_at(&incoming, &path),
                        origin: existing.origin.clone(),
                    },
                };
                // Two scalars written at one priority cannot both stand: the join leaves a
                // check, and two literals are reported here.
                // `emit x += v` joins on purpose, so it is not a conflict.
                if !append
                    && existing.priority == priority
                    && is_scalar_conflict(&existing.value, &incoming)
                {
                    self.conflicts.push(Conflict {
                        path: path.clone(),
                        first: existing.origin.clone(),
                        second: span.clone(),
                        message: join_conflict_message(&existing.value.expr),
                        kind: ConflictKind::Merge,
                    });
                }
                self.tree.cells.insert(path, joined);
            }
        }
    }
}

impl Tree {
    /// Joins another tree in: cells meet at the same path, guards by their condition.
    ///
    /// Two cells that meet under one condition are the same join two unguarded writes make, so
    /// a conflict between them is a conflict. `conflicts` receives the ones found here.
    pub fn absorb(&mut self, other: Tree, conflicts: &mut Vec<Conflict>) {
        for (names, value) in other.lets {
            match self
                .lets
                .iter_mut()
                .find(|(existing, _)| *existing == names)
            {
                Some(entry) => entry.1 = value,
                None => self.lets.push((names, value)),
            }
        }
        for (path, cell) in other.cells {
            match self.cells.get(&path) {
                None => {
                    self.cells.insert(path, cell);
                }
                Some(existing) => {
                    if existing.priority == cell.priority
                        && is_scalar_conflict(&existing.value, &cell.value)
                    {
                        conflicts.push(Conflict {
                            path: path.clone(),
                            first: existing.origin.clone(),
                            second: cell.origin.clone(),
                            message: join_conflict_message(&existing.value.expr),
                            kind: ConflictKind::Merge,
                        });
                    }
                    let joined = match existing.priority.cmp(&cell.priority) {
                        std::cmp::Ordering::Less => cell.clone(),
                        std::cmp::Ordering::Greater => existing.clone(),
                        std::cmp::Ordering::Equal => TreeCell {
                            priority: cell.priority,
                            value: existing.value.joined_at(&cell.value, &path),
                            origin: existing.origin.clone(),
                        },
                    };
                    self.cells.insert(path, joined);
                }
            }
        }
        for (condition, guard) in other.guards {
            match self.guards.remove(&condition) {
                None => {
                    self.guards.insert(condition, guard);
                }
                Some(mut existing) => {
                    existing.tree.absorb(guard.tree, conflicts);
                    self.guards.insert(condition, existing);
                }
            }
        }
    }
}

/// The priority a write carries: `lib.mkForce` wins, `lib.mkDefault` yields, everything else
/// is normal.
fn priority_of(value: &TypedExpr) -> Priority {
    match nxl_elab::core::priority_call(value) {
        Some("mkForce") => Priority::Force,
        Some("mkDefault") => Priority::Default,
        _ => Priority::Normal,
    }
}

/// Which handler an emit belongs to, read from its path.
fn emit_effects(path: &[Segment]) -> EffectRow {
    match path.first() {
        Some(Segment::Name(name)) if name == "build" => EffectRow::of([Effect::Build]),
        _ => EffectRow::of([Effect::Config]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nxl_core::Type;

    fn expr(kind: ExprKind, ty: Type) -> TypedExpr {
        TypedExpr {
            ty,
            kind,
            effects: EffectRow::empty(),
            span: Span::builtin(),
        }
    }

    fn emit(path: &[&str], value: TypedExpr) -> Statement {
        Statement::Emit {
            append: false,
            order: None,
            path: path
                .iter()
                .map(|name| Segment::Name((*name).to_string()))
                .collect(),
            dynamic: Vec::new(),
            value,
            span: Span::builtin(),
        }
    }

    fn int(value: i64) -> TypedExpr {
        expr(ExprKind::Int(value), Type::Int)
    }

    #[test]
    fn writes_land_at_their_path() {
        let normalized = normalize(&[emit(&["services", "port"], int(1))], &Span::builtin());
        assert_eq!(normalized.tree.cells.len(), 1);
        assert!(normalized.effects.contains(Effect::Config));
    }

    /// A write whose one segment is computed, under the label the path uses for it.
    fn computed(path: &[&str], label: &str, key: TypedExpr, value: TypedExpr) -> Statement {
        let mut segments: Vec<Segment> = path
            .iter()
            .map(|name| Segment::Name((*name).to_string()))
            .collect();
        segments.push(Segment::Dynamic(label.to_string()));
        Statement::Emit {
            append: false,
            order: None,
            path: segments,
            dynamic: vec![(label.to_string(), key)],
            value,
            span: Span::builtin(),
        }
    }

    fn text(value: &str) -> TypedExpr {
        expr(
            ExprKind::Str(vec![nxl_elab::core::Part {
                text: Some(value.to_string()),
                value: None,
            }]),
            Type::Str,
        )
    }

    /// A name the body bound, written the way the elaborator writes one.
    fn named(name: &str, ty: Type) -> TypedExpr {
        expr(
            ExprKind::Local {
                id: nxl_core::SymbolId(0),
                name: name.to_string(),
            },
            ty,
        )
    }

    #[test]
    fn a_key_read_from_a_binding_is_the_name_it_holds() {
        let binding = Statement::Let {
            names: vec!["sys".into()],
            ty: Type::Str,
            value: text("x86_64-linux"),
            span: Span::builtin(),
        };
        let normalized = normalize(
            &[
                binding,
                computed(&["packages"], "k0", named("sys", Type::Str), int(1)),
                computed(&["packages"], "k1", named("sys", Type::Str), int(2)),
            ],
            &Span::builtin(),
        );
        // Two writes under one name meet one cell, and no computed key is left.
        assert_eq!(normalized.tree.cells.len(), 1);
        assert!(normalized.tree.dynamic.is_empty());
        let path = normalized.tree.cells.keys().next().unwrap();
        assert_eq!(path.0.last(), Some(&Segment::Name("x86_64-linux".into())));
    }

    #[test]
    fn a_key_the_compiler_cannot_read_stays_computed() {
        let read = expr(
            ExprKind::Field {
                base: Box::new(expr(ExprKind::Ambient("config".into()), Type::Any)),
                name: "name".into(),
                dynamic: None,
            },
            Type::Str,
        );
        let normalized = normalize(
            &[computed(&["services"], "k0", read, int(1))],
            &Span::builtin(),
        );
        assert!(normalized.tree.cells.keys().next().unwrap().is_dynamic());
        assert_eq!(normalized.tree.dynamic.len(), 1);
    }

    #[test]
    fn order_does_not_matter() {
        let one = normalize(
            &[emit(&["a"], int(1)), emit(&["b"], int(2))],
            &Span::builtin(),
        );
        let other = normalize(
            &[emit(&["b"], int(2)), emit(&["a"], int(1))],
            &Span::builtin(),
        );
        assert_eq!(one.tree.cells, other.tree.cells);
    }

    #[test]
    fn a_forced_write_wins() {
        let forced = expr(
            ExprKind::Call {
                callee: Box::new(expr(
                    ExprKind::Field {
                        base: Box::new(expr(ExprKind::Ambient("lib".into()), Type::Any)),
                        name: "mkForce".into(),
                        dynamic: None,
                    },
                    Type::Any,
                )),
                arguments: vec![int(9)],
            },
            Type::Any,
        );
        let normalized = normalize(
            &[emit(&["x"], int(1)), emit(&["x"], forced)],
            &Span::builtin(),
        );
        let cell = normalized.tree.cells.values().next().unwrap();
        assert_eq!(cell.priority, Priority::Force);
        // The wrapper is the priority, not the value: the rendering writes it back once.
        assert!(matches!(cell.value.expr.kind, ExprKind::Int(9)));
    }

    #[test]
    fn two_lists_concatenate() {
        let list = |items: Vec<i64>| {
            expr(
                ExprKind::List(items.into_iter().map(int).collect()),
                Type::List(Box::new(Type::Int)),
            )
        };
        let normalized = normalize(
            &[emit(&["xs"], list(vec![1])), emit(&["xs"], list(vec![2]))],
            &Span::builtin(),
        );
        let cell = normalized.tree.cells.values().next().unwrap();
        match &cell.value.expr.kind {
            ExprKind::List(items) => assert_eq!(items.len(), 2),
            other => panic!("expected a list, got {other:?}"),
        }
    }

    #[test]
    fn two_attributes_merge_their_fields() {
        let record = |name: &str| {
            expr(
                ExprKind::Record(vec![nxl_elab::core::Field {
                    name: name.into(),
                    dynamic_name: None,
                    value: int(1),
                    punned: false,
                }]),
                Type::Any,
            )
        };
        let normalized = normalize(
            &[emit(&["r"], record("a")), emit(&["r"], record("b"))],
            &Span::builtin(),
        );
        let cell = normalized.tree.cells.values().next().unwrap();
        match &cell.value.expr.kind {
            ExprKind::Record(fields) => assert_eq!(fields.len(), 2),
            other => panic!("expected a record, got {other:?}"),
        }
    }

    #[test]
    fn two_scalars_at_one_priority_conflict() {
        let normalized = normalize(
            &[emit(&["x"], int(1)), emit(&["x"], int(2))],
            &Span::builtin(),
        );
        assert_eq!(normalized.conflicts.len(), 1, "{:?}", normalized.conflicts);
    }

    #[test]
    fn two_equal_scalars_at_one_priority_are_one_write() {
        let normalized = normalize(
            &[emit(&["x"], int(1)), emit(&["x"], int(1))],
            &Span::builtin(),
        );
        assert!(
            normalized.conflicts.is_empty(),
            "{:?}",
            normalized.conflicts
        );
        let cell = normalized.tree.cells.values().next().unwrap();
        assert!(matches!(cell.value.expr.kind, ExprKind::Int(1)));
    }

    #[test]
    fn a_scalar_pair_the_compiler_cannot_compare_leaves_a_check() {
        let normalized = normalize(
            &[
                emit(&["m", "x"], int(1)),
                emit(&["m", "x"], named("n", Type::Int)),
            ],
            &Span::builtin(),
        );
        assert!(
            normalized.conflicts.is_empty(),
            "{:?}",
            normalized.conflicts
        );
        let cell = normalized.tree.cells.values().next().unwrap();
        match &cell.value.expr.kind {
            ExprKind::Check { message, .. } => {
                assert!(message.starts_with("m.x: "), "{message}");
            }
            other => panic!("expected a runtime check, got {other:?}"),
        }
    }

    #[test]
    fn a_check_is_written_whichever_order_the_two_writes_come_in() {
        let first = named("n", Type::Int);
        let one = normalize(
            &[emit(&["x"], int(1)), emit(&["x"], first.clone())],
            &Span::builtin(),
        );
        let other = normalize(
            &[emit(&["x"], first), emit(&["x"], int(1))],
            &Span::builtin(),
        );
        // Neither order keeps one value and drops the other: both keep both, to be compared
        // where the product runs.
        for normalized in [one, other] {
            let cell = normalized.tree.cells.values().next().unwrap();
            assert!(
                matches!(cell.value.expr.kind, ExprKind::Check { .. }),
                "{:?}",
                cell.value.expr.kind
            );
        }
    }

    #[test]
    fn a_control_expression_in_a_block_tail_is_a_statement() {
        // An `if` branch whose block holds only another `if`: the lowering keeps the inner
        // expression as the block's value, and a `Unit` branch has to keep it as a statement.
        let inner = expr(
            ExprKind::If {
                condition: Box::new(expr(ExprKind::Bool(true), Type::Bool)),
                then_branch: Box::new(expr(
                    ExprKind::Block {
                        body: Box::new(nxl_elab::core::TypedBlock {
                            statements: vec![emit(&["x"], int(1))],
                            value: None,
                        }),
                    },
                    Type::Unit,
                )),
                else_branch: None,
            },
            Type::Unit,
        );
        let outer = expr(
            ExprKind::If {
                condition: Box::new(expr(ExprKind::Bool(true), Type::Bool)),
                then_branch: Box::new(expr(
                    ExprKind::Block {
                        body: Box::new(nxl_elab::core::TypedBlock {
                            statements: Vec::new(),
                            value: Some(Box::new(inner)),
                        }),
                    },
                    Type::Unit,
                )),
                else_branch: None,
            },
            Type::Unit,
        );
        let normalized = normalize(&[Statement::Expr(outer)], &Span::builtin());
        assert_eq!(normalized.tree.cells.len(), 1, "{:?}", normalized.tree);
    }

    #[test]
    fn two_guarded_scalars_at_one_priority_conflict() {
        let branch = |value: i64| {
            expr(
                ExprKind::If {
                    condition: Box::new(expr(ExprKind::Ambient("cfg.enable".into()), Type::Any)),
                    then_branch: Box::new(expr(
                        ExprKind::Block {
                            body: Box::new(nxl_elab::core::TypedBlock {
                                statements: vec![emit(&["x"], int(value))],
                                value: None,
                            }),
                        },
                        Type::Unit,
                    )),
                    else_branch: None,
                },
                Type::Unit,
            )
        };
        let normalized = normalize(
            &[Statement::Expr(branch(1)), Statement::Expr(branch(2))],
            &Span::builtin(),
        );
        assert_eq!(normalized.conflicts.len(), 1, "{:?}", normalized.conflicts);
    }

    #[test]
    fn a_dynamic_condition_becomes_a_guard() {
        let condition = expr(ExprKind::Ambient("cfg.enable".into()), Type::Any);
        let then_branch = expr(
            ExprKind::Block {
                body: Box::new(nxl_elab::core::TypedBlock {
                    statements: vec![emit(&["x"], int(1))],
                    value: None,
                }),
            },
            Type::Unit,
        );
        let branch = expr(
            ExprKind::If {
                condition: Box::new(condition),
                then_branch: Box::new(then_branch),
                else_branch: None,
            },
            Type::Unit,
        );
        let normalized = normalize(&[Statement::Expr(branch)], &Span::builtin());
        assert_eq!(normalized.tree.guards.len(), 1);
        let guard = normalized.tree.guards.values().next().unwrap();
        assert_eq!(guard.tree.cells.len(), 1);
    }

    #[test]
    fn a_static_condition_is_decided_here() {
        let branch = |value: bool| {
            expr(
                ExprKind::If {
                    condition: Box::new(expr(ExprKind::Bool(value), Type::Bool)),
                    then_branch: Box::new(expr(
                        ExprKind::Block {
                            body: Box::new(nxl_elab::core::TypedBlock {
                                statements: vec![emit(&["then"], int(1))],
                                value: None,
                            }),
                        },
                        Type::Unit,
                    )),
                    else_branch: Some(Box::new(expr(
                        ExprKind::Block {
                            body: Box::new(nxl_elab::core::TypedBlock {
                                statements: vec![emit(&["else"], int(2))],
                                value: None,
                            }),
                        },
                        Type::Unit,
                    ))),
                },
                Type::Unit,
            )
        };
        let normalized = normalize(&[Statement::Expr(branch(true))], &Span::builtin());
        assert!(normalized.tree.guards.is_empty());
        assert_eq!(normalized.tree.cells.len(), 1);
    }

    #[test]
    fn build_emits_belong_to_the_build_handler() {
        let normalized = normalize(&[emit(&["build", "patches"], int(1))], &Span::builtin());
        assert!(normalized.effects.contains(Effect::Build));
        assert!(!normalized.effects.contains(Effect::Config));
    }
}

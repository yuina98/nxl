//! `interface` adaptation: the adapter record's shape and the operation inlined for it.
//!
//! The interface states what a host must provide; binding it substitutes the host's type for
//! the generic parameter, so an operation is inlined at the call site with that substitution.

use super::module::render_path;
use super::*;

impl Elaborator<'_> {
    /// The record type an interface denotes: its operations as fields.
    pub(crate) fn interface_type(&self, interface: &crate::Interface) -> Type {
        let mut row = nxl_core::Row::default();
        for (name, ty) in &interface.operations {
            row.fields
                .insert(nxl_core::Label::new(name.clone()), ty.clone());
        }
        Type::Record(row)
    }

    /// Checks a record against an interface, reporting each member that is missing or has the
    /// wrong type.
    pub(crate) fn check_adapter(
        &mut self,
        name: &str,
        interface: &crate::Interface,
        value: &ast::Expr,
    ) {
        let ast::ExprKind::Record(record) = &value.kind else {
            let message = format!("an implementation of `{name}` must be a record");
            self.error(Code::Structure, value.span.clone(), message);
            return;
        };
        let mut operations = std::collections::BTreeMap::new();
        let mut abstract_members = Vec::new();
        for entry in &record.entries {
            match &entry.key {
                ast::RecordKey::Type(type_name) => abstract_members.push(type_name.clone()),
                ast::RecordKey::Path(path) => {
                    let key = render_path(path);
                    let ty = match &entry.value {
                        ast::RecordValue::Expr(expr) => {
                            let value = self.infer(expr);
                            self.require_declared_row(interface, &key, &value, &entry.span);
                            value.ty
                        }
                        ast::RecordValue::Punned(_) => Type::Any,
                        ast::RecordValue::Type(_) => continue,
                    };
                    operations.insert(key, ty);
                }
            }
        }
        for problem in crate::resolve::satisfies(interface, &operations, &abstract_members) {
            let message = format!("`{name}` is not satisfied: {problem}");
            self.error(Code::Structure, value.span.clone(), message);
        }
    }

    /// An operation's row is the bound a call site relies on, and the adapter's body is what
    /// every call site inlines, so the comparison happens where the adapter is written: an
    /// effect the signature does not name could not be handled at any call. A body that
    /// performs less than the row is the subtype the row allows — a no-op implementation is
    /// exactly what a test supplies — so it is accepted without a word. `! Empty` is the
    /// empty bound, so every effect is beyond it.
    fn require_declared_row(
        &mut self,
        interface: &crate::Interface,
        operation: &str,
        value: &TypedExpr,
        span: &Span,
    ) {
        let Some(Type::Function {
            effects: declared, ..
        }) = interface.operations.get(operation)
        else {
            return;
        };
        if !declared.states_bound() {
            return;
        }
        // A lambda's effects sit in the type of the function it is; a value that calls
        // something performs what the call performs, and both are the implementation.
        let mut performed = value.effects.clone();
        if let Type::Function { effects, .. } = &value.ty {
            performed = performed.union(effects);
        }
        let beyond = performed.beyond(declared);
        if beyond.is_empty() {
            return;
        }
        let names = EffectRow::of(beyond).written();
        let message = format!(
            "`{operation}` is declared `! {}`, and this implementation performs {names}",
            declared.written()
        );
        self.error_rule(Code::Effect, "E0447", span.clone(), message);
    }

    /// The value a call produces, when a statement list can take the writes its body
    /// performs. `None` means `expr` is something else, and the caller reads it as the
    /// expression it is.
    pub(crate) fn inline_operation(
        &mut self,
        expr: &ast::Expr,
        out: &mut Vec<Statement>,
    ) -> Option<TypedExpr> {
        let ast::ExprKind::Call { callee, arguments } = &expr.kind else {
            return None;
        };
        if let Some(value) = self.inline_adapter_operation(callee, arguments, &expr.span, out) {
            return Some(value);
        }
        self.inline_writer_call(callee, arguments, &expr.span, out)
    }

    /// Inlines an operation of an adapter named by a generic parameter.
    ///
    /// The arguments are elaborated here, the parameters are substituted by them, and the
    /// operation's body is elaborated into `out` — so its `emit`s become this module's
    /// statements. The value is what the body ends with. `None` means the callee does not
    /// name an operation of an adapter bound here.
    pub(crate) fn inline_adapter_operation(
        &mut self,
        callee: &ast::Expr,
        arguments: &[ast::Expr],
        span: &Span,
        out: &mut Vec<Statement>,
    ) -> Option<TypedExpr> {
        let ast::ExprKind::Field { base, segment } = &callee.kind else {
            return None;
        };
        let (ast::ExprKind::Name(generic), ast::Segment::Name(operation)) = (&base.kind, segment)
        else {
            return None;
        };
        let Some(adapter) = self.adapter_bindings.get(generic).cloned() else {
            return None;
        };
        let Some(ast::Expr {
            kind: ast::ExprKind::Lambda(lambda),
            ..
        }) = adapter.fields.get(operation)
        else {
            return None;
        };
        // `emit Host.op(…)` is one statement, not a partially applied function: the operation
        // takes the parameters its adapter writes, and the call has to supply all of them.
        if arguments.len() != lambda.params.len() {
            let message = format!(
                "this call passes {} argument(s) but `{operation}` takes {}",
                arguments.len(),
                lambda.params.len()
            );
            self.error(Code::Type, span.clone(), message);
            return Some(TypedExpr {
                ty: Type::Error,
                kind: ExprKind::Error,
                effects: EffectRow::empty(),
                span: span.clone(),
            });
        }
        // The interface says what each parameter must be, even when the body ignores it, so
        // the argument is checked against the signature with the adapter's concrete `type`
        // members substituted.
        let operation_ty = adapter.signatures.get(operation).cloned();
        let expected: Vec<Option<Type>> = (0..lambda.params.len())
            .map(|index| self.adapter_parameter(operation_ty.as_ref(), index, &adapter.types))
            .collect();
        Some(self.inline_lambda(lambda, arguments, &expected, span, out))
    }

    /// Inlines a lambda's body at a call site, with the arguments substituted for its
    /// parameters.
    ///
    /// The arguments are expressions of the call site; they are substituted for the
    /// parameters, not evaluated into a value first, so an `emit` in the body writes the
    /// caller's expression. `expected` says what each parameter's type lets its argument be
    /// checked against; a position the caller knows nothing about is `None`.
    pub(crate) fn inline_lambda(
        &mut self,
        lambda: &ast::LambdaExpr,
        arguments: &[ast::Expr],
        expected: &[Option<Type>],
        span: &Span,
        out: &mut Vec<Statement>,
    ) -> TypedExpr {
        let mut substituted: Vec<(usize, String, ast::Expr)> = Vec::new();
        for (index, (param, argument)) in lambda.params.iter().zip(arguments.iter()).enumerate() {
            if let ast::Pattern::Ident { name, .. } = &param.pattern {
                substituted.push((index, name.clone(), argument.clone()));
            }
        }
        // The parameters are bound for the body alone: a substitution is not a scope, so the
        // ones it installs are put back afterwards, or a `let` or option of the caller that
        // shares a parameter's name would read the argument the call supplied.
        let restored: Vec<(String, Option<TypedExpr>)> = substituted
            .iter()
            .map(|(_, name, _)| (name.clone(), self.env.substitute_of(name)))
            .collect();
        self.env.push();
        for (index, name, argument) in substituted {
            let value = self.infer(&argument);
            if let Some(Some(expected)) = expected.get(index) {
                let expected = expected.clone();
                self.require(&value, &expected);
            }
            self.env.bind(name.clone(), value.ty.clone());
            self.env.substitute(name, value);
        }
        let body = &*lambda.body;
        let value = match &body.kind {
            ast::ExprKind::Block(block) => {
                self.body(&block.items, out);
                match &block.tail {
                    Some(tail) => self.infer(tail),
                    // A body with no tail writes and produces nothing; `null` is the value
                    // the target language has for that, and it is what a block value is.
                    None => TypedExpr {
                        ty: Type::Unit,
                        kind: ExprKind::Null,
                        effects: EffectRow::empty(),
                        span: span.clone(),
                    },
                }
            }
            _ => self.infer(body),
        };
        self.env.pop();
        for (name, value) in restored {
            match value {
                Some(value) => self.env.substitute(name, value),
                None => self.env.forget_substitute(&name),
            }
        }
        value
    }

    /// The adapter and operation a callee names, when it names an operation of an adapter
    /// bound here. The call sites that have a statement list inline it; every other call
    /// reaching `call` is a value position and is reported.
    pub(crate) fn adapter_operation(&self, callee: &ast::Expr) -> Option<(String, String)> {
        let ast::ExprKind::Field { base, segment } = &callee.kind else {
            return None;
        };
        let (ast::ExprKind::Name(generic), ast::Segment::Name(operation)) = (&base.kind, segment)
        else {
            return None;
        };
        let adapter = self.adapter_bindings.get(generic)?;
        if !matches!(
            adapter.fields.get(operation)?.kind,
            ast::ExprKind::Lambda(_)
        ) {
            return None;
        }
        Some((generic.clone(), operation.clone()))
    }

    /// Reads `let Name: Interface = { … }` as an adapter and binds it, so a call on one of
    /// its operations is inlined where it stands. Returns the interface's record type when
    /// the annotation names one, so the caller writes no binding: the record holds
    /// compile-time operations, which a product cannot carry.
    pub(crate) fn adapter_let(&mut self, let_item: &ast::LetItem) -> Option<Type> {
        let ast::Type {
            kind: ast::TypeKind::Named { name, arguments },
            ..
        } = let_item.ty.as_ref()?
        else {
            return None;
        };
        if !arguments.is_empty() {
            return None;
        }
        let interface = self.world.interface(name)?.clone();
        self.check_adapter(name, &interface, &let_item.value);
        let ast::ExprKind::Record(record) = &let_item.value.kind else {
            return None;
        };
        let mut fields = std::collections::BTreeMap::new();
        let mut types = std::collections::BTreeMap::new();
        for entry in &record.entries {
            match (&entry.key, &entry.value) {
                (ast::RecordKey::Path(path), ast::RecordValue::Expr(value)) => {
                    if let [ast::Segment::Name(field)] = path.as_slice() {
                        fields.insert(field.clone(), value.clone());
                    }
                }
                (ast::RecordKey::Type(type_name), ast::RecordValue::Type(ty)) => {
                    types.insert(type_name.clone(), ty.clone());
                }
                _ => {}
            }
        }
        let adapter = crate::resolve::Adapter {
            fields,
            types,
            interface: name.clone(),
            signatures: interface.operations.clone(),
            file: std::sync::Arc::new(self.file.clone()),
            source: std::path::PathBuf::new(),
        };
        for bound in pattern_names(&let_item.pattern) {
            self.adapter_bindings.insert(bound.clone(), adapter.clone());
            self.compile_only_adapters.insert(bound);
        }
        Some(self.interface_type(&interface))
    }

    /// What an inlined call's argument at `index` must be. `None` means the signature or the
    /// concrete type is not known, so the argument is left unchecked rather than guessed at.
    pub(crate) fn adapter_parameter(
        &mut self,
        operation: Option<&Type>,
        index: usize,
        types: &std::collections::BTreeMap<String, ast::Type>,
    ) -> Option<Type> {
        let Type::Function { params, .. } = operation? else {
            return None;
        };
        let (_, ty) = params.get(index)?;
        self.substituted_type(ty, types)
    }

    /// A signature type with the interface's abstract members replaced by the adapter's
    /// concrete types.
    pub(crate) fn substituted_type(
        &mut self,
        ty: &Type,
        types: &std::collections::BTreeMap<String, ast::Type>,
    ) -> Option<Type> {
        match ty {
            Type::Named { name, .. } => {
                // An abstract member the adapter does not name stays unchecked: its
                // concrete type is not known here, and guessing one would invent an error.
                let concrete = types.get(name)?;
                Some(self.ty(concrete))
            }
            Type::List(inner) => Some(Type::List(Box::new(self.substituted_type(inner, types)?))),
            Type::Optional(inner) => Some(Type::Optional(Box::new(
                self.substituted_type(inner, types)?,
            ))),
            Type::Map { key, val } => Some(Type::Map {
                key: key.clone(),
                val: Box::new(self.substituted_type(val, types)?),
            }),
            Type::Function {
                params,
                result,
                effects,
            } => {
                let mut substituted = Vec::with_capacity(params.len());
                for (name, ty) in params {
                    substituted.push((name.clone(), self.substituted_type(ty, types)?));
                }
                Some(Type::Function {
                    params: substituted,
                    result: Box::new(self.substituted_type(result, types)?),
                    effects: effects.clone(),
                })
            }
            Type::Record(row) => {
                let mut fields = std::collections::BTreeMap::new();
                for (label, ty) in &row.fields {
                    fields.insert(label.clone(), self.substituted_type(ty, types)?);
                }
                let rest = match &row.rest {
                    Some(inner) => Some(Box::new(self.substituted_type(inner, types)?)),
                    None => None,
                };
                Some(Type::Record(Row { fields, rest }))
            }
            Type::Variant(members) => {
                let mut substituted = Vec::with_capacity(members.len());
                for member in members {
                    let payload = match &member.payload {
                        Some(ty) => Some(self.substituted_type(ty, types)?),
                        None => None,
                    };
                    substituted.push(nxl_core::VariantMember {
                        name: member.name.clone(),
                        payload,
                    });
                }
                Some(Type::Variant(substituted))
            }
            other => Some(other.clone()),
        }
    }

    /// Records that a generic parameter names an adapter, which is what makes a call on it
    /// at the use site inline.
    pub(crate) fn bind_adapter(&mut self, generic: &str, name: &str) {
        if let Some(adapter) = self.world.adapters.get(name).cloned() {
            self.adapter_bindings.insert(generic.to_string(), adapter);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use nxl_syntax::{lower, parse};

    use super::*;
    use crate::TopItem;

    fn elaborate(source: &str) -> (Vec<TopItem>, Vec<String>) {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
        let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("test.nxl")));
        let tree = Arc::new(lowered.file);
        let world = World::build(tree.clone(), Path::new("test.nxl"), &crate::NoFiles);
        let elaborated = crate::elaborate(
            &tree,
            Path::new("test.nxl"),
            &crate::Summary::default(),
            &world,
            &nxl_lock::Lockfile::default(),
        );
        let messages = elaborated
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.render(source))
            .collect();
        (elaborated.items, messages)
    }

    /// The paths the emitted statements of one module write, as `a.b`.
    fn emitted(module: &CoreModule) -> Vec<String> {
        module
            .statements
            .iter()
            .filter_map(|statement| match statement {
                Statement::Emit { path, .. } => Some(
                    path.iter()
                        .map(|segment| match segment {
                            nxl_core::unit::Segment::Name(name) => name.clone(),
                            _ => "?".to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join("."),
                ),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_operation_called_as_a_lets_value_is_inlined_where_the_let_stands() {
        let (items, messages) = elaborate(
            r#"
interface H { op: (x: Int) -> Str }
module(config, lib, ...) demo {
  let A: H = {
    op = x => {
      emit t.x = x
      "done"
    }
  }
  let r = A.op(1)
  emit t.r = r
}
"#,
        );
        assert!(messages.is_empty(), "unexpected diagnostics: {messages:#?}");
        let Some(TopItem::Module(module)) =
            items.iter().find(|item| matches!(item, TopItem::Module(_)))
        else {
            panic!("the file holds a module");
        };
        assert_eq!(emitted(module), ["t.x", "t.r"]);
        // The adapter is compile-time only: nothing in the product names it.
        assert!(
            !module.statements.iter().any(
                |statement| matches!(statement, Statement::Let { names, .. } if names == &["A"])
            )
        );
    }

    #[test]
    fn a_file_level_adapter_is_a_value_the_product_binds() {
        // The record a file-level `let` explains is written out, so reading it is reading a
        // value rather than naming a binding that does not exist.
        let (_, messages) = elaborate(
            r#"
interface H { op: (x: Int) -> Str }
let A: H = { op = x => "done" }
{ handler = A }
"#,
        );
        assert!(messages.is_empty(), "unexpected diagnostics: {messages:#?}");
    }

    #[test]
    fn a_module_level_adapter_is_not_a_value() {
        let (_, messages) = elaborate(
            r#"
interface H { op: (x: Int) -> Str }
module(config, lib, ...) demo {
  let A: H = { op = x => "done" }
  emit t.handler = A
}
"#,
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("E1") && message.contains("is an adapter")),
            "expected the record to be reported: {messages:#?}"
        );
    }

    #[test]
    fn an_operation_parameter_does_not_shadow_a_local_of_the_same_name() {
        // The argument is substituted for the parameter for the body's sake alone: a `let`
        // written after the call that happens to share the name keeps its own value.
        let (items, messages) = elaborate(
            r#"
interface H { op: (x: Int) -> Str }
module(config, lib, ...) demo {
  let A: H = {
    op = x => {
      emit t.x = x
      "done"
    }
  }
  let r = A.op(1)
  let x = 7
  emit t.r = r
  emit t.v = x
}
"#,
        );
        assert!(messages.is_empty(), "unexpected diagnostics: {messages:#?}");
        let Some(TopItem::Module(module)) =
            items.iter().find(|item| matches!(item, TopItem::Module(_)))
        else {
            panic!("the file holds a module");
        };
        let written = module
            .statements
            .iter()
            .find_map(|statement| match statement {
                Statement::Emit { path, value, .. }
                    if path
                        == &[
                            nxl_core::unit::Segment::Name("t".into()),
                            nxl_core::unit::Segment::Name("v".into()),
                        ] =>
                {
                    Some(value)
                }
                _ => None,
            })
            .expect("the write of `t.v`");
        assert!(
            matches!(&written.kind, ExprKind::Local { name, .. } if name == "x"),
            "`t.v` reads the local, not the argument: {:?}",
            written.kind
        );
    }

    #[test]
    fn an_operation_that_performs_an_effect_its_row_leaves_out_is_reported() {
        // The adapter's body is what every call site inlines, so an effect the signature does
        // not name could not be handled anywhere.
        let (_, messages) = elaborate(
            r#"
interface H { op: (x: Int) -> Unit ! Config }
let A: H = {
  op = x => {
    assert x > 0 else "positive"
  }
}
"#,
        );
        assert!(
            messages.iter().any(|message| message.contains("E0447")
                && message.contains("`op` is declared `! Config`")
                && message.contains("performs Fail")),
            "expected the row to be compared with the body in {messages:#?}"
        );
    }

    #[test]
    fn an_operation_purer_than_its_row_is_accepted() {
        // A `! Config` operation implemented without writing anything is the mock a test
        // supplies: the row is an upper bound, so the body is the subtype it allows.
        let (_, messages) = elaborate(
            r#"
interface H { op: (x: Int) -> Int ! Config }
let A: H = { op = x => x + 1 }
"#,
        );
        assert!(messages.is_empty(), "unexpected diagnostics: {messages:#?}");
    }

    #[test]
    fn an_operation_inside_a_value_position_is_reported() {
        let (_, messages) = elaborate(
            r#"
interface H { op: (x: Int) -> Str }
let A: H = {
  op = x => {
    emit t.x = x
    "done"
  }
}
module(config, lib, ...) demo {
  emit t.r = [ A.op(1) ]
}
"#,
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("E0447") && message.contains("`op`")),
            "expected the operation to be named in {messages:#?}"
        );
    }
}

//! A value-level function that writes configuration.
//!
//! `let hostName: (name: Str) -> Unit ! Config = name => { emit networking.hostName = name }`
//! is a legitimate value: its effect row says what a call of it does, which is what the
//! annotation `! Config` is for. The target language has no configuration tree inside a
//! function body, so the writes cannot stay there — the call is inlined where a statement
//! list takes them, exactly as a call on an adapter operation is. A call in a value position
//! has no such list and is reported, because dropping the writes is the one thing this
//! compiler must not do.

use super::*;

impl Elaborator<'_> {
    /// Records `name` as writing configuration, when the type it was bound to says so and the
    /// value is a lambda the compiler can inline. The binding's identity is the key, so a
    /// second `let` of the same name does not answer for the first. Answers whether the name
    /// was recorded, which is what says the product writes no binding for it.
    pub(crate) fn bind_writer(&mut self, name: &str, ty: &Type, value: &ast::Expr) -> bool {
        // The type is what says the call writes, and writing is all it may say: a row with
        // another effect in it is a call the body has to handle, which `call` reports.
        let effects = match self.zonk(ty) {
            Type::Function { effects, .. } => effects,
            _ => return false,
        };
        if !effects.contains(Effect::Config)
            || effects
                .effects()
                .iter()
                .any(|effect| *effect != Effect::Config)
        {
            return false;
        }
        let body = match &value.kind {
            ast::ExprKind::Lambda(lambda) => lambda.clone(),
            // A name bound to another writer is the same function under another name.
            ast::ExprKind::Name(_) => match self.writer_at(value) {
                Some(lambda) => lambda,
                None => return false,
            },
            _ => return false,
        };
        // The write is placed by substituting the arguments for the parameters, which needs
        // each parameter to be one name. A destructuring parameter is reduced where the call
        // stands by the pass that writes the configuration, which binds every name a pattern
        // reads; inlining here would have to repeat that.
        if !body
            .params
            .iter()
            .all(|param| matches!(&param.pattern, ast::Pattern::Ident { .. }))
        {
            return false;
        }
        let Some(id) = self.env.id(name) else {
            return false;
        };
        self.writers.insert(id, body);
        true
    }

    /// Whether the innermost binding of `name` is a function this file inlines.
    pub(crate) fn is_writer(&self, name: &str) -> bool {
        self.env
            .id(name)
            .is_some_and(|id| self.writers.contains_key(&id))
    }

    /// The lambda `callee` names, when it names a binding this file knows writes
    /// configuration. Whether the call can be inlined is a separate question, decided by the
    /// caller: a value position has no statement list to take the writes.
    pub(crate) fn writer_at(&self, callee: &ast::Expr) -> Option<ast::LambdaExpr> {
        let ast::ExprKind::Name(name) = &callee.kind else {
            return None;
        };
        let id = self.env.id(name)?;
        self.writers.get(&id).cloned()
    }

    /// Inlines a call on a writer into `out`, so its `emit`s become the caller's statements.
    /// `None` means the callee is not a writer of this file.
    pub(crate) fn inline_writer_call(
        &mut self,
        callee: &ast::Expr,
        arguments: &[ast::Expr],
        span: &Span,
        out: &mut Vec<Statement>,
    ) -> Option<TypedExpr> {
        // A body that handles no `Config` has nowhere to put the writes: the call is left to
        // `call`, which reports the effect the body cannot handle.
        if !self.handled.contains(Effect::Config) {
            return None;
        }
        let lambda = self.writer_at(callee)?;
        let name = match &callee.kind {
            ast::ExprKind::Name(name) => name.clone(),
            _ => String::new(),
        };
        // A write is a statement, not a partially applied function: the call supplies every
        // parameter the body reads, so there is no shorter call to write.
        if arguments.len() != lambda.params.len() {
            let message = format!(
                "this call passes {} argument(s) but `{name}` takes {}",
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
        let expected = self.writer_parameter_types_of(callee);
        Some(self.inline_lambda(&lambda, arguments, &expected, span, out))
    }

    /// What each parameter of a writer takes, read from the type the binding was given.
    pub(crate) fn writer_parameter_types_of(&mut self, callee: &ast::Expr) -> Vec<Option<Type>> {
        let ast::ExprKind::Name(name) = &callee.kind else {
            return Vec::new();
        };
        let Some(ty) = self.env.lookup(name) else {
            return Vec::new();
        };
        match self.zonk(&ty) {
            Type::Function { params, .. } => params.into_iter().map(|(_, ty)| Some(ty)).collect(),
            _ => Vec::new(),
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
    fn a_statement_call_inlines_the_write_and_leaves_no_binding() {
        let (items, messages) = elaborate(
            r#"
let write: (name: Str) -> Unit ! Config = name => { emit networking.hostName = name }
module(config, lib, ...) demo {
  write("host1")
}
"#,
        );
        assert!(messages.is_empty(), "unexpected diagnostics: {messages:#?}");
        let Some(TopItem::Module(module)) =
            items.iter().find(|item| matches!(item, TopItem::Module(_)))
        else {
            panic!("the file holds a module");
        };
        assert_eq!(emitted(module), ["networking.hostName"]);
        // The function is inlined at its call sites, so the product writes no binding for it:
        // a `let` would hold a lambda whose body performs writes a value cannot carry.
        assert!(
            !module.statements.iter().any(
                |statement| matches!(statement, Statement::Let { names, .. } if names == &["write"])
            ),
            "the writer has no binding: {:#?}",
            module.statements
        );
    }

    #[test]
    fn a_call_in_a_package_body_is_reported() {
        let (_, messages) = elaborate(
            r#"
let write: (name: Str) -> Unit ! Config = name => { emit networking.hostName = name }
package demo {
  main = { name = write("host1") }
}
"#,
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("E0447") && message.contains("`write`")),
            "expected the call to be reported: {messages:#?}"
        );
    }

    #[test]
    fn a_call_under_an_empty_row_is_reported() {
        let (_, messages) = elaborate(
            r#"
let write: (name: Str) -> Unit ! Config = name => { emit networking.hostName = name }
let pure: (name: Str) -> Int ! Empty = name => {
  write(name)
  0
}
"#,
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("E0447") && message.contains("`! Empty`")),
            "expected the pure body to be reported: {messages:#?}"
        );
    }

    #[test]
    fn reading_the_function_itself_is_reported() {
        // The binding is not written, so a read that is not a call would name a value the
        // product does not have.
        let (_, messages) = elaborate(
            r#"
let write: (name: Str) -> Unit ! Config = name => { emit networking.hostName = name }
module(config, lib, ...) demo {
  emit t.handler = write
}
"#,
        );
        assert!(
            messages
                .iter()
                .any(|message| message.contains("E1") && message.contains("not a value")),
            "expected the read to be reported: {messages:#?}"
        );
    }
}

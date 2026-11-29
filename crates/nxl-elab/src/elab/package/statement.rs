//! What a `build` section, a `phase`, a `run`, a `from`, an `args` block and a `deps` role
//! become: the statements of a package body, collected as build entries.

use super::*;

impl Elaborator<'_> {
    pub(crate) fn build_item(&mut self, build: &ast::BuildItem) -> CoreBuild {
        match build {
            ast::BuildItem::Section {
                section,
                entries,
                span: _,
            } => {
                let mut typed = Vec::new();
                for entry in entries {
                    let written = entry.path.join(".");
                    match section {
                        ast::Section::Deps => {
                            // The roles are `@std/stdenv`'s: a role it does not name has no
                            // attribute to be listed under, so it is a mistake here rather
                            // than a list quietly put somewhere else.
                            let stdenv = nxl_std::stdenv();
                            let mut roles: Vec<String> =
                                stdenv.inputs.iter().map(|(role, _)| role.clone()).collect();
                            roles.push(stdenv.path_role.clone());
                            if !roles.iter().any(|role| *role == stdenv.dev_role.0) {
                                roles.push(stdenv.dev_role.0.clone());
                            }
                            if entry.path.len() != 1 || !roles.iter().any(|role| *role == written) {
                                let listed = roles
                                    .iter()
                                    .map(|role| format!("`{role}`"))
                                    .collect::<Vec<String>>()
                                    .join(", ");
                                self.error_rule(
                                    Code::Structure,
                                    "E0434",
                                    entry.span.clone(),
                                    format!(
                                        "`deps.{written}` names no role: `@std/stdenv` states {listed}"
                                    ),
                                );
                            }
                        }
                        ast::Section::Tests => {
                            if entry.path.len() != 1 {
                                self.error_rule(
                                    Code::Structure,
                                    "E0443",
                                    entry.span.clone(),
                                    "a test is named by one word, which becomes `passthru.tests.<name>`",
                                );
                            }
                        }
                        // A package is its name, its version and its source; the rest of
                        // what a derivation says about itself is metadata.
                        ast::Section::Meta => {
                            if matches!(written.as_str(), "src" | "version") {
                                self.error_rule(
                                    Code::Structure,
                                    "E0450",
                                    entry.span.clone(),
                                    format!(
                                        "`{written}` is not metadata: write `{written} = …` at the top of the package body"
                                    ),
                                );
                            }
                        }
                        ast::Section::Args => {
                            if self.package_base != Some(true) {
                                self.error_rule(
                                    Code::Structure,
                                    "E0451",
                                    entry.span.clone(),
                                    "`args` overrides the arguments of the derivation underneath, and this package has no `from`: write `from prev.<name>` or set the attribute in `build`",
                                );
                            }
                        }
                        ast::Section::Identity => {
                            if entry.path.len() != 1
                                || !matches!(written.as_str(), "pname" | "version" | "src")
                            {
                                self.error_rule(
                                    Code::Structure,
                                    "E0444",
                                    entry.span.clone(),
                                    format!(
                                        "`{written}` is not something a package is: name `pname`, `version`, `src` or `builder`"
                                    ),
                                );
                            }
                        }
                        _ => {}
                    }
                    // `=` writes an attribute; `+=`, `-=` and `&=` rewrite one the
                    // derivation already carries, which only `build` and `deps` have.
                    if entry.op != ast::UpdateOp::Assign
                        && !matches!(section, ast::Section::Build | ast::Section::Deps)
                    {
                        self.error_rule(
                            Code::Structure,
                            "E0445",
                            entry.span.clone(),
                            format!(
                                "`{}` takes `=`: `+=`, `-=` and `&=` rewrite an attribute the derivation already carries, so they belong to `build` and `deps`",
                                section.name()
                            ),
                        );
                    }
                    // `self` in a test is the derivation the test verifies, and the lowering
                    // binds that one as `__self`; the name is decided here so the reader of the
                    // body sees the binding the generated file will have. The scope is the
                    // entry, because no other place of a package body binds the name.
                    let verifies = *section == ast::Section::Tests;
                    if verifies {
                        self.env.push();
                        self.env.bind("self", Type::Any);
                        self.env.set_symbol("self", "__self".to_string());
                    }
                    // A test is where a package written as a value gets its name: the flake
                    // exports the check as `<package>-<test>`, and a derivation the body does
                    // not name itself takes that name, so writing it is not the author's job.
                    let lent = self
                        .package_name
                        .as_ref()
                        .map(|package| format!("{package}-{written}"));
                    let mut value = match &entry.value.unannotated().kind {
                        ast::ExprKind::Package(package) if verifies => {
                            self.package_value(package, &entry.value.span, lent)
                        }
                        _ => self.infer(&entry.value),
                    };
                    if verifies && let ExprKind::Package(package) = &mut value.kind {
                        lend_default_install(package, &entry.value.span);
                    }
                    if verifies {
                        self.env.pop();
                    }
                    // A fetch written as an entry (`src = fetchGitHub { … }`) takes its hash
                    // from the lock under the entry's name, the way a `let` binding does.
                    let witness = entry.value.witness_id();
                    self.fill_fetch_fields(
                        witness.as_deref(),
                        &written,
                        &mut value,
                        &entry.value,
                        &entry.span,
                    );
                    // A library is compiled and linked with everything else in the package
                    // set, so it has to come from the same one. A tool, a `runtime` or a
                    // program the package runs is a separate process, and may come from
                    // another universe.
                    if *section == ast::Section::Deps && written == nxl_std::stdenv().library_role {
                        let mut universes = Vec::new();
                        used_universes(&value, &self.package_generics, &mut universes);
                        for name in universes {
                            if name == nxl_core::reserved::SYS {
                                continue;
                            }
                            self.error_rule(
                                Code::Structure,
                                "E0452",
                                entry.value.span.clone(),
                                format!(
                                    "`deps.lib` is linked into the same closure as `{}`, and `{name}` is another package set: a library may not come from it (a `tool`, a `runtime` or a `path` may)",
                                    nxl_core::reserved::SYS
                                ),
                            );
                        }
                    }
                    if entry.op == ast::UpdateOp::Remove {
                        // A single element is written as a list, because `-=` computes the
                        // list to keep from the list to drop: `Sys.zlib` has no element to
                        // match, and dropping the role instead is a silent loss.
                        let written_as_list = matches!(entry.value.kind, ast::ExprKind::List(_));
                        match &value.ty {
                            Type::Str => self.error_rule(
                                Code::Structure,
                                "E0446",
                                entry.value.span.clone(),
                                "`-=` removes elements from a list, and a string has no element to remove: write the attribute it sets",
                            ),
                            Type::List(_) | Type::Error => {}
                            Type::Any if written_as_list => {}
                            Type::Any => self.error_rule(
                                Code::Structure,
                                "E0446",
                                entry.value.span.clone(),
                                "`-=` removes elements from a list, and this value is not written as one: write `[ … ]`",
                            ),
                            other => self.error_rule(
                                Code::Structure,
                                "E0446",
                                entry.value.span.clone(),
                                format!(
                                    "`-=` removes elements from a list, but this value is {other}: write it as `[ … ]`"
                                ),
                            ),
                        }
                    }
                    if entry.op == ast::UpdateOp::Merge {
                        if *section == ast::Section::Deps {
                            self.error_rule(
                                Code::Structure,
                                "E0453",
                                entry.span.clone(),
                                format!(
                                    "`deps.{written}` lists packages, and `&=` joins a record: write `=` or `+=`"
                                ),
                            );
                        } else {
                            // `&=` is `//` on the value the attribute already holds, so the
                            // value written has to be an attribute set: a list or a string
                            // has no field to join it by.
                            let written_as_record =
                                matches!(entry.value.kind, ast::ExprKind::Record(_));
                            match &value.ty {
                                Type::Record(_) | Type::Map { .. } | Type::Attrs | Type::Json
                                | Type::Error => {}
                                Type::Any if written_as_record => {}
                                Type::Any => self.error_rule(
                                    Code::Structure,
                                    "E0453",
                                    entry.value.span.clone(),
                                    "`&=` joins a record with the value the attribute already holds, and this value is not written as one: write `{ … }`",
                                ),
                                other => self.error_rule(
                                    Code::Structure,
                                    "E0453",
                                    entry.value.span.clone(),
                                    format!(
                                        "`&=` joins a record with the value the attribute already holds, but this value is {other}: write `= ` for any other shape"
                                    ),
                                ),
                            }
                        }
                    }
                    // `build { npmDepsHash = fromBuild }`: the value is one a build settles,
                    // so the product carries the lock's answer, or the placeholder until
                    // `nxl lock` records one.
                    let requested = entry.path.join(".");
                    let value = if settles_by_build(&value) {
                        let requested = settled_attribute(&value).unwrap_or(requested);
                        let witness = entry.value.witness_id();
                        self.lock_answer_with(
                            &requested,
                            witness.as_deref(),
                            &ast::UseItem {
                                source: None,
                                target: Vec::new(),
                                generics: Vec::new(),
                                arguments: None,
                                span: entry.span.clone(),
                            },
                            false,
                        )
                    } else {
                        value
                    };
                    typed.push(CoreEntry {
                        path: entry.path.clone(),
                        op: entry.op,
                        value,
                        span: entry.span.clone(),
                    });
                }
                CoreBuild::Section {
                    section: *section,
                    entries: typed,
                }
            }
            ast::BuildItem::Builder(value) => {
                let typed = self.infer(value);
                // `builder = …` is a call, or a record stating the two operations the
                // lowering will ask for. A record that states one of them would build
                // through a fallback the mixin did not intend.
                let mut interface = false;
                if let Type::Record(row) = &typed.ty {
                    interface = true;
                    for member in ["build", "override"] {
                        if !row
                            .fields
                            .contains_key(&nxl_core::Label::new(member.to_string()))
                        {
                            self.error_rule(
                                Code::Type,
                                "E0456",
                                value.span.clone(),
                                format!(
                                    "a builder that is a record states `build` and `override`, and this one has no `{member}`"
                                ),
                            );
                        }
                    }
                }
                // `builder = stdenvBuilder(Sys) :: DerivationBuilder`: a call's result has no
                // shape here, so the ascription is what says the value is a builder record.
                if let ast::ExprKind::Ascribe { ty, .. } = &value.kind
                    && let ast::TypeKind::Named { name, .. } = &ty.kind
                    && let Some(shape) = self.world.interface(name)
                    && shape.operations.contains_key("build")
                    && shape.operations.contains_key("override")
                {
                    interface = true;
                }
                CoreBuild::Builder {
                    value: typed,
                    interface,
                }
            }
            ast::BuildItem::Phase { name, raw, body } => {
                // `phase postIntsall.program { … }`: a name that starts like a hook but is
                // not one the library states becomes `postIntsallPhase`, which nothing
                // calls. A name one or two edits away from a hook is reported.
                let written = render_path(name);
                let head = written.split('.').next().unwrap_or(&written).to_string();
                if (head.starts_with("pre") || head.starts_with("post"))
                    && !nxl_std::stdenv().hooks.iter().any(|known| *known == head)
                    && let Some(suggestion) = nxl_std::stdenv()
                        .hooks
                        .iter()
                        .map(|hook| (crate::elab::edit_distance(&head, hook), hook))
                        .filter(|(distance, _)| *distance <= crate::elab::misspellings(&head))
                        .min_by_key(|(distance, _)| *distance)
                        .map(|(_, hook)| hook.clone())
                {
                    self.warn_rule(
                        Code::Structure,
                        "W102",
                        body.span.clone(),
                        format!(
                            "`{head}` is not a hook the library states; did you mean `{suggestion}`? \
                             A name that is no hook replaces a phase of its own, which nothing calls."
                        ),
                    );
                }
                let mut statements = Vec::new();
                for item in &body.items {
                    // `before "other"` inside a step is its place among the hook's steps,
                    // not a value the shell reads. A body reads it as the item the package
                    // head names, and a block reads it as the call it looks like.
                    let ordering = match item {
                        ast::ModuleItem::Build(ast::BuildItem::Order { before, target }) => {
                            Some((*before, target))
                        }
                        ast::ModuleItem::Expr(ast::Expr {
                            kind: ast::ExprKind::Call { callee, arguments },
                            ..
                        }) => match (&callee.kind, arguments.as_slice()) {
                            (
                                ast::ExprKind::Name(name),
                                [
                                    target @ ast::Expr {
                                        kind: ast::ExprKind::Str(_),
                                        ..
                                    },
                                ],
                            ) if name == "before" || name == "after" => {
                                Some((name == "before", target))
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some((
                        before,
                        ast::Expr {
                            kind: ast::ExprKind::Str(text),
                            ..
                        },
                    )) = ordering
                    {
                        let written = text
                            .raw
                            .trim_start_matches('"')
                            .trim_end_matches('"')
                            .to_string();
                        self.ordering.push((before, written));
                        continue;
                    }
                    self.one_body_item(item, &mut statements);
                }
                let value = body.tail.as_ref().map(|tail| self.infer(tail));
                let order = std::mem::take(&mut self.ordering);
                CoreBuild::Phase {
                    name: render_path(name),
                    raw: *raw,
                    statements,
                    value,
                    order,
                }
            }
            ast::BuildItem::Main(value) => CoreBuild::Main(self.infer(value)),
            ast::BuildItem::Run(value) => CoreBuild::Other(Statement::Expr(self.infer(value))),
            ast::BuildItem::From {
                target,
                body,
                value,
            } => {
                let mut statements = Vec::new();
                if let Some(body) = body {
                    self.body(&body.items, &mut statements);
                }
                CoreBuild::From {
                    target: target.as_ref().map(|path| {
                        path.iter()
                            .filter_map(|segment| match segment {
                                ast::Segment::Name(name) | ast::Segment::Quoted(name) => {
                                    Some(name.clone())
                                }
                                ast::Segment::Dynamic(_) => None,
                            })
                            .collect()
                    }),
                    statements,
                    value: value.as_ref().map(|value| self.infer(value)),
                }
            }
            ast::BuildItem::Order { target, .. } => {
                // `after "x"` orders the step it is written in; at the package's top level
                // there is no step, so saying nothing would drop the statement.
                self.error_rule(
                    Code::Structure,
                    "E0441",
                    target.span.clone(),
                    "`before`/`after` names a step inside a `phase`; at the package's top level there is nothing to order",
                );
                CoreBuild::Other(Statement::Expr(self.infer(target)))
            }
        }
    }

    pub(crate) fn build_item_expr(&mut self, build: &ast::BuildItem) -> TypedExpr {
        match self.build_item(build) {
            CoreBuild::Section { entries, .. } => entries
                .into_iter()
                .next()
                .map(|entry| entry.value)
                .unwrap_or_else(|| self.unit_expr(Span::builtin())),
            CoreBuild::Main(value) => value,
            CoreBuild::Phase { value, .. } | CoreBuild::From { value, .. } => {
                value.unwrap_or_else(|| self.unit_expr(Span::builtin()))
            }
            CoreBuild::Builder { value, .. } => value,
            CoreBuild::Other(Statement::Expr(value)) => value,
            CoreBuild::Other(_) => self.unit_expr(Span::builtin()),
        }
    }

    pub(crate) fn unit_expr(&self, span: Span) -> TypedExpr {
        TypedExpr {
            ty: Type::Unit,
            kind: ExprKind::Null,
            effects: EffectRow::of([Effect::Config]),
            span,
        }
    }
}

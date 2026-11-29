//! What a witness names, what the lock beside the package records, and what a fetch's
//! hash is filled from.

use super::*;

/// The name a value missing from the lock is reported under.
///
/// A value that names its node (`@witness("cargo")`) is read from that id and nothing else, so
/// that is the name a reader has to add to `nxl.lock`; reporting the attribute instead would
/// name a key the compiler never reads. A value that names no node is recorded under the
/// package and the attribute it fills, which is the name that is reported.
pub(crate) fn missing_node(package: &str, attribute: &str, witness: Option<&str>) -> String {
    match witness {
        Some(id) => id.to_string(),
        None => format!("{package}.{attribute}"),
    }
}

/// The name of a record entry, as a path of plain names joins it.
fn record_entry_name(entry: &ast::RecordEntry) -> String {
    let ast::RecordKey::Path(path) = &entry.key else {
        return String::new();
    };
    path.iter()
        .filter_map(|segment| match segment {
            ast::Segment::Name(name) | ast::Segment::Quoted(name) => Some(name.clone()),
            ast::Segment::Dynamic(_) => None,
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// Whether `@inline` sits on the value, which says the source is the pin.
fn inline_annotated(expr: &ast::Expr) -> bool {
    match &expr.kind {
        ast::ExprKind::Attributed { attrs, value } => {
            attrs.iter().any(|attr| attr.name == "inline") || inline_annotated(value)
        }
        _ => false,
    }
}

impl Elaborator<'_> {
    /// The answer the lock holds for one of the package's attributes, or `null` when the
    /// lock has none.
    ///
    /// A hash a mixin cannot know — the vendored dependency tree of a Cargo or npm project —
    /// is settled by a build and written to `nxl.lock`. The use site leaves such an option
    /// alone, and this is where it is filled in.
    pub(crate) fn lock_answer(
        &mut self,
        attribute: &str,
        witness: Option<&str>,
        use_item: &ast::UseItem,
    ) -> TypedExpr {
        self.lock_answer_with(attribute, witness, use_item, true)
    }

    /// The same, with the answer a missing witness leaves behind: `null` where an unset
    /// option means "say nothing", and `lib.fakeHash` where a field must hold a hash the
    /// build will reject until `nxl lock` settles it.
    pub(crate) fn lock_answer_with(
        &mut self,
        attribute: &str,
        witness: Option<&str>,
        use_item: &ast::UseItem,
        missing_is_null: bool,
    ) -> TypedExpr {
        let package = self.package_name.clone().unwrap_or_default();
        // A value that names its node is recorded under that name; one that does not is
        // recorded under the option it fills.
        let answer = match witness {
            Some(id) => self
                .lock
                .answer(id)
                .or_else(|| self.lock.settled(&package, attribute)),
            None => self.lock.settled(&package, attribute),
        };
        if let Some(answer) = answer {
            return TypedExpr {
                ty: Type::Str,
                kind: ExprKind::Str(vec![Part {
                    text: Some(answer.to_string()),
                    value: None,
                }]),
                effects: EffectRow::empty(),
                span: use_item.span.clone(),
            };
        }
        if missing_is_null {
            // An option the declaration left `null` says nothing, and a package that needs a
            // witness names it (`fromBuild`). Only that explicit request is reported: a
            // `cargoHash` beside a `cargoLock` is absent because the build does not need it.
            return TypedExpr {
                ty: Type::Any,
                kind: ExprKind::Null,
                effects: EffectRow::empty(),
                span: use_item.span.clone(),
            };
        }
        if attribute.ends_with("Hash") || attribute.ends_with("hash") {
            // A missing witness is not fatal: the target language fails on a placeholder
            // hash, which is where the message belongs, and the name is what to record.
            let message = format!(
                "`{}` is not in nxl.lock; run `nxl lock` to settle it",
                missing_node(&package, attribute, witness)
            );
            self.warn(Code::Lock, use_item.span.clone(), message);
        }
        if missing_is_null {
            return TypedExpr {
                ty: Type::Any,
                kind: ExprKind::Null,
                effects: EffectRow::empty(),
                span: use_item.span.clone(),
            };
        }
        TypedExpr {
            ty: Type::Str,
            kind: ExprKind::Field {
                base: Box::new(TypedExpr {
                    ty: Type::Any,
                    kind: ExprKind::Ambient("lib".into()),
                    effects: EffectRow::empty(),
                    span: use_item.span.clone(),
                }),
                name: "fakeHash".into(),
                dynamic: None,
            },
            effects: EffectRow::empty(),
            span: use_item.span.clone(),
        }
    }

    /// The value a use site wrote, with `fromBuild` replaced by the witness the lock holds:
    /// `npmDepsHash = fromBuild` asks for a value only a build can settle.
    ///
    /// The request is explicit, so a witness the lock does not hold is reported and filled
    /// with the placeholder a build rejects — `null` here would mean "none", which is what an
    /// option nobody wrote says, and the two must not read the same.
    pub(crate) fn resolve_provided(
        &mut self,
        attribute: &str,
        witness: Option<&str>,
        value: &TypedExpr,
        use_item: &ast::UseItem,
    ) -> TypedExpr {
        if settles_by_build(value) {
            let requested = settled_attribute(value).unwrap_or_else(|| attribute.to_string());
            return self.lock_answer_with(&requested, witness, use_item, false);
        }
        value.clone()
    }

    /// Fills a fetch's `rev` and `hash` from the lock, under the names the package bound
    /// them to.
    ///
    /// A tracked commit is answered like a version: `@inline` keeps the source's literal, its
    /// absence takes the revision the lock records. A fetch that writes no hash asks for the
    /// tree the lock holds: `fetchFromGitHub { owner; repo; rev }` is incomplete without one,
    /// and the value is a fact of the source rather than of the expression. Without a witness
    /// the target language's placeholder is written, so the build says which name to settle.
    /// Writes the hash a lock holds into a fetch's fields, or the placeholder that names what
    /// is missing.
    pub(crate) fn fill_hash_field(&mut self, fields: &mut Vec<Field>, answer: &str, span: &Span) {
        fields.push(Field {
            name: "hash".into(),
            dynamic_name: None,
            value: TypedExpr {
                ty: Type::Str,
                kind: ExprKind::Str(vec![Part {
                    text: Some(answer.to_string()),
                    value: None,
                }]),
                effects: EffectRow::empty(),
                span: span.clone(),
            },
            punned: false,
        });
    }

    pub(crate) fn fill_fetch_fields(
        &mut self,
        witness: Option<&str>,
        binding: &str,
        value: &mut TypedExpr,
        written: &ast::Expr,
        span: &Span,
    ) {
        let Some(package) = self.package_name.clone() else {
            return;
        };
        let ExprKind::Call {
            callee, arguments, ..
        } = &mut value.kind
        else {
            return;
        };
        // `fetchurl(…)` or `Sys.fetchurl(…)`: the generic's field is the same fetch.
        let fetch = match &callee.kind {
            ExprKind::Ambient(name) => name,
            ExprKind::Field { name, .. } => name,
            _ => return,
        };
        // Every fetch names its hash the same way; the name convention is what says a call
        // is one, so `fetchPnpmDeps` and `fetchCargoVendor` are covered without a list to
        // keep in step.
        if !fetch.starts_with("fetch") {
            return;
        }
        let Some(ExprKind::Record(fields)) = arguments
            .iter_mut()
            .find(|argument| matches!(argument.kind, ExprKind::Record(_)))
            .map(|argument| &mut argument.kind)
        else {
            return;
        };
        // A tracked commit is answered like a version: `@inline` puts the answer in the
        // source, the absence of it puts the answer in the lock. A fetch may carry no hash of
        // its own (`rev = "v${version}"`), so the revision is filled before the hash decides
        // whether this fetch is complete.
        self.fill_fetch_rev(&package, written, fields, span);
        if fields
            .iter()
            .any(|field| matches!(field.name.as_str(), "hash" | "sha256" | "narHash"))
        {
            return;
        }
        // A source is recorded under the name it was bound to (`archive`, `source`), and a
        // package with several of them also gets `.src`, `.src2`; whichever is there and not
        // already spent answers this fetch. A value that names its node — `@witness("id")` —
        // is recorded under that name instead, which is what keeps the lock from depending on
        // the declaration around the value.
        if let Some(id) = witness
            && let Some(answer) = self.lock.nar_hash_by_id(id)
        {
            self.spent_fetches.insert(id.to_string());
            self.fill_hash_field(fields, answer, span);
            return;
        }
        let mut answer = self.lock.nar_hash_of(&package, binding).map(str::to_string);
        if answer.is_none() {
            let candidates: Vec<String> = self
                .lock
                .ids_for(&package)
                .into_iter()
                .filter(|id| !self.spent_fetches.contains(*id))
                .cloned()
                .collect();
            answer = candidates
                .iter()
                .find_map(|id| self.lock.nar_hash_by_id(id).map(str::to_string));
            if let Some(id) = candidates
                .iter()
                .find(|id| self.lock.nar_hash_by_id(id).is_some())
            {
                self.spent_fetches.insert(id.clone());
            }
        } else {
            self.spent_fetches.insert(format!("{package}.{binding}"));
        }
        if answer.is_none() {
            let message = format!(
                "`{}` is not in nxl.lock; run `nxl lock` to settle it",
                missing_node(&package, binding, witness)
            );
            self.warn(Code::Lock, span.clone(), message);
        }
        let hash = match answer {
            Some(text) => TypedExpr {
                ty: Type::Str,
                kind: ExprKind::Str(vec![Part {
                    text: Some(text),
                    value: None,
                }]),
                effects: EffectRow::empty(),
                span: span.clone(),
            },
            None => TypedExpr {
                ty: Type::Str,
                kind: ExprKind::Field {
                    base: Box::new(TypedExpr {
                        ty: Type::Any,
                        kind: ExprKind::Ambient("lib".into()),
                        effects: EffectRow::empty(),
                        span: span.clone(),
                    }),
                    name: "fakeHash".into(),
                    dynamic: None,
                },
                effects: EffectRow::empty(),
                span: span.clone(),
            },
        };
        fields.push(Field {
            name: "hash".into(),
            dynamic_name: None,
            value: hash,
            punned: false,
        });
    }

    /// Fills a fetch's `rev` from the lock when the value that names it is not `@inline`.
    ///
    /// A tracked commit is answered like a version: the annotation puts the answer in the
    /// source, its absence in the lock. Only a `track(…)` whose lock node holds a revision is
    /// replaced, so a fetch that states its `rev` plainly keeps the literal it wrote.
    fn fill_fetch_rev(
        &mut self,
        package: &str,
        written: &ast::Expr,
        fields: &mut [Field],
        span: &Span,
    ) {
        let ast::ExprKind::Call { arguments, .. } = &written.unannotated().kind else {
            return;
        };
        let Some(record) =
            arguments
                .iter()
                .find_map(|argument| match &argument.unannotated().kind {
                    ast::ExprKind::Record(record) => Some(record),
                    _ => None,
                })
        else {
            return;
        };
        let Some(ast::RecordValue::Expr(value)) = record
            .entries
            .iter()
            .find(|entry| record_entry_name(entry) == "rev")
            .map(|entry| &entry.value)
        else {
            return;
        };
        if inline_annotated(value) || value.unannotated().flattened_call().0 != Some("track") {
            return;
        }
        // The updater records the answer under the value's `@witness` id, or under the field
        // that holds it when the value names none.
        let id = value
            .witness_id()
            .unwrap_or_else(|| nxl_lock::node_id(package, "rev"));
        let Some(rev) = self.lock.rev_by_id(&id).map(str::to_string) else {
            return;
        };
        let Some(field) = fields.iter_mut().find(|field| field.name == "rev") else {
            return;
        };
        field.value = TypedExpr {
            ty: Type::Str,
            kind: ExprKind::Str(vec![Part {
                text: Some(rev),
                value: None,
            }]),
            effects: EffectRow::empty(),
            span: span.clone(),
        };
    }

    /// A patch list with every directory replaced by the patches its `series` names.
    ///
    /// `patches = [ ./patches/libtorrent ]` is a stack; the target language applies files, and
    /// which files and in what order is written beside them.
    pub(crate) fn expand_patch_list(&mut self, value: &ast::Expr) -> Option<TypedExpr> {
        let ast::ExprKind::List(items) = &value.kind else {
            return None;
        };
        let base = value
            .span
            .file
            .parent()
            .map(|parent| parent.to_path_buf())
            .unwrap_or_default();
        let mut expanded = Vec::new();
        let mut changed = false;
        for item in items {
            let ast::ExprKind::Path(literal) = &item.kind else {
                expanded.push(self.infer(item));
                continue;
            };
            // `patches = [ ./patches/x ]` names a stack, and the file that lists it is the
            // library's.
            let series = base
                .join(literal.raw.trim_start_matches("./"))
                .join(nxl_std::stdenv().patch_series);
            let Ok(text) = std::fs::read_to_string(&series) else {
                expanded.push(self.infer(item));
                continue;
            };
            changed = true;
            for line in text.lines() {
                let name = line.trim();
                if name.is_empty() || name.starts_with('#') {
                    continue;
                }
                expanded.push(TypedExpr {
                    ty: Type::Path,
                    // The path keeps the spelling the source used, `./` included: without it
                    // the target language reads a URI.
                    kind: ExprKind::Path(CorePath {
                        source: item.span.file.clone(),
                        literal: format!("{}/{name}", literal.raw.trim_end_matches('/')),
                    }),
                    effects: EffectRow::empty(),
                    span: item.span.clone(),
                });
            }
        }
        if !changed {
            return None;
        }
        Some(TypedExpr {
            ty: Type::List(Box::new(Type::Path)),
            kind: ExprKind::List(expanded),
            effects: EffectRow::empty(),
            span: value.span.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use crate::{NoFiles, Summary, World};
    use nxl_syntax::{lower, parse};

    use super::missing_node;

    /// The diagnostics a package raises against one lock, rendered for a reader.
    fn diagnostics(source: &str, lock: &nxl_lock::Lockfile) -> Vec<String> {
        let parsed = parse(source);
        assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
        let lowered = lower(parsed.syntax(), Arc::new(PathBuf::from("test.nxl")));
        let tree = Arc::new(lowered.file);
        let world = World::build(tree.clone(), Path::new("test.nxl"), &NoFiles);
        crate::elaborate(
            &tree,
            Path::new("test.nxl"),
            &Summary::default(),
            &world,
            lock,
        )
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.render(source))
        .collect()
    }

    const WITNESSED: &str = "package p<Sys: BuildEnv> {\n  meta { description = \"p\" }\n  build { cargoHash = @witness(\"cargo\") fromBuild }\n}\n";

    #[test]
    fn a_missing_value_is_reported_under_the_node_it_names() {
        assert_eq!(missing_node("p", "cargoHash", Some("cargo")), "cargo");
        assert_eq!(missing_node("p", "cargoHash", None), "p.cargoHash");
    }

    #[test]
    fn a_witness_without_a_lock_node_names_the_witness() {
        let messages = diagnostics(WITNESSED, &nxl_lock::Lockfile::default());
        assert!(
            messages
                .iter()
                .any(|message| message.contains("`cargo` is not in nxl.lock")),
            "{messages:#?}"
        );
        // the attribute is not a node the lock is read by, so it is not what to report
        assert!(
            !messages
                .iter()
                .any(|message| message.contains("p.cargoHash")),
            "{messages:#?}"
        );
    }

    #[test]
    fn a_lock_holding_the_witness_node_settles_the_value() {
        let lock = nxl_lock::Lockfile::parse(
            "version = 2\n\n[nodes.\"cargo\"]\ntype = \"settled\"\nvalue = \"sha256-AAAA\"\nprovenance = \"p.nxl:3\"\n",
        )
        .expect("parses");
        let messages = diagnostics(WITNESSED, &lock);
        assert!(messages.is_empty(), "{messages:#?}");
    }
}

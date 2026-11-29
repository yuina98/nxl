//! Core types as the descriptions the target language's module system checks with.
//!
//! A type becomes a `lib.types` constructor; a record the declaration gives defaults for
//! becomes a submodule, which is what keeps a record nested in another one.

use std::collections::BTreeMap;

use nxl_core::{IntBound, Literal, Row, Type};
use nxl_elab::core::FieldDefault;
use nxl_nix::{Bind, NixExpr, Op, Selector};

use super::Lowering;
use super::module::construct;

impl Lowering<'_> {
    /// A core type as an option type, with the defaults the declaration stated for the fields of
    /// the records it holds.
    pub(super) fn nix_option_type(
        &self,
        ty: &Type,
        defaults: &BTreeMap<String, FieldDefault>,
    ) -> NixExpr {
        self.render(ty, Some(defaults), false)
    }

    /// `ty` as an option's type. `fields` are the defaults the declaration states for the fields
    /// of the record `ty` names; `defaulted` says this position states a default of its own.
    ///
    /// `defaulted` drops one layer of `?T`: the checker makes a field optional because it has a
    /// default, and that layer is the omission the default covers, not a member of the union.
    /// A record with defaults is a submodule, which is what keeps a record nested in another one.
    fn render(
        &self,
        ty: &Type,
        fields: Option<&BTreeMap<String, FieldDefault>>,
        defaulted: bool,
    ) -> NixExpr {
        let ty = match (defaulted, ty) {
            (true, Type::Optional(inner)) => inner.as_ref(),
            _ => ty,
        };
        let fields = fields.filter(|fields| !fields.is_empty());
        match (ty, fields) {
            (Type::Record(row), Some(fields)) => self.submodule(row, fields),
            // A map's entries and a list's elements are that record, so its submodule is nested
            // in the constructor that says where the entries come from.
            (Type::Map { val, .. }, Some(fields)) => match val.as_ref() {
                Type::Record(row) => construct("attrsOf", self.submodule(row, fields)),
                _ => nix_type(ty),
            },
            (Type::List(inner), Some(fields)) => match inner.as_ref() {
                Type::Record(row) => construct("listOf", self.submodule(row, fields)),
                _ => nix_type(ty),
            },
            _ => nix_type(ty),
        }
    }

    /// A submodule of `row`'s fields, each with the default and the nested records its own type
    /// states.
    fn submodule(&self, row: &Row, fields: &BTreeMap<String, FieldDefault>) -> NixExpr {
        let options = NixExpr::attrs(
            row.fields
                .iter()
                .map(|(label, field_ty)| {
                    let field = fields.get(&label.0);
                    let defaulted = field.is_some_and(|field| field.value.is_some());
                    let mut option = vec![Bind::Named {
                        name: "type".into(),
                        value: self.render(field_ty, field.map(|field| &field.children), defaulted),
                        docs: Vec::new(),
                    }];
                    if let Some(default) = field.and_then(|field| field.value.as_ref()) {
                        option.push(Bind::Named {
                            name: "default".into(),
                            value: self.expression(default),
                            docs: Vec::new(),
                        });
                    }
                    Bind::Named {
                        name: label.0.clone(),
                        value: NixExpr::apply(
                            NixExpr::select(
                                NixExpr::ident("lib"),
                                [Selector::Name("mkOption".into())],
                            ),
                            vec![NixExpr::attrs(option)],
                        ),
                        docs: Vec::new(),
                    }
                })
                .collect(),
        );
        construct(
            "submodule",
            NixExpr::attrs(vec![Bind::Named {
                name: "options".into(),
                value: options,
                docs: Vec::new(),
            }]),
        )
    }
}

/// A core type as a `lib.types` constructor. `Any` becomes `types.raw`, which is what a value
/// the checker could not shape has to be.
pub fn nix_type(ty: &Type) -> NixExpr {
    match ty {
        Type::Bool => NixExpr::ident("lib.types.bool"),
        Type::Int => NixExpr::ident("lib.types.int"),
        Type::Port => NixExpr::ident("lib.types.port"),
        Type::Float => NixExpr::ident("lib.types.float"),
        Type::Str => NixExpr::ident("lib.types.str"),
        Type::Path => NixExpr::ident("lib.types.path"),
        Type::Derivation => NixExpr::ident("lib.types.package"),
        Type::DeferredModule => NixExpr::ident("lib.types.deferredModule"),
        Type::Lines => NixExpr::ident("lib.types.lines"),
        Type::Json => NixExpr::ident("lib.types.json"),
        Type::Attrs => NixExpr::ident("lib.types.attrs"),
        Type::BoundedInt(IntBound::Unsigned) => NixExpr::ident("lib.types.ints.unsigned"),
        Type::BoundedInt(IntBound::Positive) => NixExpr::ident("lib.types.ints.positive"),
        Type::IntBetween { low, high } => NixExpr::apply(
            NixExpr::ident("lib.types.ints.between"),
            vec![NixExpr::Int(*low), NixExpr::Int(*high)],
        ),
        Type::Anything => NixExpr::ident("lib.types.anything"),
        Type::NonEmptyStr => NixExpr::ident("lib.types.nonEmptyStr"),
        Type::StrMatching(pattern) => NixExpr::apply(
            NixExpr::ident("lib.types.strMatching"),
            vec![NixExpr::string(pattern.clone())],
        ),
        Type::SeparatedString(separator) => NixExpr::apply(
            NixExpr::ident("lib.types.separatedString"),
            vec![NixExpr::string(separator.clone())],
        ),
        Type::NonEmptyList(inner) => construct("nonEmptyListOf", nix_type(inner)),
        Type::Unique(inner) => construct("uniq", nix_type(inner)),
        Type::OneOf(members) => NixExpr::apply(
            NixExpr::ident("lib.types.oneOf"),
            vec![NixExpr::list(members.iter().map(nix_type).collect())],
        ),
        Type::Toml => NixExpr::ident("lib.types.toml"),
        Type::Either(left, right) => NixExpr::apply(
            NixExpr::ident("lib.types.either"),
            vec![nix_type(left), nix_type(right)],
        ),
        Type::Null => NixExpr::ident("lib.types.null"),
        Type::Unit => NixExpr::ident("lib.types.raw"),
        Type::Any => NixExpr::ident("lib.types.raw"),
        Type::Error => NixExpr::ident("lib.types.raw"),
        Type::Optional(inner) => {
            NixExpr::apply(NixExpr::ident("lib.types.nullOr"), vec![nix_type(inner)])
        }
        Type::List(inner) => {
            NixExpr::apply(NixExpr::ident("lib.types.listOf"), vec![nix_type(inner)])
        }
        // A map is an attribute set whose entries all hold the value type; the key type is
        // what the target language's attribute names are.
        Type::Map { val, .. } => {
            NixExpr::apply(NixExpr::ident("lib.types.attrsOf"), vec![nix_type(val)])
        }
        // A union of strings is the values it names, and the target language has an
        // enumeration for exactly that: `Enum(["a", "b"])` and `"a" | "b"` both reach it.
        // A union of another base has no constructor of its own, so the base is what stands.
        Type::Union { base, members }
            if !members.is_empty()
                && matches!(base.as_ref(), Type::Str)
                && members
                    .iter()
                    .all(|member| matches!(member, Literal::Str(_))) =>
        {
            let names = members
                .iter()
                .filter_map(|member| match member {
                    Literal::Str(text) => Some(NixExpr::string(text.clone())),
                    _ => None,
                })
                .collect();
            NixExpr::apply(NixExpr::ident("lib.types.enum"), vec![NixExpr::list(names)])
        }
        // Any other union narrows what the target language expresses, so only its base
        // reaches it; `where` is the same.
        Type::Union { base, .. } => nix_type(base),
        Type::Secret(inner) => nix_type(inner),
        Type::Dynamic(inner) | Type::Static(inner) => nix_type(inner),
        // An open record is an attribute set, so several modules may write into it; the rest
        // says what one of its entries holds, which is `Map<Str, T>`'s `T`.
        Type::Record(row) if row.rest.is_some() => NixExpr::apply(
            NixExpr::ident("lib.types.attrsOf"),
            vec![match &row.rest {
                Some(value) => nix_type(value),
                None => NixExpr::ident("lib.types.raw"),
            }],
        ),
        // A closed record has no constructor of its own; `nix_option_type` renders its
        // submodule where the defaults are known.
        Type::Record(_) => NixExpr::ident("lib.types.raw"),
        // A member without a payload is a tag, and an enumeration of tags is what Nix can
        // check; a member that carries one makes the value a record, which no enumeration
        // describes, so the option is left to `anything`.
        Type::Variant(members) if members.iter().all(|member| member.payload.is_none()) => {
            let names = members
                .iter()
                .map(|member| NixExpr::string(member.name.0.clone()))
                .collect();
            NixExpr::apply(NixExpr::ident("lib.types.enum"), vec![NixExpr::list(names)])
        }
        Type::Variant(_) => NixExpr::ident("lib.types.anything"),
        // An `Enum` refines the type of its members, so the option's type is that type: the
        // members themselves are checked where the value is known, and writing `str` here
        // rejected an `Enum([2, 3, 4])` that holds numbers.
        // An `Enum`'s members are checked where the value is known; the target option is the
        // base type, which is what it accepted before the refinement existed.
        Type::Refined { base, .. } => nix_type(base),
        // The target language checks how many arguments a function takes, not what they are,
        // so a chain of `functionTo` carries the arity and the result's type.
        Type::Function { params, result, .. } => {
            let mut ty = nix_type(result);
            for _ in 0..params.len() {
                ty = construct("functionTo", ty);
            }
            ty
        }
        Type::Named { .. } => NixExpr::ident("lib.types.raw"),
        Type::Variable(_) => NixExpr::ident("lib.types.raw"),
    }
}

/// The check a contract performs on a value the target language holds.
///
/// Each shape the language has a predicate for becomes one: `builtins.isInt`, `isString`, and
/// a list checks its elements. A shape no predicate describes passes as it is, which is what
/// the compiler did before it generated any check.
pub(super) fn contract(value: &NixExpr, ty: &Type) -> NixExpr {
    let test = match ty {
        Type::Int | Type::Port => Some(NixExpr::select(
            NixExpr::ident("builtins"),
            [Selector::Name("isInt".into())],
        )),
        Type::Str => Some(NixExpr::select(
            NixExpr::ident("builtins"),
            [Selector::Name("isString".into())],
        )),
        Type::Bool => Some(NixExpr::select(
            NixExpr::ident("builtins"),
            [Selector::Name("isBool".into())],
        )),
        Type::Float => Some(NixExpr::select(
            NixExpr::ident("builtins"),
            [Selector::Name("isFloat".into())],
        )),
        Type::Path => Some(NixExpr::select(
            NixExpr::ident("builtins"),
            [Selector::Name("isPath".into())],
        )),
        Type::List(_) => Some(NixExpr::select(
            NixExpr::ident("builtins"),
            [Selector::Name("isList".into())],
        )),
        // `?T` accepts null or the shape it names.
        Type::Optional(inner) => {
            let inner = contract(value, inner);
            return NixExpr::if_then_else(
                NixExpr::op(Op::Eq, value.clone(), NixExpr::Null),
                NixExpr::Null,
                inner,
            );
        }
        _ => None,
    };
    let Some(test) = test else {
        return value.clone();
    };
    // The value is bound once, so the check and the answer read the same thing.
    NixExpr::Let {
        bindings: vec![Bind::Named {
            name: "__contract".into(),
            value: value.clone(),
            docs: Vec::new(),
        }],
        body: Box::new(NixExpr::if_then_else(
            NixExpr::apply(test, vec![NixExpr::ident("__contract")]),
            NixExpr::ident("__contract"),
            NixExpr::apply(
                NixExpr::ident("throw"),
                vec![NixExpr::string(format!(
                    "nxl: the value does not have the shape {ty}"
                ))],
            ),
        )),
    }
}

/// The type a wrapper stands for: a refinement, a stage, or an optional holds the shape it
/// is written around.
pub(super) fn peel(ty: &nxl_core::Type) -> &nxl_core::Type {
    match ty {
        nxl_core::Type::Refined { base, .. }
        | nxl_core::Type::Static(base)
        | nxl_core::Type::Dynamic(base)
        | nxl_core::Type::Optional(base) => peel(base),
        other => other,
    }
}

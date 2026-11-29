//! What a file exports, and what the elaborator needs from the files it imports.
//!
//! A summary is the interface of a file: the names it declares with their types, the options
//! it adds to the global option row, and its module and package headers. It deliberately
//! holds no expressions, so changing a function body does not invalidate the interface of a
//! file that imports it.

use std::collections::BTreeMap;

use nxl_core::{EffectRow, Label, Row, Type, TypeVar};

/// A file's exported declarations.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    /// Values and functions at the top level, with their types.
    pub values: BTreeMap<String, Type>,
    /// The type of the file's own value — its last expression — generalized, which is what
    /// an `import` of the file yields. `None` when the file has no value to read.
    pub value: Option<TypeScheme>,
    /// Interfaces, as record types with their abstract members.
    pub interfaces: BTreeMap<String, Interface>,
    /// Templates and adapters, keyed by name.
    pub modules: BTreeMap<String, ModuleShape>,
    /// Packages, keyed by name.
    pub packages: BTreeMap<String, PackageShape>,
    /// The options the file declares, as a row.
    pub options: Row,
    /// The effects the file's top-level module body requires.
    pub effects: EffectRow,
    /// Files it imports, so a change propagates to whoever needs the new interface.
    pub imports: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Interface {
    /// The members an implementation must provide. A `type` member has no type here; its
    /// value is chosen by the implementation and checked at the annotation.
    pub abstract_members: Vec<String>,
    pub operations: BTreeMap<String, Type>,
}

/// What a template or adapter looks like from the outside.
#[derive(Debug, Clone, Default)]
pub struct ModuleShape {
    /// Generic parameter names, in order.
    pub generics: Vec<String>,
    /// Parameters the module takes, as patterns reduced to their names.
    pub params: Vec<String>,
    /// The options it declares: the closed row a `use` site fills in.
    pub options: BTreeMap<String, OptionShape>,
    /// The interfaces it claims to implement.
    pub implements: Vec<String>,
    /// Effects its body performs, which decide where it may be used.
    pub effects: EffectRow,
    /// The path it places itself at, when it is a placed module.
    pub placement: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct OptionShape {
    pub ty: Type,
    pub has_default: bool,
    pub required: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PackageShape {
    pub name: String,
    pub generics: Vec<String>,
    /// Entries it declares, by label, so a duplicate can be reported.
    pub entries: Vec<String>,
}

/// A type as another file reads it: the variables in the body are bound indices, not the ids
/// of the unifier that produced it.
///
/// A variable's id is local to the file whose checker made it, and every file numbers its own
/// from one: carrying the ids across would make two files' variables collide. Carrying them
/// unchanged would also pin a polymorphic helper to the first use that read it. So a scheme
/// renumbers every variable in traversal order — two files that export the same shape write
/// the same bytes — and each read of the scheme allocates fresh variables.
///
/// A row variable is a type variable in a row's rest position, so it shares the one index
/// space: index `i` is `Type::Variable(i)` wherever it appears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeScheme {
    /// How many variables the body may name; index `i` is the `i`th one.
    pub var_count: u32,
    /// The labels a bound row variable may not gain, sorted by index and then by name. A row
    /// variable stands for the fields a record adds, so the labels written beside it are ones
    /// it cannot also hold.
    pub lacks: Vec<(u32, Label)>,
    /// The generalized type, its variables written as bound indices.
    pub body: Type,
}

impl TypeScheme {
    /// Generalizes a type: every variable it names becomes the next bound index, in the order
    /// a left-to-right walk of the type meets it.
    pub fn generalize(ty: &Type) -> TypeScheme {
        let mut order = Vec::new();
        let mut lacks: BTreeMap<TypeVar, Vec<Label>> = BTreeMap::new();
        survey(ty, &mut order, &mut lacks);
        let bindings: Vec<(TypeVar, Type)> = order
            .iter()
            .enumerate()
            .map(|(index, var)| (*var, Type::Variable(index as u32)))
            .collect();
        let mut lacks: Vec<(u32, Label)> = lacks
            .into_iter()
            .flat_map(|(var, labels)| {
                let index = order.iter().position(|known| *known == var).unwrap_or(0) as u32;
                labels.into_iter().map(move |label| (index, label))
            })
            .collect();
        lacks.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        lacks.dedup();
        TypeScheme {
            var_count: order.len() as u32,
            lacks,
            body: nxl_core::unify::substitute(ty, &bindings),
        }
    }

    /// Reads the scheme in the file that holds the import: every bound variable becomes the
    /// variable `fresh` hands out, and the lacks constraints follow the fresh row variables.
    pub fn instantiate(&self, fresh: &mut dyn FnMut() -> TypeVar) -> (Type, Vec<(TypeVar, Label)>) {
        let ids: Vec<TypeVar> = (0..self.var_count).map(|_| fresh()).collect();
        let bindings: Vec<(TypeVar, Type)> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| (index as u32, Type::Variable(*id)))
            .collect();
        let body = nxl_core::unify::substitute(&self.body, &bindings);
        let lacks = self
            .lacks
            .iter()
            .filter_map(|(index, label)| ids.get(*index as usize).map(|id| (*id, label.clone())))
            .collect();
        (body, lacks)
    }
}

/// The labels a row variable may not gain, by variable: the ones written beside it in the
/// row whose rest it is. A scheme of a `let` binding carries them, so a row variable an
/// instantiation makes fresh keeps the constraint the type stated.
pub fn row_lacks(ty: &Type) -> Vec<(TypeVar, Label)> {
    let mut order = Vec::new();
    let mut lacks = BTreeMap::new();
    survey(ty, &mut order, &mut lacks);
    lacks
        .into_iter()
        .flat_map(|(var, labels)| labels.into_iter().map(move |label| (var, label)))
        .collect()
}

/// Numbers the variables a type names, and records what each row variable may not hold: the
/// labels of the row whose rest it is.
fn survey(ty: &Type, order: &mut Vec<TypeVar>, lacks: &mut BTreeMap<TypeVar, Vec<Label>>) {
    match ty {
        Type::Variable(id) => {
            if !order.contains(id) {
                order.push(*id);
            }
        }
        Type::Optional(inner)
        | Type::List(inner)
        | Type::NonEmptyList(inner)
        | Type::Unique(inner)
        | Type::Secret(inner)
        | Type::Dynamic(inner)
        | Type::Static(inner) => survey(inner, order, lacks),
        Type::OneOf(members) => {
            for member in members {
                survey(member, order, lacks);
            }
        }
        Type::Either(left, right) => {
            survey(left, order, lacks);
            survey(right, order, lacks);
        }
        Type::Map { key, val } => {
            survey(key, order, lacks);
            survey(val, order, lacks);
        }
        Type::Record(row) => survey_row(row, order, lacks),
        Type::Variant(members) => {
            for member in members {
                if let Some(payload) = &member.payload {
                    survey(payload, order, lacks);
                }
            }
        }
        Type::Function { params, result, .. } => {
            for (_, param) in params {
                survey(param, order, lacks);
            }
            survey(result, order, lacks);
        }
        Type::Named { arguments, .. } => {
            for argument in arguments {
                survey(argument, order, lacks);
            }
        }
        Type::Union { base, .. } | Type::Refined { base, .. } => survey(base, order, lacks),
        _ => {}
    }
}

fn survey_row(row: &Row, order: &mut Vec<TypeVar>, lacks: &mut BTreeMap<TypeVar, Vec<Label>>) {
    for field in row.fields.values() {
        survey(field, order, lacks);
    }
    match row.rest.as_deref() {
        // A row variable stands for the fields the row does not name, so it may not hold one
        // of the labels written beside it: that field is already accounted for.
        Some(Type::Variable(id)) => {
            if !order.contains(id) {
                order.push(*id);
            }
            lacks
                .entry(*id)
                .or_default()
                .extend(row.fields.keys().cloned());
        }
        Some(rest) => survey(rest, order, lacks),
        None => {}
    }
}

impl Summary {
    /// The type a name has when it is read from this file.
    pub fn value_type(&self, name: &str) -> Option<&Type> {
        self.values.get(name)
    }

    pub fn interface(&self, name: &str) -> Option<&Interface> {
        self.interfaces.get(name)
    }

    pub fn module(&self, name: &str) -> Option<&ModuleShape> {
        self.modules.get(name)
    }

    pub fn package(&self, name: &str) -> Option<&PackageShape> {
        self.packages.get(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nxl_core::unify::unify;

    /// A counter standing in for the unifier of the file that reads the scheme.
    fn counter(start: TypeVar) -> impl FnMut() -> TypeVar {
        let mut next = start;
        move || {
            let id = next;
            next += 1;
            id
        }
    }

    #[test]
    fn one_scheme_read_twice_yields_two_independent_variables() {
        // `∀a. [a]`: a variable with nothing in scope to fix it.
        let scheme = TypeScheme::generalize(&Type::List(Box::new(Type::Variable(7))));
        assert_eq!(scheme.var_count, 1);
        assert_eq!(
            scheme.body,
            Type::List(Box::new(Type::Variable(0))),
            "the exporter's id is replaced by a bound index"
        );

        let (first, _) = scheme.instantiate(&mut counter(40));
        let (second, _) = scheme.instantiate(&mut counter(50));
        let Type::List(first_var) = &first else {
            panic!("the scheme is a list, got {first:?}");
        };
        let Type::List(second_var) = &second else {
            panic!("the scheme is a list, got {second:?}");
        };
        assert_ne!(
            first_var, second_var,
            "each read allocates its own variable"
        );

        // Binding one read leaves the other open: unifying `[a₁]` with `[Int]` says nothing
        // about `a₂`.
        let outcome = unify(&first, &Type::List(Box::new(Type::Int))).expect("a list of Int");
        assert!(
            outcome
                .substitutions
                .iter()
                .any(|(var, ty)| matches!(ty, Type::Int) && Type::Variable(*var) == **first_var),
            "the first read is bound to Int"
        );
        assert!(
            !outcome
                .substitutions
                .iter()
                .any(|(_, ty)| *ty == **second_var),
            "the second read is untouched"
        );
        assert!(unify(&second, &Type::List(Box::new(Type::Str))).is_ok());
    }

    #[test]
    fn a_row_variable_carries_the_labels_beside_it() {
        // `{ name: Str, ..r }`: the row variable stands for the other fields, so it may not
        // also hold `name`.
        let ty = Type::Record(Row::open(
            [(Label::new("name"), Type::Str)],
            Type::Variable(3),
        ));
        let scheme = TypeScheme::generalize(&ty);
        assert_eq!(scheme.var_count, 1);
        assert_eq!(scheme.lacks, vec![(0, Label::new("name"))]);
        let Type::Record(row) = &scheme.body else {
            panic!("the scheme is a record, got {:?}", scheme.body);
        };
        assert_eq!(row.rest.as_deref(), Some(&Type::Variable(0)));

        let (read, lacks) = scheme.instantiate(&mut counter(9));
        let Type::Record(row) = &read else {
            panic!("the read is a record, got {read:?}");
        };
        assert_eq!(row.rest.as_deref(), Some(&Type::Variable(9)));
        assert_eq!(lacks, vec![(9, Label::new("name"))]);
    }

    #[test]
    fn a_rows_lacks_are_the_labels_written_beside_its_variable() {
        // `{ name: Str, ..r }` read out of a helper: the constraint on `r` is stated by the
        // row itself, so a read that makes the variable fresh keeps it.
        let ty = Type::Record(Row::open(
            [(Label::new("name"), Type::Str)],
            Type::Variable(3),
        ));
        assert_eq!(row_lacks(&ty), vec![(3, Label::new("name"))]);
        // A closed row and a row whose rest is `Any` state no constraint: nothing stands for
        // the fields the row does not name.
        assert!(
            row_lacks(&Type::Record(Row::closed([(
                Label::new("name"),
                Type::Str
            )])))
            .is_empty()
        );
        assert!(
            row_lacks(&Type::Record(Row::open(
                [(Label::new("name"), Type::Str)],
                Type::Any
            )))
            .is_empty()
        );
    }
}

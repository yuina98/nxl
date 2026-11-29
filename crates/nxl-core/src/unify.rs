//! Unification over records, variants, functions and the gradual boundary.
//!
//! Rémy-style rows: a row has at most one variable, and unifying two rows moves the labels
//! that only one side has onto that variable. The interesting cases are the gradual ones —
//! `Dynamic` unifies with anything and produces a contract obligation — and the staged ones,
//! where a `⟨τ⟩` only unifies with a `⟨σ⟩`.

use crate::{EffectRow, Label, Row, Type, TypeVar, VariantMember};

/// What a successful unification did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Bindings for type variables, sorted for determinism.
    pub substitutions: Vec<(TypeVar, Type)>,
    /// Places where `Dynamic` met a shape and a contract is therefore needed. The checker
    /// keeps these so a mismatch is reported at evaluation time with a source position.
    pub contracts: Vec<(Type, Type)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnifyError {
    Mismatch {
        expected: Type,
        found: Type,
    },
    /// A record whose label sets cannot meet: the expected shape needs fields the value
    /// does not have, or the value carries fields the shape does not allow.
    MissingFields {
        missing: Vec<Label>,
    },
    ExtraFields {
        extra: Vec<Label>,
    },
    /// A row variable that already stands for a field is asked to stand for it again:
    /// `lacks` in a row language, reported where the second binding happens.
    DuplicateFields {
        duplicated: Vec<Label>,
    },
    /// A stage-1 value where a stage-0 value is required, or the reverse.
    StageMismatch {
        expected_stage: Stage,
        found_stage: Stage,
    },
    /// Two arrows whose effect rows disagree.
    EffectMismatch {
        expected: EffectRow,
        found: EffectRow,
    },
    /// The occurs check: `t = { a: t }` has no finite solution.
    Occurs(TypeVar, Type),
}

use crate::Stage;

pub type Unified = std::result::Result<Outcome, UnifyError>;
type Checked = std::result::Result<(), UnifyError>;
type Checked2<T> = std::result::Result<T, UnifyError>;

/// Unifies `expected` with `found`, accumulating bindings and contracts.
///
/// The direction matters for diagnostics only: `expected` is where the requirement came
/// from, so a mismatch names the requirement first.
pub fn unify(expected: &Type, found: &Type) -> Unified {
    let mut outcome = Outcome::default();
    walk(expected, found, &mut outcome)?;
    outcome.substitutions.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(outcome)
}

fn walk(expected: &Type, found: &Type, outcome: &mut Outcome) -> Checked {
    use Type::*;
    match (expected, found) {
        (Error, _) | (_, Error) => Ok(()),
        // The gradual boundary: no static shape meets `Dynamic` without leaving a contract.
        (Any, other) | (other, Any) => {
            if !other.is_any() {
                outcome.contracts.push((expected.clone(), found.clone()));
            }
            Ok(())
        }
        // A deferred module is a module: whether its body fits the options it is given is
        // the module system's to decide, at the point it is evaluated.
        (DeferredModule, _) | (_, DeferredModule) => Ok(()),
        // A JSON value is whatever the target language can serialise, which is a shape only
        // its serialiser knows.
        (Json, _) | (_, Json) => Ok(()),
        (Toml, _) | (_, Toml) => Ok(()),
        // `Anything` is merged deeply and checked at no point, so it meets everything.
        (Anything, _) | (_, Anything) => Ok(()),
        // `Lines` is a `Str` the target language joins differently, so a string meets it and
        // it meets a string; the patterns and the separators narrow what `Str` already is.
        (Lines, Str) | (Str, Lines) | (Lines, Lines) => Ok(()),
        (NonEmptyStr, Str) | (Str, NonEmptyStr) | (NonEmptyStr, NonEmptyStr) => Ok(()),
        (StrMatching(_), Str) | (Str, StrMatching(_)) => Ok(()),
        (StrMatching(_), StrMatching(_)) => Ok(()),
        (SeparatedString(_), Str) | (Str, SeparatedString(_)) => Ok(()),
        (SeparatedString(_), SeparatedString(_)) => Ok(()),
        (SeparatedString(_), Lines) | (Lines, SeparatedString(_)) => Ok(()),
        // An attribute set nothing constrains holds a record, and a record is one.
        (Attrs, Record(_)) | (Record(_), Attrs) | (Attrs, Attrs) => Ok(()),
        (Attrs, Map { .. }) | (Map { .. }, Attrs) => Ok(()),
        // The bound narrows `Int`; the target language enforces it when the option is read.
        (BoundedInt(_), Int) | (Int, BoundedInt(_)) => Ok(()),
        (BoundedInt(_), Port) | (Port, BoundedInt(_)) => Ok(()),
        (BoundedInt(_), BoundedInt(_)) => Ok(()),
        (IntBetween { .. }, Int) | (Int, IntBetween { .. }) => Ok(()),
        (IntBetween { .. }, Port) | (Port, IntBetween { .. }) => Ok(()),
        (IntBetween { .. }, IntBetween { .. }) => Ok(()),
        (IntBetween { .. }, BoundedInt(_)) | (BoundedInt(_), IntBetween { .. }) => Ok(()),
        // The member's shape is the wrapper's: only the target language applies the extra
        // rule, so meeting one meets the other.
        (NonEmptyList(a), NonEmptyList(b)) => walk(a, b, outcome),
        (NonEmptyList(inner), List(b)) | (List(b), NonEmptyList(inner)) => walk(inner, b, outcome),
        (NonEmptyList(inner), other) | (other, NonEmptyList(inner)) => walk(inner, other, outcome),
        (Unique(inner), other) | (other, Unique(inner)) => walk(inner, other, outcome),
        // `Either<A, B>` accepts a value that meets one side. A trial runs on its own outcome
        // so the side that fails leaves nothing behind.
        (Either(left, right), other) | (other, Either(left, right)) => {
            match try_members([left.as_ref(), right.as_ref()], other) {
                Some(trial) => {
                    outcome.substitutions.extend(trial.substitutions);
                    outcome.contracts.extend(trial.contracts);
                    Ok(())
                }
                None => Err(UnifyError::Mismatch {
                    expected: expected.clone(),
                    found: found.clone(),
                }),
            }
        }
        // `OneOf` is `Either` with more sides.
        (OneOf(members), other) | (other, OneOf(members)) => {
            match try_members(members.iter(), other) {
                Some(trial) => {
                    outcome.substitutions.extend(trial.substitutions);
                    outcome.contracts.extend(trial.contracts);
                    Ok(())
                }
                None => Err(UnifyError::Mismatch {
                    expected: expected.clone(),
                    found: found.clone(),
                }),
            }
        }
        // A stored binding takes part in the meeting.
        (Variable(id), other) | (other, Variable(id)) => bind(*id, other, outcome),
        (Bool, Bool)
        | (Int, Int)
        | (Float, Float)
        | (Str, Str)
        | (Path, Path)
        | (Derivation, Derivation)
        | (Null, Null)
        | (Unit, Unit) => Ok(()),
        // `Port` is a refinement of `Int`, so the two meet; the refinement is checked on
        // its own by the refinement pass.
        (Port, Int) | (Int, Port) | (Port, Port) => Ok(()),
        // A path may be written as a string: the two differ in the target language, but a
        // string is how a path is spelled in most of the sources.
        (Path, Str) | (Str, Path) => Ok(()),
        // `?T` also holds a plain `T`, and two covered types meet on what they cover.
        (Optional(a), Optional(b)) => walk(a, b, outcome),
        (Optional(inner), other) | (other, Optional(inner)) => walk(inner, other, outcome),
        (List(a), List(b)) => walk(a, b, outcome),
        (Secret(a), Secret(b)) => walk(a, b, outcome),
        // A secret may not flow into a plain position.
        (Secret(_), _) | (_, Secret(_)) => Err(UnifyError::Mismatch {
            expected: expected.clone(),
            found: found.clone(),
        }),
        // Two refinements meet on their bases; the stronger one survives elsewhere.
        (
            Map {
                key: akey,
                val: aval,
            },
            Map {
                key: bkey,
                val: bval,
            },
        ) => {
            walk(akey, bkey, outcome)?;
            walk(aval, bval, outcome)
        }
        // A record literal standing where a map is wanted is what a default usually is:
        // every entry it writes holds the map's value type.
        (Map { key, val }, Record(row)) | (Record(row), Map { key, val }) => {
            walk(key, &Type::Str, outcome)?;
            for (label, field) in &row.fields {
                let _ = label;
                walk(val, field, outcome)?;
            }
            Ok(())
        }
        // Two unions meet when one's members are all the other's: the narrower one is the
        // value's, so the wider expectation accepts it.
        (
            Union { base, members: a },
            Union {
                base: other,
                members: b,
            },
        ) => {
            if !a.iter().all(|member| b.contains(member))
                && !b.iter().all(|member| a.contains(member))
            {
                return Err(UnifyError::Mismatch {
                    expected: Type::union((**other).clone(), b.clone()),
                    found: Type::union((**base).clone(), a.clone()),
                });
            }
            walk(base, other, outcome)
        }
        // A union meets its base: the members narrow what the target language expresses, and
        // the checker compares them separately.
        (Union { base, .. }, other) | (other, Union { base, .. }) => walk(base, other, outcome),
        (Refined { base: a, .. }, Refined { base: b, .. }) => walk(a, b, outcome),
        (Refined { base, .. }, other) | (other, Refined { base, .. }) => walk(base, other, outcome),
        // A stage-1 value stands wherever its shape is required: the shape is what the
        // checker can state about a value Nix computes. A place that needs a compile-time
        // value says `Static` instead, which is checked below.
        // Requiring `Static` means the value must be known now: a plain value already is,
        // a stage-1 one is not.
        (Static(inner), other) | (other, Static(inner)) => {
            if other.stage() == Stage::Dynamic {
                return Err(UnifyError::StageMismatch {
                    expected_stage: Stage::Static,
                    found_stage: Stage::Dynamic,
                });
            }
            walk(inner, other.unstage_ref(), outcome)
        }
        (Dynamic(a), Dynamic(b)) => walk(a, b, outcome),
        (Dynamic(a), other) | (other, Dynamic(a)) => walk(a, other, outcome),
        (Record(a), Record(b)) => rows(a, b, outcome),
        (Variant(a), Variant(b)) => variants(a, b, outcome),
        (
            Function {
                params: pa,
                result: ra,
                effects: ea,
            },
            Function {
                params: pb,
                result: rb,
                effects: eb,
            },
        ) => {
            // Effects are a property of the program, not of the shape: two functions with
            // the same parameters and result unify, and a call site unions the effects of
            // what it calls. Comparing them here would make a list of functions depend on
            // which of them emits.
            let _ = (ea, eb);
            if pa.len() != pb.len() {
                return Err(UnifyError::Mismatch {
                    expected: expected.clone(),
                    found: found.clone(),
                });
            }
            for ((_, a), (_, b)) in pa.iter().zip(pb.iter()) {
                walk(a, b, outcome)?;
            }
            walk(ra, rb, outcome)
        }
        (
            Named {
                name: na,
                arguments: aa,
            },
            Named {
                name: nb,
                arguments: ab,
            },
        ) if na == nb && aa.len() == ab.len() => {
            for (a, b) in aa.iter().zip(ab.iter()) {
                walk(a, b, outcome)?;
            }
            Ok(())
        }
        _ => Err(UnifyError::Mismatch {
            expected: expected.clone(),
            found: found.clone(),
        }),
    }
}

/// Binds a variable, which is a union-find step rather than an assignment: a variable that
/// already stands for something is not overwritten, the two are met. Two variables become
/// one, and two rows become the row of both, so a second binding adds a field rather than
/// hiding the first.
fn bind(id: TypeVar, ty: &Type, outcome: &mut Outcome) -> Checked {
    let current = resolve(id, &outcome.substitutions);
    let Type::Variable(representative) = current else {
        return match (&current, ty) {
            (Type::Record(row), Type::Record(fields)) => {
                let merged = merge_rows(row, fields, outcome)?;
                outcome.substitutions.push((id, Type::Record(merged)));
                Ok(())
            }
            _ => walk(&current, ty, outcome),
        };
    };
    match ty {
        // The same variable twice is no step.
        Type::Variable(other) if *other == representative => Ok(()),
        // Two variables are one class: the representative of one stands for the other.
        Type::Variable(other) => {
            let target = resolve(*other, &outcome.substitutions);
            match target {
                Type::Variable(target) if target == representative => Ok(()),
                Type::Variable(target) => {
                    outcome
                        .substitutions
                        .push((representative, Type::Variable(target)));
                    Ok(())
                }
                bound => bind(representative, &bound, outcome),
            }
        }
        _ => {
            if occurs(representative, ty) {
                return Err(UnifyError::Occurs(representative, ty.clone()));
            }
            outcome.substitutions.push((representative, ty.clone()));
            Ok(())
        }
    }
}

/// The row of both records. A label both sides write is one field written twice, and the two
/// rests are met, so a variable stands for one row rather than for whichever came last.
fn merge_rows(row: &Row, fields: &Row, outcome: &mut Outcome) -> Checked2<Row> {
    let duplicated: Vec<Label> = fields
        .fields
        .keys()
        .filter(|label| row.fields.contains_key(*label))
        .cloned()
        .collect();
    if !duplicated.is_empty() {
        return Err(UnifyError::DuplicateFields { duplicated });
    }
    let mut merged = row.clone();
    merged.fields.extend(fields.fields.clone());
    merged.rest = match (&row.rest, &fields.rest) {
        // Two rests are one rest: the variables are joined, and a variable meeting a concrete
        // rest stands for it.
        (Some(left), Some(right)) => {
            walk(left, right, outcome)?;
            if is_row_variable(right) {
                Some(right.clone())
            } else {
                Some(left.clone())
            }
        }
        (Some(rest), None) | (None, Some(rest)) => Some(rest.clone()),
        (None, None) => None,
    };
    Ok(merged)
}

fn occurs(id: TypeVar, ty: &Type) -> bool {
    match ty {
        Type::Variable(other) => *other == id,
        Type::Optional(inner) | Type::List(inner) | Type::Secret(inner) => occurs(id, inner),
        Type::Dynamic(inner) => occurs(id, inner),
        Type::Record(row) => row.fields.values().any(|field| occurs(id, field)),
        Type::Map { key, val } => occurs(id, key) || occurs(id, val),
        Type::Variant(members) => members
            .iter()
            .any(|member| member.payload.as_ref().is_some_and(|p| occurs(id, p))),
        Type::Function { params, result, .. } => {
            params.iter().any(|(_, ty)| occurs(id, ty)) || occurs(id, result)
        }
        Type::Named { arguments, .. } => arguments.iter().any(|argument| occurs(id, argument)),
        Type::Union { base, .. } | Type::Refined { base, .. } => occurs(id, base),
        _ => false,
    }
}

/// Rows meet field by field.
///
/// A rest has three meanings. A *variable* rest is a row variable: the fields the other side
/// wrote but this one does not name become it, which is what makes a record parameter
/// polymorphic in its fields. A rest that is a *record* is the fields a tail holds — what a
/// value wrote past the fields the row names, §4.2 — so each unnamed field is compared with
/// the one of that name. Any other concrete rest says what every entry holds, which is what
/// `Map<Str, T>` is, and each unnamed field is checked against it, entry by entry. A closed
/// row tolerates neither a missing field nor an extra one.
fn rows(expected: &Row, found: &Row, outcome: &mut Outcome) -> Checked {
    for (label, expected_type) in &expected.fields {
        match found.get(label) {
            Some(found_type) => walk(expected_type, found_type, outcome)?,
            // A field the type makes optional may be omitted by the writer.
            None if matches!(expected_type, Type::Optional(_)) => {}
            None => match found.rest.as_deref() {
                Some(rest) => rest_declares(rest, label, expected_type, outcome)?,
                None => {
                    return Err(UnifyError::MissingFields {
                        missing: vec![label.clone()],
                    });
                }
            },
        }
    }
    let extra = found.difference(expected);
    if !extra.is_empty() {
        match expected.rest.as_deref() {
            None => return Err(UnifyError::ExtraFields { extra }),
            Some(rest) if is_row_variable(rest) => {
                let fields = extra
                    .iter()
                    .filter_map(|label| found.get(label).map(|ty| (label.clone(), ty.clone())))
                    .collect::<Vec<_>>();
                bind_rest(rest, Row::closed(fields), outcome)?;
            }
            // A rest that is a record is the fields a value wrote into the tail: a label it
            // names is compared with what this value writes there, and one it does not name
            // says nothing about the field, so the row leaves it alone.
            Some(Type::Record(tail)) => {
                for label in &extra {
                    if let (Some(expected_type), Some(field)) =
                        (tail.fields.get(label), found.get(label))
                    {
                        walk(expected_type, field, outcome)?;
                    }
                }
            }
            Some(rest) => {
                // Every entry of the map holds the rest's type.
                for label in &extra {
                    if let Some(field) = found.get(label) {
                        walk(rest, field, outcome)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Whether a rest stands for the fields a record does not name, rather than for their type.
fn is_row_variable(rest: &Type) -> bool {
    matches!(rest, Type::Variable(_))
}

/// A field the expected side names that the found side leaves to its rest: a variable rest
/// takes the field, and a concrete one has to be the field's type.
fn rest_declares(
    rest: &Type,
    label: &Label,
    expected_type: &Type,
    outcome: &mut Outcome,
) -> Checked {
    if is_row_variable(rest) {
        bind_rest(
            rest,
            Row::closed([(label.clone(), expected_type.clone())]),
            outcome,
        )
    } else {
        walk(rest, expected_type, outcome)
    }
}

/// Binds a row's rest to the fields it stands for. A rest that is a variable becomes a record
/// of them, and may not already hold one of them: a row variable stands for the fields a
/// record adds, so binding one twice would let `{ a } & { a }` pass as `{ a }`.
fn bind_rest(rest: &Type, fields: Row, outcome: &mut Outcome) -> Checked {
    match rest {
        Type::Variable(id) => {
            let already = resolve(*id, &outcome.substitutions);
            if let Type::Record(row) = already {
                let duplicated: Vec<Label> = fields
                    .fields
                    .keys()
                    .filter(|label| row.fields.contains_key(*label))
                    .cloned()
                    .collect();
                if !duplicated.is_empty() {
                    return Err(UnifyError::DuplicateFields { duplicated });
                }
            }
            bind(*id, &Type::Record(fields), outcome)
        }
        other => walk(other, &Type::Record(fields), outcome),
    }
}

/// What a variable stands for now, following the bindings an outcome has made so far.
fn resolve(id: TypeVar, substitutions: &[(TypeVar, Type)]) -> Type {
    let mut current = Type::Variable(id);
    for _ in 0..substitutions.len() {
        let Type::Variable(next) = current else {
            return current;
        };
        let Some((_, bound)) = substitutions.iter().rev().find(|(var, _)| *var == next) else {
            return current;
        };
        current = bound.clone();
    }
    current
}

/// A variant meets another variant when every member of the expected side exists on the
/// found side; the found side may carry more, since a value of a wider variant is still a
/// value of the expected one. A narrower one is a mistake and names what it lacks.
fn variants(expected: &[VariantMember], found: &[VariantMember], outcome: &mut Outcome) -> Checked {
    for expected_member in expected {
        match found
            .iter()
            .find(|member| member.name == expected_member.name)
        {
            Some(found_member) => match (&expected_member.payload, &found_member.payload) {
                (Some(a), Some(b)) => walk(a, b, outcome)?,
                (None, None) => {}
                _ => {
                    return Err(UnifyError::Mismatch {
                        expected: Type::Variant(expected.to_vec()),
                        found: Type::Variant(found.to_vec()),
                    });
                }
            },
            None => {
                return Err(UnifyError::Mismatch {
                    expected: Type::Variant(expected.to_vec()),
                    found: Type::Variant(found.to_vec()),
                });
            }
        }
    }
    Ok(())
}

/// Tries each member against the value and answers the outcome of the first that meets it.
/// Every trial runs on an outcome of its own, so a member that fails leaves nothing behind.
fn try_members<'a>(members: impl IntoIterator<Item = &'a Type>, found: &Type) -> Option<Outcome> {
    for member in members {
        let mut trial = Outcome::default();
        if walk(member, found, &mut trial).is_ok() {
            return Some(trial);
        }
    }
    None
}

/// Applies the substitutions an outcome produced. Later bindings win, which is what makes a
/// variable that is bound twice resolve to the last value.
pub fn substitute(ty: &Type, substitutions: &[(TypeVar, Type)]) -> Type {
    let lookup = |id: TypeVar| -> Option<&Type> {
        substitutions
            .iter()
            .rev()
            .find(|(var, _)| *var == id)
            .map(|(_, ty)| ty)
    };
    match ty {
        Type::Variable(id) => match lookup(*id) {
            Some(bound) => substitute(bound, substitutions),
            None => ty.clone(),
        },
        Type::Optional(inner) => Type::Optional(Box::new(substitute(inner, substitutions))),
        Type::List(inner) => Type::List(Box::new(substitute(inner, substitutions))),
        Type::NonEmptyList(inner) => Type::NonEmptyList(Box::new(substitute(inner, substitutions))),
        Type::Unique(inner) => Type::Unique(Box::new(substitute(inner, substitutions))),
        Type::OneOf(members) => Type::OneOf(
            members
                .iter()
                .map(|member| substitute(member, substitutions))
                .collect(),
        ),
        Type::Either(left, right) => Type::Either(
            Box::new(substitute(left, substitutions)),
            Box::new(substitute(right, substitutions)),
        ),
        Type::Secret(inner) => Type::Secret(Box::new(substitute(inner, substitutions))),
        Type::Dynamic(inner) => Type::Dynamic(Box::new(substitute(inner, substitutions))),
        Type::Map { key, val } => Type::Map {
            key: Box::new(substitute(key, substitutions)),
            val: Box::new(substitute(val, substitutions)),
        },
        Type::Record(row) => Type::Record(Row {
            fields: row
                .fields
                .iter()
                .map(|(label, field)| (label.clone(), substitute(field, substitutions)))
                .collect(),
            // The rest is what an open row's fields become: a variable there is bound by
            // unification, so it is substituted like any other.
            rest: row
                .rest
                .as_ref()
                .map(|rest| Box::new(substitute(rest, substitutions))),
        }),
        Type::Variant(members) => Type::Variant(
            members
                .iter()
                .map(|member| VariantMember {
                    name: member.name.clone(),
                    payload: member
                        .payload
                        .as_ref()
                        .map(|payload| substitute(payload, substitutions)),
                })
                .collect(),
        ),
        Type::Function {
            params,
            result,
            effects,
        } => Type::Function {
            params: params
                .iter()
                .map(|(name, ty)| (name.clone(), substitute(ty, substitutions)))
                .collect(),
            result: Box::new(substitute(result, substitutions)),
            effects: effects.clone(),
        },
        Type::Named { name, arguments } => Type::Named {
            name: name.clone(),
            arguments: arguments
                .iter()
                .map(|argument| substitute(argument, substitutions))
                .collect(),
        },
        Type::Union { base, members } => Type::Union {
            base: Box::new(substitute(base, substitutions)),
            members: members.clone(),
        },
        Type::Refined { base, refinement } => Type::Refined {
            base: Box::new(substitute(base, substitutions)),
            refinement: refinement.clone(),
        },
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(fields: &[(&str, Type)]) -> Type {
        Type::Record(Row::closed(
            fields
                .iter()
                .map(|(name, ty)| (Label::new(*name), ty.clone())),
        ))
    }

    #[test]
    fn identical_shapes_meet_without_contracts() {
        let shape = record(&[("port", Type::Port), ("enable", Type::Bool)]);
        let outcome = unify(&shape, &shape).expect("same shape");
        assert!(outcome.contracts.is_empty());
    }

    #[test]
    fn a_missing_field_is_named() {
        let expected = record(&[("port", Type::Port), ("host", Type::Str)]);
        let found = record(&[("port", Type::Port)]);
        match unify(&expected, &found) {
            Err(UnifyError::MissingFields { missing }) => {
                assert_eq!(missing, vec![Label::new("host")]);
            }
            other => panic!("expected a missing field, got {other:?}"),
        }
    }

    #[test]
    fn an_open_row_accepts_more_fields_but_a_closed_one_does_not() {
        let open = Type::Record(Row::open([(Label::new("port"), Type::Port)], Type::Any));
        let more = record(&[("port", Type::Port), ("host", Type::Str)]);
        assert!(unify(&open, &more).is_ok());

        let closed = record(&[("port", Type::Port)]);
        match unify(&closed, &more) {
            Err(UnifyError::ExtraFields { extra }) => {
                assert_eq!(extra, vec![Label::new("host")]);
            }
            other => panic!("expected extra fields, got {other:?}"),
        }
    }

    #[test]
    fn a_second_binding_merges_into_the_row_instead_of_replacing_it() {
        // `…r` read against `{ a }` and then against `{ b }` stands for both fields: a row
        // variable is one row, and a union-find step does not lose the first binding.
        let mut outcome = Outcome::default();
        walk(
            &Type::Record(Row::open([(Label::new("x"), Type::Int)], Type::Variable(1))),
            &record(&[("x", Type::Int), ("a", Type::Str)]),
            &mut outcome,
        )
        .expect("the first field");
        walk(
            &Type::Record(Row::open([(Label::new("x"), Type::Int)], Type::Variable(1))),
            &record(&[("x", Type::Int), ("b", Type::Str)]),
            &mut outcome,
        )
        .expect("the second field");
        let bound = substitute(&Type::Variable(1), &outcome.substitutions);
        match bound {
            Type::Record(row) => {
                let names: Vec<String> = row.fields.keys().map(|label| label.0.clone()).collect();
                assert_eq!(names, vec!["a".to_string(), "b".to_string()]);
            }
            other => panic!("expected a row, got {other:?}"),
        }
    }

    #[test]
    fn two_variables_become_one_class() {
        let mut outcome = Outcome::default();
        walk(&Type::Variable(1), &Type::Variable(2), &mut outcome).expect("joining");
        walk(&Type::Variable(2), &Type::Int, &mut outcome).expect("the class meets Int");
        assert_eq!(
            substitute(&Type::Variable(1), &outcome.substitutions),
            Type::Int
        );
    }

    #[test]
    fn a_row_variable_may_not_stand_for_one_field_twice() {
        // `{ x, …r }` read against `{ x, a }` binds `r` to `{ a }`; asking it for `a` again is
        // the same field written twice, which a `lacks` constraint rejects.
        let open = Type::Record(Row::open([(Label::new("x"), Type::Int)], Type::Variable(1)));
        let mut outcome = Outcome::default();
        walk(
            &open,
            &record(&[("x", Type::Int), ("a", Type::Str)]),
            &mut outcome,
        )
        .expect("first binding");
        let again = Type::Record(Row::open([(Label::new("x"), Type::Int)], Type::Variable(1)));
        match walk(
            &again,
            &record(&[("x", Type::Int), ("a", Type::Bool)]),
            &mut outcome,
        ) {
            Err(UnifyError::DuplicateFields { duplicated }) => {
                assert_eq!(duplicated, vec![Label::new("a")]);
            }
            other => panic!("expected a duplicate field, got {other:?}"),
        }
    }

    #[test]
    fn a_row_variable_takes_two_different_fields() {
        let open = Type::Record(Row::open([(Label::new("x"), Type::Int)], Type::Variable(1)));
        let mut outcome = Outcome::default();
        walk(
            &open,
            &record(&[("x", Type::Int), ("a", Type::Str)]),
            &mut outcome,
        )
        .expect("first binding");
        assert!(
            walk(
                &open,
                &record(&[("x", Type::Int), ("b", Type::Str)]),
                &mut outcome
            )
            .is_ok()
        );
    }

    #[test]
    fn dynamic_meets_a_shape_and_leaves_a_contract() {
        let outcome = unify(&Type::Str, &Type::Any).expect("gradual meeting");
        assert_eq!(outcome.contracts, vec![(Type::Str, Type::Any)]);
    }

    #[test]
    fn a_deferred_module_meets_the_module_written_for_it() {
        // Which options a module may write is the module system's to decide, so the checker
        // takes the value and leaves no contract behind.
        let module = record(&[("services", Type::Any), ("users", Type::Any)]);
        let outcome = unify(&Type::DeferredModule, &module).expect("a module");
        assert!(outcome.contracts.is_empty());
        assert!(unify(&module, &Type::DeferredModule).is_ok());
    }

    #[test]
    fn either_takes_the_side_the_value_meets() {
        let either = Type::Either(Box::new(Type::Str), Box::new(Type::Int));
        assert!(unify(&either, &Type::Str).is_ok());
        assert!(unify(&either, &Type::Int).is_ok());
        assert!(unify(&either, &Type::Bool).is_err());
        assert!(unify(&Type::Int, &either).is_ok());
    }

    #[test]
    fn an_attrs_type_meets_the_record_written_for_it() {
        let shape = record(&[("a", Type::Int)]);
        assert!(unify(&Type::Attrs, &shape).is_ok());
        assert!(unify(&shape, &Type::Attrs).is_ok());
        // A list is not an attribute set, so `types.attrs` would reject it too.
        assert!(unify(&Type::Attrs, &Type::List(Box::new(Type::Int))).is_err());
    }

    #[test]
    fn a_stage_one_value_stands_where_its_shape_is_required() {
        let dynamic = Type::Dynamic(Box::new(Type::Str));
        assert!(unify(&Type::Str, &dynamic).is_ok());
        assert!(unify(&dynamic, &Type::Str).is_ok());
    }

    #[test]
    fn a_place_that_needs_a_compile_time_value_rejects_a_stage_one_one() {
        let dynamic = Type::Dynamic(Box::new(Type::Str));
        match unify(&Type::Static(Box::new(Type::Str)), &dynamic) {
            Err(UnifyError::StageMismatch { .. }) => {}
            other => panic!("expected a stage mismatch, got {other:?}"),
        }
        assert!(unify(&Type::Static(Box::new(Type::Str)), &Type::Str).is_ok());
    }

    #[test]
    fn a_secret_does_not_flow_into_a_plain_string() {
        let secret = Type::Secret(Box::new(Type::Str));
        match unify(&Type::Str, &secret) {
            Err(UnifyError::Mismatch { .. }) => {}
            other => panic!("expected a mismatch, got {other:?}"),
        }
        assert!(unify(&secret, &Type::Secret(Box::new(Type::Str))).is_ok());
    }

    #[test]
    fn unification_binds_a_variable() {
        let outcome = unify(&Type::Variable(1), &Type::Int).expect("binds");
        assert_eq!(outcome.substitutions, vec![(1, Type::Int)]);
    }

    #[test]
    fn the_occurs_check_rejects_an_infinite_type() {
        let endless = Type::Optional(Box::new(Type::Variable(3)));
        match unify(&Type::Variable(3), &endless) {
            Err(UnifyError::Occurs(3, _)) => {}
            other => panic!("expected an occurs error, got {other:?}"),
        }
    }

    #[test]
    fn a_parameter_that_is_any_meets_a_typed_one() {
        let expected = Type::Function {
            params: vec![(None, Type::Str)],
            result: Box::new(Type::Unit),
            effects: EffectRow::empty(),
        };
        let found = Type::Function {
            params: vec![(None, Type::Any)],
            result: Box::new(Type::Unit),
            effects: EffectRow::of([crate::Effect::Config]),
        };
        assert!(unify(&expected, &found).is_ok());
    }

    #[test]
    fn functions_unify_regardless_of_their_effects() {
        let pure = Type::Function {
            params: vec![(None, Type::Int)],
            result: Box::new(Type::Unit),
            effects: EffectRow::empty(),
        };
        let emitting = Type::Function {
            params: vec![(None, Type::Int)],
            result: Box::new(Type::Unit),
            effects: EffectRow::of([crate::Effect::Config]),
        };
        assert!(unify(&pure, &emitting).is_ok());
    }

    #[test]
    fn an_optional_slot_also_holds_a_plain_value() {
        assert!(unify(&Type::Optional(Box::new(Type::Str)), &Type::Str).is_ok());
        assert!(unify(&Type::Str, &Type::Optional(Box::new(Type::Str))).is_ok());
    }

    #[test]
    fn a_path_may_be_spelled_as_a_string() {
        assert!(unify(&Type::Path, &Type::Str).is_ok());
    }

    #[test]
    fn a_variant_meets_a_wider_one() {
        let narrow = Type::Variant(vec![VariantMember {
            name: Label::new("sqlite"),
            payload: None,
        }]);
        let wide = Type::Variant(vec![
            VariantMember {
                name: Label::new("sqlite"),
                payload: None,
            },
            VariantMember {
                name: Label::new("postgres"),
                payload: Some(Type::Str),
            },
        ]);
        assert!(unify(&narrow, &wide).is_ok());
        assert!(unify(&wide, &narrow).is_err());
    }

    #[test]
    fn substitution_reaches_nested_positions() {
        let ty = Type::List(Box::new(Type::Variable(2)));
        let outcome = unify(&Type::Variable(2), &Type::Bool).expect("binds");
        assert_eq!(
            substitute(&ty, &outcome.substitutions),
            Type::List(Box::new(Type::Bool))
        );
    }
}

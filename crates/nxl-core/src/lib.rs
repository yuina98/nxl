//! Types, rows and the two stages.
//!
//! The representation is deliberately small: a type is a small enum, a row is a sorted map
//! of labels to types with at most one row variable, and stages are a marker on the type.
//! Unification over that shape is the one algorithm the rest of the compiler leans on, so
//! it lives here with its own tests rather than inside a pass.

use std::collections::BTreeMap;

/// The identity of one lexical binding, allocated where it is made.
///
/// Two bindings of one name are two symbols — an inner `let` shadows an outer one, and a
/// pattern binds its own — so a reference is written by the symbol it resolved to rather than
/// by the spelling, and the lowering can say the two apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymbolId(pub u32);
use std::fmt;

pub mod path;
pub mod protocol;
pub mod reserved;
pub mod unify;
pub mod unit;

/// A type variable. Level-based generalization gives the variable its level, but the
/// checker owns levels; here an id is only a name.
pub type TypeVar = u32;
/// A row's rest: what the fields a record does not name are. `Map<Str, T>` keeps `T` here, so
/// the value type can reach the target language's `attrsOf`.
pub type RowVar = Box<Type>;

/// A field label. Records may hold several entries under one label, which is what makes
/// `{ a = 1 } & { a = 2 }` meaningful; the join decides which one wins.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label(pub String);

impl Label {
    pub fn new(name: impl Into<String>) -> Label {
        Label(name.into())
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A row: labels to types plus at most one leftover variable.
///
/// The invariant is that `fields` is sorted, and that a label appears once. Several
/// definitions of one attribute are joined into a single type by the merge, which is where
/// Nix's repeated `a = …` is decided; the type of the result is the join of the parts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    pub fields: BTreeMap<Label, Type>,
    /// `Some(v)` when the record may carry more fields than the ones written; `v` is what one
    /// of them holds.
    pub rest: Option<RowVar>,
}

impl Row {
    pub fn closed(fields: impl IntoIterator<Item = (Label, Type)>) -> Row {
        Row {
            fields: fields.into_iter().collect(),
            rest: None,
        }
    }

    pub fn open(fields: impl IntoIterator<Item = (Label, Type)>, rest: Type) -> Row {
        Row {
            fields: fields.into_iter().collect(),
            rest: Some(Box::new(rest)),
        }
    }

    /// A record whose extra fields hold `value`: `Map<Str, value>`.
    pub fn of(value: Type) -> Row {
        Row {
            fields: BTreeMap::new(),
            rest: Some(Box::new(value)),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.rest.is_none()
    }

    pub fn get(&self, label: &Label) -> Option<&Type> {
        self.fields.get(label)
    }

    /// Labels only on one side, which is what a failed unification reports.
    pub fn difference(&self, other: &Row) -> Vec<Label> {
        self.fields
            .keys()
            .filter(|label| !other.fields.contains_key(*label))
            .cloned()
            .collect()
    }
}

/// A variant member: a label and an optional payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantMember {
    pub name: Label,
    pub payload: Option<Type>,
}

/// The effect a computation may perform. A module body is a computation; which effects it
/// may use is decided by the handler that consumes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Effect {
    /// Writing into the configuration tree.
    Config,
    /// Declaring an order between list items.
    Order,
    /// Assertions that become runtime checks.
    Fail,
    /// Build items: dependencies, phases, metadata.
    Build,
}

impl Effect {
    pub fn as_str(self) -> &'static str {
        match self {
            Effect::Config => "Config",
            Effect::Order => "Order",
            Effect::Fail => "Fail",
            Effect::Build => "Build",
        }
    }
}

/// Whether a value is known at compile time or only when Nix evaluates the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Known now: literals, option names, import paths, patch lists.
    Static,
    /// Known when the generated expression runs.
    Dynamic,
}

/// An effect row, sorted and deduplicated, and whether its emptiness was stated.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EffectRow {
    effects: Vec<Effect>,
    /// `! Empty` says the call performs nothing, so a body that performs an effect does not
    /// meet the row. A row that names effects is a lower bound instead: the effects of the
    /// body join it, which is what keeps a `! Build` annotation on a body that also writes
    /// configuration.
    exact: bool,
}

impl EffectRow {
    /// The row nothing states: no effects, and a body may add any.
    pub fn empty() -> EffectRow {
        EffectRow::default()
    }

    /// `! Empty`: no effects, stated as a promise no body may extend.
    pub fn exactly_empty() -> EffectRow {
        EffectRow {
            effects: Vec::new(),
            exact: true,
        }
    }

    pub fn of(effects: impl IntoIterator<Item = Effect>) -> EffectRow {
        let mut effects: Vec<Effect> = effects.into_iter().collect();
        effects.sort();
        effects.dedup();
        EffectRow {
            effects,
            exact: false,
        }
    }

    /// The effects of the row; empty for the row `Empty` names.
    pub fn effects(&self) -> &[Effect] {
        &self.effects
    }

    /// Whether the row was written as `! Empty`.
    pub fn is_exact(&self) -> bool {
        self.exact
    }

    pub fn is_empty(&self) -> bool {
        self.effects.is_empty()
    }

    pub fn union(&self, other: &EffectRow) -> EffectRow {
        let mut effects = self.effects.clone();
        effects.extend(other.effects.iter().copied());
        effects.sort();
        effects.dedup();
        EffectRow {
            effects,
            exact: self.exact && other.exact,
        }
    }

    pub fn contains(&self, effect: Effect) -> bool {
        self.effects.contains(&effect)
    }

    /// Whether the row puts a bound on the body it describes. `! Empty` and a row that names
    /// an effect both do; the row nothing states — a function written without a `!` clause,
    /// or an inferred one — says nothing about what a body may perform and bounds nothing.
    pub fn states_bound(&self) -> bool {
        self.exact || !self.effects.is_empty()
    }

    /// The effects `self` performs that `bound` does not name. A written row is an upper bound
    /// of what the body runs: a body that performs fewer effects than its annotation is the
    /// subtype the row allows, and one that performs an effect the row leaves out is not.
    pub fn beyond(&self, bound: &EffectRow) -> Vec<Effect> {
        self.effects
            .iter()
            .copied()
            .filter(|effect| !bound.contains(*effect))
            .collect()
    }

    /// The row as a reader of a diagnostic writes it: `Empty`, or the effect names joined
    /// with `|`, so a message quotes the annotation it is about.
    pub fn written(&self) -> String {
        if self.effects.is_empty() {
            return "Empty".to_string();
        }
        self.effects
            .iter()
            .map(|effect| effect.as_str())
            .collect::<Vec<_>>()
            .join(" | ")
    }

    pub fn subtract(&self, effect: Effect) -> EffectRow {
        EffectRow {
            effects: self
                .effects
                .iter()
                .copied()
                .filter(|e| *e != effect)
                .collect(),
            exact: self.exact,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Bool,
    Int,
    Float,
    Str,
    Path,
    /// `Port` is `Int` with a range; keeping the name makes a diagnostic readable.
    Port,
    Derivation,
    /// `DeferredModule`: a module the target language's module system evaluates later, so its
    /// shape is that system's to check. The target type is written, which is why the name is
    /// kept rather than erased into `Any`.
    DeferredModule,
    /// `Lines`: a string the target language concatenates when several modules write one, so
    /// the name survives to `types.lines` rather than becoming `Str`.
    Lines,
    /// `Json`: a value the target language can serialise. Its shape is not ours to check, and
    /// the name reaches `types.json`.
    Json,
    /// `Attrs`: an attribute set nothing constrains. `Map<Str, T>` says what the entries hold,
    /// and this says only that there are entries.
    Attrs,
    /// `Anything`: a value the target language merges deeply and constrains at no point.
    Anything,
    /// `NonEmptyStr`: a string that may not be empty.
    NonEmptyStr,
    /// `StrMatching("…")`: a string the written pattern accepts.
    StrMatching(String),
    /// `SeparatedString("…")`: a string the target language joins with the separator.
    SeparatedString(String),
    /// `NonEmptyList<T>`: a list with at least one element.
    NonEmptyList(Box<Type>),
    /// `Unique<T>`: the shape of `T`, but two modules defining it are a conflict.
    Unique(Box<Type>),
    /// `OneOf<A, B, …>`: a value meeting one of the members.
    OneOf(Vec<Type>),
    /// `IntBetween(lo, hi)`: an integer in the written range.
    IntBetween {
        low: i64,
        high: i64,
    },
    /// `Toml`: a value the target language serialises as TOML.
    Toml,
    /// `PositiveInt` and `UnsignedInt`: an integer the target language bounds. The bound is
    /// written, so a reader of the option type sees which end is closed.
    BoundedInt(IntBound),
    /// `Either<A, B>`: a value meeting one of the two.
    Either(Box<Type>, Box<Type>),
    Null,
    /// `?T`: `None` or `Some T`.
    Optional(Box<Type>),
    List(Box<Type>),
    /// `Map<Str, T>`: keys come from the data, and every entry holds `T`. A map is not a
    /// record: its fields are entries, so a rest in `Row` no longer has to stand for both.
    Map {
        key: Box<Type>,
        val: Box<Type>,
    },
    Record(Row),
    Variant(Vec<VariantMember>),
    /// Parameters keep their names, because a call in the package language reads better
    /// with them and a mismatch names the parameter.
    Function {
        params: Vec<(Option<String>, Type)>,
        result: Box<Type>,
        effects: EffectRow,
    },
    /// An abstract type supplied by a module, such as `ServiceUnit`.
    Named {
        name: String,
        arguments: Vec<Type>,
    },
    /// A variable the checker may bind.
    Variable(TypeVar),
    /// The type of `Unit`: the result of handling `Config`. It only exists at stage 0.
    Unit,
    /// A stage-1 value: `⟨τ⟩` is what Nix computes.
    Dynamic(Box<Type>),
    /// `Static τ`: the value must be known at compile time, as an import path must.
    Static(Box<Type>),
    /// The gradual boundary: no static shape, checked by a contract where a shape is needed.
    Any,
    /// `Secret τ`: the value may only flow into a secret position.
    Secret(Box<Type>),
    /// `2 | 3`: exactly the values the members name, regardless of `base`. The base is what
    /// the target language can express, and what a value is checked against first.
    Union {
        base: Box<Type>,
        members: Vec<Literal>,
    },
    /// `τ where φ`: a value with a refinement. The refinement is not part of unification; it
    /// is checked separately, and two refinements unify to the weaker one.
    Refined {
        base: Box<Type>,
        refinement: String,
    },
    /// A type the checker could not build, so a later diagnostic is not a cascade.
    Error,
}

/// The lower bound an integer type states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IntBound {
    /// `UnsignedInt`: zero or more.
    Unsigned,
    /// `PositiveInt`: one or more.
    Positive,
}

impl IntBound {
    /// The name a reader wrote, which is also the one a diagnostic uses.
    pub fn name(self) -> &'static str {
        match self {
            IntBound::Unsigned => "UnsignedInt",
            IntBound::Positive => "PositiveInt",
        }
    }
}

/// A value an `Enum` names: the literal a refined type accepts.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
}

impl Eq for Literal {}

impl Literal {
    /// The literal as it is written, for a diagnostic.
    pub fn written(&self) -> String {
        match self {
            Literal::Int(value) => value.to_string(),
            Literal::Float(value) => value.to_string(),
            Literal::Str(value) => format!("\"{value}\""),
            Literal::Bool(value) => value.to_string(),
        }
    }
}

impl Type {
    pub fn unit() -> Type {
        Type::Unit
    }

    pub fn string() -> Type {
        Type::Str
    }

    pub fn is_any(&self) -> bool {
        matches!(self, Type::Any)
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Type::Error)
    }

    pub fn stage(&self) -> Stage {
        match self {
            Type::Dynamic(_) => Stage::Dynamic,
            _ => Stage::Static,
        }
    }

    /// A reference form of [`Type::unstage`], for matching on a borrowed type.
    pub fn unstage_ref(&self) -> &Type {
        match self {
            Type::Dynamic(inner) | Type::Static(inner) => inner,
            other => other,
        }
    }

    pub fn is_static(&self) -> bool {
        matches!(self, Type::Static(_))
    }

    /// The shape of the value a read of an option sees.
    ///
    /// `?T` says a writer may leave the field out and `τ where φ` says what the value has to
    /// satisfy: neither is part of the shape a reader inspects, so a field of a record option
    /// stays readable and a comparison sees the base type. The value a read produces has its
    /// defaults applied, which is why the omission layer comes off as well.
    pub fn value_shape(&self) -> Type {
        match self.unstage_ref() {
            Type::Optional(inner) => inner.value_shape(),
            Type::Refined { base, .. } => base.value_shape(),
            Type::Record(row) => Type::Record(Row {
                fields: row
                    .fields
                    .iter()
                    .map(|(label, field)| (label.clone(), field.value_shape()))
                    .collect(),
                rest: row.rest.as_ref().map(|rest| Box::new(rest.value_shape())),
            }),
            Type::List(inner) => Type::List(Box::new(inner.value_shape())),
            other => other.clone(),
        }
    }

    /// Removes a stage marker, which is what a cast into a dynamic position does.
    pub fn unstage(self) -> Type {
        match self {
            Type::Dynamic(inner) | Type::Static(inner) => *inner,
            other => other,
        }
    }

    /// The arithmetic and comparison types a refinement may narrow.
    pub fn numeric(&self) -> bool {
        matches!(self, Type::Int | Type::Float | Type::Port)
    }

    /// `base` narrowed to `members`, with the members deduplicated and in written order, so a
    /// union written two ways displays one way and a diagnostic lists them predictably.
    pub fn union(base: Type, members: Vec<Literal>) -> Type {
        let mut members: Vec<Literal> = members
            .into_iter()
            .filter(|member| match (member, &base) {
                // A member the base cannot hold is a mistake the caller reports; dropping it
                // here keeps one bad member from making the whole union unprintable.
                (Literal::Int(_), Type::Str) => false,
                (Literal::Str(_), Type::Int) => false,
                _ => true,
            })
            .collect();
        members.sort_by_key(Literal::written);
        members.dedup();
        Type::Union {
            base: Box::new(base),
            members,
        }
    }

    /// A short name for diagnostics.
    pub fn name(&self) -> String {
        match self {
            Type::Bool => "Bool".into(),
            Type::Int => "Int".into(),
            Type::Float => "Float".into(),
            Type::Str => "Str".into(),
            Type::Path => "Path".into(),
            Type::Port => "Port".into(),
            Type::Derivation => "Derivation".into(),
            Type::DeferredModule => "DeferredModule".into(),
            Type::Lines => "Lines".into(),
            Type::Json => "Json".into(),
            Type::Attrs => "Attrs".into(),
            Type::Anything => "Anything".into(),
            Type::NonEmptyStr => "NonEmptyStr".into(),
            Type::StrMatching(pattern) => format!("StrMatching({pattern:?})"),
            Type::SeparatedString(separator) => format!("SeparatedString({separator:?})"),
            Type::NonEmptyList(inner) => format!("NonEmptyList<{}>", inner.name()),
            Type::Unique(inner) => format!("Unique<{}>", inner.name()),
            Type::OneOf(members) => format!(
                "OneOf<{}>",
                members
                    .iter()
                    .map(Type::name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Type::IntBetween { low, high } => format!("IntBetween({low}, {high})"),
            Type::Toml => "Toml".into(),
            Type::BoundedInt(bound) => bound.name().into(),
            Type::Either(left, right) => format!("Either<{}, {}>", left.name(), right.name()),
            Type::Null => "null".into(),
            Type::Optional(inner) => format!("?{}", inner.name()),
            Type::List(inner) => format!("[{}]", inner.name()),
            Type::Map { key, val } => format!("Map<{}, {}>", key.name(), val.name()),
            // `2 | 3` reads better than "union", and it is what a reader wrote.
            Type::Union { members, .. } => members
                .iter()
                .map(Literal::written)
                .collect::<Vec<_>>()
                .join(" | "),
            Type::Record(_) => "record".into(),
            Type::Variant(_) => "variant".into(),
            Type::Function { params, result, .. } => {
                let parts: Vec<String> = params
                    .iter()
                    .map(|(name, ty)| match name {
                        Some(name) => format!("{name}: {}", ty.name()),
                        None => ty.name(),
                    })
                    .collect();
                format!("({}) -> {}", parts.join(", "), result.name())
            }
            Type::Named { name, arguments } if arguments.is_empty() => name.clone(),
            Type::Named { name, arguments } => {
                let parts: Vec<String> = arguments.iter().map(Type::name).collect();
                format!("{name}<{}>", parts.join(", "))
            }
            // A variable is a type the check has not settled yet. Its id is the checker's
            // bookkeeping: printing it gave a reader `?t1`, which looks like a type they
            // could look up. One letter says the type is still open, and where a message
            // names the same variable twice it reads as the same `T`.
            Type::Variable(_) => "T".into(),
            Type::Unit => "Unit".into(),
            Type::Dynamic(inner) => format!("⟨{}⟩", inner.name()),
            Type::Static(inner) => format!("Static {}", inner.name()),
            Type::Any => "Dynamic".into(),
            Type::Secret(inner) => format!("Secret {}", inner.name()),
            Type::Refined {
                base, refinement, ..
            } => {
                format!("{} where {refinement}", base.name())
            }
            Type::Error => "<error>".into(),
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

/// The classical parameter names a generic argument uses, so `BuildEnv` reads as a set of
/// packages rather than as an unknown.
pub fn is_builtin_name(name: &str) -> bool {
    matches!(
        name,
        "Bool"
            | "Int"
            | "Float"
            | "Str"
            | "Path"
            | "Port"
            | "Derivation"
            | "Raw"
            | "Any"
            | "Map"
            | "LazyMap"
            | "Submodule"
            | "Enum"
            | "Secret"
            | "Dynamic"
            | "Unit"
    )
}

/// Joins two types where the source has several values of one slot: the elements of a list,
/// or the branches of an `if`.
///
/// A list may hold records with different fields, and the merged record is what the checker
/// should report; a variant may gain members; an optional slot absorbs a plain value. When
/// none of those apply, the two must unify.
pub fn join_types(left: &Type, right: &Type) -> Type {
    match (left, right) {
        (Type::Any, _) | (_, Type::Any) => Type::Any,
        (Type::Error, other) | (other, Type::Error) => other.clone(),
        (Type::Record(a), Type::Record(b)) => {
            let mut row = a.clone();
            for (label, field) in &b.fields {
                row.fields.insert(label.clone(), field.clone());
            }
            // Which of the two shapes the extra fields have: the first that says.
            row.rest = a.rest.clone().or_else(|| b.rest.clone());
            Type::Record(row)
        }
        (Type::Variant(a), Type::Variant(b)) => {
            let mut members = a.clone();
            for member in b {
                if !members.iter().any(|existing| existing.name == member.name) {
                    members.push(member.clone());
                }
            }
            Type::Variant(members)
        }
        (Type::Optional(a), other) | (other, Type::Optional(a)) => {
            Type::Optional(Box::new(join_types(a, other)))
        }
        // Anything else has to meet, and `Any` is the top of the lattice, so a mixture that
        // cannot meet still has a type: the gradual one.
        _ => {
            if unify::unify(left, right).is_ok() {
                left.clone()
            } else {
                Type::Any
            }
        }
    }
}

/// Turns a written type name with its arguments into the core type. `Enum([...])` becomes a
/// refinement on `Str`, which is what makes `Enum(["a", "b"])` checkable: the checker knows
/// the set of allowed strings instead of only that it is a string.
pub fn builtin(name: &str, arguments: Vec<Type>) -> Option<Type> {
    Some(match name {
        "Bool" => Type::Bool,
        "Int" => Type::Int,
        "Float" => Type::Float,
        "Str" => Type::Str,
        "Path" => Type::Path,
        "Port" => Type::Port,
        "Derivation" | "Package" => Type::Derivation,
        // A module is a record or a lambda, and which fields it writes is the module
        // system's to decide; keeping the name is what lets the target type say
        // `deferredModule` instead of `raw`.
        "DeferredModule" => Type::DeferredModule,
        "Lines" => Type::Lines,
        "Json" => Type::Json,
        // An attribute set nothing constrains. A map says what its entries hold, so the two
        // stay apart rather than folding into `attrsOf raw`.
        "Attrs" => Type::Attrs,
        "Anything" => Type::Anything,
        "NonEmptyStr" => Type::NonEmptyStr,
        "Toml" => Type::Toml,
        // A constructor over one type: the shape is the member's, and the name says what
        // extra rule the target language applies.
        "NonEmptyList" => {
            Type::NonEmptyList(Box::new(arguments.into_iter().next().unwrap_or(Type::Any)))
        }
        "Unique" => Type::Unique(Box::new(arguments.into_iter().next().unwrap_or(Type::Any))),
        "OneOf" => Type::OneOf(arguments),
        "UnsignedInt" => Type::BoundedInt(IntBound::Unsigned),
        "PositiveInt" => Type::BoundedInt(IntBound::Positive),
        // `Either<A, B>`: the value meets one side. A name without two arguments has no
        // second shape to accept, so the value is taken as it is.
        "Either" => {
            let mut arguments = arguments.into_iter();
            match (arguments.next(), arguments.next()) {
                (Some(left), Some(right)) => Type::Either(Box::new(left), Box::new(right)),
                _ => Type::Any,
            }
        }
        "Unit" => Type::Unit,
        "Raw" | "Any" => Type::Any,
        "Dynamic" => Type::Any,
        // `Map<Str, T>`: the key type is the first argument and the value the last, and the
        // two are kept apart — a map's fields are entries, not a record's fields.
        "Map" | "LazyMap" => {
            let mut arguments = arguments.into_iter();
            let key = arguments.next().unwrap_or(Type::Str);
            let val = arguments.last().unwrap_or(Type::Any);
            Type::Map {
                key: Box::new(key),
                val: Box::new(val),
            }
        }
        // `Submodule { … }` describes the shape itself, so it *is* that record.
        "Submodule" => arguments
            .into_iter()
            .next()
            .unwrap_or(Type::Record(Row::of(Type::Any))),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effect_rows_are_sets() {
        let a = EffectRow::of([Effect::Config, Effect::Order]);
        let b = EffectRow::of([Effect::Order, Effect::Fail]);
        assert_eq!(
            a.union(&b),
            EffectRow::of([Effect::Config, Effect::Order, Effect::Fail])
        );
        assert!(a.union(&b).contains(Effect::Fail));
        assert!(!a.subtract(Effect::Config).contains(Effect::Config));
    }

    #[test]
    fn a_row_bounds_the_body_only_when_something_states_it() {
        // The row nothing states bounds nothing, which is what keeps an arrow written without
        // a `!` clause from denying every effect its body performs.
        assert!(!EffectRow::empty().states_bound());
        assert!(EffectRow::exactly_empty().states_bound());
        assert!(EffectRow::of([Effect::Config]).states_bound());
    }

    #[test]
    fn a_body_may_perform_less_than_its_row_and_nothing_it_leaves_out() {
        let body = EffectRow::of([Effect::Config, Effect::Fail]);
        let declared = EffectRow::of([Effect::Config, Effect::Fail, Effect::Build]);
        // Purer than the annotation: `Build` is declared and never performed, and the body is
        // the subtype the row allows.
        assert!(body.beyond(&declared).is_empty());
        // An effect the annotation leaves out is beyond it.
        assert_eq!(
            body.beyond(&EffectRow::of([Effect::Config])),
            vec![Effect::Fail]
        );
        // `! Empty` is the empty upper bound, so any effect is beyond it.
        assert_eq!(
            body.beyond(&EffectRow::exactly_empty()),
            vec![Effect::Config, Effect::Fail]
        );
    }

    #[test]
    fn a_row_is_written_the_way_the_annotation_names_it() {
        assert_eq!(EffectRow::exactly_empty().written(), "Empty");
        assert_eq!(
            EffectRow::of([Effect::Fail, Effect::Config]).written(),
            "Config | Fail"
        );
    }

    #[test]
    fn empty_states_the_empty_row_and_joins_to_the_other_row() {
        let empty = EffectRow::exactly_empty();
        assert!(empty.is_empty());
        assert!(empty.effects().is_empty());
        assert!(empty.is_exact());
        // The row nothing states is the same set; only the stated one is a promise.
        assert!(EffectRow::empty().is_empty());
        assert!(!EffectRow::empty().is_exact());
        // The empty row is the identity of the join, and stating it twice states nothing new.
        let config = EffectRow::of([Effect::Config]);
        assert_eq!(empty.union(&config), config);
        assert_eq!(config.union(&empty), config);
        assert_eq!(empty.union(&empty), empty);
    }

    #[test]
    fn a_row_reports_what_is_missing_from_the_other_side() {
        let row = Row::closed([(Label::new("a"), Type::Int), (Label::new("b"), Type::Int)]);
        let other = Row::closed([(Label::new("a"), Type::Int)]);
        assert_eq!(row.difference(&other), vec![Label::new("b")]);
        assert!(other.difference(&row).is_empty());
    }

    #[test]
    fn a_stage_marker_is_removed_by_a_cast() {
        let dynamic = Type::Dynamic(Box::new(Type::Str));
        assert_eq!(dynamic.stage(), Stage::Dynamic);
        assert_eq!(dynamic.unstage(), Type::Str);
        assert_eq!(Type::Str.stage(), Stage::Static);
    }

    #[test]
    fn a_value_shape_drops_the_refinement_and_the_omission_layer() {
        // A read of an option sees the value: the default fills the field and the refinement
        // is the `apply` the value meets, so neither is part of what a reader inspects.
        let declared = Type::Refined {
            base: Box::new(Type::Record(Row::closed([(
                Label::new("port"),
                Type::Optional(Box::new(Type::Int)),
            )]))),
            refinement: "self.port > 0".into(),
        };
        assert_eq!(
            declared.value_shape(),
            Type::Record(Row::closed([(Label::new("port"), Type::Int)]))
        );
        // A type that says nothing more than its shape is its own value shape.
        assert_eq!(Type::Int.value_shape(), Type::Int);
        assert_eq!(
            Type::List(Box::new(Type::Optional(Box::new(Type::Str)))).value_shape(),
            Type::List(Box::new(Type::Str))
        );
    }

    #[test]
    fn an_unsettled_type_reads_as_an_open_one() {
        // `null` is `?t` until something settles it, so the answer a hover gives names the
        // openness rather than the checker's variable.
        assert_eq!(Type::Variable(1).name(), "T");
        assert_eq!(Type::Optional(Box::new(Type::Variable(2))).name(), "?T");
    }

    #[test]
    fn builtin_names_expand_to_their_shape() {
        assert_eq!(builtin("Bool", vec![]), Some(Type::Bool));
        assert_eq!(builtin("Dynamic", vec![]), Some(Type::Any));
        assert_eq!(builtin("Nothing", vec![]), None);
    }
}

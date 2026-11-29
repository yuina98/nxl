//! The standard library the compiler carries inside the binary.
//!
//! The library is written in the language it serves: `std/*.nxl` are ordinary sources, and
//! `import @std/pkg` names one the way `import ./pkg.nxl` names a file on disk. Nothing about
//! Nixpkgs, a module system or a flake shape is therefore written into the elaborator or the
//! lowering — it is library code the compiler happens to ship.
//!
//! The sources are embedded rather than read from a directory, because a tree that is copied
//! into the store without them would compile differently from the one that has them.

use std::path::Path;
use std::sync::Arc;

use nxl_syntax::ast;

/// The prefix an import writes to name the library: `@std/nix`.
pub const PREFIX: &str = "@std/";

/// The files, by the name an import writes after the prefix, in the order a directory
/// listing would give.
const FILES: &[(&str, &str)] = &[
    ("nix", include_str!("../../../std/nix.nxl")),
    ("pkg", include_str!("../../../std/pkg.nxl")),
    ("flake", include_str!("../../../std/flake.nxl")),
    ("stdenv", include_str!("../../../std/stdenv.nxl")),
    ("builder", include_str!("../../../std/builder.nxl")),
    ("autotools", include_str!("../../../std/autotools.nxl")),
    ("cargo", include_str!("../../../std/cargo.nxl")),
    ("cmake", include_str!("../../../std/cmake.nxl")),
    ("dotnet", include_str!("../../../std/dotnet.nxl")),
    ("gnome", include_str!("../../../std/gnome.nxl")),
    ("go", include_str!("../../../std/go.nxl")),
    ("haskell", include_str!("../../../std/haskell.nxl")),
    ("maven", include_str!("../../../std/maven.nxl")),
    ("meson", include_str!("../../../std/meson.nxl")),
    ("node", include_str!("../../../std/node.nxl")),
    ("ocaml", include_str!("../../../std/ocaml.nxl")),
    ("perl", include_str!("../../../std/perl.nxl")),
    ("pnpm", include_str!("../../../std/pnpm.nxl")),
    ("python", include_str!("../../../std/python.nxl")),
    (
        "python-application",
        include_str!("../../../std/python-application.nxl"),
    ),
    (
        "python-script",
        include_str!("../../../std/python-script.nxl"),
    ),
    ("qt", include_str!("../../../std/qt.nxl")),
    ("ruby-gem", include_str!("../../../std/ruby-gem.nxl")),
    ("ruby-script", include_str!("../../../std/ruby-script.nxl")),
    (
        "shell-script",
        include_str!("../../../std/shell-script.nxl"),
    ),
];

/// The path an import of `name` resolves to: `@std/pkg` is `@std/pkg.nxl`. The form is not a
/// file — no directory of that name exists — so a loader that does not know the library
/// simply finds nothing, and a diagnostic quotes a path a reader can adjust.
pub fn path_of(written: &str) -> Option<String> {
    let name = written.strip_prefix(PREFIX)?;
    let name = name.strip_suffix(".nxl").unwrap_or(name);
    Some(format!("{PREFIX}{name}.nxl"))
}

/// The name of the file a path stands for, without the prefix and the extension.
pub fn name_of<'a>(path: &'a Path) -> Option<&'a str> {
    let text = path.to_str()?;
    let name = text.strip_prefix(PREFIX)?;
    Some(name.strip_suffix(".nxl").unwrap_or(name))
}

/// Whether a path names the library rather than a file in the tree.
pub fn is_std(path: &Path) -> bool {
    path.to_str().is_some_and(|text| text.starts_with(PREFIX))
}

/// The library the compiler reads, which a caller may point at a directory of its own.
///
/// The files the compiler carries are the default; a directory given to [`use_directory`]
/// answers for the files it holds, so a tree can restate the rows `std/flake.nxl` writes
/// (`constructors`, the contexts, `home_users`) without the compiler being rebuilt. A file the
/// directory holds that the compiler does not carry joins the library.
pub struct Library {
    dir: Option<std::path::PathBuf>,
}

/// The directory the library is read from, when a caller named one.
static DIRECTORY: std::sync::RwLock<Option<std::path::PathBuf>> = std::sync::RwLock::new(None);

/// Reads the library from `dir` for the rest of the run.
pub fn use_directory(dir: impl Into<std::path::PathBuf>) {
    *DIRECTORY.write().expect("the library directory") = Some(dir.into());
}

/// The library the compiler is reading: the embedded files, unless a directory was named.
pub fn library() -> Library {
    match DIRECTORY.read().expect("the library directory").clone() {
        Some(dir) => Library { dir: Some(dir) },
        None => Library { dir: None },
    }
}

impl Library {
    /// The files the compiler carries, with nothing over them.
    pub fn embedded() -> Library {
        Library { dir: None }
    }

    /// The same, with `dir` answering for the files it holds.
    pub fn at(dir: impl Into<std::path::PathBuf>) -> Library {
        Library {
            dir: Some(dir.into()),
        }
    }

    /// The text of a library file, as written.
    pub fn text(&self, path: &Path) -> Option<String> {
        let name = name_of(path)?;
        if let Some(dir) = &self.dir {
            if let Ok(text) = std::fs::read_to_string(dir.join(format!("{name}.nxl"))) {
                return Some(text);
            }
        }
        FILES
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, text)| (*text).to_string())
    }

    /// Every file, by name, so a caller that writes the library out — a bundle does — sees the
    /// same set the loader serves.
    pub fn files(&self) -> Vec<(String, String)> {
        let mut names: Vec<String> = FILES.iter().map(|(name, _)| (*name).to_string()).collect();
        if let Some(dir) = &self.dir
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            let mut found: Vec<String> = entries
                .flatten()
                .filter_map(|entry| {
                    let path = entry.path();
                    let name = path.file_stem()?.to_str()?.to_string();
                    (path.extension().is_some_and(|extension| extension == "nxl")
                        && !names.contains(&name))
                    .then_some(name)
                })
                .collect();
            found.sort();
            names.extend(found);
        }
        names
            .into_iter()
            .filter_map(|name| {
                let text = self.text(Path::new(&format!("{PREFIX}{name}.nxl")))?;
                Some((name, text))
            })
            .collect()
    }

    /// A library file, parsed and lowered, as an importer needs it.
    pub fn load(&self, path: &Path) -> Option<Arc<ast::File>> {
        let text = self.text(path)?;
        let parsed = nxl_syntax::parse(&text);
        if !parsed.errors.is_empty() {
            return None;
        }
        Some(Arc::new(
            nxl_syntax::lower(parsed.syntax(), Arc::new(path.to_path_buf())).file,
        ))
    }
}

/// The text of a library file, as written, from the library the compiler is reading.
pub fn text(path: &Path) -> Option<String> {
    library().text(path)
}

/// Every file, by name, so a caller that writes the library out — a bundle does — sees the
/// same set the loader serves.
pub fn files() -> Vec<(String, String)> {
    library().files()
}

/// The conventions `stdenv` builds by, which `std/stdenv.nxl` states and the package lowering
/// reads. Nothing here is a value the generated expression carries: it is what the compiler
/// needs to know to write one, kept where it can be changed without a compiler release.
///
/// The pieces the wrapper of a `path` dependency is written from.
pub struct WrapScript {
    /// The pattern every program in the output matches.
    pub all: String,
    /// How the loop over the programs opens.
    pub open: String,
    /// What follows the program the loop is on: the body of the `for`.
    pub opens_body: String,
    /// What a program that is not there does.
    pub skip: String,
    /// The wrapper one program gets.
    pub wrap: String,
    /// How the loop closes.
    pub close: String,
    /// The directory a program named in `wrapBins` sits in.
    pub bin: String,
}

pub struct Stdenv {
    /// The call a derivation is made by when the body names no builder.
    pub builder: Vec<String>,
    /// The attribute a `from` clause transforms a derivation through.
    pub override_attrs: String,
    /// The attribute an `args` entry of a `from` package sets.
    pub override_args: String,
    /// The attribute a dependency role is listed under.
    pub inputs: Vec<(String, String)>,
    /// The role whose packages are linked into the build, so they come from the same set.
    pub library_role: String,
    /// The role whose packages are wrapped onto `PATH` rather than listed.
    pub path_role: String,
    /// The role and `passthru` name of the packages a development shell adds.
    pub dev_role: (String, String),
    /// The attribute a role the library does not name falls back to.
    pub default_input: String,
    /// The input lists a `from` package appends to.
    pub inherited_inputs: Vec<String>,
    /// The attribute the wrapper of a `path` dependency is added to.
    pub wrap_input: String,
    /// The program that wraps.
    pub wrap_program: String,
    /// The suffix a phase's script is written under.
    pub phase_suffix: String,
    /// The line a phase's script opens with.
    pub phase_header: String,
    /// The call a phase makes before its body.
    pub hook_prefix: String,
    /// The call a phase makes after its body.
    pub hook_suffix: String,
    /// The hooks a phase appends to, rather than replacing.
    pub hooks: Vec<String>,
    /// The script that puts a program on its `PATH`.
    pub wrap: WrapScript,
    /// The attribute a body's `patches` writes.
    pub patches: String,
    /// The file a patch stack's directory lists its patches in.
    pub patch_series: String,
}

/// What the library states, or the empty set when it says nothing — a compendium of
/// conventions, not something the compiler refuses to run without.
pub fn stdenv() -> Stdenv {
    let contract = Stdenv {
        builder: Vec::new(),
        override_attrs: String::new(),
        override_args: String::new(),
        inputs: Vec::new(),
        library_role: String::new(),
        path_role: String::new(),
        dev_role: (String::new(), String::new()),
        default_input: String::new(),
        inherited_inputs: Vec::new(),
        wrap_input: String::new(),
        wrap_program: String::new(),
        phase_suffix: String::new(),
        phase_header: String::new(),
        hook_prefix: String::new(),
        hook_suffix: String::new(),
        hooks: Vec::new(),
        wrap: WrapScript {
            all: String::new(),
            open: String::new(),
            opens_body: String::new(),
            skip: String::new(),
            wrap: String::new(),
            close: String::new(),
            bin: String::new(),
        },
        patches: String::new(),
        patch_series: String::new(),
    };
    let Some(record) = value("stdenv") else {
        return contract;
    };
    let Some(Value::Record(fields)) = Some(&record) else {
        return contract;
    };
    let mut contract = contract;
    for (name, value) in fields {
        match (name.as_str(), value) {
            ("builder", Value::List(items)) => {
                contract.builder = items
                    .iter()
                    .filter_map(|item| match item {
                        Value::Str(segment) => Some(segment.clone()),
                        _ => None,
                    })
                    .collect();
            }
            ("override_attrs", Value::Str(attribute)) => {
                contract.override_attrs = attribute.clone()
            }
            ("override_args", Value::Str(attribute)) => contract.override_args = attribute.clone(),
            ("inputs", Value::Record(roles)) => {
                contract.inputs = roles
                    .iter()
                    .filter_map(|(role, value)| match value {
                        Value::Str(attribute) => Some((role.clone(), attribute.clone())),
                        _ => None,
                    })
                    .collect();
            }
            ("library_role", Value::Str(role)) => contract.library_role = role.clone(),
            ("path_role", Value::Str(role)) => contract.path_role = role.clone(),
            ("dev_role", Value::Record(fields)) => {
                for (key, value) in fields.iter() {
                    let Value::Str(text) = value else { continue };
                    match key.as_str() {
                        "role" => contract.dev_role.0 = text.clone(),
                        "passthru" => contract.dev_role.1 = text.clone(),
                        _ => {}
                    }
                }
            }
            ("default_input", Value::Str(attribute)) => contract.default_input = attribute.clone(),
            ("wrap_input", Value::Str(attribute)) => contract.wrap_input = attribute.clone(),
            ("wrap_program", Value::Str(program)) => contract.wrap_program = program.clone(),
            ("inherited_inputs", Value::List(items)) => {
                contract.inherited_inputs = items
                    .iter()
                    .filter_map(|item| match item {
                        Value::Str(attribute) => Some(attribute.clone()),
                        _ => None,
                    })
                    .collect();
            }
            ("phase_suffix", Value::Str(suffix)) => contract.phase_suffix = suffix.clone(),
            ("phase_header", Value::Str(header)) => contract.phase_header = header.clone(),
            ("hook_prefix", Value::Str(prefix)) => contract.hook_prefix = prefix.clone(),
            ("hook_suffix", Value::Str(suffix)) => contract.hook_suffix = suffix.clone(),
            ("hooks", Value::List(items)) => {
                contract.hooks = items
                    .iter()
                    .filter_map(|item| match item {
                        Value::Str(hook) => Some(hook.clone()),
                        _ => None,
                    })
                    .collect();
            }
            ("wrap_script", Value::Record(pieces)) => {
                for (key, value) in pieces.iter() {
                    let Value::Str(text) = value else { continue };
                    match key.as_str() {
                        "all" => contract.wrap.all = text.clone(),
                        "open" => contract.wrap.open = text.clone(),
                        "do" => contract.wrap.opens_body = text.clone(),
                        "skip" => contract.wrap.skip = text.clone(),
                        "wrap" => contract.wrap.wrap = text.clone(),
                        "close" => contract.wrap.close = text.clone(),
                        "bin" => contract.wrap.bin = text.clone(),
                        _ => {}
                    }
                }
            }
            ("patches", Value::Str(attribute)) => contract.patches = attribute.clone(),
            ("patch_series", Value::Str(name)) => contract.patch_series = name.clone(),
            _ => {}
        }
    }
    contract
}

/// A value the library states as literals: the compiler reads it before anything is
/// evaluated, so only what can be read without evaluation is here.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    List(Vec<Value>),
    Record(Vec<(String, Value)>),
}

/// The record a file ends with, read as literals.
fn value(name: &str) -> Option<Value> {
    let path = std::path::PathBuf::from(format!("{PREFIX}{name}.nxl"));
    let file = library().load(&path)?;
    let mut value = None;
    for item in &file.items {
        match &item.kind {
            ast::ItemKind::Expr(expr) => value = Some(literal(expr)?),
            // A library file states its data beside the functions that read it, and a `let`
            // is one of those; what the compiler reads is the record the file ends with.
            ast::ItemKind::TypeAlias(_) | ast::ItemKind::Interface(_) | ast::ItemKind::Let(_) => {}
            _ => return None,
        }
    }
    value
}

fn literal(expr: &ast::Expr) -> Option<Value> {
    match &expr.kind {
        // Data is what a plain string holds: a string that interpolates is a computation,
        // and the compiler reads this file before anything is evaluated. A shell script is
        // data too, so the escapes a one-line source needs are read back: `\n`, `\t`, `\"`
        // and `\\`.
        ast::ExprKind::Str(literal) => {
            let raw = literal.raw.trim();
            let text = raw
                .strip_prefix('"')
                .and_then(|rest| rest.strip_suffix('"'))
                .filter(|text| !text.contains("${"))?;
            let mut out = String::new();
            let mut characters = text.chars();
            while let Some(character) = characters.next() {
                match character {
                    '\\' => match characters.next()? {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        _ => return None,
                    },
                    '"' => return None,
                    other => out.push(other),
                }
            }
            Some(Value::Str(out))
        }
        // A list or a record holds what the compiler can read; an entry that is code is
        // skipped rather than making the whole value unreadable, since a library file states
        // its data beside its functions.
        ast::ExprKind::List(items) => Some(Value::List(
            items.iter().filter_map(literal).collect::<Vec<Value>>(),
        )),
        ast::ExprKind::Record(record) => {
            let mut fields = Vec::new();
            for entry in &record.entries {
                let ast::RecordKey::Path(path) = &entry.key else {
                    return None;
                };
                let [ast::Segment::Name(name)] = path.as_slice() else {
                    return None;
                };
                let ast::RecordValue::Expr(value) = &entry.value else {
                    return None;
                };
                if let Some(read) = literal(value) {
                    fields.push((name.clone(), read));
                }
            }
            Some(Value::Record(fields))
        }
        _ => None,
    }
}

/// What a configuration constructor states: the framework it comes from and the shape of the
/// call it becomes.
pub struct Constructor {
    /// The flake input the framework is read from.
    pub input: String,
    /// The function on that input's `lib`.
    pub system: String,
    /// The argument the package set travels as: `pkgs`, or the system's.
    pub package_set: String,
    /// The argument the extra arguments travel as.
    pub args: String,
    /// How the framework reads overlays: `module` when they ride in a module of their own.
    pub overlays: String,
}

/// The constructors `std/flake.nxl` states, and the module a NixOS host gains for Home
/// Manager. A constructor the library does not name gets the one it states for `host`, which
/// is what an unqualified configuration means.
pub fn constructors() -> (Vec<(String, Constructor)>, HomeUsers) {
    let mut rows = Vec::new();
    let mut home_users = HomeUsers::default();
    let Some(Value::Record(fields)) = value("flake") else {
        return (rows, home_users);
    };
    for (name, value) in fields {
        match (name.as_str(), value) {
            ("constructors", Value::Record(constructors)) => {
                for (name, row) in constructors {
                    let Value::Record(fields) = row else {
                        continue;
                    };
                    let mut constructor = Constructor {
                        input: String::new(),
                        system: String::new(),
                        package_set: String::new(),
                        args: String::new(),
                        overlays: String::new(),
                    };
                    for (key, value) in fields.iter() {
                        let Value::Str(text) = value else {
                            continue;
                        };
                        match key.as_str() {
                            "input" => constructor.input = text.clone(),
                            "system" => constructor.system = text.clone(),
                            "package_set" => constructor.package_set = text.clone(),
                            "args" => constructor.args = text.clone(),
                            "overlays" => constructor.overlays = text.clone(),
                            _ => {}
                        }
                    }
                    rows.push((name.clone(), constructor));
                }
            }
            ("home_users", Value::Record(fields)) => {
                for (key, value) in fields.iter() {
                    match (key.as_str(), value) {
                        ("input", Value::Str(text)) => home_users.input = text.clone(),
                        ("module", Value::List(items)) => {
                            home_users.module = items
                                .iter()
                                .filter_map(|item| match item {
                                    Value::Str(segment) => Some(segment.clone()),
                                    _ => None,
                                })
                                .collect();
                        }
                        ("settings", Value::Str(text)) => home_users.settings = text.clone(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    (rows, home_users)
}

/// The constructor a declaration names, as the library states it.
///
/// A name the library does not state has no row: the caller reports it rather than picking a
/// framework the declaration did not ask for.
pub fn constructor(name: &str) -> Option<Constructor> {
    let (rows, _) = constructors();
    rows.iter()
        .find(|(known, _)| known == name)
        .map(|(_, row)| row.clone())
}

/// The constructors the library states, for a report that names them.
pub fn constructor_names() -> Vec<String> {
    constructors().0.into_iter().map(|(name, _)| name).collect()
}

impl Clone for Constructor {
    fn clone(&self) -> Constructor {
        Constructor {
            input: self.input.clone(),
            system: self.system.clone(),
            package_set: self.package_set.clone(),
            args: self.args.clone(),
            overlays: self.overlays.clone(),
        }
    }
}

/// The module a NixOS host gains to run Home Manager inside it.
#[derive(Default)]
pub struct HomeUsers {
    /// The flake input it comes from.
    pub input: String,
    /// Where the module sits in that input.
    pub module: Vec<String>,
    /// The attribute its settings are written under.
    pub settings: String,
}

/// The slots a package export publishes.
pub struct ExportSlots {
    /// What the packages are built as.
    pub packages: String,
    /// The development shells derived from them.
    pub dev_shells: String,
    /// The checks derived from them.
    pub checks: String,
    /// Where the repository's own overlay is handed out.
    pub overlay: Vec<String>,
    /// The name the module set's own output takes inside the expression.
    pub modules: String,
}

/// The slots `std/flake.nxl` states.
pub fn export_slots() -> ExportSlots {
    let mut slots = ExportSlots {
        packages: String::new(),
        dev_shells: String::new(),
        checks: String::new(),
        overlay: Vec::new(),
        modules: String::new(),
    };
    let Some(Value::Record(fields)) = value("flake") else {
        return slots;
    };
    for (name, value) in fields {
        if name != "export_slots" {
            continue;
        }
        let Value::Record(entries) = value else {
            continue;
        };
        for (key, value) in entries.iter() {
            match (key.as_str(), value) {
                ("packages", Value::Str(text)) => slots.packages = text.clone(),
                ("dev_shells", Value::Str(text)) => slots.dev_shells = text.clone(),
                ("checks", Value::Str(text)) => slots.checks = text.clone(),
                ("modules", Value::Str(text)) => slots.modules = text.clone(),
                ("overlay", Value::List(items)) => {
                    slots.overlay = items
                        .iter()
                        .filter_map(|item| match item {
                            Value::Str(text) => Some(text.clone()),
                            _ => None,
                        })
                        .collect();
                }
                _ => {}
            }
        }
    }
    slots
}

/// The pattern a derived check is named by when the declaration states none.
pub fn check_name() -> String {
    let Some(Value::Record(fields)) = value("flake") else {
        return String::new();
    };
    for (name, value) in fields {
        if name == "check_name"
            && let Value::Str(pattern) = value
        {
            return pattern;
        }
    }
    String::new()
}

/// The names a module mounted in `slot` may read without declaring them.
///
/// A context is a record type in `std/flake.nxl`, and its fields are the answer. Nothing in
/// the compiler names a framework: adding one is a type in the library and a slot in the
/// declaration, and the compiler reads both the same way.
pub fn context(slot: &str) -> Option<Vec<String>> {
    let path = std::path::PathBuf::from(format!("{PREFIX}flake.nxl"));
    let file = library().load(&path)?;
    let wanted = format!("Context_{slot}");
    for item in &file.items {
        let ast::ItemKind::TypeAlias(alias) = &item.kind else {
            continue;
        };
        if alias.name != wanted {
            continue;
        }
        let ast::TypeKind::Record { fields, .. } = &alias.ty.kind else {
            return None;
        };
        return Some(
            fields
                .iter()
                .filter_map(|field| match field {
                    ast::RecordTypeField::Field { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .collect(),
        );
    }
    None
}

/// Every name any context the library states binds.
///
/// A check that asks whether a name is one a framework binds rather than one the file wrote
/// needs the whole vocabulary: the union is read from the same types `context` reads, so a
/// context added to `@std/flake` is in the union without the compiler naming a framework.
pub fn context_names() -> Vec<String> {
    let path = std::path::PathBuf::from(format!("{PREFIX}flake.nxl"));
    let Some(file) = library().load(&path) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    for item in &file.items {
        let ast::ItemKind::TypeAlias(alias) = &item.kind else {
            continue;
        };
        if !alias.name.starts_with("Context_") {
            continue;
        }
        let ast::TypeKind::Record { fields, .. } = &alias.ty.kind else {
            continue;
        };
        for field in fields {
            if let ast::RecordTypeField::Field { name, .. } = field
                && !names.contains(name)
            {
                names.push(name.clone());
            }
        }
    }
    names
}

/// The context a module is lowered with when nothing says where it is mounted: the one this
/// library states for `evalModules`, which is what a module set hands a module and no
/// framework adds to.
pub fn default_context() -> Vec<String> {
    context("evalModules").unwrap_or_default()
}

/// A library file, parsed and lowered, as an importer needs it, from the library the compiler
/// is reading.
pub fn load(path: &Path) -> Option<Arc<ast::File>> {
    library().load(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text the compiler carries for `@std/nix`, so a test can say the two are the same.
    const TEXT_OF_NIX: &str = include_str!("../../../std/nix.nxl");

    #[test]
    fn an_import_names_a_file() {
        assert_eq!(path_of("@std/pkg").as_deref(), Some("@std/pkg.nxl"));
        assert_eq!(path_of("@std/pkg.nxl").as_deref(), Some("@std/pkg.nxl"));
        assert_eq!(path_of("./pkg.nxl"), None);
    }

    #[test]
    fn a_library_file_parses_and_lowers() {
        for (name, text) in files() {
            let parsed = nxl_syntax::parse(&text);
            assert!(
                parsed.errors.is_empty(),
                "std/{name}.nxl does not parse: {:?}",
                parsed.errors
            );
            let lowered = nxl_syntax::lower(
                parsed.syntax(),
                Arc::new(std::path::PathBuf::from(format!("@std/{name}.nxl"))),
            );
            let broken = ast::error_spans(&lowered.file);
            assert!(broken.is_empty(), "std/{name}.nxl did not lower");
        }
    }

    #[test]
    fn a_context_is_the_fields_of_its_type() {
        let nixos = context("nixosConfigurations").expect("the NixOS context");
        assert!(nixos.contains(&"osConfig".to_string()));
        assert!(nixos.contains(&"modulesPath".to_string()));
        // A standalone Home Manager has no NixOS configuration behind it.
        let home = context("homeConfigurations").expect("the Home Manager context");
        assert!(!home.contains(&"osConfig".to_string()));
        // The same library inside a host does have one.
        let embedded = context("homeUsers").expect("the embedded Home Manager context");
        assert!(embedded.contains(&"osConfig".to_string()));
        assert!(context("absent").is_none());
    }

    #[test]
    fn the_stdenv_conventions_are_read_from_the_library() {
        let contract = stdenv();
        assert_eq!(
            contract
                .inputs
                .iter()
                .find(|(role, _)| role == "tool")
                .map(|(_, attribute)| attribute.as_str()),
            Some("nativeBuildInputs")
        );
        assert_eq!(contract.builder, vec!["stdenv", "mkDerivation"]);
        assert_eq!(contract.override_attrs, "overrideAttrs");
        assert_eq!(contract.override_args, "override");
        assert_eq!(contract.library_role, "lib");
        assert_eq!(contract.path_role, "path");
        assert_eq!(
            contract.dev_role,
            ("dev".to_string(), "devInputs".to_string())
        );
        assert_eq!(contract.default_input, "buildInputs");
        assert!(
            contract
                .inherited_inputs
                .contains(&"buildInputs".to_string())
        );
        assert_eq!(contract.wrap_input, "nativeBuildInputs");
        assert_eq!(contract.wrap_program, "makeBinaryWrapper");
        assert_eq!(contract.phase_suffix, "Phase");
        assert_eq!(contract.phase_header, "set -eo pipefail");
        assert_eq!(contract.hook_prefix, "runHook pre");
        assert_eq!(contract.hook_suffix, "runHook post");
        assert!(contract.hooks.contains(&"postInstall".to_string()));
        assert_eq!(contract.wrap.all, "$out/bin/*");
        assert_eq!(contract.wrap.opens_body, "; do\n");
        assert_eq!(
            contract.wrap.wrap,
            "  set +u\n  wrapProgram \"$program\" --prefix PATH : "
        );
        assert_eq!(contract.patches, "patches");
        assert_eq!(contract.patch_series, "series");
    }

    #[test]
    fn a_constructor_states_the_framework_it_comes_from() {
        let nixos = constructor("host").expect("the host row");
        assert_eq!(nixos.input, "nixpkgs");
        assert_eq!(nixos.system, "nixosSystem");
        assert_eq!(nixos.args, "specialArgs");
        assert_eq!(nixos.overlays, "module");
        let home = constructor("home").expect("the home row");
        assert_eq!(home.input, "home-manager");
        assert_eq!(home.package_set, "pkgs");
        assert_eq!(home.args, "extraSpecialArgs");
        // A name the library does not state has no row to read.
        assert!(constructor("absent").is_none());
        assert_eq!(constructor_names(), vec!["host", "home", "darwin"]);
        let home_users = constructors().1;
        assert_eq!(home_users.input, "home-manager");
        assert_eq!(home_users.settings, "home-manager");
        assert_eq!(check_name(), "{package}-{check}");
        assert_eq!(export_slots().dev_shells, "devShells");
        assert_eq!(export_slots().overlay, vec!["overlays", "default"]);
    }

    #[test]
    fn a_library_directory_answers_for_the_files_it_holds() {
        let directory = std::env::temp_dir().join(format!("nxl-std-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("a directory");
        std::fs::write(
            directory.join("stdenv.nxl"),
            "{ phase_header = \"set -eu\" }\n",
        )
        .expect("a file");
        std::fs::write(directory.join("extra.nxl"), "{ }\n").expect("a file");

        let library = Library::at(&directory);
        assert_eq!(
            library.text(Path::new("@std/stdenv.nxl")).as_deref(),
            Some("{ phase_header = \"set -eu\" }\n")
        );
        // A file the directory does not hold is the one the compiler carries.
        assert_eq!(
            library.text(Path::new("@std/nix.nxl")).as_deref(),
            Some(TEXT_OF_NIX),
        );
        let names: Vec<String> = library.files().into_iter().map(|(name, _)| name).collect();
        assert!(names.contains(&"stdenv".to_string()), "{names:?}");
        assert!(names.contains(&"extra".to_string()), "{names:?}");
        assert_eq!(names.len(), FILES.len() + 1, "{names:?}");

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_missing_file_is_not_found_rather_than_empty() {
        assert!(text(Path::new("@std/absent.nxl")).is_none());
        assert!(text(Path::new("./std/nix.nxl")).is_none());
    }
}

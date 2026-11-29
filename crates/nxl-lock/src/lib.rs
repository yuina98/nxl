//! `nxl.lock`: the witness file beside a package.
//!
//! A package states what it wants — a version, a branch, a lock file — and the lock file
//! records what that resolved to: a revision, a hash, a value only a build could produce.
//! One file per package directory, so a bump touches that package and nothing else.
//!
//! The format is the one the previous compiler wrote:
//!
//! ```text
//! version = 2
//!
//! [nodes."demo.archive"]
//! type = "url"
//! nar_hash = "sha256-…"
//! provenance = "path/to/example.nxl:1"
//! ```

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub const VERSION: u32 = 2;
pub const FILE_NAME: &str = "nxl.lock";

/// What kind of answer a node holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A fetched source, recorded by the hash of its unpacked tree.
    Url,
    /// A value only a build could produce, such as a vendored dependency hash.
    Settled,
    /// A git revision a branch or tag resolved to.
    Revision,
}

impl Kind {
    /// The word the lock file writes for this kind, which is also what `nxl why` prints.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Url => "url",
            Kind::Settled => "settled",
            Kind::Revision => "revision",
        }
    }

    fn parse(text: &str) -> Option<Kind> {
        Some(match text {
            "url" => Kind::Url,
            "settled" => Kind::Settled,
            "revision" => Kind::Revision,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Node {
    pub kind: Option<Kind>,
    /// The word the file writes for `type`. A lock in the tree also records kinds this
    /// compiler reads through another field (`github`, `npm-deps`), so the word is kept
    /// beside the parsed kind: `nxl why` reports what the file says and a rewrite keeps it.
    pub kind_text: Option<String>,
    /// The hash of the unpacked tree, for a source.
    pub nar_hash: Option<String>,
    /// The value of a settled attribute, such as a vendored dependency hash.
    pub value: Option<String>,
    /// The revision a branch or tag resolved to.
    pub rev: Option<String>,
    /// The version the source resolved to, when the source carries one.
    pub version: Option<String>,
    /// The source position that asked for the node, which is what `nxl why` prints.
    pub provenance: Option<String>,
    /// What the answer was measured against: the revision a source node pins, or the
    /// fingerprint of the inputs a build-settled value derives from. It is what says whether
    /// a recorded answer is still the one the tree would produce, without measuring it again.
    pub pairing: Option<String>,
    /// The keys this compiler does not model: the coordinates a source is fetched from
    /// (`owner`, `repo`, `url`), the `constraint` it resolved, `input_fingerprint`. They are
    /// kept so a rewrite writes the node back as it found it; a lock in the tree holds them,
    /// and only the file itself knows what they mean.
    pub extra: BTreeMap<String, String>,
}

impl Node {
    fn set(&mut self, key: &str, value: String) {
        match key {
            "type" => {
                self.kind = Kind::parse(&value);
                self.kind_text = Some(value);
            }
            "nar_hash" => self.nar_hash = Some(value),
            "value" => self.value = Some(value),
            "rev" => self.rev = Some(value),
            "version" => self.version = Some(value),
            "source" | "input_fingerprint" => self.pairing = Some(value),
            "provenance" => self.provenance = Some(value),
            _ => {
                self.extra.insert(key.to_string(), value);
            }
        }
    }

    /// The word the file records for this node's `type`, whether or not this compiler knows
    /// the kind it names.
    pub fn type_word(&self) -> Option<&str> {
        self.kind_text.as_deref().or(self.kind.map(Kind::as_str))
    }

    /// The answer this node holds, whichever field carries it.
    pub fn answer(&self) -> Option<&str> {
        self.value
            .as_deref()
            .or(self.nar_hash.as_deref())
            .or(self.rev.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lockfile {
    pub version: u32,
    pub nodes: BTreeMap<String, Node>,
}

impl Default for Lockfile {
    fn default() -> Lockfile {
        Lockfile {
            version: VERSION,
            nodes: BTreeMap::new(),
        }
    }
}

/// A problem reading or writing a lock file.
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// A line that is not part of the format, with the 1-based line number.
    Syntax {
        line: usize,
        message: String,
    },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(error) => write!(f, "{error}"),
            Error::Syntax { line, message } => write!(f, "line {line}: {message}"),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Error {
        Error::Io(error)
    }
}

/// The id a tracked value's answer is recorded under: `<package>.<binding>`, where the
/// binding is the `let` or the section entry that holds it. A value that names its node with
/// `@witness("id")` is recorded under that id instead. The updater and the compiler both build
/// the name here, so what one writes is what the other reads.
pub fn node_id(package: &str, binding: &str) -> String {
    format!("{package}.{binding}")
}

impl Lockfile {
    /// The lock file beside a package, if the package has one.
    pub fn beside(source: &Path) -> Lockfile {
        let path = match source.parent() {
            Some(directory) => directory.join(FILE_NAME),
            None => PathBuf::from(FILE_NAME),
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => Lockfile::parse(&text).unwrap_or_default(),
            Err(_) => Lockfile::default(),
        }
    }

    pub fn parse(text: &str) -> Result<Lockfile, Error> {
        let mut lock = Lockfile::default();
        let mut current: Option<String> = None;
        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("[nodes.") {
                let id = rest.trim_end_matches(']');
                current = Some(unquote(id));
                lock.nodes.entry(unquote(id)).or_default();
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(Error::Syntax {
                    line: index + 1,
                    message: format!("expected `key = value`, found `{line}`"),
                });
            };
            let key = key.trim();
            let value = unquote(value.trim());
            match &current {
                None => {
                    if key == "version" {
                        lock.version = value.parse().map_err(|_| Error::Syntax {
                            line: index + 1,
                            message: format!("`{value}` is not a version"),
                        })?;
                    }
                }
                Some(id) => {
                    if let Some(node) = lock.nodes.get_mut(id) {
                        node.set(key, value);
                    }
                }
            }
        }
        Ok(lock)
    }

    pub fn render(&self) -> String {
        let mut text = String::new();
        let _ = writeln!(text, "# {FILE_NAME} (generated and maintained by nxl)");
        let _ = writeln!(text, "version = {}", self.version);
        for (id, node) in &self.nodes {
            let _ = writeln!(text);
            let _ = writeln!(text, "[nodes.\"{id}\"]");
            if let Some(kind) = node.type_word() {
                let _ = writeln!(text, "type = \"{kind}\"");
            }
            for (key, value) in [
                ("version", &node.version),
                ("rev", &node.rev),
                ("nar_hash", &node.nar_hash),
                ("value", &node.value),
            ] {
                if let Some(value) = value {
                    let _ = writeln!(text, "{key} = \"{value}\"");
                }
            }
            // A key this compiler does not model is written back as the file had it, so a
            // rewrite of one line does not lose the rest of the node.
            for (key, value) in &node.extra {
                let _ = writeln!(text, "{key} = \"{value}\"");
            }
            // The key says what kind of answer it pairs: a source node pins a revision, a
            // settled one derives from inputs.
            if let Some(pairing) = &node.pairing {
                let key = match node.kind {
                    Some(Kind::Url) => "source",
                    _ => "input_fingerprint",
                };
                let _ = writeln!(text, "{key} = \"{pairing}\"");
            }
            if let Some(provenance) = &node.provenance {
                let _ = writeln!(text, "provenance = \"{provenance}\"");
            }
        }
        text
    }

    /// Writes the lock file beside a package. The file is only replaced when the content
    /// changed, so a no-op run leaves the mtime alone.
    pub fn write_beside(&self, source: &Path) -> Result<PathBuf, Error> {
        let directory = source.parent().unwrap_or(Path::new("."));
        let path = directory.join(FILE_NAME);
        let text = self.render();
        if std::fs::read_to_string(&path)
            .map(|existing| existing == text)
            .unwrap_or(false)
        {
            return Ok(path);
        }
        std::fs::write(&path, text)?;
        Ok(path)
    }

    /// Writes the lock file into a directory, which is how a plan is applied: one lock per
    /// package directory.
    pub fn write_in(&self, directory: &Path) -> Result<PathBuf, Error> {
        let path = directory.join(FILE_NAME);
        let text = self.render();
        if std::fs::read_to_string(&path)
            .map(|existing| existing == text)
            .unwrap_or(false)
        {
            return Ok(path);
        }
        std::fs::write(&path, text)?;
        Ok(path)
    }

    /// Rewrites the position of the named nodes in the lock beside `source`, keeping every
    /// other byte the file holds.
    ///
    /// A lock in the tree also records what this compiler does not model — the coordinates a
    /// source is fetched from, the `constraint` it resolved — so a pass that only moves a
    /// position patches the lines it names rather than re-serialising the file.
    pub fn write_positions(
        source: &Path,
        positions: &BTreeMap<String, String>,
    ) -> Result<PathBuf, Error> {
        let directory = source.parent().unwrap_or(Path::new("."));
        let path = directory.join(FILE_NAME);
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let patched = positions_written(&text, positions);
        if patched == text {
            return Ok(path);
        }
        std::fs::write(&path, patched)?;
        Ok(path)
    }

    /// The answer for one attribute a package settled, such as `chromium.npmDepsHash`.
    pub fn settled(&self, package: &str, attribute: &str) -> Option<&str> {
        self.answer(&node_id(package, attribute))
    }

    /// The version recorded for one of a package's bindings, which is what a rendering of
    /// `version` writes: the source states a range, the lock holds the answer.
    pub fn version_of(&self, package: &str, name: &str) -> Option<&str> {
        self.version_by_id(&node_id(package, name))
    }

    /// The version a node holds, whichever of the two fields carries it: `version` is what a
    /// source node records, and `value` is what `nxl update` writes for a settled answer. A
    /// lock in the tree holds both, so a reader takes either.
    pub fn version_by_id(&self, id: &str) -> Option<&str> {
        self.nodes
            .get(id)
            .and_then(|node| node.version.as_deref().or(node.value.as_deref()))
    }

    /// The hash of the tree a source expands to, which a fetch writes as its `hash`.
    pub fn nar_hash_of(&self, package: &str, name: &str) -> Option<&str> {
        self.nodes
            .get(&node_id(package, name))
            .and_then(|node| node.nar_hash.as_deref())
    }

    /// The revision a node id holds, when a tracked commit recorded one.
    pub fn rev_by_id(&self, id: &str) -> Option<&str> {
        self.nodes.get(id).and_then(|node| node.rev.as_deref())
    }

    /// The hash a node id holds, when it is a source with one.
    pub fn nar_hash_by_id(&self, id: &str) -> Option<&str> {
        self.nodes.get(id).and_then(|node| node.nar_hash.as_deref())
    }

    /// The answer for a source a package fetches, such as `demo.archive`.
    pub fn source(&self, package: &str, name: &str) -> Option<&str> {
        self.answer(&node_id(package, name))
    }

    pub fn answer(&self, id: &str) -> Option<&str> {
        self.nodes.get(id).and_then(Node::answer)
    }

    /// Every answer, by node id, for a lowering that is handed the whole file at once: the
    /// packages a file writes as values name their nodes the way its declarations do.
    pub fn answers(&self) -> std::collections::BTreeMap<String, String> {
        self.nodes
            .iter()
            .filter_map(|(id, node)| node.answer().map(|answer| (id.clone(), answer.to_string())))
            .collect()
    }

    /// Records an answer, keeping whatever provenance was already there.
    pub fn record(
        &mut self,
        id: impl Into<String>,
        kind: Kind,
        answer: impl Into<String>,
        provenance: Option<String>,
    ) {
        let node = self.nodes.entry(id.into()).or_default();
        node.kind = Some(kind);
        node.kind_text = Some(kind.as_str().to_string());
        let answer = answer.into();
        // Each kind is read from one field, so a node the file had recorded under another
        // kind keeps no second answer: `answer()` reads `value` before `nar_hash`, and a
        // leftover would shadow the value just measured.
        match kind {
            Kind::Url => {
                node.nar_hash = Some(answer);
                node.value = None;
                node.rev = None;
            }
            Kind::Settled => {
                node.value = Some(answer);
                node.nar_hash = None;
                node.rev = None;
            }
            Kind::Revision => {
                node.rev = Some(answer);
                node.nar_hash = None;
                node.value = None;
            }
        }
        if provenance.is_some() {
            node.provenance = provenance;
        }
    }

    /// Drops a node, which is how a value a build settles is measured again: the compiler
    /// then reads no answer and the build states the one it has.
    pub fn remove(&mut self, id: &str) -> bool {
        self.nodes.remove(id).is_some()
    }

    /// The recording that says what an answer was measured against: the revision a source
    /// node pins, or the fingerprint of the inputs a build-settled value derives from.
    pub fn pairing(&self, id: &str) -> Option<&str> {
        self.nodes.get(id).and_then(|node| node.pairing.as_deref())
    }

    /// Records the pairing beside an answer, keeping whatever else the node holds.
    pub fn pair(&mut self, id: &str, pairing: Option<String>) {
        if let Some(node) = self.nodes.get_mut(id) {
            if pairing.is_some() {
                node.pairing = pairing;
            }
        }
    }

    /// Whether a node is written for this id.
    pub fn contains(&self, id: &str) -> bool {
        self.nodes.contains_key(id)
    }

    /// The ids a package has recorded, which a preview lists.
    pub fn ids_for(&self, package: &str) -> Vec<&String> {
        let prefix = format!("{package}.");
        self.nodes
            .keys()
            .filter(|id| id.starts_with(&prefix))
            .collect()
    }
}

/// The lock text with the position of the named nodes rewritten and every other line left as
/// it was. A node the file never gave a position to gains one at the end of its section.
fn positions_written(text: &str, positions: &BTreeMap<String, String>) -> String {
    let mut written = std::collections::BTreeSet::new();
    let mut out: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("[nodes.") {
            close_section(&mut out, current.take(), positions, &mut written);
            current = Some(unquote(rest.trim_end_matches(']')));
            out.push(raw.to_string());
            continue;
        }
        if let Some((key, _)) = line.split_once('=')
            && key.trim() == "provenance"
            && let Some(id) = &current
            && let Some(provenance) = positions.get(id)
        {
            out.push(format!("provenance = \"{provenance}\""));
            written.insert(id.clone());
            continue;
        }
        out.push(raw.to_string());
    }
    close_section(&mut out, current.take(), positions, &mut written);
    let mut text = out.join("\n");
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// Ends one node's section: a position it never wrote goes after its last field, keeping the
/// blank lines that separated it from the next section.
fn close_section(
    out: &mut Vec<String>,
    id: Option<String>,
    positions: &BTreeMap<String, String>,
    written: &mut std::collections::BTreeSet<String>,
) {
    let Some(id) = id else {
        return;
    };
    let Some(provenance) = positions.get(&id) else {
        return;
    };
    if written.contains(&id) {
        return;
    }
    let mut blank = 0;
    while out.last().is_some_and(|line| line.trim().is_empty()) {
        out.pop();
        blank += 1;
    }
    out.push(format!("provenance = \"{provenance}\""));
    written.insert(id);
    for _ in 0..blank {
        out.push(String::new());
    }
}

fn unquote(text: &str) -> String {
    let text = text.trim();
    let text = text.strip_prefix('"').unwrap_or(text);
    let text = text.strip_suffix('"').unwrap_or(text);
    text.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"# nxl.lock (generated and maintained by nxl)
version = 2

[nodes."demo.archive"]
type = "url"
nar_hash = "sha256-AAAA"
provenance = "path/to/example.nxl:1"

[nodes."demo.npmDepsHash"]
type = "settled"
value = "sha256-BBBB"
provenance = "path/to/example.nxl:3"
"#;

    #[test]
    fn reads_the_format_the_tree_holds() {
        let lock = Lockfile::parse(SAMPLE).expect("parses");
        assert_eq!(lock.version, 2);
        assert_eq!(lock.source("demo", "archive"), Some("sha256-AAAA"));
        assert_eq!(lock.settled("demo", "npmDepsHash"), Some("sha256-BBBB"));
        assert!(lock.settled("demo", "cargoHash").is_none());
    }

    #[test]
    fn rendering_round_trips() {
        let lock = Lockfile::parse(SAMPLE).expect("parses");
        let again = Lockfile::parse(&lock.render()).expect("parses");
        assert_eq!(lock, again);
    }

    #[test]
    fn recording_keeps_the_provenance_of_the_node() {
        let mut lock = Lockfile::default();
        lock.record(
            "demo.vendor",
            Kind::Settled,
            "sha256-x",
            Some("pkg.nxl:3".into()),
        );
        assert_eq!(lock.settled("demo", "vendor"), Some("sha256-x"));
        // a second record of the same node keeps the position that asked for it first
        lock.record("demo.vendor", Kind::Settled, "sha256-y", None);
        assert_eq!(lock.settled("demo", "vendor"), Some("sha256-y"));
        assert_eq!(
            lock.nodes["demo.vendor"].provenance.as_deref(),
            Some("pkg.nxl:3")
        );
    }

    #[test]
    fn a_position_is_patched_where_it_sits_and_nothing_else_moves() {
        // The lock in the tree states keys this compiler does not model; a pass that moves a
        // position keeps them, and a node with no position gains one at the end of its
        // section.
        let text = "# nxl.lock (generated and maintained by nxl)\nversion = 2\n\n[nodes.\"demo.archive\"]\ntype = \"github\"\nowner = \"o\"\nnar_hash = \"sha256-x\"\nprovenance = \"pkg.nxl:1\"\n\n[nodes.\"demo.vendor\"]\ntype = \"settled\"\nvalue = \"sha256-y\"\n";
        let positions = std::collections::BTreeMap::from([
            ("demo.archive".to_string(), "pkg.nxl:7".to_string()),
            ("demo.vendor".to_string(), "pkg.nxl:9".to_string()),
        ]);
        assert_eq!(
            positions_written(text, &positions),
            "# nxl.lock (generated and maintained by nxl)\nversion = 2\n\n[nodes.\"demo.archive\"]\ntype = \"github\"\nowner = \"o\"\nnar_hash = \"sha256-x\"\nprovenance = \"pkg.nxl:7\"\n\n[nodes.\"demo.vendor\"]\ntype = \"settled\"\nvalue = \"sha256-y\"\nprovenance = \"pkg.nxl:9\"\n"
        );
    }

    #[test]
    fn a_line_that_is_not_a_binding_is_reported_with_its_number() {
        let error = Lockfile::parse("version = 2\nthis is not a binding\n").unwrap_err();
        match error {
            Error::Syntax { line, .. } => assert_eq!(line, 2),
            other => panic!("expected a syntax error, got {other:?}"),
        }
    }

    #[test]
    fn a_kind_this_compiler_does_not_read_is_kept_as_it_was_written() {
        let text = "# nxl.lock (generated and maintained by nxl)\nversion = 2\n\n[nodes.\"demo.src\"]\ntype = \"github\"\nnar_hash = \"sha256-x\"\n";
        let lock = Lockfile::parse(text).expect("parses");
        let node = &lock.nodes["demo.src"];
        assert_eq!(node.kind, None);
        assert_eq!(node.type_word(), Some("github"));
        assert_eq!(lock.render(), text);

        // recording an answer names the kind this compiler writes
        let mut lock = lock;
        lock.record("demo.src", Kind::Settled, "sha256-y", None);
        assert_eq!(lock.nodes["demo.src"].type_word(), Some("settled"));
    }

    #[test]
    fn a_rewrite_keeps_the_keys_this_compiler_does_not_model() {
        // A node the previous compiler wrote carries the coordinates the source came from,
        // and a rewrite of one of its lines must not lose the rest of it.
        let text = "# nxl.lock (generated and maintained by nxl)\nversion = 2\n\n[nodes.\"demo.src\"]\ntype = \"github\"\nowner = \"o\"\nrepo = \"r\"\nversion = \"1.2.3\"\nnar_hash = \"sha256-x\"\nconstraint = \"github:o/r@rev:v1.2.3\"\nprovenance = \"pkg.nxl:4\"\n";
        let mut lock = Lockfile::parse(text).expect("parses");
        lock.record("demo.src", Kind::Url, "sha256-y", Some("pkg.nxl:5".into()));
        let again = Lockfile::parse(&lock.render()).expect("parses");
        let node = &again.nodes["demo.src"];
        assert_eq!(node.kind, Some(Kind::Url));
        assert_eq!(node.nar_hash.as_deref(), Some("sha256-y"));
        assert_eq!(node.provenance.as_deref(), Some("pkg.nxl:5"));
        assert_eq!(node.extra["owner"], "o");
        assert_eq!(node.extra["repo"], "r");
        assert_eq!(node.extra["constraint"], "github:o/r@rev:v1.2.3");
        // `version` is a field of its own: the version the source resolved to.
        assert_eq!(node.version.as_deref(), Some("1.2.3"));
    }

    #[test]
    fn recording_an_answer_clears_the_field_another_kind_writes() {
        // `answer()` reads `value` before `nar_hash`, so a leftover from the kind the node
        // was recorded under before would shadow the answer just measured.
        let mut lock = Lockfile::default();
        lock.record("demo.src", Kind::Settled, "sha256-old", None);
        lock.record("demo.src", Kind::Url, "sha256-new", None);
        let node = &lock.nodes["demo.src"];
        assert_eq!(node.value, None);
        assert_eq!(node.nar_hash.as_deref(), Some("sha256-new"));
        assert_eq!(node.answer(), Some("sha256-new"));

        lock.record("demo.src", Kind::Revision, "1".repeat(40), None);
        let node = &lock.nodes["demo.src"];
        assert_eq!(node.nar_hash, None);
        assert_eq!(node.rev, Some("1".repeat(40)));
    }

    #[test]
    fn ids_for_a_package_are_listed() {
        let lock = Lockfile::parse(SAMPLE).expect("parses");
        assert_eq!(
            lock.ids_for("demo"),
            vec![&"demo.archive".to_string(), &"demo.npmDepsHash".to_string()]
        );
    }
}

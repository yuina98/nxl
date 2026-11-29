//! The `inputs { … }` record a generated flake holds.
//!
//! An input is a source written as the spec the target language reads, and a `shared` input
//! is aligned onto every entry whose fetched flake declares a child of that name.

use nxl_nix::{Bind, NixExpr};

/// One entry of an `inputs { … }` declaration, lowered.
pub struct Input {
    pub name: String,
    /// `shared` aligns a dependant that declares an input by this name to it.
    pub shared: bool,
    /// `isolated` keeps it out of that alignment.
    pub isolated: bool,
    /// A source that is not evaluated as a flake (`source`).
    pub source_only: bool,
    /// The URL, or the fetcher whose attributes describe the source.
    pub value: NixExpr,
    /// A record merged into the input's attributes.
    pub extra: Option<NixExpr>,
    pub docs: Vec<String>,
}

/// Turns `inputs { … }` into the `inputs` attribute set `flake.nix` holds.
///
/// `children` names, per declared input, the inputs the fetched flake itself declares; it
/// comes from `flake.lock`, which is the only static record of that. A `shared` input is
/// then written as a `follows` on every entry that has a child of that name, which is the
/// whole of what `shared` means.
pub fn inputs(
    entries: &[Input],
    children: &std::collections::BTreeMap<String, Vec<String>>,
) -> NixExpr {
    let shared: Vec<&str> = entries
        .iter()
        .filter(|entry| entry.shared)
        .map(|entry| entry.name.as_str())
        .collect();
    let bindings = entries
        .iter()
        .map(|entry| {
            let source = match as_text(&entry.value) {
                Some(url) => vec![field("url", NixExpr::string(url))],
                None => fetcher_fields(&entry.value),
            };
            let mut value = NixExpr::Attrs(source);
            if entry.source_only {
                value = merge(
                    value,
                    NixExpr::Attrs(vec![field("flake", NixExpr::Bool(false))]),
                );
            }
            if let Some(extra) = &entry.extra {
                value = merge(value, follows_written(extra));
            }
            // A `shared` input is followed by every other flake that declares it; an entry's
            // own `follows` wins, because it was written there on purpose.
            let written = written_follows(&value);
            let mut injected = Vec::new();
            for name in &shared {
                if *name == entry.name || entry.isolated {
                    continue;
                }
                let declares = children
                    .get(&entry.name)
                    .is_some_and(|names| names.iter().any(|child| child == name));
                if declares && !written.iter().any(|(child, _)| child == name) {
                    injected.push(Bind::Named {
                        name: "inputs".into(),
                        value: NixExpr::attrs(vec![Bind::Named {
                            name: (*name).to_string(),
                            value: NixExpr::attrs(vec![field("follows", NixExpr::string(*name))]),
                            docs: Vec::new(),
                        }]),
                        docs: Vec::new(),
                    });
                }
            }
            let value = injected.into_iter().fold(value, |value, binding| {
                merge(value, NixExpr::Attrs(vec![binding]))
            });
            Bind::Named {
                name: entry.name.clone(),
                value,
                docs: entry.docs.clone(),
            }
        })
        .collect();
    NixExpr::attrs(bindings)
}

pub(super) fn field(name: &str, value: NixExpr) -> Bind {
    Bind::Named {
        name: name.into(),
        value,
        docs: Vec::new(),
    }
}

/// A fetcher written as the input spec the target language reads.
///
/// The target language describes an input source as an attribute set naming a `type` and
/// that fetcher's own fields, and calls the hash `narHash`; a derivation-producing fetch
/// function is not an input spec, so the fields are transplanted and the name becomes the
/// type.
fn fetcher_fields(value: &NixExpr) -> Vec<Bind> {
    let NixExpr::Apply {
        function,
        arguments,
        ..
    } = value
    else {
        // An expression the compiler cannot read as a source is left as the URL, so the
        // generated flake names it instead of failing at compile time.
        return vec![field("url", value.clone())];
    };
    let Some(NixExpr::Attrs(fields)) = arguments.first() else {
        return vec![field("url", value.clone())];
    };
    let name = match function.as_ref() {
        NixExpr::Raw(name) => name.as_str(),
        _ => return vec![field("url", value.clone())],
    };
    let (kind, rename): (&str, &[(&str, &str)]) = match name {
        "fetchGitHub" | "fetchFromGitHub" => {
            ("github", &[("hash", "narHash"), ("sha256", "narHash")])
        }
        "fetchGit" | "fetchgit" => ("git", &[("hash", "narHash"), ("sha256", "narHash")]),
        "fetchTarball" => ("tarball", &[("hash", "narHash"), ("sha256", "narHash")]),
        "fetchurl" => ("file", &[("hash", "narHash"), ("sha256", "narHash")]),
        // `builtins.fetchTree { type = …; }` already is the spec.
        "fetchTree" => return fields.clone(),
        _ => return vec![field("url", value.clone())],
    };
    let mut mapped = vec![field("type", NixExpr::string(kind))];
    for binding in fields {
        let Bind::Named { name, value, docs } = binding else {
            mapped.push(binding.clone());
            continue;
        };
        let renamed = rename
            .iter()
            .find(|(from, _)| from == name)
            .map(|(_, to)| (*to).to_string())
            .unwrap_or_else(|| name.clone());
        mapped.push(Bind::Named {
            name: renamed,
            value: value.clone(),
            docs: docs.clone(),
        });
    }
    mapped
}

/// Joins two attribute sets, joining the sets a name holds in both.
///
/// `inputs` is an attribute set, and an entry may gain follows from two places — the record
/// it wrote and the `shared` alignment — so a plain concatenation would define the attribute
/// twice and fail in the target language.
fn merge(left: NixExpr, right: NixExpr) -> NixExpr {
    let (NixExpr::Attrs(left), NixExpr::Attrs(right)) = (left.clone(), right.clone()) else {
        return right;
    };
    let mut merged: Vec<Bind> = left;
    for binding in right {
        let Bind::Named { name, value, .. } = &binding else {
            merged.push(binding);
            continue;
        };
        match merged
            .iter_mut()
            .find(|existing| matches!(existing, Bind::Named { name: other, .. } if other == name))
        {
            Some(Bind::Named {
                value: existing, ..
            }) => *existing = merge(existing.clone(), value.clone()),
            _ => merged.push(binding),
        }
    }
    NixExpr::Attrs(merged)
}

/// A string literal's text, when the expression is one.
fn as_text(expr: &NixExpr) -> Option<String> {
    match expr {
        NixExpr::Str(parts) if parts.len() == 1 => match &parts[0] {
            nxl_nix::StrPart::Text(text) => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// `{ follows.home-manager = "home-manager" }` as `(child, target)` pairs.
/// `follows.<path> = "<name>"` written in an input's options, as the `inputs` tree the
/// target language reads: `{ inputs.<path>.follows = "<name>"; }`.
///
/// The options record holds the input's attributes, and its `follows` field names one of the
/// input's own inputs rather than being an attribute of its own. A record literal writes the
/// field as a path (`follows.nixpkgs`), which lowers to a nested record, so both shapes are
/// read here.
fn follows_written(options: &NixExpr) -> NixExpr {
    let NixExpr::Attrs(bindings) = options else {
        return options.clone();
    };
    let mut kept: Vec<Bind> = Vec::new();
    let mut followed: Vec<(Vec<String>, NixExpr)> = Vec::new();
    for binding in bindings {
        match binding {
            Bind::Named { name, value, .. } if name == "follows" => {
                if let NixExpr::Attrs(children) = value {
                    for child in children {
                        if let Bind::Named { name, value, .. } = child {
                            followed.push((
                                name.split('.').map(str::to_string).collect(),
                                value.clone(),
                            ));
                        }
                    }
                }
            }
            Bind::Named { name, value, .. } if name.starts_with("follows.") => {
                followed.push((
                    name["follows.".len()..]
                        .split('.')
                        .map(str::to_string)
                        .collect(),
                    value.clone(),
                ));
            }
            other => kept.push(other.clone()),
        }
    }
    if followed.is_empty() {
        return options.clone();
    }
    let mut value = NixExpr::attrs(kept);
    for (path, target) in followed {
        let mut nested = NixExpr::attrs(vec![field("follows", target)]);
        for segment in path.into_iter().rev() {
            nested = NixExpr::attrs(vec![Bind::Named {
                name: segment,
                value: nested,
                docs: Vec::new(),
            }]);
        }
        value = merge(value, NixExpr::attrs(vec![field("inputs", nested)]));
    }
    value
}

fn written_follows(options: &NixExpr) -> Vec<(String, String)> {
    let NixExpr::Attrs(bindings) = options else {
        return Vec::new();
    };
    let mut follows = Vec::new();
    for binding in bindings {
        match binding {
            Bind::Named { name, value, .. } if name == "follows" => {
                if let NixExpr::Attrs(children) = value {
                    for child in children {
                        if let Bind::Named { name, value, .. } = child
                            && let Some(target) = as_text(value)
                        {
                            follows.push((name.clone(), target));
                        }
                    }
                }
            }
            // `follows.home-manager = "home-manager"` written as one dotted name.
            Bind::Named { name, value, .. } if name.starts_with("follows.") => {
                if let Some(target) = as_text(value) {
                    follows.push((name["follows.".len()..].to_string(), target));
                }
            }
            _ => {}
        }
    }
    follows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, shared: bool, source_only: bool, url: &str) -> Input {
        Input {
            name: name.into(),
            shared,
            isolated: false,
            source_only,
            value: NixExpr::string(url),
            extra: None,
            docs: Vec::new(),
        }
    }

    #[test]
    fn a_shared_input_is_followed_by_every_flake_that_declares_it() {
        let entries = vec![
            entry("nixpkgs", true, false, "github:nixos/nixpkgs"),
            entry(
                "home-manager",
                false,
                false,
                "github:nix-community/home-manager",
            ),
            entry("systems", false, true, "github:nix-systems/default"),
        ];
        let mut children = std::collections::BTreeMap::new();
        children.insert("home-manager".to_string(), vec!["nixpkgs".to_string()]);
        let printed = nxl_nix::printer::print(&inputs(&entries, &children));
        assert!(
            printed.contains("home-manager")
                && printed.contains("inputs = { nixpkgs = { follows = \"nixpkgs\"; }; }"),
            "{printed}"
        );
        assert!(printed.contains("flake = false"), "{printed}");
        assert!(!printed.contains("nixpkgs.inputs"), "{printed}");
    }

    #[test]
    fn an_entry_writes_the_attributes_it_states_and_the_alignment_joins_them() {
        let mut home = entry(
            "home-manager",
            false,
            false,
            "github:nix-community/home-manager",
        );
        home.extra = Some(NixExpr::attrs(vec![Bind::Named {
            name: "inputs".into(),
            value: NixExpr::attrs(vec![Bind::Named {
                name: "nixpkgs".into(),
                value: NixExpr::attrs(vec![Bind::Named {
                    name: "follows".into(),
                    value: NixExpr::string("nixpkgs"),
                    docs: Vec::new(),
                }]),
                docs: Vec::new(),
            }]),
            docs: Vec::new(),
        }]));
        let mut nixpkgs = entry("nixpkgs", true, false, "github:nixos/nixpkgs");
        nixpkgs.shared = true;
        let entries = vec![nixpkgs, home];
        let mut children = std::collections::BTreeMap::new();
        children.insert("home-manager".to_string(), vec!["nixpkgs".to_string()]);
        let printed = nxl_nix::printer::print(&inputs(&entries, &children));
        // The record already follows nixpkgs, so the alignment adds nothing and the
        // attribute is defined once.
        assert_eq!(
            printed.matches("follows = \"nixpkgs\"").count(),
            1,
            "{printed}"
        );
    }

    #[test]
    fn a_fetcher_becomes_the_input_spec_the_target_language_reads() {
        let entry = Input {
            name: "plugins".into(),
            shared: false,
            isolated: false,
            source_only: false,
            value: NixExpr::Apply {
                function: Box::new(NixExpr::Raw("fetchFromGitHub".into())),
                arguments: vec![NixExpr::attrs(vec![
                    field("owner", NixExpr::string("hyprwm")),
                    field("repo", NixExpr::string("hyprland-plugins")),
                    field("rev", NixExpr::string("abc")),
                    field("hash", NixExpr::string("sha256-xyz")),
                ])],
                trailing_record: true,
            },
            extra: None,
            docs: Vec::new(),
        };
        let printed =
            nxl_nix::printer::print(&inputs(&[entry], &std::collections::BTreeMap::new()));
        assert!(printed.contains("type = \"github\""), "{printed}");
        assert!(printed.contains("narHash = \"sha256-xyz\""), "{printed}");
        assert!(!printed.contains("hash ="), "{printed}");
    }
}

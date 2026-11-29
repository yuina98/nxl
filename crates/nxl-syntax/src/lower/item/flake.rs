//! The flake's declarations: the inputs, the exports, the configurations and the block itself.

use crate::ast::*;
use crate::kind::{SyntaxKind::*, SyntaxNode};

use super::super::Lowering;
use super::super::expr::is_expr;

impl Lowering<'_> {
    /// `flake { description; inputs; outputs }`: the record's three fields, read by name.
    pub(in crate::lower) fn inputs(&self, node: &SyntaxNode) -> InputsDecl {
        let span = self.tight_span(node);
        // `node` is the item; the entries sit inside the declaration it holds.
        let declaration = node
            .children()
            .find(|child| child.kind() == INPUTS_DECL)
            .unwrap_or_else(|| node.clone());
        let entries = declaration
            .children()
            .filter(|child| child.kind() == INPUT_ENTRY)
            .filter_map(|entry| {
                let head = entry.children().find(|child| child.kind() == INPUT_HEAD);
                let words: Vec<String> = head
                    .iter()
                    .flat_map(|head| head.children_with_tokens())
                    .filter_map(|element| element.into_token())
                    .filter(|token| token.kind().is_word() || token.kind() == NAME)
                    .map(|token| token.text().to_string())
                    .collect();
                let name = words.last()?.clone();
                let qualifier = match words
                    .iter()
                    .find(|word| *word == "shared" || *word == "isolated")
                    .map(String::as_str)
                {
                    Some("shared") => Some(InputQualifier::Shared),
                    Some("isolated") => Some(InputQualifier::Isolated),
                    _ => None,
                };
                let kind = match words
                    .iter()
                    .find(|word| *word == "flake" || *word == "source")
                    .map(String::as_str)
                {
                    Some("source") => Some(InputKind::Source),
                    Some("flake") => Some(InputKind::Flake),
                    _ => None,
                };
                let parsed = entry
                    .children()
                    .find(|child| is_expr(child.kind()))
                    .map(|child| self.expr(&child))?;
                // `name = "url" { … }`: a record after a string literal is the entry's own
                // attributes, not an argument of the string. A fetcher keeps its record,
                // because there the call is the source.
                let extra = match &parsed.kind {
                    ExprKind::Call { callee, arguments }
                        if matches!(callee.kind, ExprKind::Str(_)) && arguments.len() == 1 =>
                    {
                        match &arguments[0].kind {
                            ExprKind::Record(record) => Some(record.clone()),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let source = match (extra.is_some(), parsed.kind) {
                    (true, ExprKind::Call { callee, .. }) => *callee,
                    (_, kind) => Expr {
                        kind,
                        span: parsed.span.clone(),
                    },
                };
                Some(InputEntry {
                    qualifier,
                    kind,
                    name,
                    source,
                    extra,
                    docs: Docs::default(),
                    span: self.tight_span(&entry),
                })
            })
            .collect();
        InputsDecl { entries, span }
    }

    pub(in crate::lower) fn export(&self, node: &SyntaxNode) -> ExportDecl {
        let span = self.tight_span(node);
        let declaration = node
            .children()
            .find(|child| child.kind() == EXPORT_DECL)
            .unwrap_or_else(|| node.clone());
        let node = &declaration;
        let mut names = node
            .children()
            .find(|child| child.kind() == EXPORT_HEAD)
            .into_iter()
            .flat_map(|head| head.children_with_tokens())
            .filter_map(|element| element.into_token())
            .filter(|token| token.kind() == NAME)
            .map(|token| token.text().to_string());
        let slot = names.next().unwrap_or_default();
        // `export overlays.default = …`: the second name is the entry the slot holds.
        let name = names.next();
        let options = self.option_entries(node);
        let target = if node
            .children()
            .any(|child| child.kind() == EXPORT_TARGET_NODE)
        {
            let from = node
                .children()
                .find(|child| child.kind() == EXPORT_TARGET_NODE)
                .and_then(|target| {
                    let text: String = target
                        .children_with_tokens()
                        .filter_map(|element| element.into_token())
                        .filter(|token| !token.kind().is_trivia())
                        .map(|token| token.text().to_string())
                        .collect::<Vec<_>>()
                        .join("");
                    let text = text.strip_prefix("from").unwrap_or(&text).to_string();
                    Some(Expr {
                        kind: ExprKind::Path(PathLit { raw: text }),
                        span: self.tight_span(&target),
                    })
                })
                .unwrap_or_else(|| Expr {
                    kind: ExprKind::Path(PathLit { raw: Text::new() }),
                    span: span.clone(),
                });
            ExportTarget::Packages { from, options }
        } else {
            let value = node
                .children()
                .find(|child| is_expr(child.kind()))
                .map(|child| self.expr(&child))
                .unwrap_or_else(|| Expr {
                    kind: ExprKind::Record(RecordExpr {
                        entries: Vec::new(),
                        span: span.clone(),
                    }),
                    span: span.clone(),
                });
            // A block of configurations and a record are written the same way — `name =
            // value` — so which one it is comes from the value: a configuration is written as
            // a constructor's call, and a member of the flake's own attribute set is not.
            if name.is_none()
                && let Some(entries) = config_entries(&value)
            {
                return ExportDecl {
                    target: ExportTarget::Configs { slot, entries },
                    docs: Docs::default(),
                    span,
                };
            }
            ExportTarget::Named { slot, name, value }
        };
        ExportDecl {
            target,
            docs: Docs::default(),
            span,
        }
    }

    /// The words-then-value entries of an `EXPORT_OPTIONS` node inside `node`.
    pub(in crate::lower) fn option_entries(&self, node: &SyntaxNode) -> Vec<ExportOption> {
        node.children()
            .find(|child| child.kind() == EXPORT_OPTIONS)
            .map(|options| {
                // `export_options` wraps its own node, so the entries are one level down.
                let entries: Vec<SyntaxNode> = options
                    .children()
                    .flat_map(|child| {
                        if child.kind() == EXPORT_OPTIONS {
                            child.children().collect::<Vec<_>>()
                        } else {
                            None.into_iter().collect::<Vec<_>>()
                        }
                    })
                    .collect();
                let entries = if entries.is_empty() {
                    options.children().collect::<Vec<_>>()
                } else {
                    entries
                };
                entries
                    .into_iter()
                    .filter(|entry| entry.kind() == EXPORT_ENTRY)
                    .map(|entry| {
                        let head = entry
                            .children()
                            .find(|child| child.kind() == EXPORT_HEAD)
                            .into_iter()
                            .flat_map(|head| head.children_with_tokens())
                            .filter_map(|element| element.into_token())
                            // A head token keeps its own kind: a plain word is not renamed,
                            // and `config.allowUnfree` arrives as a word and a dot.
                            .filter(|token| {
                                token.kind().is_word()
                                    || token.kind() == NAME
                                    || token.kind() == DOT
                            })
                            .map(|token| token.text().to_string())
                            .collect();
                        // `for <name> in <expr> { … }`.
                        let (loop_binding, loop_source) = if entry
                            .children_with_tokens()
                            .any(|e| e.kind() == KW_FOR)
                        {
                            let mut names = entry
                                .children_with_tokens()
                                .filter_map(|element| element.into_token())
                                .filter(|token| !token.kind().is_trivia())
                                .skip(1)
                                .filter(|token| token.kind() == NAME)
                                .map(|token| token.text().to_string());
                            let binding = names.next();
                            let source = entry
                                .children()
                                .find(|child| is_expr(child.kind()))
                                .map(|child| self.expr(&child));
                            (binding, source)
                        } else {
                            (None, None)
                        };
                        // `if <expr> { … }`: the condition and the items it selects.
                        let condition = if entry.children_with_tokens().any(|e| e.kind() == KW_IF) {
                            entry
                                .children()
                                .find(|child| is_expr(child.kind()))
                                .map(|child| self.expr(&child))
                        } else {
                            None
                        };
                        // The body of an `if` or a `for` is what it selects or repeats.
                        let branch: Vec<ExportOption> = if condition.is_some()
                            || loop_binding.is_some()
                        {
                            self.option_entries(&entry)
                        } else {
                            Vec::new()
                        };
                        // A `for` inside a `homeUsers` block belongs to the block, not to
                        // the item around it.
                        let loop_source = loop_source.or_else(|| {
                            users_of_loop(
                                entry
                                    .children()
                                    .find(|child| child.kind() == CONFIGS_BLOCK),
                                self,
                            )
                        });
                        // The head, one segment at a time: `a.${b}.c`.
                        let path: Vec<Segment> = entry
                            .children()
                            .find(|child| child.kind() == EXPORT_HEAD)
                            .map(|head| {
                                let mut segments = Vec::new();
                                let mut current = String::new();
                                for element in head.children_with_tokens() {
                                    match element {
                                        rowan::NodeOrToken::Node(node)
                                            if node.kind() == DYNAMIC_SEGMENT =>
                                        {
                                            if !current.is_empty() {
                                                segments.push(Segment::Name(std::mem::take(
                                                    &mut current,
                                                )));
                                            }
                                            if let Some(expr) = node
                                                .children()
                                                .find(|child| is_expr(child.kind()))
                                            {
                                                segments.push(Segment::Dynamic(Box::new(
                                                    self.expr(&expr),
                                                )));
                                            }
                                        }
                                        rowan::NodeOrToken::Token(token) => {
                                            if token.text() == "." {
                                                if !current.is_empty() {
                                                    segments.push(Segment::Name(
                                                        std::mem::take(&mut current),
                                                    ));
                                                }
                                            } else {
                                                current.push_str(token.text());
                                            }
                                        }
                                        rowan::NodeOrToken::Node(_) => {}
                                    }
                                }
                                if !current.is_empty() {
                                    segments.push(Segment::Name(current));
                                }
                                // The head starts with the keyword; the target follows it.
                                if matches!(segments.first(), Some(Segment::Name(name)) if name.split(' ').next() == Some("emit"))
                                {
                                    let first = segments.remove(0);
                                    if let Segment::Name(rest) = first
                                        && let Some(target) = rest.split_once(' ').map(|(_, t)| t)
                                    {
                                        segments.insert(0, Segment::Name(target.to_string()));
                                    }
                                }
                                segments
                            })
                            .unwrap_or_default();
                        ExportOption {
                            path,
                            loop_binding,
                            loop_source,
                            condition,
                            branch,
                            head,
                            value: entry
                                .children()
                                .find(|child| is_expr(child.kind()))
                                .map(|child| self.expr(&child)),
                            record: entry
                                .children()
                                .find(|child| child.kind() == RECORD_EXPR)
                                .map(|child| self.record(&child)),
                            // The entries inside `( … )` come before the body, so the first
                            // record is the arguments and the last is what follows.
                            options: entry
                                .children()
                                .filter(|child| child.kind() == RECORD_ENTRY)
                                .collect::<Vec<_>>()
                                .first()
                                .map(|_| RecordExpr {
                                    entries: entry
                                        .children()
                                        .filter(|child| child.kind() == RECORD_ENTRY)
                                        .map(|child| {
                                            let key = child
                                                .children()
                                                .find(|node| node.kind() == ATTR_PATH)
                                                .map(|node| self.attr_path(&node))
                                                .unwrap_or_default();
                                            let value = child
                                                .children()
                                                .find(|node| is_expr(node.kind()))
                                                .map(|node| RecordValue::Expr(self.expr(&node)))
                                                .unwrap_or(RecordValue::Punned(
                                                    key.last()
                                                        .map(|segment| match segment {
                                                            Segment::Name(name) => name.clone(),
                                                            _ => String::new(),
                                                        })
                                                        .unwrap_or_default(),
                                                ));
                                            RecordEntry {
                                                docs: Docs { lines: Vec::new() },
                                                key: RecordKey::Path(key),
                                                value,
                                                span: self.tight_span(&child),
                                            }
                                        })
                                        .collect(),
                                    span: self.tight_span(&entry),
                                }),
                            appended: entry
                                .children_with_tokens()
                                .filter_map(|element| element.into_token())
                                .any(|token| token.kind() == PLUS_EQ),
                            // `homeUsers(…) { alice = { … } }`: the body's entries, one per
                            // user. `for u in xs { [u] = … }` inside the block contributes
                            // each user under the loop's variable, and the list it walks is
                            // recorded on the block itself.
                            users: users_of(
                                entry
                                    .children()
                                    .find(|child| child.kind() == CONFIGS_BLOCK),
                                self,
                            ),
                            span: self.tight_span(&entry),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(in crate::lower) fn flake(&self, node: &SyntaxNode) -> FlakeDecl {
        let span = self.tight_span(node);
        // `description = …`, `systems = …`, `outputs = …`: a name and its value.
        let entry = |name: &str| {
            node.children()
                .filter(|child| child.kind() == FLAKE_ENTRY)
                .find(|child| {
                    child
                        .children_with_tokens()
                        .filter_map(|element| element.into_token())
                        .find(|token| token.kind() == NAME)
                        .is_some_and(|token| token.text() == name)
                })
                .and_then(|child| child.children().find(|child| is_expr(child.kind())))
                .map(|child| self.expr(&child))
        };
        let exports = node
            .children()
            .filter(|child| child.kind() == EXPORT_DECL)
            .map(|child| self.export(&child))
            .collect();
        let bindings = node
            .children()
            .filter(|child| child.kind() == LET_ITEM)
            .map(|child| self.let_item(&child))
            .collect();
        let inputs = node
            .children()
            .find(|child| child.kind() == INPUTS_DECL)
            .map(|child| self.inputs(&child));
        FlakeDecl {
            description: entry("description"),
            outputs: entry("outputs"),
            systems: entry("systems"),
            inputs,
            exports,
            bindings,
            span,
        }
    }
}

/// The users a `homeUsers` block declares, one entry per user.
///
/// A literal name is the user; `for u in xs { [u] = … }` names each user by the loop's
/// variable and hands the block the list to walk, so the output can pair them with
/// `listToAttrs`.
/// The configuration entries of a block, when the block is one: a record whose values hold a
/// constructor's call. `None` means the block is a record of the flake's own, which is the
/// same spelling with values that are not configurations.
fn config_entries(value: &Expr) -> Option<Vec<ConfigEntry>> {
    let ExprKind::Record(record) = &value.kind else {
        return None;
    };
    let hosts: Vec<&HostExpr> = record
        .entries
        .iter()
        .filter_map(|entry| match &entry.value {
            RecordValue::Expr(Expr {
                kind: ExprKind::Host(host),
                ..
            }) => Some(host),
            _ => None,
        })
        .collect();
    if hosts.is_empty() {
        return None;
    }
    Some(
        record
            .entries
            .iter()
            .filter_map(|entry| {
                let RecordKey::Path(path) = &entry.key else {
                    return None;
                };
                let name = path.iter().find_map(|segment| match segment {
                    Segment::Name(name) | Segment::Quoted(name) => Some(name.clone()),
                    Segment::Dynamic(_) => None,
                })?;
                let value = match &entry.value {
                    RecordValue::Expr(expr) => Some(expr.clone()),
                    _ => None,
                };
                let host = value.as_ref().and_then(|expr| match &expr.kind {
                    ExprKind::Host(host) => Some(host),
                    _ => None,
                });
                let constructor = host
                    .as_ref()
                    .map(|host| host.constructor.clone())
                    .unwrap_or_default();
                // What the constructor's call states, so an entry write in the short form
                // (`host1 = host("x86_64-linux") { … }`) is read the same as the long one.
                let system = host
                    .and_then(|host| host.system.as_deref())
                    .and_then(|system| match &system.kind {
                        ExprKind::Str(literal) => Some(unquote(&literal.raw)),
                        _ => None,
                    })
                    .unwrap_or_default();
                Some(ConfigEntry {
                    name,
                    value,
                    system,
                    constructor,
                    items: Vec::new(),
                    span: entry.span.clone(),
                })
            })
            .collect(),
    )
}

fn users_of(
    block: Option<SyntaxNode>,
    lowering: &Lowering<'_>,
) -> Vec<(Segment, Vec<ExportOption>)> {
    let Some(block) = block else {
        return Vec::new();
    };
    let mut users = Vec::new();
    for user in block
        .children()
        .filter(|child| child.kind() == CONFIG_ENTRY)
    {
        let head = user.children().find(|child| child.kind() == EXPORT_HEAD);
        let name = head
            .as_ref()
            .into_iter()
            .flat_map(|head| head.children_with_tokens())
            .filter_map(|element| element.into_token())
            .find(|token| token.kind() == NAME)
            .map(|token| token.text().to_string())
            .unwrap_or_default();
        if user.children_with_tokens().any(|e| e.kind() == KW_FOR) {
            // The body of the loop holds the users, each named by its variable.
            if let Some(inner) = user.children().find(|child| child.kind() == CONFIGS_BLOCK) {
                for nested in inner
                    .children()
                    .filter(|child| child.kind() == CONFIG_ENTRY)
                {
                    users.push((
                        Segment::Dynamic(Box::new(Expr {
                            kind: ExprKind::Name(name.clone()),
                            span: lowering.tight_span(&nested),
                        })),
                        lowering.option_entries(&nested),
                    ));
                }
            }
            continue;
        }
        users.push((Segment::Name(name), lowering.option_entries(&user)));
    }
    users
}

/// The list a `for` inside a `homeUsers` block walks, when there is one.
fn users_of_loop(block: Option<SyntaxNode>, lowering: &Lowering<'_>) -> Option<Expr> {
    let block = block?;
    for user in block
        .children()
        .filter(|child| child.kind() == CONFIG_ENTRY)
    {
        if user.children_with_tokens().any(|e| e.kind() == KW_FOR) {
            return user
                .children()
                .find(|child| is_expr(child.kind()))
                .map(|child| lowering.expr(&child));
        }
    }
    None
}

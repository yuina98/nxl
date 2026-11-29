//! Expression productions.

use crate::ast::*;
use crate::kind::{SyntaxKind, SyntaxKind::*, SyntaxNode};

use super::Lowering;
use super::documentation;
use super::element_text;
use super::first_significant;
use super::name_token;
use super::ty::is_type;

impl Lowering<'_> {
    // ------------------------------------------------------------ expressions

    pub(super) fn expr(&self, node: &SyntaxNode) -> Expr {
        let span = self.tight_span(node);
        let kind = match node.kind() {
            LITERAL => self.literal(node),
            PATH_EXPR => ExprKind::Path(PathLit {
                raw: node.text().to_string().trim().to_string(),
            }),
            // A regex is the text a refinement reads, so it lowers to the string it is: the
            // slashes are its delimiters, not part of the pattern.
            REGEX_EXPR => {
                let text = node.text().to_string();
                let text = text.trim();
                let inner = text
                    .strip_prefix('/')
                    .and_then(|rest| rest.strip_suffix('/'))
                    .unwrap_or(text);
                ExprKind::Str(StrLit {
                    raw: format!("\"{inner}\""),
                })
            }
            NAME_REF => ExprKind::Name(node.text().to_string().trim().to_string()),
            PAREN_EXPR => match node.children().find(|c| is_expr(c.kind())) {
                Some(inner) => return self.expr(&inner),
                None => ExprKind::Error,
            },
            RECORD_EXPR => ExprKind::Record(self.record(node)),
            LIST_EXPR => ExprKind::List(
                node.children()
                    .filter(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c))
                    .collect(),
            ),
            LAMBDA_EXPR => ExprKind::Lambda(LambdaExpr {
                params: {
                    let listed = node
                        .children()
                        .find(|c| c.kind() == PARAM_LIST)
                        .map(|list| self.params(&list))
                        .unwrap_or_default();
                    if listed.is_empty() {
                        // `x => e` has no parameter list; the name before the arrow is the
                        // parameter.
                        match name_token(node) {
                            Some(name) => vec![Param {
                                pattern: Pattern::Ident {
                                    name,
                                    span: span.clone(),
                                },
                                ty: None,
                                span: span.clone(),
                            }],
                            None => Vec::new(),
                        }
                    } else {
                        listed
                    }
                },
                body: Box::new(
                    node.children()
                        .find(|c| is_expr(c.kind()))
                        .map(|c| self.expr(&c))
                        .unwrap_or(self.error_expr(node)),
                ),
            }),
            MATCH_EXPR => ExprKind::Match(MatchExpr {
                scrutinee: Box::new(
                    node.children()
                        .find(|c| is_expr(c.kind()))
                        .map(|c| self.expr(&c))
                        .unwrap_or(self.error_expr(node)),
                ),
                arms: node
                    .children()
                    .filter(|c| c.kind() == MATCH_ARM)
                    .map(|arm| MatchArm {
                        pattern: arm
                            .children()
                            .find(|c| c.kind() == PATTERN)
                            .map(|c| self.pattern(&c))
                            .unwrap_or(Pattern::Error {
                                span: self.tight_span(&arm),
                            }),
                        body: arm
                            .children()
                            .find(|c| is_expr(c.kind()))
                            .map(|c| self.expr(&c))
                            .unwrap_or(Expr {
                                kind: ExprKind::Error,
                                span: self.tight_span(&arm),
                            }),
                        span: self.tight_span(&arm),
                    })
                    .collect(),
            }),
            IF_EXPR => {
                let mut exprs = node
                    .children()
                    .filter(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c));
                ExprKind::If(IfExpr {
                    condition: Box::new(exprs.next().unwrap_or(self.error_expr(node))),
                    then_branch: Box::new(exprs.next().unwrap_or(self.error_expr(node))),
                    else_branch: exprs.next().map(Box::new),
                })
            }
            FOR_EXPR => {
                let mut exprs = node
                    .children()
                    .filter(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c));
                ExprKind::For(ForExpr {
                    pattern: node
                        .children()
                        .find(|c| c.kind() == PATTERN)
                        .map(|c| self.pattern(&c))
                        .unwrap_or(self.error_pattern(node)),
                    iterable: Box::new(exprs.next().unwrap_or(self.error_expr(node))),
                    body: Box::new(exprs.next().unwrap_or(self.error_expr(node))),
                })
            }
            BLOCK_EXPR => ExprKind::Block(self.block(node)),
            QUOTE_EXPR => ExprKind::Quote(Box::new(
                node.children()
                    .find(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c))
                    .unwrap_or(self.error_expr(node)),
            )),
            USING_EXPR => {
                let mut exprs = node
                    .children()
                    .filter(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c));
                ExprKind::Using {
                    scope: Box::new(exprs.next().unwrap_or(self.error_expr(node))),
                    body: Box::new(exprs.next().unwrap_or(self.error_expr(node))),
                }
            }
            PIPE_EXPR => ExprKind::Pipe {
                head: Box::new(
                    node.children()
                        .find(|c| is_expr(c.kind()))
                        .map(|c| self.expr(&c))
                        .unwrap_or(self.error_expr(node)),
                ),
                steps: node
                    .children()
                    .find(|c| c.kind() == PIPE_STEP_LIST)
                    .map(|list| {
                        list.children()
                            .filter(|c| is_expr(c.kind()))
                            .map(|c| self.expr(&c))
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            FIELD_EXPR => ExprKind::Field {
                base: Box::new(
                    node.children()
                        .find(|c| is_expr(c.kind()))
                        .map(|c| self.expr(&c))
                        .unwrap_or(self.error_expr(node)),
                ),
                segment: node
                    .children()
                    .find(|c| c.kind() == PATH_SEGMENT)
                    .map(|c| self.segment(&c))
                    .unwrap_or(Segment::Name(String::new())),
            },
            BATCH_SELECT_EXPR => ExprKind::Batch {
                base: Box::new(
                    node.children()
                        .find(|c| is_expr(c.kind()))
                        .map(|c| self.expr(&c))
                        .unwrap_or(self.error_expr(node)),
                ),
                fields: node
                    .children()
                    .filter(|c| c.kind() == PATH_SEGMENT)
                    .map(|c| self.segment(&c))
                    .collect(),
            },
            INDEX_EXPR => {
                let exprs: Vec<Expr> = node
                    .children()
                    .filter(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c))
                    .collect();
                let mut iter = exprs.into_iter();
                ExprKind::Index {
                    base: Box::new(iter.next().unwrap_or(self.error_expr(node))),
                    index: Box::new(iter.next().unwrap_or(self.error_expr(node))),
                }
            }
            ENV_EXPR => ExprKind::Env(EnvExpr {
                items: self.option_entries(node),
                span: self.tight_span(node),
            }),
            PACKAGE_EXPR => {
                let (from, overlay) = self.package_header(node);
                ExprKind::Package(Box::new(PackageExpr {
                    from,
                    overlay,
                    body: self.body(node),
                    span: self.tight_span(node),
                }))
            }
            HOST_EXPR => {
                // The call holds the constructor and its system; the body follows it.
                let call = node.children().find(|child| child.kind() == CALL_EXPR);
                let call = call.map(|child| self.expr(&child)).map(|expr| expr.kind);
                let (constructor, system) = match call {
                    Some(ExprKind::Call {
                        callee,
                        mut arguments,
                    }) => {
                        let constructor = match &callee.kind {
                            ExprKind::Name(name) => name.clone(),
                            _ => String::new(),
                        };
                        (constructor, arguments.drain(..).next().map(Box::new))
                    }
                    _ => (String::new(), None),
                };
                ExprKind::Host(HostExpr {
                    constructor,
                    system,
                    items: self.option_entries(node),
                    span: self.tight_span(node),
                })
            }
            CALL_EXPR => {
                let exprs: Vec<Expr> = node
                    .children()
                    .filter(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c))
                    .collect();
                let mut iter = exprs.into_iter();
                let callee = iter.next().unwrap_or(self.error_expr(node));
                let mut arguments: Vec<Expr> = iter.collect();
                // The arguments of a call sit inside their own list node, and a record written
                // after the call is one more argument: `track("x") { provider = … }` passes
                // both.
                if let Some(list) = node.children().find(|c| c.kind() == ARG_LIST) {
                    arguments = self.arguments(&list);
                }
                // The same record can arrive twice: once inside the argument list and once
                // as the node's own child, because `f { … }` writes the record without
                // parentheses. The span decides, so neither spelling is passed twice.
                if let Some(record) = node.children().find(|c| c.kind() == RECORD_EXPR) {
                    let expression = self.expr(&record);
                    let duplicate = arguments
                        .last()
                        .is_some_and(|last| last.span == expression.span);
                    if !duplicate {
                        arguments.push(expression);
                    }
                }
                ExprKind::Call {
                    callee: Box::new(callee),
                    arguments,
                }
            }
            BINARY_EXPR => {
                let exprs: Vec<Expr> = node
                    .children()
                    .filter(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c))
                    .collect();
                let op = node
                    .children_with_tokens()
                    .filter_map(|e| e.into_token())
                    .find_map(|token| binary_op(token.kind()));
                match (op, exprs.len()) {
                    (Some(BinaryOp::HasAttr), 1) => ExprKind::HasAttr {
                        base: Box::new(exprs.into_iter().next().unwrap()),
                        path: node
                            .children()
                            .find(|c| c.kind() == ATTR_PATH)
                            .map(|c| self.attr_path(&c))
                            .unwrap_or_default(),
                    },
                    (Some(op), 2) => {
                        let mut iter = exprs.into_iter();
                        ExprKind::Binary {
                            op,
                            left: Box::new(iter.next().unwrap()),
                            right: Box::new(iter.next().unwrap()),
                        }
                    }
                    _ => ExprKind::Error,
                }
            }
            UNARY_EXPR => {
                let op = node
                    .children_with_tokens()
                    .filter_map(|e| e.into_token())
                    .find_map(|token| match token.kind() {
                        BANG => Some(UnaryOp::Not),
                        MINUS => Some(UnaryOp::Neg),
                        _ => None,
                    })
                    .unwrap_or(UnaryOp::Not);
                ExprKind::Unary {
                    op,
                    operand: Box::new(
                        node.children()
                            .find(|c| is_expr(c.kind()))
                            .map(|c| self.expr(&c))
                            .unwrap_or(self.error_expr(node)),
                    ),
                }
            }
            ASCRIPTION_EXPR => {
                let value = node
                    .children()
                    .find(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c))
                    .unwrap_or(self.error_expr(node));
                let ty = node
                    .children()
                    .find(|c| is_type(c.kind()))
                    .map(|c| self.ty(&c))
                    .unwrap_or(self.error_type(node));
                ExprKind::Ascribe {
                    value: Box::new(value),
                    ty,
                }
            }
            ATTRIBUTED_EXPR => {
                let attrs: Vec<Attribute> = node
                    .children()
                    .filter(|c| c.kind() == ATTRIBUTE)
                    .map(|c| self.attribute(&c))
                    .collect();
                let value = node
                    .children()
                    .find(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c))
                    .unwrap_or(self.error_expr(node));
                ExprKind::Attributed {
                    attrs,
                    value: Box::new(value),
                }
            }
            _ => ExprKind::Error,
        };
        Expr { kind, span }
    }

    fn literal(&self, node: &SyntaxNode) -> ExprKind {
        let kind = first_significant(node).map(|e| e.kind());
        let text = node.text().to_string();
        let text = text.trim();
        match kind {
            Some(INT) => ExprKind::Int(crate::int_value(text).unwrap_or(0)),
            Some(FLOAT) => ExprKind::Float(text.parse().unwrap_or(0.0)),
            Some(STRING) => ExprKind::Str(StrLit {
                raw: text.to_string(),
            }),
            Some(KW_TRUE) => ExprKind::Bool(true),
            Some(KW_FALSE) => ExprKind::Bool(false),
            Some(KW_NULL) => ExprKind::Null,
            _ => ExprKind::Error,
        }
    }

    pub(super) fn record(&self, node: &SyntaxNode) -> RecordExpr {
        let mut entries = Vec::new();
        let mut docs = Docs { lines: Vec::new() };
        for element in node.children_with_tokens() {
            match element.kind() {
                DOC_COMMENT => docs.push(documentation(element_text(&element))),
                RECORD_ENTRY => {
                    let child = element.into_node().expect("entry node");
                    let span = self.tight_span(&child);
                    let type_member = child.children_with_tokens().any(|e| e.kind() == KW_TYPE);
                    let key = if type_member {
                        RecordKey::Type(name_token(&child).unwrap_or_default())
                    } else {
                        RecordKey::Path(
                            child
                                .children()
                                .find(|c| c.kind() == ATTR_PATH)
                                .map(|c| self.attr_path(&c))
                                .unwrap_or_default(),
                        )
                    };
                    let value = if type_member {
                        child
                            .children()
                            .find(|c| is_type(c.kind()))
                            .map(|c| RecordValue::Type(self.ty(&c)))
                            .unwrap_or(RecordValue::Expr(self.error_expr(node)))
                    } else {
                        match child.children().find(|c| is_expr(c.kind())) {
                            Some(expr) => RecordValue::Expr(self.expr(&expr)),
                            None => match &key {
                                RecordKey::Path(path) => match path.last() {
                                    Some(Segment::Name(name)) => RecordValue::Punned(name.clone()),
                                    _ => RecordValue::Expr(self.error_expr(node)),
                                },
                                _ => RecordValue::Expr(self.error_expr(node)),
                            },
                        }
                    };
                    entries.push(RecordEntry {
                        docs: std::mem::replace(&mut docs, Docs { lines: Vec::new() }),
                        key,
                        value,
                        span,
                    });
                }
                _ => {}
            }
        }
        RecordExpr {
            entries,
            span: self.tight_span(node),
        }
    }

    pub(super) fn block(&self, node: &SyntaxNode) -> BlockExpr {
        let items_nodes: Vec<SyntaxNode> = node
            .children()
            .filter(|child| {
                !matches!(
                    child.kind(),
                    DOC_COMMENT | ATTRIBUTE | LINE_COMMENT | BLOCK_COMMENT | WHITESPACE
                )
            })
            .collect();
        let mut items = Vec::new();
        let mut tail = None;
        for (index, child) in items_nodes.iter().enumerate() {
            match child.kind() {
                // The last item is the block's value. An expression before it still runs, so
                // it is a statement of the block rather than a line that falls away.
                EXPR_ITEM => {
                    let Some(expr) = child.children().find(|c| is_expr(c.kind())) else {
                        continue;
                    };
                    if index + 1 == items_nodes.len() {
                        tail = Some(Box::new(self.expr(&expr)));
                    } else {
                        items.push(ModuleItem::Expr(self.expr(&expr)));
                    }
                }
                _ => items.push(self.module_item(child)),
            }
        }
        BlockExpr {
            items,
            tail,
            span: self.tight_span(node),
        }
    }

    pub(super) fn arguments(&self, node: &SyntaxNode) -> Vec<Expr> {
        node.children()
            .filter(|c| is_expr(c.kind()))
            .map(|c| self.expr(&c))
            .collect()
    }

    pub(super) fn attr_path(&self, node: &SyntaxNode) -> AttrPath {
        node.children()
            .filter(|c| c.kind() == PATH_SEGMENT)
            .map(|c| self.segment(&c))
            .collect()
    }

    fn segment(&self, node: &SyntaxNode) -> Segment {
        match first_significant(node) {
            Some(element) => match element.kind() {
                STRING => Segment::Quoted(unquote(element.as_token().expect("token").text())),
                DOLLAR_L_BRACE => match node.children().find(|c| is_expr(c.kind())) {
                    Some(expr) => Segment::Dynamic(Box::new(self.expr(&expr))),
                    None => Segment::Name(String::new()),
                },
                _ => Segment::Name(node.text().to_string().trim().to_string()),
            },
            None => Segment::Name(String::new()),
        }
    }
}

fn binary_op(kind: SyntaxKind) -> Option<BinaryOp> {
    Some(match kind {
        PIPE_GT => BinaryOp::Pipe,
        DOT_DOT => BinaryOp::Range,
        PIPE_PIPE => BinaryOp::Or,
        AMP_AMP => BinaryOp::And,
        EQ_EQ => BinaryOp::Eq,
        NOT_EQ => BinaryOp::Ne,
        LT => BinaryOp::Lt,
        LTE => BinaryOp::Le,
        GT => BinaryOp::Gt,
        GTE => BinaryOp::Ge,
        PLUS => BinaryOp::Add,
        MINUS => BinaryOp::Sub,
        PLUS_PLUS => BinaryOp::Concat,
        AMP => BinaryOp::Merge,
        STAR => BinaryOp::Mul,
        SLASH => BinaryOp::Div,
        MOD => BinaryOp::Mod,
        QUESTION_QUESTION => BinaryOp::Coalesce,
        QUESTION => BinaryOp::HasAttr,
        _ => return None,
    })
}

pub(super) fn is_expr(kind: SyntaxKind) -> bool {
    if kind == HOST_EXPR || kind == ENV_EXPR || kind == PACKAGE_EXPR {
        return true;
    }
    matches!(
        kind,
        LITERAL
            | PATH_EXPR
            | REGEX_EXPR
            | NAME_REF
            | PAREN_EXPR
            | RECORD_EXPR
            | LIST_EXPR
            | LAMBDA_EXPR
            | MATCH_EXPR
            | IF_EXPR
            | FOR_EXPR
            | BLOCK_EXPR
            | QUOTE_EXPR
            | USING_EXPR
            | PIPE_EXPR
            | FIELD_EXPR
            | BATCH_SELECT_EXPR
            | INDEX_EXPR
            | CALL_EXPR
            | BINARY_EXPR
            | UNARY_EXPR
            | ASCRIPTION_EXPR
            | ATTRIBUTED_EXPR
    )
}

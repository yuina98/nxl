//! Type productions: the type itself, its arguments, records, variants, rows and refinements.

use crate::ast::*;
use crate::kind::{SyntaxKind, SyntaxKind::*, SyntaxNode};

use super::Lowering;
use super::expr::is_expr;
use super::name_token;

impl Lowering<'_> {
    // ------------------------------------------------------------ types

    pub(super) fn ty(&self, node: &SyntaxNode) -> Type {
        let span = self.tight_span(node);
        let kind = match node.kind() {
            TYPE_REF => TypeKind::Named {
                name: node.text().to_string().trim().to_string(),
                arguments: Vec::new(),
            },
            TYPE_APP => {
                let name = node
                    .children_with_tokens()
                    .filter_map(|element| element.into_token())
                    .find(|token| token.kind() == NAME)
                    .map(|token| token.text().to_string())
                    .unwrap_or_default();
                let mut arguments = Vec::new();
                for child in node.children() {
                    match child.kind() {
                        GENERIC_ARGUMENTS => {
                            for argument in child.children() {
                                if is_type(argument.kind()) {
                                    arguments.push(TypeArgument::Type(self.ty(&argument)));
                                } else if is_expr(argument.kind()) {
                                    arguments.push(TypeArgument::Value(self.expr(&argument)));
                                }
                            }
                        }
                        RECORD_TYPE => {
                            arguments.push(TypeArgument::Type(self.ty(&child)));
                        }
                        // `Static Int` writes its argument without brackets, so the type
                        // that follows the name is that argument.
                        kind if is_type(kind) => {
                            arguments.push(TypeArgument::Type(self.ty(&child)));
                        }
                        _ => {}
                    }
                }
                // A name may take more than one argument — `Map<Str, Submodule { … }>` has a
                // key and a value — so every one of them is kept; the constructors below take
                // the first and ignore the rest.
                let first = arguments.first().cloned();
                match name.as_str() {
                    "Dynamic" | "dynamic" => TypeKind::Dynamic,
                    "Secret" | "secret" => TypeKind::Secret(Box::new(match first {
                        Some(TypeArgument::Type(inner)) => inner,
                        _ => self.error_type(node),
                    })),
                    "Static" | "static" => TypeKind::Static(Box::new(match first {
                        Some(TypeArgument::Type(inner)) => inner,
                        _ => self.error_type(node),
                    })),
                    _ => TypeKind::Named { name, arguments },
                }
            }
            OPTIONAL_TYPE => TypeKind::Optional(Box::new(
                node.children()
                    .find(|c| is_type(c.kind()))
                    .map(|c| self.ty(&c))
                    .unwrap_or(self.error_type(node)),
            )),
            LIST_TYPE => TypeKind::List(Box::new(
                node.children()
                    .find(|c| is_type(c.kind()))
                    .map(|c| self.ty(&c))
                    .unwrap_or(self.error_type(node)),
            )),
            RECORD_TYPE => {
                let mut fields = Vec::new();
                let mut rest = None;
                for child in node.children().filter(|c| c.kind() == RECORD_TYPE_FIELD) {
                    if child.children_with_tokens().any(|e| e.kind() == DOT_DOT) {
                        rest = name_token(&child);
                        continue;
                    }
                    if child.children_with_tokens().any(|e| e.kind() == KW_TYPE) {
                        fields.push(RecordTypeField::Abstract {
                            name: name_token(&child).unwrap_or_default(),
                            span: self.tight_span(&child),
                        });
                        continue;
                    }
                    fields.push(RecordTypeField::Field {
                        docs: Docs { lines: Vec::new() },
                        attrs: child
                            .children()
                            .filter(|c| c.kind() == ATTRIBUTE)
                            .map(|c| self.attribute(&c))
                            .collect(),
                        name: name_token(&child).unwrap_or_default(),
                        ty: child
                            .children()
                            .find(|c| is_type(c.kind()))
                            .map(|c| self.ty(&c))
                            .unwrap_or(self.error_type(node)),
                        default: child
                            .children()
                            .find(|c| is_expr(c.kind()))
                            .map(|c| self.expr(&c)),
                        span: self.tight_span(&child),
                    });
                }
                TypeKind::Record { fields, rest }
            }
            VARIANT_TYPE => TypeKind::Variant(
                node.children()
                    .filter(|c| c.kind() == VARIANT_MEMBER)
                    .map(|child| {
                        // A parenthesised payload names its fields (`postgres(host: Str)`),
                        // so it denotes a record; a bare type is that type.
                        let types: Vec<SyntaxNode> =
                            child.children().filter(|c| is_type(c.kind())).collect();
                        let named = child.children_with_tokens().any(|e| e.kind() == COLON);
                        let payload = match (named, types.as_slice()) {
                            (true, []) => None,
                            (true, _) => Some(Type {
                                kind: TypeKind::Record {
                                    fields: child
                                        .children_with_tokens()
                                        .filter_map(|e| e.into_token())
                                        .filter(|t| t.kind() == NAME)
                                        // The first name is the member's own.
                                        .skip(1)
                                        .zip(types.iter())
                                        .map(|(name, ty)| RecordTypeField::Field {
                                            docs: Docs { lines: Vec::new() },
                                            attrs: Vec::new(),
                                            name: name.text().to_string(),
                                            ty: self.ty(ty),
                                            default: None,
                                            span: self.tight_span(ty),
                                        })
                                        .collect(),
                                    rest: None,
                                },
                                span: self.tight_span(&child),
                            }),
                            (false, [only]) => Some(self.ty(only)),
                            (false, _) => None,
                        };
                        VariantMember {
                            name: name_token(&child).unwrap_or_default(),
                            payload,
                            span: self.tight_span(&child),
                        }
                    })
                    .collect(),
            ),
            ARROW_TYPE => {
                let types: Vec<Type> = node
                    .children()
                    .filter(|c| is_type(c.kind()))
                    .map(|c| self.ty(&c))
                    .collect();
                let mut params = types.clone();
                let result = params.pop().unwrap_or(self.error_type(node));
                let effects = node
                    .children()
                    .find(|c| c.kind() == EFFECT_ROW)
                    .map(|row| {
                        row.children_with_tokens()
                            .filter_map(|e| e.into_token())
                            .filter(|token| token.kind() == NAME)
                            .map(|token| token.text().to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                TypeKind::Arrow {
                    params: params.into_iter().map(|ty| (None, ty)).collect(),
                    result: Box::new(result),
                    effects,
                }
            }
            REFINED_TYPE => {
                let base = node
                    .children()
                    .find(|c| is_type(c.kind()))
                    .map(|c| self.ty(&c))
                    .unwrap_or(self.error_type(node));
                let refinement = node
                    .children()
                    .find(|c| is_expr(c.kind()))
                    .map(|c| self.expr(&c))
                    .unwrap_or(self.error_expr(node));
                TypeKind::Refined {
                    base: Box::new(base),
                    refinement: Box::new(refinement),
                }
            }
            // `2`, `"a"`, `true`: the literal is kept as it is written.
            LITERAL_TYPE => {
                let text = node.text().to_string();
                let text = text.trim();
                let literal = if text == "true" {
                    Literal::Bool(true)
                } else if text == "false" {
                    Literal::Bool(false)
                } else if text.starts_with('"') {
                    Literal::Str(text.to_string())
                } else if text.contains('.') {
                    Literal::Float(text.parse().unwrap_or(0.0))
                } else {
                    Literal::Int(crate::int_value(text).unwrap_or(0))
                };
                TypeKind::Literal(literal)
            }
            UNION_TYPE => TypeKind::Union(
                node.children()
                    .filter(|c| is_type(c.kind()))
                    .map(|c| self.ty(&c))
                    .collect(),
            ),
            _ => TypeKind::Error,
        };
        Type { kind, span }
    }
}

pub(super) fn is_type(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        TYPE_REF
            | TYPE_APP
            | OPTIONAL_TYPE
            | LIST_TYPE
            | RECORD_TYPE
            | VARIANT_TYPE
            | ARROW_TYPE
            | REFINED_TYPE
            | LITERAL_TYPE
            | UNION_TYPE
    )
}

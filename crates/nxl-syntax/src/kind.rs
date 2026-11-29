//! Token and node kinds, and the rowan language that indexes them.

macro_rules! syntax_kinds {
    ($($kind:ident),+ $(,)?) => {
        /// Every token and node kind the tree can hold. The shouting names follow the
        /// convention of syntax trees, where a kind is written where a token appears.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u16)]
        #[allow(non_camel_case_types)]
        pub enum SyntaxKind {
            $($kind),+
        }

        /// Indexed by the raw kind, so a tree read back from anywhere maps without a match.
        pub static ALL_KINDS: &[SyntaxKind] = &[$(SyntaxKind::$kind),+];

        impl SyntaxKind {
            pub fn from_raw(raw: u16) -> SyntaxKind {
                ALL_KINDS
                    .get(raw as usize)
                    .copied()
                    .unwrap_or(SyntaxKind::ERROR_TOKEN)
            }

            pub fn to_raw(self) -> u16 {
                self as u16
            }
        }
    };
}

syntax_kinds!(
    // Trivia. A doc comment is trivia too, but a formatter and the option schema both read it.
    WHITESPACE,
    LINE_COMMENT,
    DOC_COMMENT,
    BLOCK_COMMENT,
    // Literals.
    INT,
    FLOAT,
    STRING,
    PATH_LIT,
    // `/^[a-z]+$/`: a regular expression, which a refinement reads.
    REGEX,
    // Names and reserved words.
    IDENT,
    KW_LET,
    KW_IF,
    KW_ELSE,
    KW_FOR,
    KW_IN,
    KW_MATCH,
    KW_VARIANT,
    KW_QUOTE,
    KW_TYPE,
    KW_EMIT,
    KW_USE,
    KW_IMPORTS,
    KW_MOUNT,
    KW_ASSERT,
    KW_OPTIONS,
    KW_PRIVATE,
    KW_USING,
    KW_MODULE,
    KW_PACKAGE,
    KW_INTERFACE,
    KW_IMPORT,
    KW_AS,
    KW_WHERE,
    KW_STATIC,
    KW_DYNAMIC,
    KW_SECRET,
    KW_TRUE,
    KW_FALSE,
    KW_NULL,
    // Punctuation and operators, longest first inside the lexer.
    L_PAREN,
    R_PAREN,
    L_BRACE,
    R_BRACE,
    L_BRACKET,
    R_BRACKET,
    COMMA,
    SEMICOLON,
    COLON,
    COLON_COLON,
    DOT,
    DOT_DOT,
    DOT_DOT_DOT,
    AT,
    EQ,
    EQ_EQ,
    FAT_ARROW,
    ARROW,
    NOT_EQ,
    LTE,
    GTE,
    LT,
    GT,
    BANG,
    PLUS,
    PLUS_PLUS,
    PLUS_EQ,
    MINUS_EQ,
    AMP_EQ,
    MINUS,
    STAR,
    SLASH,
    AMP,
    AMP_AMP,
    PIPE,
    PIPE_PIPE,
    PIPE_GT,
    QUESTION,
    QUESTION_QUESTION,
    // `mod`: a word the parser reads as an operator where one operand already ended.
    MOD,
    DOLLAR_L_BRACE,
    // Nodes: file structure.
    SOURCE_FILE,
    ITEM,
    ATTRIBUTE,
    IMPORT_DECL,
    INTERFACE_DECL,
    INTERFACE_MEMBER,
    MODULE_DECL,
    PACKAGE_DECL,
    FLAKE_DECL,
    FLAKE_ENTRY,
    INPUTS_DECL,
    INPUT_ENTRY,
    INPUT_HEAD,
    EXPORT_DECL,
    EXPORT_HEAD,
    EXPORT_OPTIONS,
    EXPORT_TARGET_NODE,
    EXPORT_ENTRY,
    CONFIG_ENTRY,
    CONFIGS_BLOCK,
    TYPE_ALIAS,
    // `variant V { … }` written where a declaration goes: a type named as if it were one.
    // The parser reports it and reads its shape, so it lowers to no item at all.
    MISPLACED_TYPE_DECL,
    // Nodes: items inside a module or a package body.
    LET_ITEM,
    OPTIONS_BLOCK,
    OPTION_FIELD,
    ASSERT_CLAUSE,
    OPTION_GROUP,
    IMPORTS_ITEM,
    MOUNT_ITEM,
    HOST_EXPR,
    DYNAMIC_SEGMENT,
    ENV_EXPR,
    PACKAGE_EXPR,
    EMIT_ITEM,
    ASSIGN_ITEM,
    POSET_BLOCK,
    USE_ITEM,
    ASSERT_ITEM,
    PHASE_ITEM,
    BUILDER_ITEM,
    FROM_ITEM,
    MAIN_ITEM,
    RUN_ITEM,
    ORDER_ITEM,
    // A section of a package body: `meta { … }`, `deps { … }`, `tests.name = …`.
    SECTION_BLOCK,
    SECTION_ENTRY,
    SECTION_SHORTHAND,
    // `version = …` at the top of a package body.
    TOP_FIELD,
    EXPR_ITEM,
    // Nodes: names, paths, parameters, patterns.
    ATTR_PATH,
    PATH_SEGMENT,
    NAME,
    NAME_REF,
    PARAM_LIST,
    PARAM,
    PATTERN,
    PATTERN_FIELD,
    // Nodes: types.
    TYPE_REF,
    GENERIC_PARAMS,
    GENERIC_ARGUMENTS,
    GENERIC,
    TYPE_APP,
    OPTIONAL_TYPE,
    LIST_TYPE,
    RECORD_TYPE,
    RECORD_TYPE_FIELD,
    VARIANT_TYPE,
    VARIANT_MEMBER,
    ARROW_TYPE,
    REFINED_TYPE,
    // `2`, `"a"`, `true`: a type of one value.
    LITERAL_TYPE,
    // `2 | 3`: a union of literal types.
    UNION_TYPE,
    EFFECT_ROW,
    REFINE,
    // Nodes: expressions.
    LITERAL,
    PATH_EXPR,
    // `/^[a-z]+$/`
    REGEX_EXPR,
    PAREN_EXPR,
    RECORD_EXPR,
    RECORD_ENTRY,
    LIST_EXPR,
    LAMBDA_EXPR,
    MATCH_EXPR,
    MATCH_ARM,
    IF_EXPR,
    FOR_EXPR,
    BLOCK_EXPR,
    QUOTE_EXPR,
    USING_EXPR,
    PIPE_EXPR,
    PIPE_STEP_LIST,
    BINARY_EXPR,
    UNARY_EXPR,
    ASCRIPTION_EXPR,
    ATTRIBUTED_EXPR,
    CALL_EXPR,
    FIELD_EXPR,
    INDEX_EXPR,
    BATCH_SELECT_EXPR,
    ARG_LIST,
    // Sentinels: EOF is never emitted, ERROR_TOKEN stands in for an unknown raw kind.
    EOF,
    ERROR_TOKEN,
);

impl SyntaxKind {
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            SyntaxKind::WHITESPACE
                | SyntaxKind::LINE_COMMENT
                | SyntaxKind::DOC_COMMENT
                | SyntaxKind::BLOCK_COMMENT
        )
    }

    /// A word that can serve as a name. In the token stream a word is `IDENT` or a keyword;
    /// once the tree is built the parser has renamed the ones it used as names to `NAME`, so
    /// both spellings count.
    pub fn is_word(self) -> bool {
        matches!(self, SyntaxKind::IDENT | SyntaxKind::NAME) || self.keyword_text().is_some()
    }

    pub fn keyword_text(self) -> Option<&'static str> {
        Some(match self {
            SyntaxKind::KW_LET => "let",
            SyntaxKind::KW_IF => "if",
            SyntaxKind::KW_ELSE => "else",
            SyntaxKind::KW_FOR => "for",
            SyntaxKind::KW_IN => "in",
            SyntaxKind::KW_MATCH => "match",
            SyntaxKind::KW_VARIANT => "variant",
            SyntaxKind::KW_QUOTE => "quote",
            SyntaxKind::KW_TYPE => "type",
            SyntaxKind::KW_EMIT => "emit",
            SyntaxKind::KW_USE => "use",
            SyntaxKind::KW_IMPORTS => "imports",
            SyntaxKind::KW_MOUNT => "mount",
            SyntaxKind::KW_ASSERT => "assert",
            SyntaxKind::KW_OPTIONS => "options",
            SyntaxKind::KW_PRIVATE => "private",
            SyntaxKind::KW_USING => "using",
            SyntaxKind::KW_MODULE => "module",
            SyntaxKind::KW_PACKAGE => "package",
            SyntaxKind::KW_INTERFACE => "interface",
            SyntaxKind::KW_IMPORT => "import",
            SyntaxKind::KW_AS => "as",
            SyntaxKind::KW_WHERE => "where",
            SyntaxKind::KW_STATIC => "static",
            SyntaxKind::KW_DYNAMIC => "dynamic",
            SyntaxKind::KW_SECRET => "secret",
            SyntaxKind::KW_TRUE => "true",
            SyntaxKind::KW_FALSE => "false",
            SyntaxKind::KW_NULL => "null",
            _ => return None,
        })
    }

    /// The text of a fixed token, for diagnostics and the kind-name table.
    pub fn text(self) -> &'static str {
        if let Some(text) = self.keyword_text() {
            return text;
        }
        match self {
            SyntaxKind::INT => "integer",
            SyntaxKind::FLOAT => "float",
            SyntaxKind::STRING => "string",
            SyntaxKind::PATH_LIT => "path",
            SyntaxKind::IDENT => "identifier",
            SyntaxKind::L_PAREN => "(",
            SyntaxKind::R_PAREN => ")",
            SyntaxKind::L_BRACE => "{",
            SyntaxKind::R_BRACE => "}",
            SyntaxKind::L_BRACKET => "[",
            SyntaxKind::R_BRACKET => "]",
            SyntaxKind::COMMA => ",",
            SyntaxKind::SEMICOLON => ";",
            SyntaxKind::COLON => ":",
            SyntaxKind::COLON_COLON => "::",
            SyntaxKind::DOT => ".",
            SyntaxKind::DOT_DOT => "..",
            SyntaxKind::DOT_DOT_DOT => "...",
            SyntaxKind::AT => "@",
            SyntaxKind::EQ => "=",
            SyntaxKind::EQ_EQ => "==",
            SyntaxKind::FAT_ARROW => "=>",
            SyntaxKind::ARROW => "->",
            SyntaxKind::NOT_EQ => "!=",
            SyntaxKind::LTE => "<=",
            SyntaxKind::GTE => ">=",
            SyntaxKind::LT => "<",
            SyntaxKind::GT => ">",
            SyntaxKind::BANG => "!",
            SyntaxKind::PLUS => "+",
            SyntaxKind::PLUS_PLUS => "++",
            SyntaxKind::PLUS_EQ => "+=",
            SyntaxKind::MINUS_EQ => "-=",
            SyntaxKind::AMP_EQ => "&=",
            SyntaxKind::MINUS => "-",
            SyntaxKind::STAR => "*",
            SyntaxKind::SLASH => "/",
            SyntaxKind::AMP => "&",
            SyntaxKind::AMP_AMP => "&&",
            SyntaxKind::PIPE => "|",
            SyntaxKind::PIPE_PIPE => "||",
            SyntaxKind::PIPE_GT => "|>",
            SyntaxKind::QUESTION => "?",
            SyntaxKind::QUESTION_QUESTION => "??",
            SyntaxKind::MOD => "mod",
            SyntaxKind::DOLLAR_L_BRACE => "${",
            SyntaxKind::WHITESPACE => "whitespace",
            SyntaxKind::LINE_COMMENT => "comment",
            SyntaxKind::DOC_COMMENT => "doc comment",
            SyntaxKind::BLOCK_COMMENT => "block comment",
            SyntaxKind::EOF => "end of file",
            _ => "…",
        }
    }
}

/// The rowan language handle. The tree is generic over it, the kinds are [`SyntaxKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NxlLanguage {}

impl rowan::Language for NxlLanguage {
    type Kind = SyntaxKind;

    fn kind_from_raw(raw: rowan::SyntaxKind) -> SyntaxKind {
        SyntaxKind::from_raw(raw.0)
    }

    fn kind_to_raw(kind: SyntaxKind) -> rowan::SyntaxKind {
        rowan::SyntaxKind(kind.to_raw())
    }
}

pub type SyntaxNode = rowan::SyntaxNode<NxlLanguage>;
pub type SyntaxToken = rowan::SyntaxToken<NxlLanguage>;
pub type SyntaxElement = rowan::SyntaxElement<NxlLanguage>;

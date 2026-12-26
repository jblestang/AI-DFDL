//! Compiled DFDL escape scheme representation and unparse text escaping logic.
//!
//! This module implements the compiled form of `dfdl:defineEscapeScheme` / `dfdl:escapeScheme`
//! (`CompiledEscapeScheme`) and the unparse-time escaping algorithms for text-represented simple
//! types. During schema compilation, both static literal properties and optional pre-compiled
//! XPath expression ASTs (for dynamic `dfdl:escapeCharacter` and `dfdl:escapeEscapeCharacter`)
//! are captured here. During unparsing, the runtime evaluates any dynamic expressions and passes
//! them alongside the active in-scope delimiters and character encoding to
//! `CompiledEscapeScheme::escape_text_with_encoding`.
//!
//! # Architecture & Modes
//!
//! DFDL supports two mutually exclusive escaping mechanisms selected by `EscapeKind`:
//! - `EscapeKind::EscapeCharacter`: Inserts a single escape character before delimiters,
//!   `extraEscapedCharacters`, and (depending on `EscapeCharacterPolicy`) literal occurrences of
//!   the escape character and `escapeEscapeCharacter`.
//! - `EscapeKind::EscapeBlock`: Wraps the value between `escapeBlockStart` and `escapeBlockEnd`
//!   when required by `GenerateEscapeBlock`, escaping internal occurrences of `escapeBlockEnd`
//!   and disambiguating runs of `escapeEscapeCharacter` using odd/even parity.
//!
//! # Key Invariants
//!
//! - `PartialEq`, `Eq`, and `Hash` compare only the raw/static scheme properties and exclude
//!   the pre-compiled `*_ast` fields so compiled schemes remain hashable and deduplicable.
//! - Empty (`""`) evaluated or static escape strings are treated as absent/no-op for the
//!   corresponding escape parameter.
//! - Delimiter matching during unparsing handles DFDL character entities (such as `%NL;`, `%WSP+;`,
//!   and `%#rXX;`), whitespace-separated delimiter alternatives, and `dfdl:ignoreCase`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL String Literals and character entities
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — `dfdl:defineEscapeScheme` annotation
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) — `dfdl:escapeScheme` annotation
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Escape scheme overview for text representation
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Escape scheme properties and unparse rules
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Delimiters and ignore-case matching
//! - [DFDL 1.0 Appendix A](https://daffodil.apache.org/docs/dfdl/#_Toc62570240) — Property reference summary

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

pub use crate::types::{EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock};

/// Compiled representation of a DFDL `escapeScheme` definition.
///
/// Stores both the static/raw DFDL escape properties from `<dfdl:escapeScheme>` and optional
/// pre-compiled expression ASTs for properties that support runtime DFDL expressions
/// (`escapeCharacter` and `escapeEscapeCharacter`). Used at unparse time to escape logical
/// text values before delimiter framing and character encoding.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
#[derive(Debug, Clone, Default)]
pub struct CompiledEscapeScheme {
    /// Selects between single-character escaping (`EscapeCharacter`) and block-delimiter
    /// wrapping (`EscapeBlock`) per `dfdl:escapeKind`.
    pub escape_kind: EscapeKind,
    /// Policy governing when a literal `escapeCharacter` triggers escaping itself during unparsing:
    /// `All` escapes every `escapeCharacter` (and `escapeEscapeCharacter` when adjacent), whereas
    /// `Delimiters` escapes `escapeCharacter` only when it immediately precedes an active
    /// delimiter or `extraEscapedCharacters` entry.
    pub escape_character_policy: EscapeCharacterPolicy,
    /// Raw `dfdl:escapeCharacter` value: either a single literal character/entity string or a
    /// raw `{ expr }` DFDL expression string when evaluated dynamically.
    pub escape_character: Option<String>,
    /// Pre-compiled expression AST for a dynamic `dfdl:escapeCharacter` (`{ ... }`), if the
    /// schema property was specified as a DFDL expression rather than a static literal.
    pub escape_character_ast: Option<alloc::boxed::Box<dfdl_core::expr::ast::ExprAst>>,
    /// Raw `dfdl:escapeEscapeCharacter` value used to escape `escapeCharacter` (in
    /// `EscapeCharacter` mode) or `escapeBlockEnd` (in `EscapeBlock` mode); may also hold a
    /// raw `{ expr }` DFDL expression string.
    pub escape_escape_character: Option<String>,
    /// Pre-compiled expression AST for a dynamic `dfdl:escapeEscapeCharacter` (`{ ... }`), if
    /// the schema property was specified as a DFDL expression.
    pub escape_escape_character_ast: Option<alloc::boxed::Box<dfdl_core::expr::ast::ExprAst>>,
    /// Opening delimiter string for `EscapeKind::EscapeBlock` (`dfdl:escapeBlockStart`).
    /// Must be non-empty at unparse time for block wrapping to occur.
    pub escape_block_start: Option<String>,
    /// Closing delimiter string for `EscapeKind::EscapeBlock` (`dfdl:escapeBlockEnd`).
    /// Must be non-empty at unparse time for block wrapping to occur.
    pub escape_block_end: Option<String>,
    /// Additional characters (`dfdl:extraEscapedCharacters`) that must always be escaped during
    /// unparsing (or trigger an escape block when `GenerateEscapeBlock::WhenNeeded` is active),
    /// even when they are not part of any in-scope delimiter.
    pub extra_escaped_characters: Vec<char>,
    /// Controls whether an escape block is always emitted (`Always`) or emitted only when the
    /// logical data requires protection (`WhenNeeded`) under `dfdl:generateEscapeBlock`.
    pub generate_escape_block: GenerateEscapeBlock,
}

/// Pre-decoded static escape character classification lowered from [`CompiledEscapeScheme`].
///
/// Stored alongside `SemanticSchema::escape_schemes` (without altering `CompiledEscapeScheme`
/// struct literals in tests) so static escape-character lookups skip `PropertySyntax::parse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StaticEscapeChar {
    /// Dynamic expression or invalid/unrecognized literal: evaluate via full runtime path.
    #[default]
    Unresolved,
    /// Valid static empty literal (permitted only for `dfdl:escapeEscapeCharacter`).
    Empty,
    /// Valid static single character literal.
    Char(char),
}

/// Pre-decoded static `escapeCharacter` and `escapeEscapeCharacter` pair for one escape scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct DecodedEscapeChars {
    /// Pre-decoded static `dfdl:escapeCharacter`.
    pub escape_char: StaticEscapeChar,
    /// Pre-decoded static `dfdl:escapeEscapeCharacter`.
    pub escape_escape_char: StaticEscapeChar,
}

impl DecodedEscapeChars {
    /// Extracts pre-decoded static escape characters from a [`CompiledEscapeScheme`].
    #[must_use]
    pub fn from_scheme(scheme: &CompiledEscapeScheme) -> Self {
        let decode_one = |raw_opt: Option<&str>, has_ast: bool, allow_empty: bool| {
            let Some(raw) = raw_opt else {
                return StaticEscapeChar::Unresolved;
            };
            if has_ast || dfdl_core::expr::is_expression(raw) {
                return StaticEscapeChar::Unresolved;
            }
            let lit = match dfdl_core::expr::PropertySyntax::parse(raw) {
                dfdl_core::expr::PropertySyntax::Literal(l) => l,
                _ => return StaticEscapeChar::Unresolved,
            };
            if lit.is_empty() {
                return if allow_empty {
                    StaticEscapeChar::Empty
                } else {
                    StaticEscapeChar::Unresolved
                };
            }
            let mut chars = lit.chars();
            let Some(ch) = chars.next() else {
                return StaticEscapeChar::Unresolved;
            };
            if chars.next().is_none() {
                StaticEscapeChar::Char(ch)
            } else {
                StaticEscapeChar::Unresolved
            }
        };
        Self {
            escape_char: decode_one(
                scheme.escape_character.as_deref(),
                scheme.escape_character_ast.is_some(),
                false,
            ),
            escape_escape_char: decode_one(
                scheme.escape_escape_character.as_deref(),
                scheme.escape_escape_character_ast.is_some(),
                true,
            ),
        }
    }
}

/// Structural equality for `CompiledEscapeScheme` based on schema property values.
///
/// Intentionally excludes `escape_character_ast` and `escape_escape_character_ast` because the
/// raw expression strings in `escape_character` and `escape_escape_character` already capture
/// expression identity.
impl PartialEq for CompiledEscapeScheme {
    /// Compares all static/raw escape scheme fields, ignoring compiled expression ASTs.
    fn eq(&self, other: &Self) -> bool {
        self.escape_kind == other.escape_kind
            && self.escape_character_policy == other.escape_character_policy
            && self.escape_character == other.escape_character
            && self.escape_escape_character == other.escape_escape_character
            && self.escape_block_start == other.escape_block_start
            && self.escape_block_end == other.escape_block_end
            && self.extra_escaped_characters == other.extra_escaped_characters
            && self.generate_escape_block == other.generate_escape_block
    }
}

/// Marks `CompiledEscapeScheme` as having reflexive, symmetric, and transitive equality.
impl Eq for CompiledEscapeScheme {}

/// Hash implementation consistent with `PartialEq`, hashing only non-AST schema fields.
impl core::hash::Hash for CompiledEscapeScheme {
    /// Feeds each static/raw escape scheme property into `state`, omitting compiled AST fields
    /// to preserve the `Eq` / `Hash` contract.
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.escape_kind.hash(state);
        self.escape_character_policy.hash(state);
        self.escape_character.hash(state);
        self.escape_escape_character.hash(state);
        self.escape_block_start.hash(state);
        self.escape_block_end.hash(state);
        self.extra_escaped_characters.hash(state);
        self.generate_escape_block.hash(state);
    }
}


//! DFDL §12 framing and content-boundary plans (`FramingPlan`, `ContentBoundary`, `DelimiterKind`).
//!
//! Translates raw framing properties (`leadingSkip`, `trailingSkip`, `alignment`, `alignmentUnits`,
//! `alignmentKind`, `bitOrder`, `fillByte`, delimiters, `escapeScheme`, and `lengthKind`/`length`)
//! once at schema lowering time into a compact `Copy` plan shared by `dfdl-parser`,
//! `dfdl-unparser`, and `dfdl-jit`.
//!
//! # Architecture & Key Invariants
//!
//! - **Bit-normalized geometry**: `leading_skip_bits`, `trailing_skip_bits`, and `alignment_bits`
//!   are normalized to bits at lowering time using `dfdl:alignmentUnits`, and `alignment_bits` is
//!   clamped to `>= 1` so downstream modulo/alignment arithmetic never divides by zero.
//! - **Compact `Copy` footprint**: Heap-allocated strings, escape schemes, nil plans, and
//!   rare extended framing metadata are interned on `SemanticSchema` and referenced via `u16`
//!   pool handles (`EncodingId`, `EscapeSchemeId`, `NilPlanId`, `StaticDelimId`, etc.).
//! - **Two-phase interning**: Standalone helpers (`FramingPlan::from_properties`,
//!   `DelimiterKind::from_prop_and_str`) initialize pool handles to placeholder values (`0` / `None`);
//!   `SemanticSchema` lowering interns the referenced data and rebinds each handle.
//! - **Lower-time precomputation**: Static delimiters precompute empty/epsilon predicates and
//!   decoded unparse text (`CompiledStaticDelimiter`), and static `dfdl:fillByte` values are
//!   pre-checked against static encodings for unmappable characters.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals and character entities
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Representation determination from framing
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) — Empty element parse policy
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — Character encodings and UTF-16 width
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Byte order and bit order
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Framing properties overview
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment, skip regions, and fill byte
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters (`initiator`, `terminator`)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length properties (`lengthKind`, `length`, `lengthUnits`)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Empty value delimiter policy
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Text padding, trimming, and escape schemes
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil representation (`nilKind`, `nilValue`)
//! - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) — Nillable elements and `nilValueDelimiterPolicy`
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequence `separator`
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice length properties (`choiceLengthKind`, `choiceLength`)

use super::calendar::CalendarPlanId;
use super::format::{BinaryFormatPlanId, ExtendedFramingId, TextFormatPlanId};
use crate::types::{
    AlignmentKind, DfdlProp, EmptyElementParsePolicy, EmptyValueDelimiterPolicy, LengthKind,
    LengthUnits, NilKind, NilValueDelimiterPolicy, ParseUnparsePolicy, Representation, TextPadKind,
    TextTrimKind, Utf16Width,
};
use dfdl_core::io::traits::{BitOrder, ByteOrder};

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s interned encoding table.
///
/// Wraps a 0-based `u16` slot index so `FramingPlan` stays `Copy` and compact without embedding
/// heap-allocated encoding descriptors. Standalone lowering initializes this handle to `EncodingId(0)`
/// until `SemanticSchema` interns the term's resolved `dfdl:encoding`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — `dfdl:encoding` property
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct EncodingId(pub u16);

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s interned escape scheme pool.
///
/// Wraps a 0-based `u16` slot index referencing a lowered `dfdl:escapeSchemeRef` definition.
/// Stored inside `Option<EscapeSchemeId>` on `FramingPlan` so terms without escape schemes pay
/// no indirection beyond a tagged discriminant.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — `dfdl:escapeSchemeRef` property
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct EscapeSchemeId(pub u16);

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s interned nil plan pool.
///
/// Wraps a 0-based `u16` slot index referencing a deduplicated `NilPlan` entry for nillable
/// elements or terms declaring `dfdl:nilValue`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nil representation
/// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) — Nillable elements
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct NilPlanId(pub u16);

/// Pre-decoded unparse cache for a static `dfdl:nilValue` first alternative (§13.15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledNilUnparse {
    /// First whitespace-separated alternative used for unparse emission.
    pub first_alt: alloc::boxed::Box<str>,
    /// `true` when [`Self::first_alt`] contains `%NL;`.
    pub has_nl: bool,
    /// `true` when [`Self::first_alt`] contains `%#r`.
    pub has_raw_byte: bool,
    /// Pre-decoded UTF-8 text when neither `%NL;` nor `%#r` is present.
    pub decoded_text: Option<alloc::boxed::Box<str>>,
}

/// Lowered DFDL §13.15–§13.16 nil representation plan, pooled on [`SemanticSchema`](super::lowering::SemanticSchema).
///
/// Captures all precomputed metadata needed by both parser and unparser to recognize or emit nil
/// representations without re-parsing `dfdl:nilValue` token lists or recomputing implicit binary
/// nil widths at runtime.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — `dfdl:nilKind` and `dfdl:nilValue`
/// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) — `dfdl:nilValueDelimiterPolicy`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NilPlan {
    /// Nil representation strategy (`literalValue`, `literalCharacter`, `logicalValue`).
    ///
    /// Determines how `nil_value` is interpreted when parsing or unparsing a nilled element.
    pub nil_kind: NilKind,
    /// Delimiter emission policy for nil representation (`dfdl:nilValueDelimiterPolicy`).
    ///
    /// Controls whether `initiator` and/or `terminator` delimiters must be present/emitted around
    /// a nil value (`none`, `initiator`, `terminator`, or `both`).
    pub nil_value_delimiter_policy: NilValueDelimiterPolicy,
    /// Constant or raw `dfdl:nilValue` specification string when defined.
    ///
    /// May contain whitespace-separated alternatives and DFDL character entities (such as `%ES;` or
    /// `%#r00;`). `None` when `dfdl:nilValue` was omitted on the term.
    pub nil_value: Option<alloc::string::String>,
    /// `true` when the first `nilValue` alternative matches empty (`%ES;`) or `nilValue` is absent.
    ///
    /// Used as a fast predicate during empty-content and nil-unparsing checks to avoid re-splitting
    /// `nil_value` on every element instance.
    pub first_nil_alt_matches_empty: bool,
    /// Precomputed implicit binary nil byte width for `lengthKind="implicit"` binary simple elements.
    ///
    /// Populated only when `dfdl:lengthKind="implicit"` and the effective nil representation is
    /// binary (accounting for `xs:string` forcing text and `xs:hexBinary` forcing binary). `None`
    /// for text representations, complex elements, or non-implicit lengths.
    pub implicit_binary_nil_bytes: Option<usize>,
    /// Pre-tokenized static `nilValue` alternatives when `nil_value` is a literal (non-expression)
    /// string; empty when absent or dynamically evaluated.
    pub static_nil_alternatives: alloc::boxed::Box<[alloc::string::String]>,
    /// Pre-parsed [`crate::common::DelimToken`] arrays aligned 1:1 with
    /// [`Self::static_nil_alternatives`], eliminating runtime delimiter tokenization on static nils.
    pub static_nil_tokens: alloc::boxed::Box<[alloc::boxed::Box<[crate::common::DelimToken]>]>,
    /// Pre-decoded unparse cache for the first static `nilValue` alternative (`None` when dynamic).
    pub unparse_cache: Option<alloc::boxed::Box<CompiledNilUnparse>>,
}

/// Compact index into `SemanticSchema`'s interned static delimiter table.
///
/// Wraps a 0-based `u16` pool index pointing to a `CompiledStaticDelimiter` entry.
/// Placeholder `StaticDelimId(0)` is assigned during standalone `DelimiterKind::from_prop_and_str`
/// and rebound to the deduplicated pool slot during `SemanticSchema` lowering.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiter properties
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct StaticDelimId(pub u16);

impl StaticDelimId {
    /// Zero-based pool slot index into the `SemanticSchema` static delimiter table.
    ///
    /// # Returns
    ///
    /// The underlying `u16` index widened to `usize` for slice indexing without truncation.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Precompiled static delimiter specification interned in `SemanticSchema`.
///
/// Precomputes parser empty/epsilon predicates and unparser first-alternative decoding once at
/// schema lowering time, eliminating per-element whitespace splitting and `%NL;` / entity scans.
///
/// When unparsing, DFDL §12.2 emits only the first whitespace-separated alternative in a
/// delimiter list. If that alternative contains neither `%NL;` (whose line-ending sequence depends
/// on `dfdl:outputNewLine`) nor `%#rXX;` raw byte entities (which bypass character encoding),
/// `unparse_decoded_text` holds the exact UTF-8 text ready for encoding.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL character entities (`%ES;`, `%WSP*;`, `%NL;`, `%#rXX;`)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiter specifications and unparse first-alternative rule
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledStaticDelimiter {
    /// Raw DFDL delimiter specification string (e.g. `", ;"`, `"%NL;"`, `":"`).
    pub raw: alloc::boxed::Box<str>,
    /// `true` when `raw.is_empty()` or every whitespace-separated token is `%ES;`.
    pub is_empty: bool,
    /// `true` when `raw.trim().is_empty()`.
    pub is_whitespace_only: bool,
    /// `true` when `raw.is_empty()` or any whitespace-separated token matches empty (`%ES;`/`%WSP*;`).
    pub can_match_empty: bool,
    /// `true` when `raw` is a single non-empty, non-epsilon, NL/raw-byte-free 7-bit ASCII literal.
    pub is_single_ascii_literal: bool,
    /// First whitespace-separated alternative used for unparse emission.
    pub unparse_first_alt: alloc::boxed::Box<str>,
    /// `true` when [`Self::unparse_first_alt`] contains an unescaped `%NL;` entity.
    pub unparse_has_nl: bool,
    /// `true` when [`Self::unparse_first_alt`] contains any `%#rXX;` raw byte entity.
    pub unparse_has_raw_byte: bool,
    /// Pre-decoded unparse string when neither `%NL;` nor `%#rXX;` is present (`None` otherwise).
    pub unparse_decoded_text: Option<alloc::boxed::Box<str>>,
    /// Pre-split unparse segments when `%#rXX;` is present without `%NL;`, eliminating runtime
    /// `decode_unparse_delimiter_pieces` allocations on static raw-byte delimiters.
    pub unparse_pieces: Option<alloc::boxed::Box<[crate::common::UnparseDelimPiece]>>,
    /// Pre-split non-empty, non-`%ES;` whitespace-separated alternatives for escape-scheme
    /// active-delimiter registration without runtime splitting or filtering.
    pub non_es_alternatives: alloc::boxed::Box<[alloc::boxed::Box<str>]>,
    /// Pre-tokenized parser alternatives aligned with [`split_delimiter_alternatives`],
    /// eliminating runtime splitting and token parsing on static delimiters.
    pub parse_tokens: alloc::boxed::Box<[alloc::boxed::Box<[crate::common::DelimToken]>]>,
    /// Encoding for which [`Self::compiled_parse`] was precompiled, when the owning term uses a
    /// static encoding.
    pub compiled_encoding: Option<dfdl_core::encoding::EncodingKind>,
    /// Precompiled parser delimiter table for [`Self::compiled_encoding`], eliminating runtime
    /// `CompiledDelimiter::compile` calls on static-encoding delimited scans.
    pub compiled_parse: Option<alloc::sync::Arc<crate::common::CompiledDelimiter>>,
}

impl CompiledStaticDelimiter {
    /// Compiles and pre-analyzes a static DFDL delimiter specification string without a target
    /// encoding (leaves [`Self::compiled_parse`] as `None`).
    ///
    /// # Arguments
    ///
    /// - `raw`: Static DFDL delimiter literal (possibly containing whitespace-separated alternatives
    ///   and DFDL entities such as `%ES;`, `%WSP*;`, `%NL;`, or `%#rXX;`).
    ///
    /// # Returns
    ///
    /// A `CompiledStaticDelimiter` with precomputed empty/epsilon predicates for parsing,
    /// pre-split non-`%ES;` alternatives, and when free of `%NL;` and `%#rXX;` entities, a
    /// pre-decoded string for unparsing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals and entities
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiter matching and emission
    #[must_use]
    pub fn compile(raw: &str) -> Self {
        use crate::common::{
            decode_unparse_delimiter_pieces, delim_token_matches_empty,
            first_delimiter_alternative, split_delimiter_alternatives, UnparseDelimPiece,
        };

        // Precompute parser predicates: empty/all-%ES;, whitespace-only, and any-epsilon match.
        let is_empty = raw.is_empty() || raw.split_whitespace().all(|tok| tok == "%ES;");
        let is_whitespace_only = raw.trim().is_empty();
        let can_match_empty =
            raw.is_empty() || raw.split_whitespace().any(delim_token_matches_empty);
        // Unparsing always emits the first whitespace-separated delimiter alternative.
        let first_alt = if raw.is_empty() {
            ""
        } else {
            first_delimiter_alternative(raw)
        };
        // Pre-split non-empty, non-`%ES;` alternatives once so unparse escape-scheme tracking
        // never re-splits delimiter lists at runtime.
        let non_es_alternatives: alloc::boxed::Box<[alloc::boxed::Box<str>]> = if raw.is_empty() {
            alloc::vec::Vec::new().into_boxed_slice()
        } else {
            split_delimiter_alternatives(raw)
                .into_iter()
                .filter(|alt| !alt.is_empty() && alt != "%ES;")
                .map(|alt| alt.into_boxed_str())
                .collect::<alloc::vec::Vec<_>>()
                .into_boxed_slice()
        };
        // Detect unescaped `%NL;` (depends on runtime `outputNewLine`) and `%#rXX;` raw bytes.
        let unparse_has_nl = contains_unescaped_nl_entity(first_alt);
        let decoded_pieces_opt = if !first_alt.contains("%#r") {
            None
        } else {
            let pieces = decode_unparse_delimiter_pieces(first_alt, "\n");
            if pieces
                .iter()
                .any(|p| matches!(p, UnparseDelimPiece::RawByte(_)))
            {
                Some(pieces)
            } else {
                None
            }
        };
        let unparse_has_raw_byte = decoded_pieces_opt.is_some();
        // Retain pre-decoded raw-byte pieces only when `%NL;` is absent so output stays static.
        let unparse_pieces = if unparse_has_raw_byte && !unparse_has_nl {
            decoded_pieces_opt.map(alloc::vec::Vec::into_boxed_slice)
        } else {
            None
        };
        // Pre-decode static unparse text only when neither `%NL;` nor raw-byte pieces are present.
        let unparse_decoded_text = if unparse_has_nl || unparse_has_raw_byte {
            None
        } else if first_alt.is_empty() {
            Some(alloc::boxed::Box::from(""))
        } else if !first_alt.contains('%') {
            // Fast path: literal contains no `%` entity markers at all.
            Some(alloc::boxed::Box::from(first_alt))
        } else {
            // Decode non-NL, non-raw-byte character entities (e.g. `%SP;`, `%HT;`, `%%`) once.
            let mut decoded = alloc::string::String::with_capacity(first_alt.len());
            for piece in decode_unparse_delimiter_pieces(first_alt, "\n") {
                if let UnparseDelimPiece::Text(t) = piece {
                    decoded.push_str(&t);
                }
            }
            Some(decoded.into_boxed_str())
        };

        let is_single_ascii_literal = !can_match_empty
            && !is_empty
            && !unparse_has_nl
            && !unparse_has_raw_byte
            && raw == first_alt
            && unparse_decoded_text
                .as_deref()
                .is_some_and(|lit| !lit.is_empty() && lit.is_ascii());

        let parse_tokens: alloc::boxed::Box<[alloc::boxed::Box<[crate::common::DelimToken]>]> =
            if raw.is_empty() {
                alloc::vec::Vec::new().into_boxed_slice()
            } else {
                split_delimiter_alternatives(raw)
                    .into_iter()
                    .map(|alt| {
                        crate::common::parse_single_delim_tokens(&alt)
                            .unwrap_or_default()
                            .into_boxed_slice()
                    })
                    .collect::<alloc::vec::Vec<_>>()
                    .into_boxed_slice()
            };

        Self {
            raw: alloc::boxed::Box::from(raw),
            is_empty,
            is_whitespace_only,
            can_match_empty,
            is_single_ascii_literal,
            unparse_first_alt: alloc::boxed::Box::from(first_alt),
            unparse_has_nl,
            unparse_has_raw_byte,
            unparse_decoded_text,
            unparse_pieces,
            non_es_alternatives,
            parse_tokens,
            compiled_encoding: None,
            compiled_parse: None,
        }
    }

    /// Returns the raw ASCII bytes when this delimiter is a single non-empty, entity-resolved
    /// 7-bit ASCII literal (`is_single_ascii_literal == true`).
    #[inline]
    #[must_use]
    pub fn static_ascii_literal_bytes(&self) -> Option<&[u8]> {
        if self.is_single_ascii_literal {
            self.unparse_decoded_text.as_deref().map(str::as_bytes)
        } else {
            None
        }
    }

    /// Compiles a static delimiter specification together with an encoding-specialized parser
    /// delimiter table when `encoding` is statically known and `raw` is non-empty.
    ///
    /// # Arguments
    ///
    /// - `raw`: Static DFDL delimiter literal.
    /// - `encoding`: Optional static `EncodingKind` of the defining term (`None` when dynamic).
    ///
    /// # Returns
    ///
    /// A `CompiledStaticDelimiter` with [`Self::compiled_parse`] populated whenever `encoding`
    /// is `Some` and `CompiledDelimiter::compile` succeeds.
    #[must_use]
    pub fn compile_for_encoding(
        raw: &str,
        encoding: Option<dfdl_core::encoding::EncodingKind>,
    ) -> Self {
        let mut sd = Self::compile(raw);
        if let Some(enc) = encoding {
            if !raw.is_empty() {
                sd.compiled_parse =
                    crate::common::CompiledDelimiter::compile(raw, &enc).map(alloc::sync::Arc::new);
                sd.compiled_encoding = Some(enc);
            }
        }
        sd
    }

    /// Returns the precompiled [`CompiledDelimiter`](crate::common::CompiledDelimiter) when this
    /// entry was compiled for `enc`, avoiding runtime recompilation on encoding match.
    #[inline]
    #[must_use]
    pub fn compiled_for_encoding(
        &self,
        enc: &dfdl_core::encoding::EncodingKind,
    ) -> Option<&crate::common::CompiledDelimiter> {
        if self.compiled_encoding.as_ref() == Some(enc) {
            self.compiled_parse.as_deref()
        } else {
            None
        }
    }

    /// Returns a cloned `Arc` handle to the precompiled delimiter when compiled for `enc`.
    #[inline]
    #[must_use]
    pub fn compiled_arc_for_encoding(
        &self,
        enc: &dfdl_core::encoding::EncodingKind,
    ) -> Option<alloc::sync::Arc<crate::common::CompiledDelimiter>> {
        if self.compiled_encoding.as_ref() == Some(enc) {
            self.compiled_parse.clone()
        } else {
            None
        }
    }
}

/// Returns `true` when `s` contains an unescaped `%NL;` entity (`%%` escapes literal `%`).
///
/// Used during `CompiledStaticDelimiter::compile` to avoid pre-decoding delimiters whose
/// unparsed byte sequence depends on the runtime `dfdl:outputNewLine` property, while ignoring
/// escaped sequences such as `%%NL;`.
///
/// # Arguments
///
/// - `s`: Single delimiter alternative string (typically `first_alt`).
///
/// # Returns
///
/// `true` if an unescaped `%NL;` entity sequence is present anywhere in `s`, `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — `%%` escape and `%NL;` entity syntax
pub fn contains_unescaped_nl_entity(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    // Scan UTF-8 bytes left-to-right because `%` (`0x25`) cannot appear inside multi-byte sequences.
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
            // Skip escaped literal `%%` pairs so `%%NL;` is not treated as an `%NL;` entity.
            if bytes.get(i.saturating_add(1)) == Some(&b'%') {
                i = i.saturating_add(2);
                continue;
            }
            if s.get(i..).is_some_and(|rest| rest.starts_with("%NL;")) {
                return true;
            }
        }
        i = i.saturating_add(1);
    }
    false
}

/// Pre-classified delimiter presence for initiator, terminator, or separator.
///
/// Separates absent/empty delimiters, interned static literals, and runtime DFDL expression
/// delimiters so parser and unparser fast paths can branch on a 4-byte `Copy` tag without
/// touching `ResolvedProperties`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — `dfdl:initiator` and `dfdl:terminator`
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — `dfdl:separator`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelimiterKind {
    /// No delimiter specified, or specified as a constant empty string.
    None,
    /// Constant non-empty delimiter interned at `StaticDelimId` in `SemanticSchema`.
    Static(StaticDelimId),
    /// Runtime-evaluated `{ expr }` delimiter expression.
    Dynamic,
}

impl DelimiterKind {
    /// Classifies an optional delimiter property and fallback raw string into a [`DelimiterKind`].
    ///
    /// Standalone lowering initializes [`Self::Static`] with placeholder `StaticDelimId(0)`;
    /// [`SemanticSchema`](super::lowering::SemanticSchema) interns and rebinds each handle.
    ///
    /// # Arguments
    ///
    /// - `prop`: Optional `DfdlProp<String>` preserving constant vs `{ expr }` distinction.
    /// - `raw`: Fallback raw delimiter string when `prop` is `None` (e.g. legacy or synthesized
    ///   resolved properties).
    ///
    /// # Returns
    ///
    /// - `DelimiterKind::None` when absent or constant empty `""`.
    /// - `DelimiterKind::Static(StaticDelimId(0))` when a non-empty constant literal is present.
    /// - `DelimiterKind::Dynamic` when `prop` is a `DfdlProp::Expression`.
    #[must_use]
    pub fn from_prop_and_str(
        prop: Option<&DfdlProp<alloc::string::String>>,
        raw: Option<&str>,
    ) -> Self {
        // Prefer the typed `DfdlProp` wrapper when present so `{ expr }` stays distinct from constants.
        if let Some(p) = prop {
            match p {
                DfdlProp::Constant(s) => {
                    if s.is_empty() {
                        Self::None
                    } else {
                        // Placeholder ID; SemanticSchema interns and rebinds the real StaticDelimId.
                        Self::Static(StaticDelimId(0))
                    }
                }
                DfdlProp::Expression(_) => Self::Dynamic,
            }
        } else if let Some(s) = raw {
            // Fall back to the pre-resolved raw string when no `DfdlProp` was recorded.
            if s.is_empty() {
                Self::None
            } else {
                Self::Static(StaticDelimId(0))
            }
        } else {
            Self::None
        }
    }

    /// Returns `true` when no delimiter is present.
    ///
    /// # Returns
    ///
    /// `true` for `DelimiterKind::None`, `false` for `Static` or `Dynamic`.
    #[inline]
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Returns the interned [`StaticDelimId`] when this delimiter is a non-empty static literal.
    ///
    /// # Returns
    ///
    /// `Some(id)` for `DelimiterKind::Static(id)`, or `None` for `None` and `Dynamic`.
    #[inline]
    #[must_use]
    pub const fn static_id(&self) -> Option<StaticDelimId> {
        match *self {
            Self::Static(id) => Some(id),
            Self::None | Self::Dynamic => None,
        }
    }
}

/// Normalized DFDL §12 content-boundary classification for a schema term.
///
/// Unifies `dfdl:lengthKind`, `dfdl:length`, `dfdl:lengthUnits`, `dfdl:choiceLengthKind`, and
/// `dfdl:choiceLength` into a single `Copy` enum that tells engines whether content width is
/// statically fixed in bits/characters, dynamically evaluated, implicit, prefixed, delimited,
/// regex-matched, or bounded by the enclosing parent.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length properties
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind` and `dfdl:lengthUnits`
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — `dfdl:choiceLengthKind` and `dfdl:choiceLength`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentBoundary {
    /// Fixed content width in bits (`lengthKind="explicit"` with constant bit/byte length or
    /// `choiceLengthKind="explicit"` with constant byte length).
    FixedBits(usize),
    /// Fixed content width in characters (`lengthKind="explicit"` with `lengthUnits="characters"`).
    FixedChars(usize),
    /// `lengthKind="explicit"` without an explicit `length` expression or literal (for instance,
    /// complex elements inheriting `lengthKind="explicit"` from `<dfdl:format>`).
    ExplicitUnspecified,
    /// Explicit length requiring runtime evaluation (`{ expr }` or `lengthKind="expression"`).
    ExplicitExpr(LengthUnits),
    /// Content boundary determined implicitly from type or children (`lengthKind="implicit"` /
    /// `choiceLengthKind="implicit"`).
    Implicit,
    /// Content preceded by a `dfdl:prefixLengthType` header (`lengthKind="prefixed"`).
    Prefixed,
    /// Content bounded by an in-scope delimiter (`lengthKind="delimited"`).
    Delimited,
    /// Content matched by a regular expression (`lengthKind="pattern"`).
    Pattern,
    /// Content bounded by the enclosing parent's explicit length or EOF (`lengthKind="endOfParent"`).
    EndOfParent,
}

/// Precomputed DFDL §12 framing metadata for a single schema term.
///
/// Lowered once from `ResolvedProperties` into a compact `Copy` structure indexed by `TermId`
/// on `SemanticSchema`. Keeps hot parsing, unparsing, and JIT codegen paths free of property
/// inheritance lookups while delegating heap-backed data (encodings, escape schemes, nil plans,
/// calendar/format plans, and static delimiters) to `u16` pool handles.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Framing properties
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and skip regions
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Delimiters
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Content length boundaries
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramingPlan {
    /// Number of leading skip bits before alignment fill (`dfdl:leadingSkip` converted to bits).
    pub leading_skip_bits: usize,
    /// Number of trailing skip bits after own terminator (`dfdl:trailingSkip` converted to bits).
    pub trailing_skip_bits: usize,
    /// Effective alignment granularity in bits (`>= 1`).
    pub alignment_bits: usize,
    /// Automatic padding vs manual assertion alignment check (`dfdl:alignmentKind`).
    pub alignment_kind: AlignmentKind,
    /// True when `dfdl:alignment > 1` under `alignmentKind="automatic"` (explicit multi-unit alignment).
    pub has_explicit_multi_unit_alignment: bool,
    /// Term bit order within bytes (`dfdl:bitOrder`).
    pub bit_order: BitOrder,
    /// Effective fill byte used for skip regions and alignment fill (`dfdl:fillByte`).
    pub fill_byte: u8,
    /// Whether `dfdl:fillByte` was explicitly specified on this term.
    pub fill_byte_defined: bool,
    /// Initiator delimiter classification (`dfdl:initiator`).
    pub initiator: DelimiterKind,
    /// Terminator delimiter classification (`dfdl:terminator`).
    pub terminator: DelimiterKind,
    /// Separator delimiter classification (`dfdl:separator`).
    pub separator: DelimiterKind,
    /// Whether an escape scheme (`dfdl:escapeSchemeRef`) is active on this term.
    pub has_escape_scheme: bool,
    /// Interned escape scheme pool handle (`dfdl:escapeSchemeRef`), if active.
    pub escape_scheme_id: Option<EscapeSchemeId>,
    /// Interned nil representation plan handle (`nillable` or `dfdl:nilValue`), if active.
    pub nil_plan_id: Option<NilPlanId>,
    /// DFDL §13.2 `dfdl:textPadKind` (`none` vs `padChar`).
    pub text_pad_kind: TextPadKind,
    /// DFDL §13.2 `dfdl:textTrimKind` (`none` vs `padChar`).
    pub text_trim_kind: TextTrimKind,
    /// DFDL §13.7.1.3 `dfdl:textOutputMinLength`.
    pub text_output_min_length: usize,
    /// Interned calendar formatting plan handle, if applicable.
    pub calendar_plan_id: Option<CalendarPlanId>,
    /// Interned text formatting plan handle, when non-default.
    pub text_format_id: Option<TextFormatPlanId>,
    /// Interned binary formatting plan handle, when non-default.
    pub binary_format_id: Option<BinaryFormatPlanId>,
    /// Interned rare extended framing plan handle (`lengthPattern`, `prefixLengthType`, `layer`, etc.).
    pub extended_framing_id: Option<ExtendedFramingId>,
    /// First unmappable `dfdl:fillByte` character under static encoding, pre-validated at lowering.
    pub fill_byte_unmappable: Option<char>,
    /// `true` when `dfdlx:objectKind="bytes"` (blob element).
    pub is_blob: bool,
    /// `true` when `dfdl:initiator` was explicitly declared (even if empty `""`).
    pub initiator_defined: bool,
    /// `true` when `dfdl:terminator` was explicitly declared (even if empty `""`).
    pub terminator_defined: bool,
    /// `true` when `dfdl:separator` was explicitly declared (even if empty `""`).
    pub separator_defined: bool,
    /// Normalized content length/boundary mode (`dfdl:lengthKind` or `dfdl:choiceLengthKind`).
    pub content_boundary: ContentBoundary,
    /// Declared `dfdl:lengthKind` on this term.
    pub length_kind: LengthKind,
    /// Declared `dfdl:representation` on this term.
    pub representation: Representation,
    /// Static `dfdl:byteOrder` on this term.
    pub byte_order: ByteOrder,
    /// Interned static character encoding handle (`dfdl:encoding`).
    pub encoding_id: EncodingId,
    /// Precomputed character width in bits for fixed sub-byte encodings (`dfdl:encoding`), if applicable.
    pub encoding_char_bits: Option<u8>,
    /// Mandatory character unit width in bits for the declared encoding.
    pub encoding_unit_bits: u8,
    /// `true` when `dfdl:encodingErrorPolicy="error"`.
    pub encoding_error_policy_error: bool,
    /// `true` when `dfdl:ignoreCase="yes"`.
    pub ignore_case: bool,
    /// DFDL §11.1 UTF-16 width mode (`fixed` vs `variable`).
    pub utf16_width: Utf16Width,
    /// Declared `dfdl:lengthUnits` (`bits`, `bytes`, or `characters`).
    pub length_units: LengthUnits,
    /// Static explicit `dfdl:length` value in `length_units`, if specified as a constant.
    pub explicit_length: Option<usize>,
    /// DFDL §12.3.4 `dfdl:emptyValueDelimiterPolicy`.
    pub empty_value_delimiter_policy: EmptyValueDelimiterPolicy,
    /// DFDL §9.4 `dfdl:emptyElementParsePolicy`.
    pub empty_element_parse_policy: EmptyElementParsePolicy,
    /// `true` when `dfdl:documentFinalTerminatorCanBeMissing="yes"`.
    pub document_final_terminator_can_be_missing: bool,
    /// `true` when `dfdl:truncateSpecifiedLengthString="yes"`.
    pub truncate_specified_length_string: bool,
    /// Whether this term originates from a hidden group reference (`dfdl:hiddenGroupRef`).
    pub is_hidden: bool,
    /// Declared `dfdlx:parseUnparsePolicy` on this term.
    pub parse_unparse_policy: ParseUnparsePolicy,
    /// `true` when `dfdl:length` is a dynamic `{ expr }` expression.
    pub has_dynamic_length: bool,
    /// `true` when `dfdl:byteOrder` is a dynamic `{ expr }` expression.
    pub has_dynamic_byte_order: bool,
    /// `true` when `dfdl:encoding` is a dynamic `{ expr }` expression.
    pub has_dynamic_encoding: bool,
}

impl FramingPlan {
    /// Computes automatic alignment padding bits needed at `bit_pos` (`0` for manual or 1-bit alignment).
    ///
    /// # Arguments
    ///
    /// - `bit_pos`: Current 0-based stream bit offset prior to alignment.
    ///
    /// # Returns
    ///
    /// Number of fill bits in `0..self.alignment_bits` required to advance `bit_pos` to the next
    /// multiple of `self.alignment_bits`, or `0` if `alignmentKind="implicit"`, `alignment_bits <= 1`,
    /// or `bit_pos` is already aligned.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — `dfdl:alignment` and `dfdl:alignmentKind`
    #[inline]
    #[must_use]
    pub const fn alignment_pad_bits(&self, bit_pos: usize) -> usize {
        // Non-automatic alignment (manual) and 1-bit alignment never emit or skip padding bits.
        if !matches!(self.alignment_kind, AlignmentKind::Automatic) || self.alignment_bits <= 1 {
            return 0;
        }
        let rem = match bit_pos.checked_rem(self.alignment_bits) {
            Some(r) => r,
            None => 0,
        };
        if rem == 0 {
            0
        } else {
            // Distance to the next alignment boundary.
            self.alignment_bits.saturating_sub(rem)
        }
    }

    /// Returns `true` if `bit_pos` satisfies `alignment_bits`.
    ///
    /// # Arguments
    ///
    /// - `bit_pos`: Current 0-based stream bit offset to check.
    ///
    /// # Returns
    ///
    /// `true` when `alignment_bits <= 1` or `bit_pos` is an exact multiple of `alignment_bits`.
    #[inline]
    #[must_use]
    pub const fn is_aligned(&self, bit_pos: usize) -> bool {
        self.alignment_bits <= 1 || bit_pos.is_multiple_of(self.alignment_bits)
    }

    /// Returns `true` when this term declares no skip regions, delimiters, or escape scheme.
    ///
    /// Used by parser/unparser fast paths to bypass delimiter scanning, skip-bit emission, and
    /// escape-scheme unescaping when only alignment and content framing apply.
    ///
    /// # Returns
    ///
    /// `true` if `initiator`, `terminator`, and `separator` are all `None`, both skip bit counts
    /// are `0`, and `has_escape_scheme` is `false`.
    #[inline]
    #[must_use]
    pub const fn has_no_delimiter_or_skip_framing(&self) -> bool {
        self.initiator.is_none()
            && self.terminator.is_none()
            && self.separator.is_none()
            && self.leading_skip_bits == 0
            && self.trailing_skip_bits == 0
            && !self.has_escape_scheme
    }

    /// Returns `true` when the term's alignment never inserts offset-dependent automatic padding.
    ///
    /// # Returns
    ///
    /// `true` when `alignment_bits <= 1` or `alignment_kind` is not `AlignmentKind::Automatic`,
    /// guaranteeing that alignment padding is always `0` regardless of stream bit offset.
    #[inline]
    #[must_use]
    pub const fn is_offset_invariant_aligned(&self) -> bool {
        self.alignment_bits <= 1 || !matches!(self.alignment_kind, AlignmentKind::Automatic)
    }

    /// Returns `true` when this term's framing alone establishes physical wire representation (§9.2).
    ///
    /// Under DFDL §9.2, a term has physical representation (relevant for empty/absent/known-to-exist
    /// checks) whenever it introduces non-zero skips, multi-unit automatic alignment, or a
    /// non-empty initiator or terminator.
    ///
    /// # Returns
    ///
    /// `true` if any of `leading_skip_bits`, `trailing_skip_bits`,
    /// `has_explicit_multi_unit_alignment`, `initiator`, or `terminator` is active.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Physical representation vs empty framing
    #[inline]
    #[must_use]
    pub const fn implies_representation(&self) -> bool {
        self.leading_skip_bits > 0
            || self.trailing_skip_bits > 0
            || self.has_explicit_multi_unit_alignment
            || !self.initiator.is_none()
            || !self.terminator.is_none()
    }

    /// Returns the constant fixed bit width if `content_boundary` is [`ContentBoundary::FixedBits`].
    ///
    /// # Returns
    ///
    /// `Some(bits)` when `content_boundary` is `ContentBoundary::FixedBits(bits)`, or `None`
    /// for character-based, dynamic, implicit, prefixed, delimited, pattern, or end-of-parent
    /// boundaries.
    #[inline]
    #[must_use]
    pub const fn explicit_bits(&self) -> Option<usize> {
        match self.content_boundary {
            ContentBoundary::FixedBits(bits) => Some(bits),
            _ => None,
        }
    }
}

/// Walks model groups beneath an enclosing element to collect the group chain leading to `target_id`.
///
/// Returns `true` when `target_id` is reachable from `curr_id` without crossing an element
/// boundary, appending ancestor model-group `NodeId`s in innermost-to-outermost order to `chain`.
///
/// # Normative References
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence and choice model groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Model group references and delimiter scoping)
pub fn collect_enclosing_group_chain(
    schema: &super::SemanticSchema,
    curr_id: crate::types::NodeId,
    target_id: crate::types::NodeId,
    visited: &mut alloc::vec::Vec<crate::types::NodeId>,
    chain: &mut alloc::vec::Vec<crate::types::NodeId>,
) -> bool {
    if curr_id == target_id {
        return true;
    }
    if visited.contains(&curr_id) {
        return false;
    }
    visited.push(curr_id);
    let Some(curr) = schema.semantic_term(curr_id) else {
        return false;
    };
    let found = match &curr.kind {
        super::SemanticTermKind::Sequence(seq) => seq
            .members
            .iter()
            .any(|m| collect_enclosing_group_chain(schema, m.member_id, target_id, visited, chain)),
        super::SemanticTermKind::Choice(ch) => ch
            .branches
            .iter()
            .any(|b| collect_enclosing_group_chain(schema, b.branch_id, target_id, visited, chain)),
        super::SemanticTermKind::GroupRef(gref) => {
            collect_enclosing_group_chain(schema, gref.immediate_target, target_id, visited, chain)
        }
        super::SemanticTermKind::SimpleElement { .. }
        | super::SemanticTermKind::ComplexElement { .. } => false,
    };
    if found {
        chain.push(curr_id);
    }
    found
}

/// Returns `true` when `textBooleanTrueRep` and `textBooleanFalseRep` tokens must share equal
/// length under `framing` (DFDL 1.0 §13.9).
pub fn text_boolean_requires_equal_length_from_framing(framing: &FramingPlan) -> bool {
    matches!(
        framing.length_kind,
        crate::common::LengthKind::Explicit | crate::common::LengthKind::Implicit
    ) && (framing.text_pad_kind == crate::common::TextPadKind::None
        || framing.text_trim_kind == crate::common::TextTrimKind::None)
}

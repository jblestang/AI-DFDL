//! DFDL §12 framing and content-boundary plans (`FramingPlan`, `ContentBoundary`, `DelimiterKind`).
//!
//! Translates raw framing properties (`leadingSkip`, `trailingSkip`, `alignment`, `alignmentUnits`,
//! `alignmentKind`, `bitOrder`, `fillByte`, delimiters, `escapeScheme`, and `lengthKind`/`length`)
//! once at schema lowering time into a compact `Copy` plan shared by [`ParserEngine`](crate::kernel::parser::ParserEngine),
//! [`UnparserEngine`](crate::kernel::unparser::UnparserEngine), and `dfdl-jit`.

use super::calendar::CalendarPlanId;
use super::format::{BinaryFormatPlanId, ExtendedFramingId, TextFormatPlanId};
use crate::io::traits::{BitOrder, ByteOrder};
use crate::schema::ir::{
    AlignmentKind, AlignmentUnits, CompiledTerm, CompiledType, DfdlProp, EmptyElementParsePolicy,
    EmptyValueDelimiterPolicy, LengthKind, LengthUnits, NilKind, NilValueDelimiterPolicy,
    ParseUnparsePolicy, Representation, ResolvedProperties, TermKind, TextPadKind, TextTrimKind,
    Utf16Width,
};

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s interned encoding table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct EncodingId(pub u16);

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s interned escape scheme pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct EscapeSchemeId(pub u16);

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s interned nil plan pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct NilPlanId(pub u16);

/// Lowered DFDL §13.15–§13.16 nil representation plan, pooled on [`SemanticSchema`](super::lowering::SemanticSchema).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NilPlan {
    /// Nil representation strategy (`literalValue`, `literalCharacter`, `logicalValue`).
    pub nil_kind: NilKind,
    /// Delimiter emission policy for nil representation (`dfdl:nilValueDelimiterPolicy`).
    pub nil_value_delimiter_policy: NilValueDelimiterPolicy,
    /// Constant or raw `dfdl:nilValue` specification string when defined.
    pub nil_value: Option<alloc::string::String>,
    /// `true` when the first `nilValue` alternative matches empty (`%ES;`) or `nilValue` is absent.
    pub first_nil_alt_matches_empty: bool,
    /// Precomputed implicit binary nil byte width for `lengthKind="implicit"` binary simple elements.
    pub implicit_binary_nil_bytes: Option<usize>,
}

impl NilPlan {
    /// Lowers a [`NilPlan`] when `term` is nillable or declares `dfdl:nilValue`.
    #[must_use]
    pub fn from_term(term: &CompiledTerm) -> Option<Self> {
        let props = &term.properties;
        let is_nillable = matches!(term.kind, TermKind::Element(ref el) if el.is_nillable);
        if !is_nillable
            && props.nil_value_prop.is_none()
            && props.nil_kind == NilKind::default()
            && props.nil_value_delimiter_policy == NilValueDelimiterPolicy::default()
        {
            return None;
        }
        let simple_type = match &term.kind {
            TermKind::Element(el) => match el.type_ir {
                CompiledType::Simple(st) => Some(st),
                CompiledType::Complex(_) => None,
            },
            _ => None,
        };
        let first_nil_alt_matches_empty = props
            .nil_value_str()
            .map(crate::kernel::shared::delimiters::first_delimiter_alternative)
            .is_none_or(crate::kernel::shared::delimiters::delim_token_matches_empty);
        let implicit_binary_nil_bytes = if props.length_kind == LengthKind::Implicit {
            simple_type.and_then(|st| {
                if crate::kernel::shared::coercion::effective_nil_representation_term(
                    Some(st),
                    props.representation,
                ) == Representation::Binary
                {
                    crate::kernel::shared::coercion::implicit_binary_nil_bytes_core(
                        st,
                        props.binary_number_rep,
                        props.facets.max_length.or(props.facets.length),
                        props.binary_calendar_rep(),
                    )
                } else {
                    None
                }
            })
        } else {
            None
        };
        Some(Self {
            nil_kind: props.nil_kind,
            nil_value_delimiter_policy: props.nil_value_delimiter_policy,
            nil_value: props.nil_value_str().map(alloc::string::String::from),
            first_nil_alt_matches_empty,
            implicit_binary_nil_bytes,
        })
    }
}

/// Compact index into [`SemanticSchema`]'s interned static delimiter table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct StaticDelimId(pub u16);

impl StaticDelimId {
    /// Zero-based pool slot index.
    #[inline]
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

/// Precompiled static delimiter specification interned in [`SemanticSchema`].
///
/// Precomputes parser empty/epsilon predicates and unparser first-alternative decoding once at
/// schema lowering time, eliminating per-element whitespace splitting and `%NL;` / entity scans.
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
    /// First whitespace-separated alternative used for unparse emission.
    pub unparse_first_alt: alloc::boxed::Box<str>,
    /// `true` when [`Self::unparse_first_alt`] contains an unescaped `%NL;` entity.
    pub unparse_has_nl: bool,
    /// `true` when [`Self::unparse_first_alt`] contains any `%#rXX;` raw byte entity.
    pub unparse_has_raw_byte: bool,
    /// Pre-decoded unparse string when neither `%NL;` nor `%#rXX;` is present (`None` otherwise).
    pub unparse_decoded_text: Option<alloc::boxed::Box<str>>,
}

impl CompiledStaticDelimiter {
    /// Compiles and pre-analyzes a static DFDL delimiter specification string.
    #[must_use]
    pub fn compile(raw: &str) -> Self {
        use crate::kernel::shared::delimiters::{
            delim_token_matches_empty, first_delimiter_alternative,
        };
        use crate::kernel::unparser::framing::{
            decode_unparse_delimiter_pieces, UnparseDelimPiece,
        };

        let is_empty = raw.is_empty() || raw.split_whitespace().all(|tok| tok == "%ES;");
        let is_whitespace_only = raw.trim().is_empty();
        let can_match_empty =
            raw.is_empty() || raw.split_whitespace().any(delim_token_matches_empty);
        let first_alt = if raw.is_empty() {
            ""
        } else {
            first_delimiter_alternative(raw)
        };
        let unparse_has_nl = contains_unescaped_nl_entity(first_alt);
        let unparse_has_raw_byte = if !first_alt.contains("%#r") {
            false
        } else {
            decode_unparse_delimiter_pieces(first_alt, "\n")
                .into_iter()
                .any(|p| matches!(p, UnparseDelimPiece::RawByte(_)))
        };
        let unparse_decoded_text = if unparse_has_nl || unparse_has_raw_byte {
            None
        } else if first_alt.is_empty() {
            Some(alloc::boxed::Box::from(""))
        } else if !first_alt.contains('%') {
            Some(alloc::boxed::Box::from(first_alt))
        } else {
            let mut decoded = alloc::string::String::with_capacity(first_alt.len());
            for piece in decode_unparse_delimiter_pieces(first_alt, "\n") {
                if let UnparseDelimPiece::Text(t) = piece {
                    decoded.push_str(&t);
                }
            }
            Some(decoded.into_boxed_str())
        };

        Self {
            raw: alloc::boxed::Box::from(raw),
            is_empty,
            is_whitespace_only,
            can_match_empty,
            unparse_first_alt: alloc::boxed::Box::from(first_alt),
            unparse_has_nl,
            unparse_has_raw_byte,
            unparse_decoded_text,
        }
    }
}

/// Returns `true` when `s` contains an unescaped `%NL;` entity (`%%` escapes literal `%`).
fn contains_unescaped_nl_entity(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'%') {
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelimiterKind {
    /// No delimiter specified, or specified as a constant empty string.
    None,
    /// Constant non-empty delimiter interned at [`StaticDelimId`] in [`SemanticSchema`].
    Static(StaticDelimId),
    /// Runtime-evaluated `{ expr }` delimiter expression.
    Dynamic,
}

impl DelimiterKind {
    /// Classifies an optional delimiter property and fallback raw string into a [`DelimiterKind`].
    ///
    /// Standalone lowering initializes [`Self::Static`] with placeholder `StaticDelimId(0)`;
    /// [`SemanticSchema`](super::lowering::SemanticSchema) interns and rebinds each handle.
    #[must_use]
    pub fn from_prop_and_str(prop: Option<&DfdlProp<alloc::string::String>>, raw: Option<&str>) -> Self {
        if let Some(p) = prop {
            match p {
                DfdlProp::Constant(s) => {
                    if s.is_empty() {
                        Self::None
                    } else {
                        Self::Static(StaticDelimId(0))
                    }
                }
                DfdlProp::Expression(_) => Self::Dynamic,
            }
        } else if let Some(s) = raw {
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
    #[inline]
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// Returns the interned [`StaticDelimId`] when this delimiter is a non-empty static literal.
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
    /// Unsignaled UTF bit width (`16` or `32`) when `encoding` is unsignaled `"UTF-16"`/`"UTF-32"`.
    pub unsignaled_utf_bits: u8,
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
    /// Lowers a [`CompiledTerm`] into its [`FramingPlan`].
    #[must_use]
    pub fn from_term(term: &CompiledTerm) -> Self {
        Self::from_properties(&term.properties, matches!(term.kind, TermKind::Choice(_)))
    }

    /// Lowers [`ResolvedProperties`] directly into a [`FramingPlan`].
    ///
    /// Used both during `SemanticSchema::lower` and by test helpers / dynamic `repType` paths
    /// operating on standalone [`ResolvedProperties`].
    #[must_use]
    pub fn from_properties(props: &ResolvedProperties, is_choice: bool) -> Self {
        let leading_skip_bits = match props.alignment_units {
            AlignmentUnits::Bytes => props.leading_skip.saturating_mul(8),
            AlignmentUnits::Bits => props.leading_skip,
        };
        let trailing_skip_bits = match props.alignment_units {
            AlignmentUnits::Bytes => props.trailing_skip.saturating_mul(8),
            AlignmentUnits::Bits => props.trailing_skip,
        };
        let alignment_bits = props.alignment_in_bits().max(1);
        let has_explicit_multi_unit_alignment =
            props.alignment > 1 && props.alignment_kind == AlignmentKind::Automatic;

        let initiator = DelimiterKind::from_prop_and_str(
            props.initiator_prop.as_ref(),
            props.initiator_str(),
        );
        let terminator = DelimiterKind::from_prop_and_str(
            props.terminator_prop.as_ref(),
            props.terminator_str(),
        );
        let separator = DelimiterKind::from_prop_and_str(
            props.separator_prop.as_ref(),
            props.separator_str(),
        );

        let content_boundary = if is_choice {
            match props.choice_length_kind {
                LengthKind::Explicit => match props.choice_length {
                    Some(bytes) => ContentBoundary::FixedBits(bytes.saturating_mul(8)),
                    None => ContentBoundary::ExplicitExpr(LengthUnits::Bytes),
                },
                LengthKind::Implicit
                | LengthKind::Prefixed
                | LengthKind::Delimited
                | LengthKind::Pattern
                | LengthKind::EndOfParent
                | LengthKind::Expression => ContentBoundary::Implicit,
            }
        } else {
            classify_term_content_boundary(props)
        };

        let fill_byte_unmappable = if props.fill_byte_defined && props.encoding_prop.is_constant() {
            props.fill_byte_raw().and_then(|raw| {
                let is_raw =
                    raw.starts_with("%#r") && raw.ends_with(';') && raw.matches(';').count() == 1;
                if is_raw {
                    None
                } else {
                    let decoded =
                        crate::expr::properties::entities::decode_dfdl_character_entities(raw);
                    crate::encoding::find_unmappable_char(&decoded, &props.encoding)
                }
            })
        } else {
            None
        };

        Self {
            leading_skip_bits,
            trailing_skip_bits,
            alignment_bits,
            alignment_kind: props.alignment_kind,
            has_explicit_multi_unit_alignment,
            bit_order: props.bit_order,
            fill_byte: props.fill_byte,
            fill_byte_defined: props.fill_byte_defined,
            initiator,
            terminator,
            separator,
            has_escape_scheme: props.escape_scheme.is_some(),
            escape_scheme_id: None,
            nil_plan_id: None,
            text_pad_kind: props.text_pad_kind,
            text_trim_kind: props.text_trim_kind,
            text_output_min_length: props.text_output_min_length,
            calendar_plan_id: None,
            text_format_id: None,
            binary_format_id: None,
            extended_framing_id: None,
            fill_byte_unmappable,
            is_blob: props.is_blob(),
            initiator_defined: props.initiator_prop.is_some() || props.initiator_str().is_some(),
            terminator_defined: props.terminator_prop.is_some() || props.terminator_str().is_some(),
            separator_defined: props.separator_prop.is_some() || props.separator_str().is_some(),
            content_boundary,
            length_kind: props.length_kind,
            representation: props.representation,
            byte_order: props.byte_order,
            encoding_id: EncodingId(0),
            encoding_char_bits: props.encoding_char_bits.and_then(|b| u8::try_from(b).ok()),
            encoding_unit_bits: u8::try_from(props.encoding_unit_bits).unwrap_or(8),
            unsignaled_utf_bits: props.unsignaled_utf_bits(),
            encoding_error_policy_error: props.encoding_error_policy_error,
            ignore_case: props.ignore_case,
            utf16_width: props.utf16_width(),
            length_units: props.length_units,
            explicit_length: props
                .length
                .or_else(|| props.length_prop.as_ref().and_then(|p| p.as_constant().copied())),
            empty_value_delimiter_policy: props.empty_value_delimiter_policy,
            empty_element_parse_policy: props.empty_element_parse_policy,
            document_final_terminator_can_be_missing: props.document_final_terminator_can_be_missing,
            truncate_specified_length_string: props.truncate_specified_length_string,
            is_hidden: props.is_hidden,
            parse_unparse_policy: props.parse_unparse_policy,
            has_dynamic_length: props.length_expr_str().is_some(),
            has_dynamic_byte_order: !props.byte_order_prop.is_constant(),
            has_dynamic_encoding: !props.encoding_prop.is_constant(),
        }
    }

    /// Computes automatic alignment padding bits needed at `bit_pos` (`0` for manual or 1-bit alignment).
    #[inline]
    #[must_use]
    pub const fn alignment_pad_bits(&self, bit_pos: usize) -> usize {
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
            self.alignment_bits.saturating_sub(rem)
        }
    }

    /// Returns `true` if `bit_pos` satisfies `alignment_bits`.
    #[inline]
    #[must_use]
    pub const fn is_aligned(&self, bit_pos: usize) -> bool {
        self.alignment_bits <= 1 || bit_pos.is_multiple_of(self.alignment_bits)
    }

    /// Returns `true` when this term declares no skip regions, delimiters, or escape scheme.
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
    #[inline]
    #[must_use]
    pub const fn is_offset_invariant_aligned(&self) -> bool {
        self.alignment_bits <= 1 || !matches!(self.alignment_kind, AlignmentKind::Automatic)
    }

    /// Returns `true` when this term's framing alone establishes physical wire representation (§9.2).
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
    #[inline]
    #[must_use]
    pub const fn explicit_bits(&self) -> Option<usize> {
        match self.content_boundary {
            ContentBoundary::FixedBits(bits) => Some(bits),
            _ => None,
        }
    }
}

/// Classifies non-choice `dfdl:lengthKind` + `dfdl:length` + `dfdl:lengthUnits` into [`ContentBoundary`].
fn classify_term_content_boundary(props: &ResolvedProperties) -> ContentBoundary {
    match props.length_kind {
        LengthKind::Implicit => ContentBoundary::Implicit,
        LengthKind::Prefixed => ContentBoundary::Prefixed,
        LengthKind::Delimited => ContentBoundary::Delimited,
        LengthKind::Pattern => ContentBoundary::Pattern,
        LengthKind::EndOfParent => ContentBoundary::EndOfParent,
        LengthKind::Expression => ContentBoundary::ExplicitExpr(props.length_units),
        LengthKind::Explicit => {
            if props.length_prop.as_ref().is_some_and(DfdlProp::is_expression) {
                return ContentBoundary::ExplicitExpr(props.length_units);
            }
            let Some(len) = props.length else {
                return ContentBoundary::ExplicitUnspecified;
            };
            match props.length_units {
                LengthUnits::Bits => ContentBoundary::FixedBits(len),
                LengthUnits::Bytes => ContentBoundary::FixedBits(len.saturating_mul(8)),
                LengthUnits::Characters => ContentBoundary::FixedChars(len),
            }
        }
    }
}

//! DFDL §12 framing and content-boundary plans (`FramingPlan`, `ContentBoundary`, `DelimiterKind`).
//!
//! Translates raw framing properties (`leadingSkip`, `trailingSkip`, `alignment`, `alignmentUnits`,
//! `alignmentKind`, `bitOrder`, `fillByte`, delimiters, `escapeScheme`, and `lengthKind`/`length`)
//! once at schema lowering time into a compact `Copy` plan shared by [`ParserEngine`](crate::kernel::parser::ParserEngine),
//! [`UnparserEngine`](crate::kernel::unparser::UnparserEngine), and `dfdl-jit`.

use crate::io::traits::{BitOrder, ByteOrder};
use crate::schema::ir::{
    AlignmentKind, AlignmentUnits, CompiledTerm, DfdlProp, EmptyElementParsePolicy,
    EmptyValueDelimiterPolicy, LengthKind, LengthUnits, ParseUnparsePolicy, Representation,
    ResolvedProperties, TermKind, Utf16Width,
};

/// Compact index into [`SemanticSchema`](super::lowering::SemanticSchema)'s interned encoding table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct EncodingId(pub u16);

/// Pre-classified delimiter presence and static wire length for initiator, terminator, or separator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelimiterKind {
    /// No delimiter specified, or specified as a constant empty string.
    None,
    /// Constant non-empty delimiter specification (`dfdl` token string byte length).
    Static {
        /// UTF-8 byte length of the raw DFDL delimiter specification string.
        byte_len: usize,
    },
    /// Runtime-evaluated `{ expr }` delimiter expression.
    Dynamic,
}

impl DelimiterKind {
    /// Classifies an optional delimiter property and fallback raw string into a [`DelimiterKind`].
    #[must_use]
    pub fn from_prop_and_str(prop: Option<&DfdlProp<alloc::string::String>>, raw: Option<&str>) -> Self {
        if let Some(p) = prop {
            match p {
                DfdlProp::Constant(s) => {
                    if s.is_empty() {
                        Self::None
                    } else {
                        Self::Static { byte_len: s.len() }
                    }
                }
                DfdlProp::Expression(_) => Self::Dynamic,
            }
        } else if let Some(s) = raw {
            if s.is_empty() {
                Self::None
            } else {
                Self::Static { byte_len: s.len() }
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

    /// Returns the raw specification byte length when this delimiter is a non-empty static literal.
    #[inline]
    #[must_use]
    pub const fn static_byte_len(&self) -> Option<usize> {
        match *self {
            Self::Static { byte_len } => Some(byte_len),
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
            explicit_length: props.length,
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

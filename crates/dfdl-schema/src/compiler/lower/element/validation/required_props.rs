//! Strict DFDL 1.0 §10 missing-property validation for elements, sequences, and choices.
//!
//! # Architecture Role
//!
//! Runs after `ResolvedProperties` is materialized during lowering when
//! [`MissingPropertyPolicy::StrictDfdl10`] is active. Inspects the
//! [`dfdl_core::expr::DefinedProperties`] bitset captured directly from the component's
//! scope chain (before any fallback defaults are synthesized) and raises a
//! `DFDLErrorKind::SchemaDefinition` error for the first applicable property not defined
//! in scope.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (No built-in defaults for representation properties)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) through [§16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)

use dfdl_core::encoding::EncodingKind;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::{DefinedProperties, PropertyKey};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_hir::ir::{CompiledType, ResolvedProperties};
use dfdl_hir::properties::PropertyStore;
use dfdl_sir::types::{
    BinaryCalendarRep, BinaryNumberRep, EscapeKind, LengthKind, NilKind, Representation,
    TextNumberRep, TextPadKind, TextTrimKind,
};

use crate::compiler::{MissingPropertyPolicy, SchemaCompiler};
use crate::xsd_ast::XsdElement;

/// Raises a DFDL 1.0 §10 Schema Definition Error if `key` is absent from `def`.
///
/// # Arguments
/// * `def` — Property presence bitset captured prior to fallback defaulting.
/// * `key` — Required normative property key.
/// * `component_kind` — Human-readable component label (e.g., `"element"`, `"sequence"`).
/// * `component_name` — Optional component name for diagnostics.
#[inline]
fn require(
    def: DefinedProperties,
    key: PropertyKey,
    component_kind: &str,
    component_name: &str,
) -> DFDLResult<()> {
    if def.contains(key) {
        return Ok(());
    }
    let msg = if component_name.is_empty() {
        alloc::format!(
            "Schema Definition Error: Property '{}' is not defined for {} (DFDL 1.0 §10).",
            key.as_str(),
            component_kind
        )
    } else {
        alloc::format!(
            "Schema Definition Error: Property '{}' is not defined for {} '{}' (DFDL 1.0 §10).",
            key.as_str(),
            component_kind,
            component_name
        )
    };
    Err(DFDLError::sde(
        dfdl_core::SdeKind::MissingRequiredProperty,
        &msg,
    ))
}

/// Validates calendar-common properties applicable to both text and binary calendars (§13.11).
fn require_calendar_common(
    def: DefinedProperties,
    resolved_props: &ResolvedProperties,
    kind: &str,
    name: &str,
) -> DFDLResult<()> {
    for key in [
        PropertyKey::CalendarPatternKind,
        PropertyKey::CalendarCheckPolicy,
        PropertyKey::CalendarTimeZone,
        PropertyKey::CalendarFirstDayOfWeek,
        PropertyKey::CalendarDaysInFirstWeek,
        PropertyKey::CalendarCenturyStart,
        PropertyKey::CalendarLanguage,
    ] {
        require(def, key, kind, name)?;
    }
    // `calendarObserveDST` applies to both text and binary calendars whenever
    // `calendarTimeZone` names a non-empty, non-UTC Olson/IANA time zone (§13.11 / §13.13).
    if let Some(tz) = resolved_props.calendar_time_zone_str() {
        if !tz.is_empty() && !tz.starts_with("UTC") {
            require(def, PropertyKey::CalendarObserveDST, kind, name)?;
        }
    }
    Ok(())
}

/// Validates escape-scheme properties when an escape scheme is active on a text component (§13.2.1).
fn require_escape_scheme_props(
    def: DefinedProperties,
    resolved_props: &ResolvedProperties,
    kind: &str,
    name: &str,
) -> DFDLResult<()> {
    let Some(ref es) = resolved_props.escape_scheme else {
        return Ok(());
    };
    require(def, PropertyKey::EscapeKind, kind, name)?;
    // GFD.240 §13.2.1 Table 29 defines `escapeEscapeCharacter` and `extraEscapedCharacters`
    // as optional on `<dfdl:escapeScheme>` (omitted means empty).
    match es.escape_kind {
        EscapeKind::EscapeCharacter => {
            require(def, PropertyKey::EscapeCharacter, kind, name)?;
            require(def, PropertyKey::EscapeCharacterPolicy, kind, name)?;
        }
        EscapeKind::EscapeBlock => {
            require(def, PropertyKey::EscapeBlockStart, kind, name)?;
            require(def, PropertyKey::EscapeBlockEnd, kind, name)?;
            require(def, PropertyKey::GenerateEscapeBlock, kind, name)?;
        }
    }
    Ok(())
}

/// Validates encoding-scoped properties (`encoding`, `encodingErrorPolicy`, `ignoreCase`,
/// `outputNewLine`, and `utf16Width` for UTF-16 encodings) per DFDL 1.0 §11.
fn require_encoding_group(
    def: DefinedProperties,
    resolved_props: &ResolvedProperties,
    kind: &str,
    name: &str,
) -> DFDLResult<()> {
    require(def, PropertyKey::Encoding, kind, name)?;
    require(def, PropertyKey::EncodingErrorPolicy, kind, name)?;
    require(def, PropertyKey::IgnoreCase, kind, name)?;
    require(def, PropertyKey::OutputNewLine, kind, name)?;
    // `utf16Width` applies only when the static encoding is UTF-16/UTF-16BE/UTF-16LE.
    if !resolved_props.encoding_prop.is_expression() && resolved_props.encoding.is_utf16() {
        require(def, PropertyKey::Utf16Width, kind, name)?;
    }
    Ok(())
}

/// Validates framing properties common to physical elements, sequences, and choices (§12.1–§12.2).
fn require_common_framing(
    def: DefinedProperties,
    resolved_props: &ResolvedProperties,
    kind: &str,
    name: &str,
) -> DFDLResult<()> {
    require(def, PropertyKey::Alignment, kind, name)?;
    // `alignmentUnits` is ignored when `alignment="implicit"`.
    if !resolved_props.is_alignment_implicit() {
        require(def, PropertyKey::AlignmentUnits, kind, name)?;
    }
    require(def, PropertyKey::LeadingSkip, kind, name)?;
    require(def, PropertyKey::TrailingSkip, kind, name)?;
    require(def, PropertyKey::FillByte, kind, name)?;
    require(def, PropertyKey::Initiator, kind, name)?;
    require(def, PropertyKey::Terminator, kind, name)?;
    Ok(())
}

impl SchemaCompiler<'_> {
    /// Validates all GFD.240 §10 required properties for an element when
    /// [`MissingPropertyPolicy::StrictDfdl10`] is enabled.
    ///
    /// # Arguments
    /// * `elem` — Element AST node being lowered.
    /// * `compiled_type` — Resolved simple or complex IR type for `elem`.
    /// * `effective_elem_props` — Merged element/ref/simpleType property store.
    /// * `resolved_props` — Resolved properties carrying `defined_properties`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` on the first missing applicable property.
    pub(in crate::compiler::lower) fn validate_strict_required_element_properties(
        &self,
        elem: &XsdElement,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        if self.missing_property_policy != MissingPropertyPolicy::StrictDfdl10 {
            return Ok(());
        }
        let name = elem.name.local_name.as_str();
        let def = resolved_props.defined_properties;
        let has_ivc = resolved_props.input_value_calc_prop.is_some();
        let has_rep_type = resolved_props.rep_type().is_some();
        let has_initiator = resolved_props
            .initiator_str()
            .is_some_and(|s| !s.is_empty());
        let has_terminator = resolved_props
            .terminator_str()
            .is_some_and(|s| !s.is_empty());

        if !has_ivc {
            // Common framing properties for all physical elements (simple and complex).
            require_common_framing(def, resolved_props, "element", name)?;
            require(def, PropertyKey::Floating, "element", name)?;
            if has_initiator || has_terminator {
                require(def, PropertyKey::EmptyValueDelimiterPolicy, "element", name)?;
            }
            if has_terminator {
                require(
                    def,
                    PropertyKey::DocumentFinalTerminatorCanBeMissing,
                    "element",
                    name,
                )?;
            }

            if let CompiledType::Simple(st) = *compiled_type {
                if !has_rep_type {
                    require(def, PropertyKey::BitOrder, "element", name)?;
                    require(def, PropertyKey::LengthKind, "element", name)?;

                    // `lengthUnits` applies to `explicit`, `prefixed`, and implicit string/hexBinary.
                    let needs_length_units = matches!(
                        resolved_props.length_kind,
                        LengthKind::Explicit | LengthKind::Prefixed
                    ) || (resolved_props.length_kind
                        == LengthKind::Implicit
                        && matches!(st, DfdlSimpleType::String | DfdlSimpleType::HexBinary));
                    if needs_length_units {
                        require(def, PropertyKey::LengthUnits, "element", name)?;
                    }
                    if resolved_props.length_kind == LengthKind::Prefixed {
                        require(
                            def,
                            PropertyKey::PrefixIncludesPrefixLength,
                            "element",
                            name,
                        )?;
                    }
                    // `representation` is not examined for `xs:string` or `xs:hexBinary` (§13 Table 24).
                    if !matches!(st, DfdlSimpleType::String | DfdlSimpleType::HexBinary) {
                        require(def, PropertyKey::Representation, "element", name)?;
                    }

                    let is_text = matches!(st, DfdlSimpleType::String)
                        || (!matches!(st, DfdlSimpleType::HexBinary)
                            && resolved_props.representation == Representation::Text);
                    let needs_encoding = is_text
                        || has_initiator
                        || has_terminator
                        || resolved_props.length_kind == LengthKind::Pattern;
                    if needs_encoding {
                        require_encoding_group(def, resolved_props, "element", name)?;
                    }

                    if is_text {
                        self.validate_strict_text_simple_props(
                            def,
                            st,
                            resolved_props,
                            "element",
                            name,
                        )?;
                    } else if !matches!(st, DfdlSimpleType::HexBinary) {
                        self.validate_strict_binary_simple_props(
                            def,
                            st,
                            resolved_props,
                            "element",
                            name,
                        )?;
                    }
                } else if has_initiator || has_terminator {
                    // GFD.240 §10: even on `dfdlx:repType` elements, framing delimiters require
                    // encoding properties in scope (`AUD-04`).
                    require_encoding_group(def, resolved_props, "element", name)?;
                }
            } else {
                // Complex elements (GFDL-12-039R / §10): `bitOrder` and `lengthKind` are required
                // in scope (`AUD-04`).
                require(def, PropertyKey::BitOrder, "element", name)?;
                require(def, PropertyKey::LengthKind, "element", name)?;
                let eff_lk = resolved_props.length_kind;
                if matches!(eff_lk, LengthKind::Explicit | LengthKind::Prefixed) {
                    require(def, PropertyKey::LengthUnits, "element", name)?;
                }
                if eff_lk == LengthKind::Prefixed {
                    require(
                        def,
                        PropertyKey::PrefixIncludesPrefixLength,
                        "element",
                        name,
                    )?;
                }
                if has_initiator || has_terminator || eff_lk == LengthKind::Pattern {
                    require_encoding_group(def, resolved_props, "element", name)?;
                }
            }

            // Nillable element properties (§13.15–§13.16).
            let effective_nillable =
                effective_elem_props.get_property("nillable") == Some("true") || elem.is_nillable;
            if effective_nillable {
                require(def, PropertyKey::NilKind, "element", name)?;
                require(def, PropertyKey::NilValue, "element", name)?;
                if resolved_props.nil_kind != NilKind::LogicalValue
                    && (has_initiator || has_terminator)
                {
                    require(def, PropertyKey::NilValueDelimiterPolicy, "element", name)?;
                }
                // Check resolved/inherited default or fixed as well so `element ref` to a
                // nillable global element with default/fixed also requires `useNilForDefault` (`AUD-04`).
                let has_default_or_fixed = elem.default_value.is_some()
                    || elem.fixed_value.is_some()
                    || resolved_props.fixed_value().is_some()
                    || effective_elem_props.get_property("default").is_some()
                    || effective_elem_props.get_property("fixed").is_some();
                if matches!(compiled_type, CompiledType::Simple(_)) && has_default_or_fixed {
                    require(def, PropertyKey::UseNilForDefault, "element", name)?;
                }
            }
        }

        // Array and optional element occurrence policy (§16 Table 52).
        let is_opt_or_array =
            elem.min_occurs == 0 || elem.max_occurs.is_none() || elem.max_occurs > Some(1);
        if is_opt_or_array {
            require(def, PropertyKey::OccursCountKind, "element", name)?;
        }
        Ok(())
    }

    /// Validates a standalone global simpleType (`prefixLengthType` or `dfdlx:repType`) under
    /// [`MissingPropertyPolicy::StrictDfdl10`] per GFD.240 §8.2 / §10.
    ///
    /// Does not require delimiters, skips, or `floating` because `prefixLengthType` forbids them
    /// (DFDL §12.3.4) and `repType` supplies only physical representation properties.
    pub(in crate::compiler::lower) fn validate_strict_required_simple_type_properties(
        &self,
        kind_label: &str,
        type_name: &str,
        st: DfdlSimpleType,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        if self.missing_property_policy != MissingPropertyPolicy::StrictDfdl10 {
            return Ok(());
        }
        let def = resolved_props.defined_properties;
        require(def, PropertyKey::Alignment, kind_label, type_name)?;
        if !resolved_props.is_alignment_implicit() {
            require(def, PropertyKey::AlignmentUnits, kind_label, type_name)?;
        }
        require(def, PropertyKey::FillByte, kind_label, type_name)?;
        require(def, PropertyKey::BitOrder, kind_label, type_name)?;
        require(def, PropertyKey::LengthKind, kind_label, type_name)?;

        let needs_length_units = matches!(
            resolved_props.length_kind,
            LengthKind::Explicit | LengthKind::Prefixed
        ) || (resolved_props.length_kind == LengthKind::Implicit
            && matches!(st, DfdlSimpleType::String | DfdlSimpleType::HexBinary));
        if needs_length_units {
            require(def, PropertyKey::LengthUnits, kind_label, type_name)?;
        }
        if resolved_props.length_kind == LengthKind::Prefixed {
            require(
                def,
                PropertyKey::PrefixIncludesPrefixLength,
                kind_label,
                type_name,
            )?;
        }
        if !matches!(st, DfdlSimpleType::String | DfdlSimpleType::HexBinary) {
            require(def, PropertyKey::Representation, kind_label, type_name)?;
        }
        let is_text = matches!(st, DfdlSimpleType::String)
            || (!matches!(st, DfdlSimpleType::HexBinary)
                && resolved_props.representation == Representation::Text);
        if is_text || resolved_props.length_kind == LengthKind::Pattern {
            require_encoding_group(def, resolved_props, kind_label, type_name)?;
        }
        if is_text {
            self.validate_strict_text_simple_props(def, st, resolved_props, kind_label, type_name)?;
        } else if !matches!(st, DfdlSimpleType::HexBinary) {
            self.validate_strict_binary_simple_props(
                def,
                st,
                resolved_props,
                kind_label,
                type_name,
            )?;
        }
        Ok(())
    }

    /// Validates text-representation simple-type properties under `StrictDfdl10` (§13.2–§13.12).
    fn validate_strict_text_simple_props(
        &self,
        def: DefinedProperties,
        st: DfdlSimpleType,
        resolved_props: &ResolvedProperties,
        kind: &str,
        name: &str,
    ) -> DFDLResult<()> {
        require(def, PropertyKey::TextPadKind, kind, name)?;
        require(def, PropertyKey::TextTrimKind, kind, name)?;
        require(def, PropertyKey::TextBidi, kind, name)?;
        // GFD.240 §13.2.1: `escapeSchemeRef` must be in scope ("" means no escape scheme).
        require(def, PropertyKey::EscapeSchemeRef, kind, name)?;
        require_escape_scheme_props(def, resolved_props, kind, name)?;

        let pads_or_trims = resolved_props.text_pad_kind == TextPadKind::PadChar
            || resolved_props.text_trim_kind == TextTrimKind::PadChar;
        if resolved_props.text_pad_kind == TextPadKind::PadChar
            && matches!(
                resolved_props.length_kind,
                LengthKind::Delimited | LengthKind::Pattern | LengthKind::EndOfParent
            )
        {
            require(def, PropertyKey::TextOutputMinLength, kind, name)?;
        }

        match st {
            DfdlSimpleType::String => {
                if matches!(
                    resolved_props.length_kind,
                    LengthKind::Explicit | LengthKind::Implicit | LengthKind::Prefixed
                ) {
                    require(def, PropertyKey::TruncateSpecifiedLengthString, kind, name)?;
                }
                if pads_or_trims {
                    require(def, PropertyKey::TextStringJustification, kind, name)?;
                    require(def, PropertyKey::TextStringPadCharacter, kind, name)?;
                }
            }
            DfdlSimpleType::Byte
            | DfdlSimpleType::Short
            | DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger
            | DfdlSimpleType::Decimal
            | DfdlSimpleType::Float
            | DfdlSimpleType::Double => {
                if st == DfdlSimpleType::Decimal {
                    require(def, PropertyKey::DecimalSigned, kind, name)?;
                }
                require(def, PropertyKey::TextNumberRep, kind, name)?;
                if pads_or_trims {
                    require(def, PropertyKey::TextNumberJustification, kind, name)?;
                    require(def, PropertyKey::TextNumberPadCharacter, kind, name)?;
                }
                if resolved_props.text_number_rep == TextNumberRep::Standard {
                    require(def, PropertyKey::TextStandardBase, kind, name)?;
                    // GFD.240 §13.6: `textNumberCheckPolicy` and `textStandardZeroRep` apply
                    // to standard text numbers in all bases (2, 8, 10, 16).
                    require(def, PropertyKey::TextNumberCheckPolicy, kind, name)?;
                    require(def, PropertyKey::TextStandardZeroRep, kind, name)?;
                    if resolved_props.text_standard_base == 10 {
                        require(def, PropertyKey::TextNumberPattern, kind, name)?;
                        // GFD.240 §13.6 requires decimal & grouping separators for base-10 standard text numbers.
                        require(def, PropertyKey::TextStandardDecimalSeparator, kind, name)?;
                        require(def, PropertyKey::TextStandardGroupingSeparator, kind, name)?;
                        // GFD.240 §13.6 requires `textStandardExponentRep` even without 'E' in pattern.
                        require(def, PropertyKey::TextStandardExponentRep, kind, name)?;
                        // GFD.240 §13.6 rounding properties for unparsing base-10 standard text numbers.
                        require(def, PropertyKey::TextNumberRounding, kind, name)?;
                        if resolved_props.text_number_rounding_explicit() {
                            require(def, PropertyKey::TextNumberRoundingMode, kind, name)?;
                            require(def, PropertyKey::TextNumberRoundingIncrement, kind, name)?;
                        }
                        if matches!(st, DfdlSimpleType::Float | DfdlSimpleType::Double) {
                            require(def, PropertyKey::TextStandardInfinityRep, kind, name)?;
                            require(def, PropertyKey::TextStandardNaNRep, kind, name)?;
                        }
                    }
                } else {
                    // Zoned text numbers (§13.6).
                    require(def, PropertyKey::TextNumberPattern, kind, name)?;
                    require(def, PropertyKey::TextNumberCheckPolicy, kind, name)?;
                    if !resolved_props.encoding_prop.is_expression()
                        && matches!(
                            resolved_props.encoding,
                            EncodingKind::Ascii
                                | EncodingKind::Utf8
                                | EncodingKind::Iso8859_1
                                | EncodingKind::Iso8859_13
                                | EncodingKind::Cp1252
                        )
                    {
                        require(def, PropertyKey::TextZonedSignStyle, kind, name)?;
                    }
                }
            }
            DfdlSimpleType::Boolean => {
                require(def, PropertyKey::TextBooleanTrueRep, kind, name)?;
                require(def, PropertyKey::TextBooleanFalseRep, kind, name)?;
                if pads_or_trims {
                    require(def, PropertyKey::TextBooleanJustification, kind, name)?;
                    require(def, PropertyKey::TextBooleanPadCharacter, kind, name)?;
                }
            }
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
                require_calendar_common(def, resolved_props, kind, name)?;
                if pads_or_trims {
                    require(def, PropertyKey::TextCalendarJustification, kind, name)?;
                    require(def, PropertyKey::TextCalendarPadCharacter, kind, name)?;
                }
            }
            DfdlSimpleType::HexBinary => {}
        }
        Ok(())
    }

    /// Validates binary-representation simple-type properties under `StrictDfdl10` (§13.7–§13.13).
    fn validate_strict_binary_simple_props(
        &self,
        def: DefinedProperties,
        st: DfdlSimpleType,
        resolved_props: &ResolvedProperties,
        kind: &str,
        name: &str,
    ) -> DFDLResult<()> {
        match st {
            DfdlSimpleType::Float | DfdlSimpleType::Double => {
                require(def, PropertyKey::BinaryFloatRep, kind, name)?;
                require(def, PropertyKey::ByteOrder, kind, name)?;
            }
            DfdlSimpleType::Byte
            | DfdlSimpleType::Short
            | DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger
            | DfdlSimpleType::Decimal => {
                require(def, PropertyKey::BinaryNumberRep, kind, name)?;
                // GFD.240 §13.7: `binaryNumberCheckPolicy` applies only to packed/BCD/IBM4690 reps (`AUD-M03`).
                if matches!(
                    resolved_props.binary_number_rep,
                    BinaryNumberRep::Packed | BinaryNumberRep::Bcd | BinaryNumberRep::Ibm4690Packed
                ) {
                    require(def, PropertyKey::BinaryNumberCheckPolicy, kind, name)?;
                }
                require(def, PropertyKey::ByteOrder, kind, name)?;
                // GFD.240 §13.7.1.3 requires `binaryPackedSignCodes` for packed binary numbers.
                if resolved_props.binary_number_rep == BinaryNumberRep::Packed {
                    require(def, PropertyKey::BinaryPackedSignCodes, kind, name)?;
                }
                if st == DfdlSimpleType::Decimal {
                    require(def, PropertyKey::DecimalSigned, kind, name)?;
                    require(def, PropertyKey::BinaryDecimalVirtualPoint, kind, name)?;
                }
            }
            DfdlSimpleType::Boolean => {
                require(def, PropertyKey::BinaryBooleanTrueRep, kind, name)?;
                require(def, PropertyKey::BinaryBooleanFalseRep, kind, name)?;
                require(def, PropertyKey::ByteOrder, kind, name)?;
            }
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
                require(def, PropertyKey::BinaryCalendarRep, kind, name)?;
                require(def, PropertyKey::ByteOrder, kind, name)?;
                require_calendar_common(def, resolved_props, kind, name)?;
                if matches!(
                    resolved_props.binary_calendar_rep(),
                    BinaryCalendarRep::BinarySeconds | BinaryCalendarRep::BinaryMilliseconds
                ) {
                    require(def, PropertyKey::BinaryCalendarEpoch, kind, name)?;
                }
                // GFD.240 §13.13 requires `binaryPackedSignCodes` for packed binary calendars
                // and `binaryNumberCheckPolicy` for packed/BCD/IBM4690 binary calendars (`AUD-04`).
                if matches!(
                    resolved_props.binary_calendar_rep(),
                    BinaryCalendarRep::Packed
                        | BinaryCalendarRep::Bcd
                        | BinaryCalendarRep::Ibm4690Packed
                ) {
                    require(def, PropertyKey::BinaryNumberCheckPolicy, kind, name)?;
                }
                if resolved_props.binary_calendar_rep() == BinaryCalendarRep::Packed {
                    require(def, PropertyKey::BinaryPackedSignCodes, kind, name)?;
                }
            }
            DfdlSimpleType::String | DfdlSimpleType::HexBinary => {}
        }
        Ok(())
    }

    /// Validates GFD.240 §10 required properties for a `<xs:sequence>` when
    /// [`MissingPropertyPolicy::StrictDfdl10`] is enabled.
    ///
    /// # Arguments
    /// * `resolved_props` — Resolved sequence properties carrying `defined_properties`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` on the first missing applicable property.
    pub(in crate::compiler::lower) fn validate_strict_required_sequence_properties(
        &self,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        if self.missing_property_policy != MissingPropertyPolicy::StrictDfdl10 {
            return Ok(());
        }
        let def = resolved_props.defined_properties;
        require(def, PropertyKey::BitOrder, "sequence", "")?;
        require(def, PropertyKey::SequenceKind, "sequence", "")?;
        require(def, PropertyKey::Separator, "sequence", "")?;
        require(def, PropertyKey::InitiatedContent, "sequence", "")?;
        require_common_framing(def, resolved_props, "sequence", "")?;

        let has_sep = resolved_props
            .separator_str()
            .is_some_and(|s| !s.is_empty());
        let has_initiator = resolved_props
            .initiator_str()
            .is_some_and(|s| !s.is_empty());
        let has_terminator = resolved_props
            .terminator_str()
            .is_some_and(|s| !s.is_empty());
        if has_sep {
            require(def, PropertyKey::SeparatorPosition, "sequence", "")?;
            // DFDL 1.0 §14.2: separatorSuppressionPolicy is required on separated sequences (`AUD-M03`).
            require(def, PropertyKey::SeparatorSuppressionPolicy, "sequence", "")?;
        }
        if has_terminator {
            require(
                def,
                PropertyKey::DocumentFinalTerminatorCanBeMissing,
                "sequence",
                "",
            )?;
        }
        if has_sep || has_initiator || has_terminator {
            require_encoding_group(def, resolved_props, "sequence", "")?;
        }
        Ok(())
    }

    /// Validates GFD.240 §10 required properties for a `<xs:choice>` when
    /// [`MissingPropertyPolicy::StrictDfdl10`] is enabled.
    ///
    /// Note: `choiceDispatchKey` is intentionally NOT required on every `<xs:choice>` per
    /// GFD.240 §15.1.2 — omitting it (or setting `""`) disables direct key dispatch and is
    /// standard across `DFDLGeneralFormatBase.dfdl.xsd` schemas.
    ///
    /// # Arguments
    /// * `resolved_props` — Resolved choice properties carrying `defined_properties`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` on the first missing applicable property.
    pub(in crate::compiler::lower) fn validate_strict_required_choice_properties(
        &self,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        if self.missing_property_policy != MissingPropertyPolicy::StrictDfdl10 {
            return Ok(());
        }
        let def = resolved_props.defined_properties;
        require(def, PropertyKey::BitOrder, "choice", "")?;
        require(def, PropertyKey::ChoiceLengthKind, "choice", "")?;
        // GFD.240 §15.1.1 requires `choiceLength` when `choiceLengthKind="explicit"`.
        if resolved_props.choice_length_kind == LengthKind::Explicit {
            require(def, PropertyKey::ChoiceLength, "choice", "")?;
        }
        require(def, PropertyKey::InitiatedContent, "choice", "")?;
        require_common_framing(def, resolved_props, "choice", "")?;

        let has_initiator = resolved_props
            .initiator_str()
            .is_some_and(|s| !s.is_empty());
        let has_terminator = resolved_props
            .terminator_str()
            .is_some_and(|s| !s.is_empty());
        if has_terminator {
            require(
                def,
                PropertyKey::DocumentFinalTerminatorCanBeMissing,
                "choice",
                "",
            )?;
        }
        if has_initiator || has_terminator {
            require_encoding_group(def, resolved_props, "choice", "")?;
        }
        Ok(())
    }
}

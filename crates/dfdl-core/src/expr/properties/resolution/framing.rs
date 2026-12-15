//! DFDL §11 & §12.1–§12.2: Properties Common to Content/Framing and Delimiter/Alignment Framing.
//!
//! Normative reference: [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149).

use alloc::string::String;

use crate::encoding::traits::Encoding;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::traits::{BitOrder, ByteOrder};
use crate::limits::ResourceLimits;
use crate::schema::ir::{
    AlignmentKind, AlignmentUnits, DfdlProp, EmptyElementParsePolicy, EmptyValueDelimiterPolicy,
    Representation, Utf16Width,
};

use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;

/// Parses a `dfdl:byteOrder` value, whether literal or the result of a runtime expression.
///
/// Unknown values raise a Schema Definition Error (a runtime SDE when the value came from an
/// expression), so literal and computed values are validated identically.
pub fn parse_byte_order(value: &str) -> DFDLResult<ByteOrder> {
    match value.trim() {
        "bigEndian" => Ok(ByteOrder::BigEndian),
        "littleEndian" => Ok(ByteOrder::LittleEndian),
        other => Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!("Schema Definition Error: Unknown value for byteOrder property: {}", other),
        )),
    }
}

/// Intermediate resolved properties for §11, §12.1–§12.2, and §13.1 (`representation`).
pub(super) struct FramingProps {
    pub representation: Representation,
    pub byte_order: ByteOrder,
    pub byte_order_prop: DfdlProp<ByteOrder>,
    pub bit_order: BitOrder,
    pub encoding: crate::encoding::EncodingKind,
    pub encoding_prop: DfdlProp<crate::encoding::EncodingKind>,
    pub encoding_char_bits: Option<usize>,
    pub encoding_unit_bits: usize,
    pub encoding_error_policy_error: bool,
    pub encoding_error_policy_defined: bool,
    pub output_new_line_prop: Option<DfdlProp<String>>,
    pub ignore_case: bool,
    pub alignment: usize,
    pub alignment_is_implicit: bool,
    pub implicit_alignment_bits: usize,
    pub unsignaled_utf_bits: u8,
    pub alignment_units: AlignmentUnits,
    pub alignment_kind: AlignmentKind,
    pub leading_skip: usize,
    pub trailing_skip: usize,
    pub fill_byte: u8,
    pub fill_byte_defined: bool,
    pub fill_byte_raw: Option<String>,
    pub initiator_prop: Option<DfdlProp<String>>,
    pub terminator_prop: Option<DfdlProp<String>>,
    pub document_final_terminator_can_be_missing: bool,
    pub empty_value_delimiter_policy: EmptyValueDelimiterPolicy,
    pub empty_element_parse_policy: EmptyElementParsePolicy,
    pub utf16_width: Utf16Width,
}

/// Resolves §11 content/encoding/byteOrder and §12.1–§12.2 framing/delimiter properties.
pub(super) fn resolve_framing(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
    limits: &ResourceLimits,
) -> DFDLResult<FramingProps> {
    let rep_str = store.resolve_property(parent, "representation", "text");
    let representation = match rep_str {
        "binary" => Representation::Binary,
        "text" => Representation::Text,
        _ => {
            let msg = alloc::format!(
                "Schema Definition Error: Value '{}' is not facet-valid with respect to enumeration '[text, binary]'. It must be a value from the enumeration. (Invalid representation property: {})",
                rep_str, rep_str
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let bo_opt = store.get_property_or_inherited(PropertyKey::ByteOrder, parent);
    let byte_order_explicit = bo_opt.is_some();
    let bo_str = bo_opt.unwrap_or("bigEndian");
    let byte_order_prop = DfdlProp::parse_with(bo_str, parse_byte_order)?;
    let byte_order = match &byte_order_prop {
        DfdlProp::Constant(bo) => *bo,
        DfdlProp::Expression(_) => ByteOrder::BigEndian,
    };

    let bit_str = store.resolve_property(parent, "bitOrder", "mostSignificantBitFirst");
    let bit_order = match bit_str {
        "mostSignificantBitFirst" => BitOrder::MostSignificantBitFirst,
        "leastSignificantBitFirst" => BitOrder::LeastSignificantBitFirst,
        _ => {
            let msg = alloc::format!("Invalid bitOrder property: {}", bit_str);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };
    if bit_order == BitOrder::LeastSignificantBitFirst
        && byte_order_explicit
        && matches!(byte_order_prop, DfdlProp::Constant(ByteOrder::BigEndian))
    {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: byteOrder 'bigEndian' is not allowed when bitOrder is 'leastSignificantBitFirst'",
        ));
    }

    let encoding_raw = store.resolve_property(parent, "encoding", "UTF-8");
    let mut unsignaled_utf_bits: u8 = 0;
    let encoding_prop = DfdlProp::parse_with(encoding_raw, |raw| {
        if raw.trim().is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property 'encoding' cannot be empty",
            ));
        }
        if byte_order_prop.is_expression() {
            unsignaled_utf_bits = crate::encoding::EncodingKind::unsignaled_utf_bits(raw);
        }
        let parsed = crate::encoding::EncodingKind::parse_name_with_byte_order(raw, byte_order);
        if matches!(parsed, crate::encoding::EncodingKind::Custom(_)) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Unsupported encoding: {}. Supported encodings: UTF-8, UTF-16BE, UTF-16LE, UTF-32BE, UTF-32LE, US-ASCII, ISO-8859-1, ISO-8859-13, CP1252, EBCDIC-CP-US",
                    raw
                ),
            ));
        }
        Ok(parsed)
    })?;
    let encoding = match &encoding_prop {
        DfdlProp::Constant(enc) => enc.clone(),
        DfdlProp::Expression(_) => crate::encoding::EncodingKind::Utf8,
    };

    let utf16_width = match store.resolve_property(parent, "utf16Width", "fixed") {
        "fixed" => crate::schema::ir::Utf16Width::Fixed,
        "variable" => crate::schema::ir::Utf16Width::Variable,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'utf16Width'. Must be 'fixed' or 'variable'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let encoding_error_policy_opt =
        store.get_property_or_inherited(PropertyKey::EncodingErrorPolicy, parent);
    let encoding_error_policy_defined = encoding_error_policy_opt.is_some();
    let encoding_error_policy_raw = encoding_error_policy_opt.unwrap_or("replace");
    let encoding_error_policy_error = match encoding_error_policy_raw {
        "error" => true,
        "replace" => false,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'encodingErrorPolicy'. Must be 'replace' or 'error'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let output_new_line = store
        .get_property_or_inherited(PropertyKey::OutputNewLine, parent)
        .map(String::from);
    let output_new_line_prop = if let Some(ref onl) = output_new_line {
        if onl.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:outputNewLine cannot be empty string (length of string must be 1 character, or 2 characters for CRLF)",
            ));
        }
        let prop = DfdlProp::parse_str(onl)?;
        if let DfdlProp::Constant(ref lit) = prop {
            let tokens = crate::expr::properties::entity_parser::parse_entity_tokens(lit);
            let has_disallowed_entity = tokens.iter().any(|tok| match tok {
                crate::expr::properties::entity_parser::RawEntityToken::RawByte { .. } => true,
                crate::expr::properties::entity_parser::RawEntityToken::Named(name) => {
                    matches!(*name, "NL" | "ES") || name.starts_with("#r")
                }
                _ => false,
            });
            let decoded = crate::expr::properties::entities::decode_dfdl_character_entities(lit);
            let is_valid = !has_disallowed_entity
                && matches!(decoded.as_str(), "\r" | "\n" | "\r\n" | "\u{0085}" | "\u{2028}");
            if !is_valid {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Invalid value '{}' for property 'outputNewLine'. Must be %CR;, %LF;, %CR;%LF;, %NEL;, or %LS;.",
                        onl
                    ),
                ));
            }
        }
        Some(prop)
    } else {
        None
    };

    let ignore_case = match store.get_property_or_inherited(PropertyKey::IgnoreCase, parent) {
        Some("yes") => true,
        Some("no") | None => false,
        Some(other) => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'ignoreCase'. Must be 'yes' or 'no'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let au_str = store.resolve_property(parent, "alignmentUnits", "bytes");
    let alignment_units = match au_str {
        "bytes" => AlignmentUnits::Bytes,
        "bits" => AlignmentUnits::Bits,
        _ => {
            let msg = alloc::format!(
                "Schema Definition Error: Value '{}' is not facet-valid with respect to enumeration '[bits, bytes]'. It must be a value from the enumeration. (Invalid alignmentUnits property: {})",
                au_str, au_str
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let align_str = store.resolve_property(parent, "alignment", "1");
    let mut alignment_is_implicit = false;
    let mut implicit_alignment_bits: usize = 0;
    let alignment = if align_str == "implicit" {
        alignment_is_implicit = true;
        let implicit_bits = if representation == Representation::Text {
            crate::encoding::encoding_mandatory_alignment_bits(&encoding)
        } else {
            8
        };
        implicit_alignment_bits = implicit_bits;
        match alignment_units {
            AlignmentUnits::Bytes => implicit_bits.div_ceil(8).max(1),
            AlignmentUnits::Bits => implicit_bits,
        }
    } else {
        match align_str.trim().parse::<usize>() {
            Ok(v)
                if v > 0
                    && v <= (1 << 30)
                    && (alignment_units != AlignmentUnits::Bytes || v.is_power_of_two()) =>
            {
                v
            }
            Ok(_) => {
                let msg = if alignment_units == AlignmentUnits::Bytes {
                    alloc::format!(
                        "Schema Definition Error: Invalid value '{}' for property 'alignment'. Must be 'implicit' or a power of 2 up to 2^30.",
                        align_str
                    )
                } else {
                    alloc::format!(
                        "Schema Definition Error: Invalid value '{}' for property 'alignment'. Must be 'implicit' or a positive integer up to 2^30.",
                        align_str
                    )
                };
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            _ => {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for property 'alignment'. Must be 'implicit' or a positive integer.",
                    align_str
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    };

    let ak_str = store.resolve_property(parent, "alignmentKind", "automatic");
    let alignment_kind = match ak_str {
        "manual" => AlignmentKind::Manual,
        "automatic" => AlignmentKind::Automatic,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'alignmentKind'. Must be 'automatic' or 'manual'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let leading_skip_str = store.get_property("leadingSkip").unwrap_or("0");
    let leading_skip = if leading_skip_str.starts_with('-') {
        let msg = alloc::format!("Invalid leadingSkip property: {}", leading_skip_str);
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    } else {
        leading_skip_str.parse::<usize>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Invalid leadingSkip property: {}", leading_skip_str),
            )
        })?
    };
    let max_skip_limit = limits.max_skip_length_in_bytes;
    let leading_skip_bytes = match alignment_units {
        AlignmentUnits::Bits => leading_skip.div_ceil(8),
        AlignmentUnits::Bytes => leading_skip,
    };
    if !limits.check_skip_length(leading_skip_bytes) {
        let msg = alloc::format!(
            "Tunable Limit Exceeded Error: Property leadingSkip ({}) is larger than limit ({})",
            leading_skip_bytes,
            max_skip_limit
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }

    let trailing_skip_str = store.get_property("trailingSkip").unwrap_or("0");
    let trailing_skip = if trailing_skip_str.starts_with('-') {
        let msg = alloc::format!("Invalid trailingSkip property: {}", trailing_skip_str);
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    } else {
        trailing_skip_str.parse::<usize>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Invalid trailingSkip property: {}", trailing_skip_str),
            )
        })?
    };
    let trailing_skip_bytes = match alignment_units {
        AlignmentUnits::Bits => trailing_skip.div_ceil(8),
        AlignmentUnits::Bytes => trailing_skip,
    };
    if !limits.check_skip_length(trailing_skip_bytes) {
        let msg = alloc::format!(
            "Tunable Limit Exceeded Error: Property trailingSkip ({}) is larger than limit ({})",
            trailing_skip_bytes,
            max_skip_limit
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }

    let fill_byte_raw = store.get_property_or_inherited(PropertyKey::FillByte, parent);
    let fill_byte_defined = fill_byte_raw.is_some();
    let fill_byte = if let Some(fb) = fill_byte_raw {
        if fb.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: fillByte property cannot be empty",
            ));
        }
        crate::expr::properties::entities::validate_dfdl_property_entities("fillByte", fb)?;
        let tokens = crate::expr::properties::entity_parser::parse_entity_tokens(fb);
        if let [crate::expr::properties::entity_parser::RawEntityToken::RawByte { byte, .. }] =
            tokens.as_slice()
        {
            *byte
        } else {
            let decoded = crate::expr::properties::entities::decode_dfdl_character_entities(fb);
            if decoded.chars().count() != 1 {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: fillByte '{}' must be 1 character or byte",
                        fb
                    ),
                ));
            }
            if encoding_prop.is_expression() {
                0
            } else {
                if encoding.is_sub_byte() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: fillByte property requires a single-byte character for encoding '{}', but '{}' is not a byte-sized encoding",
                            encoding.as_str(),
                            encoding.as_str()
                        ),
                    ));
                }
                if encoding.find_unmappable_char(&decoded).is_some() {
                    // Defer unmappable character fillByte validation until padding is actually unparsed.
                    0
                } else {
                    let encoded = encoding.encode_text_string(&decoded);
                    if encoded.len() != 1 {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: fillByte must be a single-byte character for encoding '{}', but '{}' takes {} bytes",
                                encoding.as_str(),
                                decoded,
                                encoded.len()
                            ),
                        ));
                    }
                    encoded.first().copied().unwrap_or(0)
                }
            }
        }
    } else {
        0
    };

    let initiator_raw = store.get_property("initiator");
    let initiator_prop = super::parse_optional_prop_str(initiator_raw)?;
    let terminator_raw = store.get_property("terminator");
    let terminator_prop = super::parse_optional_prop_str(terminator_raw)?;

    let document_final_terminator_can_be_missing = match store
        .get_property_or_inherited(PropertyKey::DocumentFinalTerminatorCanBeMissing, parent)
    {
        Some("yes") => true,
        Some("no") | None => false,
        Some(other) => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'documentFinalTerminatorCanBeMissing'. Must be 'yes' or 'no'.",
                other
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let empty_value_delimiter_policy = match store
        .get_property_or_inherited(PropertyKey::EmptyValueDelimiterPolicy, parent)
    {
        Some(raw) => match raw.trim() {
            "none" => EmptyValueDelimiterPolicy::None,
            "initiator" => EmptyValueDelimiterPolicy::Initiator,
            "terminator" => EmptyValueDelimiterPolicy::Terminator,
            "both" => EmptyValueDelimiterPolicy::Both,
            other => {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for property 'emptyValueDelimiterPolicy'. Must be 'none', 'initiator', 'terminator', or 'both'.",
                    other
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        },
        None => EmptyValueDelimiterPolicy::Both,
    };

    let empty_element_parse_policy =
        match store.resolve_property(parent, "emptyElementParsePolicy", "treatAsEmpty") {
            "treatAsAbsent" => EmptyElementParsePolicy::TreatAsAbsent,
            "treatAsEmpty" => EmptyElementParsePolicy::TreatAsEmpty,
            other => {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for property 'emptyElementParsePolicy'. Must be 'treatAsEmpty' or 'treatAsAbsent'.",
                    other
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        };

    Ok(FramingProps {
        representation,
        byte_order,
        byte_order_prop,
        bit_order,
        encoding_char_bits: encoding.char_bits(),
        encoding_unit_bits: encoding.unit_bits(),
        encoding,
        encoding_prop,
        encoding_error_policy_error,
        encoding_error_policy_defined,
        output_new_line_prop,
        ignore_case,
        alignment,
        alignment_is_implicit,
        implicit_alignment_bits,
        unsignaled_utf_bits,
        alignment_units,
        alignment_kind,
        leading_skip,
        trailing_skip,
        fill_byte,
        fill_byte_defined,
        fill_byte_raw: fill_byte_raw.map(String::from),
        initiator_prop,
        terminator_prop,
        document_final_terminator_can_be_missing,
        empty_value_delimiter_policy,
        empty_element_parse_policy,
        utf16_width,
    })
}

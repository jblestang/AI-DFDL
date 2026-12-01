//! DFDL §11 & §12.1–§12.2: Properties Common to Content/Framing and Delimiter/Alignment Framing.

use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::io::traits::{BitOrder, ByteOrder};
use crate::limits::ResourceLimits;
use crate::schema::ir::{
    AlignmentKind, AlignmentUnits, DfdlProp, EmptyElementParsePolicy, EmptyValueDelimiterPolicy,
    Representation,
};

use super::super::store::PropertyStore;

/// Parses a `dfdl:byteOrder` value, whether literal or the result of a runtime expression.
///
/// Unknown values raise a Schema Definition Error (a runtime SDE when the value came from an
/// expression), so literal and computed values are validated identically.
pub fn parse_byte_order(value: &str) -> DFDLResult<ByteOrder> {
    match value.trim() {
        "bigEndian" | "BE" => Ok(ByteOrder::BigEndian),
        "littleEndian" | "LE" => Ok(ByteOrder::LittleEndian),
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

    let bo_str = store.resolve_property(parent, "byteOrder", "bigEndian");
    let (byte_order, byte_order_expr) = if bo_str.starts_with('{') {
        (ByteOrder::BigEndian, Some(String::from(bo_str)))
    } else {
        (parse_byte_order(bo_str)?, None)
    };
    let byte_order_prop = if let Some(ref bo_expr) = byte_order_expr {
        DfdlProp::parse_with(bo_expr, parse_byte_order)?
    } else {
        DfdlProp::constant(byte_order)
    };

    let bit_str = store.resolve_property(parent, "bitOrder", "mostSignificantBitFirst");
    let bit_order = match bit_str {
        "mostSignificantBitFirst" | "MSBF" => BitOrder::MostSignificantBitFirst,
        "leastSignificantBitFirst" | "LSBF" => BitOrder::LeastSignificantBitFirst,
        _ => {
            let msg = alloc::format!("Invalid bitOrder property: {}", bit_str);
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let encoding_raw = store.resolve_property(parent, "encoding", "UTF-8");
    let encoding = crate::encoding::EncodingKind::parse_name(encoding_raw);
    let encoding_prop =
        DfdlProp::parse_with(encoding_raw, |raw| Ok(crate::encoding::EncodingKind::parse_name(raw)))?;

    let encoding_error_policy_error =
        store.resolve_property(parent, "encodingErrorPolicy", "replace") == "error";
    let encoding_error_policy_defined = store.get_property("encodingErrorPolicy").is_some()
        || parent.is_some_and(|p| p.get_property("encodingErrorPolicy").is_some());

    let output_new_line = store
        .get_property("outputNewLine")
        .or_else(|| parent.and_then(|p| p.get_property("outputNewLine")))
        .map(String::from);
    if let Some(ref onl) = output_new_line {
        if onl.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:outputNewLine cannot be empty string (length of string must be 1 character, or 2 characters for CRLF)",
            ));
        }
    }
    let output_new_line_prop = output_new_line
        .as_deref()
        .and_then(|s| if s.is_empty() { None } else { DfdlProp::parse_str(s).ok() });

    let ignore_case = store
        .get_property("ignoreCase")
        .or_else(|| parent.and_then(|p| p.get_property("ignoreCase")))
        .is_some_and(|v| v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("true"));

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
    let alignment = if align_str == "implicit" {
        match alignment_units {
            AlignmentUnits::Bytes => 1,
            AlignmentUnits::Bits => 8,
        }
    } else {
        align_str.parse::<usize>().unwrap_or(1)
    };

    let ak_str = store.resolve_property(parent, "alignmentKind", "automatic");
    let alignment_kind = match ak_str {
        "manual" => AlignmentKind::Manual,
        _ => AlignmentKind::Automatic,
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
    if !limits.check_skip_length(leading_skip) {
        let msg = alloc::format!(
            "Tunable Limit Exceeded Error: Property leadingSkip ({}) is larger than limit ({})",
            leading_skip,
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
    if !limits.check_skip_length(trailing_skip) {
        let msg = alloc::format!(
            "Tunable Limit Exceeded Error: Property trailingSkip ({}) is larger than limit ({})",
            trailing_skip,
            max_skip_limit
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }

    let fill_byte_raw = store.get_property("fillByte");
    let fill_byte_defined = fill_byte_raw.is_some();
    let fill_byte = if let Some(fb) = fill_byte_raw {
        if fb.is_empty() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: fillByte property cannot be empty",
            ));
        }
        if fb.starts_with('%') && fb.ends_with(';') {
            let inner = fb.get(1..fb.len().saturating_sub(1)).unwrap_or("");
            if let Some(hex_val) = inner.strip_prefix("#r").or_else(|| inner.strip_prefix("#x")) {
                u8::from_str_radix(hex_val, 16).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Invalid byte entity in fillByte: must be 1 character or byte",
                    )
                })?
            } else if let Some(dec_val) = inner.strip_prefix("#d") {
                dec_val.parse::<u8>().map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Invalid decimal entity in fillByte: must be 1 character or byte",
                    )
                })?
            } else {
                match fb {
                    "%NUL;" => 0,
                    "%SP;" => b' ',
                    "%HT;" => b'\t',
                    "%LF;" => b'\n',
                    "%CR;" => b'\r',
                    _ => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Unsupported entity '{}' for fillByte: must be 1 character or byte",
                                fb
                            ),
                        ));
                    }
                }
            }
        } else if fb.chars().count() == 1 {
            let Some(ch) = fb.chars().next() else {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!("Schema Definition Error: fillByte '{}' must be 1 character or byte", fb),
                ));
            };
            let enc = store.get_property("encoding").unwrap_or("UTF-8");
            let enc_upper = enc.to_ascii_uppercase();
            if enc_upper.contains("6-BIT")
                || enc_upper.contains("5-BIT")
                || enc_upper.contains("7-BIT")
                || enc_upper.contains("BIT-PACKED")
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: fillByte property requires a single-byte character for encoding '{}', but '{}' is not a byte-sized encoding",
                        enc, enc
                    ),
                ));
            }
            if enc.eq_ignore_ascii_case("UTF-8") && ch.len_utf8() > 1 {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: fillByte must be a single-byte character for encoding '{}', but '{}' takes {} bytes",
                        enc, ch, ch.len_utf8()
                    ),
                ));
            }
            ch as u8
        } else {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!("Schema Definition Error: fillByte '{}' must be 1 character or byte", fb),
            ));
        }
    } else {
        0
    };

    let initiator_raw = store.get_property("initiator");
    let initiator_prop = super::parse_optional_prop_str(initiator_raw);
    let terminator_raw = store.get_property("terminator");
    let terminator_prop = super::parse_optional_prop_str(terminator_raw);

    let document_final_terminator_can_be_missing = !store
        .get_property("documentFinalTerminatorCanBeMissing")
        .or_else(|| parent.and_then(|p| p.get_property("documentFinalTerminatorCanBeMissing")))
        .is_some_and(|v| v.eq_ignore_ascii_case("no") || v.eq_ignore_ascii_case("false"));

    let empty_value_delimiter_policy = store
        .get_property("emptyValueDelimiterPolicy")
        .or_else(|| parent.and_then(|p| p.get_property("emptyValueDelimiterPolicy")))
        .map(|s| match s.trim().to_ascii_lowercase().as_str() {
            "none" => EmptyValueDelimiterPolicy::None,
            "initiator" => EmptyValueDelimiterPolicy::Initiator,
            "terminator" => EmptyValueDelimiterPolicy::Terminator,
            _ => EmptyValueDelimiterPolicy::Both,
        })
        .unwrap_or(EmptyValueDelimiterPolicy::Both);

    let empty_element_parse_policy =
        match store.resolve_property(parent, "emptyElementParsePolicy", "treatAsEmpty") {
            "treatAsAbsent" => EmptyElementParsePolicy::TreatAsAbsent,
            _ => EmptyElementParsePolicy::TreatAsEmpty,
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
    })
}

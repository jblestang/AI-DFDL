//! DFDL §11 & §12.1–§12.2: Properties Common to Content/Framing and Delimiter/Alignment Framing.
//!
//! # Purpose
//!
//! Resolves the foundational representation, character encoding, bit/byte ordering, alignment,
//! skip/fill, and delimiter properties from a local `PropertyStore` and an optional inherited
//! `parent` default format store.
//!
//! # Architecture Role
//!
//! Called at the start of `PropertyStore::to_resolved_properties_with_limits` to produce an
//! intermediate `FramingProps` bundle, which is later merged into `ResolvedProperties`.
//!
//! # Key Invariants
//!
//! - `dfdl:bitOrder = "leastSignificantBitFirst"` cannot be combined with an explicit static
//!   `dfdl:byteOrder = "bigEndian"`.
//! - Per GFD-R-P.240 §11 (pp. 79–80), `dfdl:byteOrder` never establishes byte order for
//!   text/strings; unsignaled Unicode names resolve to big-endian unconditionally.
//! - `dfdl:alignment` in `bytes` must be `"implicit"` or a power of two in `[1, 2^30]`; in
//!   `bits`, it must be `"implicit"` or any integer in `[1, 2^30]`.
//! - `dfdl:leadingSkip` and `dfdl:trailingSkip` are converted to bytes (rounding up with
//!   `div_ceil(8)` when `alignmentUnits` is `bits`) and validated against
//!   `ResourceLimits::max_skip_length_in_bytes`.
//! - `dfdl:fillByte` accepts a single raw-byte entity (`%#rXX;`) or a single decoded character
//!   that encodes to 1 byte in the active encoding; unmappable characters defer validation until
//!   unparsing requires padding.
//!
//! # Inheritance vs. Local Scope
//!
//! - Inherited from `parent` when absent on `store` (per DFDL §6.3 / §8.1 scoping rules):
//!   `representation`, `byteOrder`, `bitOrder`, `encoding`, `utf16Width`, `encodingErrorPolicy`,
//!   `outputNewLine`, `ignoreCase`, `alignmentUnits`, `alignment`, `alignmentKind`, `fillByte`,
//!   `documentFinalTerminatorCanBeMissing`, `emptyValueDelimiterPolicy`, and
//!   `emptyElementParsePolicy`.
//! - Strictly local to `store` (never inherited from `parent`): `leadingSkip`, `trailingSkip`,
//!   `initiator`, and `terminator`.
//!
//! # Deferred Runtime Validation
//!
//! - Dynamic `byteOrder` and `encoding` expressions are compiled to `DfdlProp::Expression`
//!   ASTs and paired with deterministic static placeholders (`BigEndian` and `Utf8`).
//! - Dynamic `outputNewLine` expressions defer newline-entity validation to runtime evaluation.
//! - A literal `fillByte` that cannot be mapped in the resolved static encoding defers its
//!   error until unparsing actually needs to emit alignment or skip fill bytes.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (`emptyElementParsePolicy`)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Content and Framing)
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`byteOrder` and `bitOrder`)
//! - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encoding`, `utf16Width`, `encodingErrorPolicy`)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`outputNewLine`)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`ignoreCase`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Skip Framing)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (`alignment`, `alignmentUnits`, `alignmentKind`)
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (`leadingSkip`, `trailingSkip`, `fillByte`)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters and Empty Value Policies)
//! - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`representation`)

use alloc::string::String;

use crate::ir::{
    AlignmentKind, AlignmentUnits, DfdlProp, EmptyElementParsePolicy, EmptyValueDelimiterPolicy,
    Representation, Utf16Width,
};
use dfdl_core::encoding::traits::Encoding;
use dfdl_io::io::traits::{BitOrder, ByteOrder};
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::limits::ResourceLimits;

use super::super::keys::PropertyKey;
use super::super::store::PropertyStore;

/// Parses a `dfdl:byteOrder` value, whether literal or the result of a runtime expression.
///
/// Unknown values raise a Schema Definition Error (a runtime SDE when the value came from an
/// expression), so literal and computed values are validated identically.
///
/// # Arguments
///
/// - `value`: Raw `dfdl:byteOrder` string after any expression evaluation; surrounding ASCII
///   whitespace is trimmed before matching.
///
/// # Returns
///
/// `Ok(ByteOrder::BigEndian)` for `"bigEndian"` or `Ok(ByteOrder::LittleEndian)` for
/// `"littleEndian"`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when `value.trim()` is not `"bigEndian"` or
/// `"littleEndian"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
pub fn parse_byte_order(value: &str) -> DFDLResult<ByteOrder> {
    // Trim whitespace so both schema attribute literals and evaluated XPath strings match cleanly.
    match value.trim() {
        // Network / big-endian byte order (most significant byte first).
        "bigEndian" => Ok(ByteOrder::BigEndian),
        // Little-endian byte order (least significant byte first).
        "littleEndian" => Ok(ByteOrder::LittleEndian),
        // Any other token violates the DFDL byteOrder enumeration facet.
        other => Err(DFDLError::sde(
            dfdl_types::SdeKind::InvalidFacetRestriction,
            &alloc::format!(
                "Schema Definition Error: Unknown value for byteOrder property: {}",
                other
            ),
        )),
    }
}

/// Intermediate resolved properties for §11, §12.1–§12.2, and §13.1 (`representation`).
///
/// Produced by `resolve_framing` and consumed by `PropertyStore::to_resolved_properties_with_limits`
/// to populate the final `ResolvedProperties` structure for a schema component.
///
/// # Invariants
///
/// - When `byte_order_prop` or `encoding_prop` is a `DfdlProp::Expression`, the corresponding
///   eager fields (`byte_order`, `encoding`) hold deterministic static fallbacks (`BigEndian`
///   and `Utf8`, respectively) while runtime evaluation uses the compiled expression AST.
/// - `alignment` is expressed in `alignment_units` (`Bytes` or `Bits`) and is always `>= 1`.
/// - `leading_skip` and `trailing_skip` are stored in `alignment_units` and guaranteed not to
///   exceed `ResourceLimits::max_skip_length_in_bytes` once converted to bytes.
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159)
pub(super) struct FramingProps {
    /// Physical representation (`Text` or `Binary`) from `dfdl:representation` (default `Text`).
    ///
    /// Determines whether `alignment = "implicit"` uses encoding mandatory alignment or 8-bit
    /// binary alignment, and governs downstream text vs. binary property resolution.
    pub representation: Representation,
    /// Static `ByteOrder` resolved from `dfdl:byteOrder`, or `BigEndian` fallback when dynamic.
    ///
    /// Used at compile time to disambiguate unsignaled UTF-16/UTF-32 encodings and to validate
    /// static `bitOrder = "leastSignificantBitFirst"` constraints.
    pub byte_order: ByteOrder,
    /// Compiled `DfdlProp<ByteOrder>` preserving literal vs runtime expression form.
    ///
    /// At runtime, expressions are evaluated and validated via `parse_byte_order`.
    pub byte_order_prop: DfdlProp<ByteOrder>,
    /// Bit ordering within each byte (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    pub bit_order: BitOrder,
    /// Static `EncodingKind` resolved from `dfdl:encoding`, or `Utf8` fallback when dynamic.
    ///
    /// Per GFD-R-P.240 §11 (pp. 79–80), unsignaled Unicode names (`UTF-16`, `UCS-2`, `UTF-32`,
    /// `UCS-4`) always resolve to big-endian regardless of `dfdl:byteOrder`.
    pub encoding: dfdl_core::encoding::EncodingKind,
    /// Compiled `DfdlProp<EncodingKind>` preserving literal vs runtime expression form.
    ///
    /// Static literals reject empty strings and unrecognized encoding names at
    /// compilation time; dynamic expressions are validated when evaluated at runtime.
    pub encoding_prop: DfdlProp<dfdl_core::encoding::EncodingKind>,
    /// Fixed character width in bits when the static encoding is fixed-width (`None` if variable).
    ///
    /// Populated from `Encoding::char_bits()` for downstream length and padding calculations.
    pub encoding_char_bits: Option<usize>,
    /// Minimum code-unit width in bits for the static `encoding` (e.g., 8 for UTF-8, 16 for UTF-16).
    ///
    /// Populated from `Encoding::unit_bits()` and used for alignment and character-length checks.
    pub encoding_unit_bits: usize,
    /// `true` when `dfdl:encodingErrorPolicy` is `"error"`; `false` for `"replace"` (default).
    pub encoding_error_policy_error: bool,
    /// `true` if `dfdl:encodingErrorPolicy` was explicitly defined locally or on `parent`.
    pub encoding_error_policy_defined: bool,
    /// Optional compiled `dfdl:outputNewLine` property (`None` when omitted locally and on `parent`).
    ///
    /// Static values are restricted to `%CR;`, `%LF;`, `%CR;%LF;`, `%NEL;`, or `%LS;`.
    pub output_new_line_prop: Option<DfdlProp<String>>,
    /// `true` when `dfdl:ignoreCase` is `"yes"`, `false` for `"no"` or omitted (default).
    pub ignore_case: bool,
    /// Resolved alignment boundary in units of `alignment_units` (guaranteed `>= 1` and `<= 2^30`).
    ///
    /// When `alignment_is_implicit` is `true`, this holds the converted implicit alignment value
    /// in either bits or rounded-up bytes.
    pub alignment: usize,
    /// `true` when `dfdl:alignment` was specified as `"implicit"` rather than an integer literal.
    pub alignment_is_implicit: bool,
    /// Implicit mandatory alignment in bits when `alignment_is_implicit` is `true`; `0` otherwise.
    ///
    /// Preserves exact bit-level mandatory alignment (e.g., 8, 16, 32, or sub-byte) even when
    /// `alignment_units` is `Bytes`.
    pub implicit_alignment_bits: usize,
    /// Units (`Bytes` or `Bits`) governing `alignment`, `leadingSkip`, and `trailingSkip`.
    pub alignment_units: AlignmentUnits,
    /// Whether alignment is inserted automatically (`Automatic`) or checked manually (`Manual`).
    pub alignment_kind: AlignmentKind,
    /// Leading skip count in `alignment_units` (default `0`, local-only).
    pub leading_skip: usize,
    /// Trailing skip count in `alignment_units` (default `0`, local-only).
    pub trailing_skip: usize,
    /// Resolved single-byte fill value for alignment/skip padding (`0` when unset, dynamic, or unmappable).
    pub fill_byte: u8,
    /// `true` if `dfdl:fillByte` was explicitly set locally or inherited from `parent`.
    pub fill_byte_defined: bool,
    /// Raw unparsed `dfdl:fillByte` string when defined (`None` otherwise), for deferred validation.
    pub fill_byte_raw: Option<String>,
    /// Optional local `dfdl:initiator` property (`None` if not set locally; delimiters are not inherited).
    ///
    /// Explicit empty strings (`""`) are preserved as `Some(DfdlProp::Constant(""))`.
    pub initiator_prop: Option<DfdlProp<String>>,
    /// Optional local `dfdl:terminator` property (`None` if not set locally; delimiters are not inherited).
    ///
    /// Explicit empty strings (`""`) are preserved as `Some(DfdlProp::Constant(""))`.
    pub terminator_prop: Option<DfdlProp<String>>,
    /// `true` when `dfdl:documentFinalTerminatorCanBeMissing` is `"yes"`; `false` otherwise.
    pub document_final_terminator_can_be_missing: bool,
    /// Controls which delimiters are required for empty values (Compat-mode fallback `Both`).
    pub empty_value_delimiter_policy: EmptyValueDelimiterPolicy,
    /// Controls whether empty simple elements are treated as empty or absent (Compat-mode fallback `TreatAsEmpty`).
    pub empty_element_parse_policy: EmptyElementParsePolicy,
    /// UTF-16 code unit width interpretation (`Fixed` 16-bit UCS-2 vs `Variable` surrogate pairs).
    pub utf16_width: Utf16Width,
}

/// Resolves §11 content/encoding/byteOrder and §12.1–§12.2 framing/delimiter properties.
///
/// Evaluates inherited defaults from `parent` when absent on `store` (except for non-inherited
/// local properties such as `leadingSkip`, `trailingSkip`, `initiator`, and `terminator`),
/// validates enumeration values and cross-property invariants, and compiles expression-capable
/// properties into `DfdlProp` ASTs.
///
/// # Arguments
///
/// - `store`: Local `PropertyStore` for the schema component being resolved.
/// - `parent`: Optional inherited default `PropertyStore` (e.g., enclosing `dfdl:format`).
/// - `limits`: Tunable `ResourceLimits` enforcing `max_skip_length_in_bytes` on skip regions.
///
/// # Returns
///
/// `Ok(FramingProps)` containing all validated and compiled framing, encoding, alignment,
/// skip, fill, and delimiter properties.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when:
/// - Any enumerated property (`representation`, `byteOrder`, `bitOrder`, `utf16Width`,
///   `encodingErrorPolicy`, `ignoreCase`, `alignmentUnits`, `alignmentKind`,
///   `documentFinalTerminatorCanBeMissing`, `emptyValueDelimiterPolicy`,
///   `emptyElementParsePolicy`) has an invalid value.
/// - `bitOrder` is `"leastSignificantBitFirst"` while `byteOrder` is explicitly `"bigEndian"`.
/// - `encoding` is empty or is not a recognized encoding name.
/// - `outputNewLine` is empty, uses disallowed entities (`%#rXX;`, `%NL;`, `%ES;`), or decodes
///   to anything other than CR, LF, CRLF, NEL, or LS.
/// - `alignment` is non-positive, exceeds `2^30`, or is not a power of 2 in `bytes` mode.
/// - `leadingSkip` or `trailingSkip` is negative, non-numeric, or exceeds
///   `limits.max_skip_length_in_bytes`.
/// - `fillByte` is empty, contains invalid entities, is not 1 character/byte, uses a sub-byte
///   encoding, or encodes to more/less than 1 byte.
/// - An expression-valued property has invalid DFDL expression syntax.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159)
pub(super) fn resolve_framing(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
    limits: &ResourceLimits,
) -> DFDLResult<FramingProps> {
    // --- 1. Physical representation (DFDL §13.1, inherited, default "text") ---
    // Determines text vs. binary parsing rules and implicit alignment calculation.
    let rep_str = store.resolve_property(parent, "representation", "text");
    let representation = match rep_str {
        // Binary representation: numeric/byte-oriented layout.
        "binary" => Representation::Binary,
        // Text representation: character-encoded layout (default in DFDL).
        "text" => Representation::Text,
        // Reject any representation outside the XSD enumeration [text, binary].
        _ => {
            let msg = alloc::format!(
                "Schema Definition Error: Value '{}' is not facet-valid with respect to enumeration '[text, binary]'. It must be a value from the enumeration. (Invalid representation property: {})",
                rep_str, rep_str
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
        }
    };

    // --- 2. Byte order (DFDL §11.1, inherited, expression-capable, default "bigEndian") ---
    // Track whether byteOrder was explicitly supplied so we can enforce the LSBF + bigEndian rule.
    let bo_opt = store.get_property_or_inherited(PropertyKey::ByteOrder, parent);
    let byte_order_explicit = bo_opt.is_some();
    let bo_str = bo_opt.unwrap_or("bigEndian");
    // Compiles `{ expr }` into an AST or validates a constant literal via `parse_byte_order`.
    let mut byte_order_prop = DfdlProp::parse_with(bo_str, parse_byte_order)?;
    // Use BigEndian as a static placeholder when byteOrder is computed at runtime.
    let mut byte_order = match &byte_order_prop {
        DfdlProp::Constant(bo) => *bo,
        DfdlProp::Expression(_) => ByteOrder::BigEndian,
    };

    // --- 3. Bit order (DFDL §11.1, inherited, default "mostSignificantBitFirst") ---
    let bit_str = store.resolve_property(parent, "bitOrder", "mostSignificantBitFirst");
    let bit_order = match bit_str {
        // Standard MSB-first bit ordering within each byte.
        "mostSignificantBitFirst" => BitOrder::MostSignificantBitFirst,
        // LSB-first bit ordering (requires littleEndian byteOrder if byteOrder is set).
        "leastSignificantBitFirst" => BitOrder::LeastSignificantBitFirst,
        // Reject unknown bitOrder enumeration tokens with a Schema Definition Error.
        _ => {
            let msg = alloc::format!("Invalid bitOrder property: {}", bit_str);
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
        }
    };
    // DFDL §11.3: leastSignificantBitFirst is only valid with littleEndian byteOrder.
    // Reject explicit `bigEndian`; when `byteOrder` was omitted, default the effective
    // byteOrder to `LittleEndian` so an illegal `(BigEndian, LSBF)` state cannot form.
    if bit_order == BitOrder::LeastSignificantBitFirst {
        if byte_order_explicit
            && matches!(byte_order_prop, DfdlProp::Constant(ByteOrder::BigEndian))
        {
            return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: byteOrder 'bigEndian' is not allowed when bitOrder is 'leastSignificantBitFirst'",
            ));
        }
        if !byte_order_explicit {
            byte_order = ByteOrder::LittleEndian;
            byte_order_prop = DfdlProp::Constant(ByteOrder::LittleEndian);
        }
    }

    // --- 4. Character encoding (DFDL §11, inherited, expression-capable, default "UTF-8") ---
    let encoding_raw = store.resolve_property(parent, "encoding", "UTF-8");
    let encoding_prop = DfdlProp::parse_with(encoding_raw, |raw| {
        // Reject empty or whitespace-only encoding literals statically.
        if raw.trim().is_empty() {
            return Err(DFDLError::sde_static(
                dfdl_types::SdeKind::EmptyNonEmptyStringLiteral,
                "Schema Definition Error: Property 'encoding' cannot be empty",
            ));
        }
        // Per GFD-R-P.240 §11 (pp. 79–80), `dfdl:byteOrder` never affects text encodings.
        dfdl_core::encoding::EncodingKind::parse_name(raw).map_err(|_| {
            DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyValue,
                &alloc::format!(
                    "Schema Definition Error: Unsupported encoding: {}. Supported encodings: UTF-8, UTF-16BE, UTF-16LE, UTF-32BE, UTF-32LE, US-ASCII, ISO-8859-1, ISO-8859-13, CP1252, EBCDIC-CP-US",
                    raw
                ),
            )
        })
    })?;
    // Use Utf8 as a static placeholder when encoding is a runtime expression.
    let encoding = match &encoding_prop {
        DfdlProp::Constant(enc) => *enc,
        DfdlProp::Expression(_) => dfdl_core::encoding::EncodingKind::Utf8,
    };

    // --- 5. UTF-16 surrogate handling (DFDL §11.2.1, inherited, default "fixed") ---
    let utf16_width = match store.resolve_property(parent, "utf16Width", "fixed") {
        // Fixed 16-bit code units (UCS-2 semantics; surrogates are not combined).
        "fixed" => crate::ir::Utf16Width::Fixed,
        // Variable width (full UTF-16 surrogate pair decoding/encoding).
        "variable" => crate::ir::Utf16Width::Variable,
        // Any other token violates the utf16Width enumeration.
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'utf16Width'. Must be 'fixed' or 'variable'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
        }
    };

    // --- 6. Encoding error policy (DFDL §11.2.3, inherited, default "replace") ---
    // Track explicit presence separately from the default value for downstream checks.
    let encoding_error_policy_opt =
        store.get_property_or_inherited(PropertyKey::EncodingErrorPolicy, parent);
    let encoding_error_policy_defined = encoding_error_policy_opt.is_some();
    let encoding_error_policy_raw = encoding_error_policy_opt.unwrap_or("replace");
    let encoding_error_policy_error = match encoding_error_policy_raw {
        // Raise a processing error on malformed byte sequences or unmappable characters.
        "error" => true,
        // Substitute U+FFFD / '?' replacement characters on encoding/decoding errors.
        "replace" => false,
        // Reject unsupported encodingErrorPolicy values.
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'encodingErrorPolicy'. Must be 'replace' or 'error'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // --- 7. Output newline sequence (DFDL §11.3, inherited, expression-capable, optional) ---
    let output_new_line = store
        .get_property_or_inherited(PropertyKey::OutputNewLine, parent)
        .map(String::from);
    let output_new_line_prop = if let Some(ref onl) = output_new_line {
        // An explicit empty string is disallowed because outputNewLine must denote 1 or 2 chars.
        if onl.is_empty() {
            return Err(DFDLError::sde_static(dfdl_types::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: dfdl:outputNewLine cannot be empty string (length of string must be 1 character, or 2 characters for CRLF)",
            ));
        }
        // Parse as either a constant literal or a runtime DFDL expression.
        let prop = DfdlProp::parse_str(onl)?;
        // Validate literal outputNewLine values statically; expressions are checked at runtime.
        if let DfdlProp::Constant(ref lit) = prop {
            let tokens = dfdl_core::properties::entity_parser::parse_entity_tokens(lit);
            // DFDL §11.3 forbids raw byte entities (%#rXX;), %NL;, and %ES; inside outputNewLine.
            let has_disallowed_entity = tokens.iter().any(|tok| match tok {
                // Disallow raw byte entities directly parsed as RawByte tokens.
                dfdl_core::properties::entity_parser::RawEntityToken::RawByte { .. } => true,
                // Disallow %NL;, %ES;, and any `#r...` named raw-byte entity variants.
                dfdl_core::properties::entity_parser::RawEntityToken::Named(name) => {
                    matches!(*name, "NL" | "ES") || name.starts_with("#r")
                }
                _ => false,
            });
            // Decode permitted character entities and verify the result is one of the 5 DFDL newlines:
            // CR (\r), LF (\n), CRLF (\r\n), NEL (\u{0085}), or LS (\u{2028}).
            let decoded = dfdl_core::properties::entities::decode_dfdl_character_entities(lit);
            let is_valid = !has_disallowed_entity
                && matches!(
                    decoded.as_str(),
                    "\r" | "\n" | "\r\n" | "\u{0085}" | "\u{2028}"
                );
            if !is_valid {
                return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyValue,
                    &alloc::format!(
                        "Schema Definition Error: Invalid value '{}' for property 'outputNewLine'. Must be %CR;, %LF;, %CR;%LF;, %NEL;, or %LS;.",
                        onl
                    ),
                ));
            }
        }
        Some(prop)
    } else {
        // Leave unset when omitted; runtime defaults to platform/schema newline handling.
        None
    };

    // --- 8. Case-insensitive delimiter/pattern matching (DFDL §11.4, inherited, default "no") ---
    let ignore_case = match store.get_property_or_inherited(PropertyKey::IgnoreCase, parent) {
        Some("yes") => true,
        Some("no") | None => false,
        Some(other) => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'ignoreCase'. Must be 'yes' or 'no'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // --- 9. Alignment units (DFDL §12.1.2, inherited, default "bytes") ---
    let au_str = store.resolve_property(parent, "alignmentUnits", "bytes");
    let alignment_units = match au_str {
        "bytes" => AlignmentUnits::Bytes,
        "bits" => AlignmentUnits::Bits,
        // Reject any value outside the [bits, bytes] enumeration.
        _ => {
            let msg = alloc::format!(
                "Schema Definition Error: Value '{}' is not facet-valid with respect to enumeration '[bits, bytes]'. It must be a value from the enumeration. (Invalid alignmentUnits property: {})",
                au_str, au_str
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
        }
    };

    // --- 10. Alignment boundary (DFDL §12.1.2, inherited, default "1") ---
    let align_str = store.resolve_property(parent, "alignment", "1");
    let mut alignment_is_implicit = false;
    let mut implicit_alignment_bits: usize = 0;
    let alignment = if align_str == "implicit" {
        alignment_is_implicit = true;
        // Text representation aligns to the encoding's mandatory bit boundary; binary defaults to 8 bits.
        let implicit_bits = if representation == Representation::Text {
            dfdl_core::encoding::encoding_mandatory_alignment_bits(encoding)
        } else {
            8
        };
        implicit_alignment_bits = implicit_bits;
        // Convert implicit bit alignment into the active alignmentUnits (rounding up to >= 1 byte).
        // Sub-byte encodings (e.g., 4-bit or 6-bit) clamp up to at least 1 byte in Bytes mode.
        match alignment_units {
            AlignmentUnits::Bytes => implicit_bits.div_ceil(8).max(1),
            AlignmentUnits::Bits => implicit_bits,
        }
    } else {
        // Explicit numeric alignment: must be in [1, 2^30], and a power of 2 when units are Bytes.
        // Per OGF GFD.240 §12.1 (and `ContentFramingProps.tdml::alignmentPacked7BitASCII_05`),
        // `alignmentUnits="bits"` permits any positive integer (e.g., 5 or 6 bits).
        match align_str.trim().parse::<usize>() {
            Ok(v)
                if v > 0
                    && v <= (1 << 30)
                    && (alignment_units != AlignmentUnits::Bytes || v.is_power_of_two()) =>
            {
                v
            }
            // Differentiate error message by alignmentUnits when range or power-of-2 check fails.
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
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            // Non-integer string (and not "implicit").
            _ => {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for property 'alignment'. Must be 'implicit' or a positive integer.",
                    align_str
                );
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        }
    };

    // --- 11. Alignment kind (DFDL §12.1.2, inherited, default "automatic") ---
    let ak_str = store.resolve_property(parent, "alignmentKind", "automatic");
    let alignment_kind = match ak_str {
        // Manual alignment requires the data stream to already sit at the expected boundary.
        "manual" => AlignmentKind::Manual,
        // Automatic alignment skips/inserts fill bits/bytes to reach the alignment boundary.
        "automatic" => AlignmentKind::Automatic,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'alignmentKind'. Must be 'automatic' or 'manual'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // --- 12. Leading skip (DFDL §12.1.3, local only / non-inherited, default 0) ---
    let leading_skip_str = store.get_property("leadingSkip").unwrap_or("0");
    // Reject negative values explicitly before unsigned integer parsing so diagnostics stay uniform.
    let leading_skip = if leading_skip_str.starts_with('-') {
        let msg = alloc::format!("Invalid leadingSkip property: {}", leading_skip_str);
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::InvalidPropertyValue,
            &msg,
        ));
    } else {
        // Parse non-negative skip count in units of `alignment_units`.
        leading_skip_str.parse::<usize>().map_err(|_| {
            DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &alloc::format!("Invalid leadingSkip property: {}", leading_skip_str),
            )
        })?
    };
    // Enforce tunable skip-length resource limit in byte units (rounding bits up to whole bytes).
    let max_skip_limit = limits.max_skip_length_in_bytes;
    let leading_skip_bytes = match alignment_units {
        AlignmentUnits::Bits => leading_skip.div_ceil(8),
        AlignmentUnits::Bytes => leading_skip,
    };
    // Fail early at schema compilation if leadingSkip exceeds the configured byte cap.
    if !limits.check_skip_length(leading_skip_bytes) {
        let msg = alloc::format!(
            "Tunable Limit Exceeded Error: Property leadingSkip ({}) is larger than limit ({})",
            leading_skip_bytes,
            max_skip_limit
        );
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::InvalidPropertyRange,
            &msg,
        ));
    }

    // --- 13. Trailing skip (DFDL §12.1.3, local only / non-inherited, default 0) ---
    let trailing_skip_str = store.get_property("trailingSkip").unwrap_or("0");
    // Reject negative values explicitly before unsigned integer parsing so diagnostics stay uniform.
    let trailing_skip = if trailing_skip_str.starts_with('-') {
        let msg = alloc::format!("Invalid trailingSkip property: {}", trailing_skip_str);
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::InvalidPropertyValue,
            &msg,
        ));
    } else {
        // Parse non-negative skip count in units of `alignment_units`.
        trailing_skip_str.parse::<usize>().map_err(|_| {
            DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &alloc::format!("Invalid trailingSkip property: {}", trailing_skip_str),
            )
        })?
    };
    // Enforce tunable skip-length resource limit in byte units (rounding bits up to whole bytes).
    let trailing_skip_bytes = match alignment_units {
        AlignmentUnits::Bits => trailing_skip.div_ceil(8),
        AlignmentUnits::Bytes => trailing_skip,
    };
    // Fail early at schema compilation if trailingSkip exceeds the configured byte cap.
    if !limits.check_skip_length(trailing_skip_bytes) {
        let msg = alloc::format!(
            "Tunable Limit Exceeded Error: Property trailingSkip ({}) is larger than limit ({})",
            trailing_skip_bytes,
            max_skip_limit
        );
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::InvalidPropertyRange,
            &msg,
        ));
    }

    // --- 14. Fill byte for alignment/skip padding (DFDL §12.1.3, inherited, optional) ---
    let fill_byte_raw = store.get_property_or_inherited(PropertyKey::FillByte, parent);
    let fill_byte_defined = fill_byte_raw.is_some();
    let fill_byte = if let Some(fb) = fill_byte_raw {
        // An explicit empty fillByte attribute cannot represent a byte or character.
        if fb.is_empty() {
            return Err(DFDLError::sde_static(
                dfdl_types::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: fillByte property cannot be empty",
            ));
        }
        // Validate DFDL entity syntax before splitting into raw byte vs character tokens.
        dfdl_core::properties::entities::validate_dfdl_property_entities("fillByte", fb)?;
        let tokens = dfdl_core::properties::entity_parser::parse_entity_tokens(fb);
        // Fast path: a single raw byte entity such as `%#r00;` specifies the byte value directly.
        if let [dfdl_core::properties::entity_parser::RawEntityToken::RawByte { byte, .. }] =
            tokens.as_slice()
        {
            *byte
        } else {
            // Character path: must decode to exactly one Unicode scalar value.
            let decoded = dfdl_core::properties::entities::decode_dfdl_character_entities(fb);
            if decoded.chars().count() != 1 {
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &alloc::format!(
                        "Schema Definition Error: fillByte '{}' must be 1 character or byte",
                        fb
                    ),
                ));
            }
            // When encoding is dynamic, defer byte encoding of fillByte to runtime (`0` placeholder).
            if encoding_prop.is_expression() {
                0
            } else {
                // Sub-byte encodings (e.g., 4-bit/6-bit) cannot define a single-byte character fillByte.
                if encoding.is_sub_byte() {
                    return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax,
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
                    // Encode the single character and verify it occupies exactly 1 byte in `encoding`.
                    let encoded = encoding
                        .try_encode_text_string(&decoded)
                        .map_err(dfdl_core::encoding::encoding_error_to_dfdl)?;
                    if encoded.len() != 1 {
                        return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyValue,
                            &alloc::format!(
                                "Schema Definition Error: fillByte must be a single-byte character for encoding '{}', but '{}' takes {} bytes",
                                encoding.as_str(),
                                decoded,
                                encoded.len()
                            ),
                        ));
                    }
                    // Extract the verified single byte (fallback 0 is unreachable given len == 1).
                    encoded.first().copied().unwrap_or(0)
                }
            }
        }
    } else {
        // Default fill byte sentinel when `dfdl:fillByte` is omitted (also tracked via `fill_byte_defined`).
        0
    };

    // --- 15. Delimiters (DFDL §12.2, local only / non-inherited, expression-capable) ---
    // Preserves explicit empty strings (`""`) as `Some(Constant(""))` via `parse_optional_prop_str`.
    let initiator_raw = store.get_property("initiator");
    let initiator_prop = super::parse_optional_prop_str(initiator_raw)?;
    let terminator_raw = store.get_property("terminator");
    let terminator_prop = super::parse_optional_prop_str(terminator_raw)?;

    // --- 16. Document final terminator policy (DFDL §12.2, inherited, default "no") ---
    let document_final_terminator_can_be_missing = match store
        .get_property_or_inherited(PropertyKey::DocumentFinalTerminatorCanBeMissing, parent)
    {
        // Allows EOF to satisfy the outermost document terminator when "yes".
        Some("yes") => true,
        // Requires the final terminator to be present in the data stream (default).
        Some("no") | None => false,
        Some(other) => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'documentFinalTerminatorCanBeMissing'. Must be 'yes' or 'no'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // --- 17. Empty value delimiter policy (DFDL §12.2, inherited, default "both") ---
    let empty_value_delimiter_policy = match store
        .get_property_or_inherited(PropertyKey::EmptyValueDelimiterPolicy, parent)
    {
        // Trim surrounding whitespace before matching policy enumeration variants.
        Some(raw) => match raw.trim() {
            // Neither initiator nor terminator required for empty representation.
            "none" => EmptyValueDelimiterPolicy::None,
            // Only initiator is required for an empty representation.
            "initiator" => EmptyValueDelimiterPolicy::Initiator,
            // Only terminator is required for an empty representation.
            "terminator" => EmptyValueDelimiterPolicy::Terminator,
            // Both initiator and terminator (if defined) are required.
            "both" => EmptyValueDelimiterPolicy::Both,
            other => {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for property 'emptyValueDelimiterPolicy'. Must be 'none', 'initiator', 'terminator', or 'both'.",
                    other
                );
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        },
        // Default DFDL policy when omitted is `Both`.
        None => EmptyValueDelimiterPolicy::Both,
    };

    // --- 18. Empty element parse policy (DFDL §9.4, inherited, default "treatAsEmpty") ---
    let empty_element_parse_policy = match store.resolve_property(
        parent,
        "emptyElementParsePolicy",
        "treatAsEmpty",
    ) {
        // Empty representation for a required/optional simple element is treated as missing/absent.
        "treatAsAbsent" => EmptyElementParsePolicy::TreatAsAbsent,
        // Empty representation yields an empty string/default value in the Infoset (default).
        "treatAsEmpty" => EmptyElementParsePolicy::TreatAsEmpty,
        other => {
            let msg = alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for property 'emptyElementParsePolicy'. Must be 'treatAsEmpty' or 'treatAsAbsent'.",
                    other
                );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // --- 19. Assemble intermediate FramingProps, deriving bit-width metadata from `encoding` ---
    // Note: `encoding_char_bits` and `encoding_unit_bits` reflect the static `encoding` (or `Utf8`
    // placeholder when `encoding_prop` is a runtime expression); `fill_byte_raw` preserves the
    // unparsed literal for deferred runtime diagnostics.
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

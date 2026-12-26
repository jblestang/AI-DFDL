//! Post-resolution validation of binary numbers, IEEE-754 floats, and packed/BCD decimals.
//!
//! # Architecture Role
//!
//! This module is the first sub-pass invoked by
//! `SchemaCompiler::validate_binary_and_text_resolved` during element lowering. Once property
//! scoping (`dfdl:ref`, base types, enclosing group defaults) and `ResolvedProperties`
//! materialization have completed, it verifies static representation invariants for elements
//! whose `dfdl:representation` is `Representation::Binary` and whose lowered type is a
//! `CompiledType::Simple`.
//!
//! Validation is partitioned into three distinct checks:
//! 1. **Binary IEEE-754 floating-point** (`xs:float`, `xs:double`): forbids runtime length
//!    expressions and enforces exact 32-bit / 64-bit widths when `lengthKind="explicit"`.
//! 2. **Packed / BCD / IBM-4690 binary decimals** (`binary_number_rep != Binary`): enforces the
//!    `bcd` unsigned/decimal type allowlist, validates `dfdl:binaryPackedSignCodes` for `packed`,
//!    and checks nibble-aligned lengths and bit alignments for non-`inputValueCalc` elements.
//! 3. **Twos-complement binary integers** (`binary_number_rep == Binary`): enforces minimum and
//!    type-specific maximum bit widths (`[1, 8/16/32/64]` unsigned, `[2, 8/16/32/64]` signed
//!    with configurable 1-bit signed warning vs. error behavior).
//!
//! # Key Invariants
//!
//! - All checks assume `elem_scope` and `resolved_props` reflect fully resolved, inherited
//!   `dfdl:*` properties for the element being lowered.
//! - `resolved_props` is accepted as `&mut ResolvedProperties` for pass signature uniformity
//!   across `repr_checks` submodules; this module inspects properties without mutating them.
//! - Bit-length conversions map `LengthUnits::Bits` directly (`1:1`) and scale both
//!   `LengthUnits::Bytes` and `LengthUnits::Characters` by `8` using saturating multiplication.
//! - Arbitrary-precision `xs:integer` and `xs:nonNegativeInteger` are excluded from the
//!   fixed-width bit-length ceiling in Pass 3 (unlike fixed 8/16/32/64-bit types), while
//!   `xs:nonNegativeInteger` and `xs:decimal` are explicitly permitted under BCD in Pass 2.
//! - Fatal violations fail fast with `DFDLErrorKind::SchemaDefinition`; non-fatal 1-bit signed
//!   integer diagnostics are appended to `warnings` when permitted by compiler tunables.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors)
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Alignment and `alignmentUnits`)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`lengthKind`, `length`, and `lengthUnits`)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Properties specific to binary numbers)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`binaryNumberRep` and `binaryPackedSignCodes`)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary float representation)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Packed decimal representation)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (BCD representation)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in numeric datatypes)

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_hir::ir::{CompiledType, ResolvedProperties};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

/// Validates that `dfdl:binaryPackedSignCodes` is defined and holds valid sign nibbles.
///
/// Packed decimal elements (`binaryNumberRep="packed"`) require a 4-token whitespace-separated
/// nibble specification (`positive negative unsigned zero`) so the runtime codec knows which
/// trailing hex nibbles represent sign and zero conditions. Missing or malformed sign-code
/// properties must be rejected during schema compilation rather than deferred to parse/unparse.
///
/// # Arguments
///
/// * `elem_scope` - Lexical `PropertyScope` chain for the lowered element, searched from most
///   specific (element/type properties) out to the enclosing format defaults.
///
/// # Returns
///
/// Returns `Ok(())` when `PropertyKey::BinaryPackedSignCodes` resolves to a valid four-nibble
/// specification recognized by `dfdl_core::util::parse_packed_sign_codes`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `dfdl:binaryPackedSignCodes` is absent from
/// `elem_scope` or if `dfdl_core::util::parse_packed_sign_codes` rejects the nibble tokens
/// (wrong token count or disallowed nibble letters).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:binaryPackedSignCodes` syntax and valid nibble sets)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Packed decimal sign nibble semantics)
pub(super) fn validate_binary_packed_sign_codes(
    elem_scope: &dfdl_hir::properties::PropertyScope<'_>,
) -> DFDLResult<()> {
    // Require `dfdl:binaryPackedSignCodes` to be defined somewhere in the element's property scope.
    let Some(sign_codes) = elem_scope.get_property(PropertyKey::BinaryPackedSignCodes) else {
        return Err(DFDLError::sde_static(
            dfdl_core::SdeKind::General,
            "Schema Definition Error: Property binaryPackedSignCodes is not defined",
        ));
    };
    // Validate the 4-token nibble tuple `(positive, negative, unsigned, zero)` and discard the parsed nibbles.
    let _ = dfdl_core::util::parse_packed_sign_codes(Some(sign_codes))?;
    Ok(())
}

impl SchemaCompiler<'_> {
    /// Validates post-resolution binary numeric constraints on a lowered element.
    ///
    /// Inspects `resolved_props` and `args.compiled_type` when `representation == Binary` and the
    /// element has a simple type, enforcing three spec-governed rule sets:
    /// 1. **Floating-point widths** (`xs:float` / `xs:double`): disallows runtime `dfdl:length`
    ///    expressions and checks that explicit bit lengths equal `32` (`Float`) or `64` (`Double`).
    /// 2. **Non-`Binary` binary number representations** (`Bcd`, `Packed`, `Ibm4690Packed`): checks
    ///    that `bcd` uses only unsigned integers or `xs:decimal`, validates `binaryPackedSignCodes`
    ///    for `packed`, and (unless `inputValueCalc` is present) rejects `lengthKind="implicit"`,
    ///    zero or non-nibble-multiple bit lengths, zero explicit lengths, and non-nibble-multiple
    ///    bit alignments.
    /// 3. **Binary integer bit ranges** (`BinaryNumberRep::Binary`): for fixed-width signed and
    ///    unsigned XSD integers with `lengthKind="explicit"` and a statically known length (either
    ///    `resolved_props.length` or a constant literal/expression in `length_expr_str()`),
    ///    enforces `[1, max_bits]` for unsigned integers and `[2, max_bits]` for signed integers,
    ///    respecting `self.disallow_signed_integer_length_1bit` for 1-bit signed integers.
    ///
    /// # Arguments
    ///
    /// * `elem` - Element AST node supplying `elem.name.local_name` and local `elem.type_name`
    ///   for error and warning diagnostics.
    /// * `args` - Bundled `ResolvedValidationArgs` providing `target_global`, `elem_scope`, and
    ///   `compiled_type`.
    /// * `resolved_props` - Resolved IR properties for the element (read-only in this pass).
    /// * `warnings` - Accumulator for non-fatal compiler warnings (receives a warning for 1-bit
    ///   signed binary integers when `self.disallow_signed_integer_length_1bit` is `false`).
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when all applicable binary numeric checks pass or when the element is
    /// complex or non-binary.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on the first violated float length, packed/BCD
    /// type or framing rule, missing/invalid sign codes, or out-of-range binary integer bit width.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors)
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Bit alignment requirements)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Explicit and implicit length rules)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numeric properties and bit limits)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Twos-complement integer bit-length constraints)
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary IEEE-754 float/double widths)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Packed decimal rules)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (BCD allowed types and nibble rules)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in integer and float types)
    pub(super) fn validate_binary_numbers_resolved(
        &self,
        elem: &XsdElement,
        args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
        resolved_props: &mut ResolvedProperties,
        warnings: &mut Vec<alloc::string::String>,
    ) -> DFDLResult<()> {
        // Extract only the lowered target/scope/type fields needed by binary validation.
        let crate::compiler::lower::element::ResolvedValidationArgs {
            target_global,
            elem_scope,
            compiled_type,
            ..
        } = *args;
        // Pass 1: Binary IEEE-754 floating-point invariants (`xs:float` = 32 bits, `xs:double` = 64 bits).
        if resolved_props.representation == dfdl_sir::types::Representation::Binary {
            if let CompiledType::Simple(ref st) = compiled_type {
                // Binary floating-point types have fixed IEEE-754 widths and cannot use runtime length expressions.
                if (*st == dfdl_core::infoset::DfdlSimpleType::Float
                    || *st == dfdl_core::infoset::DfdlSimpleType::Double)
                    && resolved_props.length_expr_str().is_some()
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: The element '{}' has type '{:?}' with representation='binary'. Floating point binary numbers may not have runtime-specified lengths",
                        elem.name.local_name,
                        st
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                }
                // Under `lengthKind="explicit"`, convert static length to bits and verify IEEE-754 precision widths.
                if resolved_props.length_kind == dfdl_sir::types::LengthKind::Explicit {
                    if let Some(explicit_len) = resolved_props.length {
                        // Scale `Bytes` and `Characters` by 8 bits using saturation to prevent `usize` overflow.
                        let bits = match resolved_props.length_units {
                            dfdl_sir::types::LengthUnits::Bits => explicit_len,
                            dfdl_sir::types::LengthUnits::Bytes
                            | dfdl_sir::types::LengthUnits::Characters => {
                                explicit_len.saturating_mul(8)
                            }
                        };
                        // `xs:float` requires exactly 32 bits (4 bytes).
                        if *st == dfdl_core::infoset::DfdlSimpleType::Float && bits != 32 {
                            let msg = alloc::format!(
                                "Schema Definition Error: binary xs:float must be 32 bits. Length in bits was {} on element '{}'",
                                bits,
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::IncompatiblePropertyForType,
                                &msg,
                            ));
                        }
                        // `xs:double` requires exactly 64 bits (8 bytes).
                        if *st == dfdl_core::infoset::DfdlSimpleType::Double && bits != 64 {
                            let msg = alloc::format!(
                                "Schema Definition Error: binary xs:double must be 64 bits. Length in bits was {} on element '{}'",
                                bits,
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::IncompatiblePropertyForType,
                                &msg,
                            ));
                        }
                    }
                }
            }
        }

        // Pass 2: Packed / BCD / IBM-4690 binary decimal invariants (`binary_number_rep != Binary`).
        if resolved_props.representation == dfdl_sir::types::Representation::Binary
            && resolved_props.binary_number_rep != dfdl_sir::types::BinaryNumberRep::Binary
        {
            if let CompiledType::Simple(ref st) = compiled_type {
                // Only non-floating numeric simple types are governed by packed/BCD digit rules.
                if st.is_numeric()
                    && !matches!(
                        st,
                        dfdl_core::infoset::DfdlSimpleType::Float
                            | dfdl_core::infoset::DfdlSimpleType::Double
                    )
                {
                    // BCD has no sign nibble, so only unsigned integer types and `xs:decimal` are permitted.
                    if resolved_props.binary_number_rep == dfdl_sir::types::BinaryNumberRep::Bcd {
                        // Signed types (`xs:byte`, `xs:short`, `xs:int`, `xs:long`, `xs:integer`) cannot use BCD.
                        match st {
                            dfdl_core::infoset::DfdlSimpleType::Decimal
                            | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => {}
                            _ => {
                                // Emit a diagnostic identifying both the disallowed XSD type and element name.
                                let msg = alloc::format!(
                                    "Schema Definition Error: Type '{:?}' is not an allowed type for bcd on element '{}'",
                                    st,
                                    elem.name.local_name
                                );
                                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                            }
                        }
                    } else if resolved_props.binary_number_rep
                        == dfdl_sir::types::BinaryNumberRep::Packed
                    {
                        // Standard packed decimal requires valid `dfdl:binaryPackedSignCodes` in scope;
                        // `Ibm4690Packed` uses fixed sign conventions and does not read that property.
                        validate_binary_packed_sign_codes(elem_scope)?;
                    }

                    // Framing, length, and alignment checks apply only to physical elements (not `inputValueCalc`).
                    if resolved_props.input_value_calc_prop.is_none() {
                        // Packed/BCD formats lack a fixed default width, so `lengthKind="implicit"` is illegal.
                        if resolved_props.length_kind == dfdl_sir::types::LengthKind::Implicit {
                            let msg = alloc::format!(
                                "Schema Definition Error: lengthKind='implicit' is not allowed with packed binary formats on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }

                        // Dynamic/runtime length expressions cannot be statically checked; skip when `None`.
                        if resolved_props.length_units == dfdl_sir::types::LengthUnits::Bits {
                            if let Some(len) = resolved_props.length {
                                // A 0-bit packed/BCD field cannot contain any digits or trailing sign nibble.
                                if len == 0 {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: Parse Error: The given length in bits 0 out of range (must be greater than 0) when using packed binary formats on element '{}'",
                                        elem.name.local_name
                                    );
                                    return Err(DFDLError::sde(
                                        dfdl_core::SdeKind::InvalidPropertyRange,
                                        &msg,
                                    ));
                                }
                                // Reject bit counts that are not an integer number of 4-bit BCD/packed nibbles.
                                if len % 4 != 0 {
                                    let msg = alloc::format!(
                                        "Schema Definition Error: The given length ({}) must be a multiple of 4 when using packed binary formats on element '{}'",
                                        len,
                                        elem.name.local_name
                                    );
                                    return Err(DFDLError::sde(
                                        dfdl_core::SdeKind::InvalidPropertyValue,
                                        &msg,
                                    ));
                                }
                            }
                        } else if resolved_props.length_kind
                            == dfdl_sir::types::LengthKind::Explicit
                            && resolved_props.length == Some(0)
                        {
                            // Non-bit units (`Bytes`/`Characters`) are automatically multiples of 4 bits, but `0` is still invalid.
                            let msg = alloc::format!(
                                "Schema Definition Error: Explicit length 0 is out of range for packed binary number on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyRange,
                                &msg,
                            ));
                        }

                        // Byte/character-aligned elements already satisfy 4-bit alignment since 1 byte = 8 bits.
                        // Bit-unit alignment for packed/BCD elements must fall on a 4-bit nibble boundary.
                        if resolved_props.alignment_units == dfdl_sir::types::AlignmentUnits::Bits
                            && !resolved_props.alignment.is_multiple_of(4)
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: The given alignment ({}) must be a multiple of 4 on element '{}'",
                                resolved_props.alignment,
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                }
            }
        }

        // Pass 3: Twos-complement fixed-width binary integer bit-length checks (`binary_number_rep == Binary`).
        if resolved_props.representation == dfdl_sir::types::Representation::Binary
            && resolved_props.binary_number_rep == dfdl_sir::types::BinaryNumberRep::Binary
        {
            if let CompiledType::Simple(ref st) = compiled_type {
                // Classify fixed-width signed vs. unsigned XSD integer types (arbitrary-precision `Integer` is excluded).
                let (is_signed_int, is_unsigned_int) = match st {
                    dfdl_core::infoset::DfdlSimpleType::Byte
                    | dfdl_core::infoset::DfdlSimpleType::Short
                    | dfdl_core::infoset::DfdlSimpleType::Int
                    | dfdl_core::infoset::DfdlSimpleType::Long => (true, false),
                    dfdl_core::infoset::DfdlSimpleType::UnsignedByte
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedLong => (false, true),
                    _ => (false, false),
                };

                // Only statically explicit lengths can be validated against per-type bit-width bounds at compile time.
                if (is_signed_int || is_unsigned_int)
                    && resolved_props.length_kind == dfdl_sir::types::LengthKind::Explicit
                {
                    // Prefer the pre-resolved integer `length`; otherwise extract a constant integer literal
                    // or trivial `{N}` expression from `length_expr_str()`.
                    let const_len = resolved_props.length.or_else(|| {
                        resolved_props.length_expr_str().and_then(|expr| {
                            let inner = match dfdl_core::expr::PropertySyntax::parse(expr) {
                                // Constant DFDL expression `{ N }`: unwrap braces to test for an integer literal.
                                dfdl_core::expr::PropertySyntax::Expression(body) => body,
                                // Raw literal string: trim surrounding XML whitespace before parsing.
                                dfdl_core::expr::PropertySyntax::Literal(lit) => lit.trim(),
                                // Malformed/unterminated `{...` expressions are diagnosed by expression parsing, not here.
                                dfdl_core::expr::PropertySyntax::UnterminatedExpression(_) => {
                                    return None;
                                }
                            };
                            // Non-constant XPath expressions (e.g. `{ ../len }`) yield `None` and bypass static bounds.
                            inner.parse::<usize>().ok()
                        })
                    });

                    if let Some(len) = const_len {
                        // Convert the resolved length to bits (`Bytes` and `Characters` both denote 8-bit units).
                        let bit_len = match resolved_props.length_units {
                            dfdl_sir::types::LengthUnits::Bits => len,
                            dfdl_sir::types::LengthUnits::Bytes
                            | dfdl_sir::types::LengthUnits::Characters => len.saturating_mul(8),
                        };
                        // Unsigned binary integers require at least 1 bit (`0` bits cannot represent a number).
                        if is_unsigned_int && bit_len == 0 {
                            let msg = alloc::format!(
                                "Schema Definition Error: unsigned binary integer: minimum length is 1 bit(s), but {} out of range on element '{}'",
                                bit_len, elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyRange,
                                &msg,
                            ));
                        }
                        // Signed binary integers require >= 2 bits (1 sign bit + magnitude), unless 1-bit signed
                        // integers are downgraded to warnings via compiler tunable (`bit_len == 0` always errors).
                        if is_signed_int
                            && bit_len < 2
                            && (bit_len == 0 || self.disallow_signed_integer_length_1bit)
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: signed binary integer: minimum length is 2 bit(s), but {} out of range on element '{}'",
                                bit_len, elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyRange,
                                &msg,
                            ));
                        }
                        // When 1-bit signed integers are tolerated by configuration, emit a compatibility warning instead.
                        if is_signed_int
                            && bit_len == 1
                            && !self.disallow_signed_integer_length_1bit
                        {
                            warnings.push(alloc::format!(
                                "Schema Definition Warning: signed binary integer: minimum length is 2 bit(s), {} out of range on element '{}'",
                                bit_len, elem.name.local_name
                            ));
                        }

                        // Map each fixed-width XSD integer type to its inclusive `[min_bits, max_bits]` ceiling;
                        // `(0, 0)` acts as a sentinel disabling the upper bound for any unexpected variant.
                        let (min_bits, max_bits) = match st {
                            dfdl_core::infoset::DfdlSimpleType::Byte
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedByte => (1, 8),
                            dfdl_core::infoset::DfdlSimpleType::Short
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedShort => (1, 16),
                            dfdl_core::infoset::DfdlSimpleType::Int
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedInt => (1, 32),
                            dfdl_core::infoset::DfdlSimpleType::Long
                            | dfdl_core::infoset::DfdlSimpleType::UnsignedLong => (1, 64),
                            _ => (0, 0),
                        };
                        // Reject explicit widths exceeding the host XSD integer type capacity (or below `min_bits`).
                        if max_bits > 0 && (bit_len < min_bits || bit_len > max_bits) {
                            // Prefer the global target's declared `type` name on element refs, falling back to `elem.type_name`.
                            let declared_type = target_global
                                .and_then(|g| g.type_name.as_deref())
                                .or(elem.type_name.as_deref());
                            let msg = match declared_type {
                                // Include the declared QName when available (named or built-in type reference).
                                Some(tn) => alloc::format!(
                                    "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {:?} on element '{}' (type '{}')",
                                    bit_len, min_bits, max_bits, st, elem.name.local_name, tn
                                ),
                                // Anonymous inline `<xs:simpleType>` elements have no declared `type` QName.
                                None => alloc::format!(
                                    "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {:?} on element '{}'",
                                    bit_len, min_bits, max_bits, st, elem.name.local_name
                                ),
                            };
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyRange,
                                &msg,
                            ));
                        }
                    }
                }
            }
        }

        // All applicable binary numeric, float, packed, and BCD checks succeeded.
        Ok(())
    }
}

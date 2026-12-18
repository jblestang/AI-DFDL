//! Shared physical codec classification (`PhysicalCodecPlan`) for Parser, Unparser, and JIT.
//!
//! Translates `ResolvedProperties` and `DfdlSimpleType` once during schema lowering into an
//! exhaustive, backend-agnostic enum (`PhysicalCodecPlan`) that drives `ParserEngine`,
//! `UnparserEngine`, and `dfdl-jit` without duplicating DFDL property-decoding logic.
//!
//! # Architectural Role
//!
//! In the Semantic IR (`schema::semantic`) pipeline, schema compilation separates property
//! resolution from execution:
//! 1. Property classification runs via `PhysicalCodecPlan::from_simple_type` (or the narrower
//!    `from_wire_simple_type`, `from_binary_simple_type`, and `from_text_simple_type` entry points).
//!    Dynamic DFDL expressions are initially marked `RuntimeValue::Dynamic(None)`.
//! 2. Expression lowering populates a `TermExprPlan`, after which
//!    `PhysicalCodecPlan::bind_expr_ids` links each `Dynamic` slot to its concrete `ExprId`.
//! 3. Execution backends pattern-match directly on `PhysicalCodecPlan` instead of re-evaluating
//!    `dfdl:representation`, `dfdl:lengthKind`, `dfdl:binaryNumberRep`, or `dfdl:encoding` rules
//!    on every element occurrence.
//!
//! # Key Invariants
//!
//! - **Mandatory representation overrides**: Per DFDL 1.0 §12.3 and §13.7, `xs:string` forces
//!   `Representation::Text` and `xs:hexBinary` forces `Representation::Binary` during standard
//!   element lowering (`from_wire_simple_type`), regardless of inherited `dfdl:representation`.
//! - **Enumeration indirection**: Elements carrying `dfdlx:repType` / `rep_simple_type` and
//!   non-empty `rep_values` are wrapped in `PhysicalCodecPlan::RepType`, preserving both the
//!   logical infoset type and the underlying wire codec plan.
//! - **Checked bit-width arithmetic**: Static bit lengths are computed in bits (`usize`) using
//!   `checked_mul` to guard against `usize` overflow; expressions, variable-width encodings, and
//!   runtime-delimited lengths yield `None` (or `dynamic_length = true`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Encoding, byte order, bit order)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length properties and `lengthKind`)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple-type physical representations)

extern crate alloc;
use alloc::boxed::Box;

use super::expr_plan::{RuntimeValue, TermExprPlan};
use crate::encoding::EncodingKind;
use crate::infoset::DfdlSimpleType;
use crate::io::traits::{BitOrder, ByteOrder};
use crate::schema::ir::{
    BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, BinaryNumberRep, DfdlProp, LengthKind,
    LengthUnits, Representation, ResolvedProperties, TextNumberRep, TextPadKind, TextTrimKind,
};
use crate::util::{effective_binary_signed, effective_virtual_point, is_binary_number_type};

/// Pre-classified codec plan for a simple-typed schema element (or dynamic binary fallback).
///
/// Uses `RuntimeValue<T>` so static constants and `ExprId`-bound dynamic expressions share one
/// compact representation across `ParserEngine`, `UnparserEngine`, and `dfdl-jit` without
/// duplicating AST allocations.
///
/// Variants are partitioned into binary codecs (`Binary*`), text codecs (`Text*`), and the
/// `dfdlx:repType` wrapper (`RepType`), which delegates wire I/O to an inner boxed
/// `PhysicalCodecPlan`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation`)
/// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple type physical representations)
#[derive(Debug, Clone, PartialEq)]
pub enum PhysicalCodecPlan {
    /// Two's-complement or unsigned binary integer (`xs:byte`..`xs:unsignedLong`).
    ///
    /// Covers all fixed-width XSD integer types when `dfdl:binaryNumberRep="binary"`. When
    /// `explicit_bits` is `None` and `dynamic_length` is `false` (`lengthKind="implicit"`),
    /// backends read or write `implicit_bits` (`8`, `16`, `32`, or `64` bits).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`dfdl:binaryNumberRep="binary"`)
    BinaryStandardInt {
        /// Underlying XSD/DFDL scalar simple type (`Byte`..`UnsignedLong`).
        simple_type: DfdlSimpleType,
        /// `true` for signed two's complement, `false` for unsigned binary integer.
        signed: bool,
        /// Natural DFDL implicit bit width (`8`, `16`, `32`, or `64` bits).
        implicit_bits: u8,
        /// Constant explicit bit length in bits if `lengthKind="explicit"` with static `length`
        /// measured in `bits` or `bytes`, else `None`.
        explicit_bits: Option<usize>,
        /// `true` when bit length must be resolved dynamically at runtime (`{ expr }`, `prefixed`,
        /// `delimited`, `endOfParent`, `pattern`, or `expression`).
        dynamic_length: bool,
        /// Static or expression-driven byte order (`BigEndian` or `LittleEndian`).
        byte_order: RuntimeValue<ByteOrder>,
        /// Effective bit order within bytes (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
        bit_order: BitOrder,
    },
    /// Arbitrary-precision binary integer or virtual-decimal number (`xs:decimal`, `xs:integer`,
    /// `xs:nonNegativeInteger`).
    ///
    /// Used when `dfdl:binaryNumberRep="binary"` for unbounded integer or decimal types that do
    /// not have a fixed 8/16/32/64-bit implicit width.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`dfdl:decimalSigned`, `dfdl:binaryDecimalVirtualPoint`)
    BinaryDecimalOrBigInt {
        /// Underlying XSD/DFDL scalar simple type (`Decimal`, `Integer`, or `NonNegativeInteger`).
        simple_type: DfdlSimpleType,
        /// Effective signedness (`dfdl:decimalSigned` for `xs:decimal`, `true` for `xs:integer`,
        /// `false` for `xs:nonNegativeInteger`).
        signed: bool,
        /// Effective `dfdl:binaryDecimalVirtualPoint` base-10 scale exponent (always `0` for integer
        /// subtypes; signed exponent only for `xs:decimal`).
        virtual_point: i32,
        /// Constant explicit bit length in bits if statically known, else `None`.
        explicit_bits: Option<usize>,
        /// `true` when bit length is determined at runtime or via non-static length kinds.
        dynamic_length: bool,
        /// Static or expression-driven byte order.
        byte_order: RuntimeValue<ByteOrder>,
        /// Effective bit order within bytes.
        bit_order: BitOrder,
    },
    /// Packed decimal binary integer or decimal (`dfdl:binaryNumberRep="packed"` or `"ibm4690Packed"`).
    ///
    /// Encodes two decimal digits per byte in nibbles with a sign nibble (standard IBM packed)
    /// or IBM 4690 packed-decimal rules.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`packed` and `ibm4690Packed`)
    BinaryPacked {
        /// Underlying XSD/DFDL scalar simple type.
        simple_type: DfdlSimpleType,
        /// `true` for IBM 4690 packed decimal; `false` for standard IBM packed decimal.
        ibm4690: bool,
        /// Effective signedness derived from `simple_type` and `dfdl:decimalSigned`.
        signed: bool,
        /// Effective `dfdl:binaryDecimalVirtualPoint` scale exponent (`0` for non-decimals).
        virtual_point: i32,
    },
    /// Binary Coded Decimal (`dfdl:binaryNumberRep="bcd"`).
    ///
    /// Encodes unsigned base-10 digits with one decimal digit per 4-bit nibble.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`bcd`)
    BinaryBcd {
        /// Underlying XSD/DFDL scalar simple type.
        simple_type: DfdlSimpleType,
        /// Effective `dfdl:binaryDecimalVirtualPoint` scale exponent (`0` for non-decimals).
        virtual_point: i32,
    },
    /// Binary floating-point scalar (`xs:float` or `xs:double`).
    ///
    /// Supports both IEEE 754 (`ieee`) and IBM System/390 hexadecimal (`ibm390Hex`) binary
    /// floating-point layouts, including runtime-evaluated `dfdl:binaryFloatRep`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
    BinaryFloat {
        /// `false` for 32-bit `xs:float`, `true` for 64-bit `xs:double`.
        is_double: bool,
        /// Static or expression-driven `dfdl:binaryFloatRep` (`ieee` vs `ibm390Hex`).
        float_rep: RuntimeValue<BinaryFloatRep>,
        /// Constant explicit bit length in bits if statically known, else `None`.
        explicit_bits: Option<usize>,
        /// `true` when bit length is determined at runtime.
        dynamic_length: bool,
        /// Static or expression-driven byte order.
        byte_order: RuntimeValue<ByteOrder>,
        /// Effective bit order within bytes.
        bit_order: BitOrder,
    },
    /// Binary boolean scalar (`xs:boolean`).
    ///
    /// Compares or emits integer bit patterns against `dfdl:binaryBooleanTrueRep` and
    /// `dfdl:binaryBooleanFalseRep`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`dfdl:binaryBooleanTrueRep`, `dfdl:binaryBooleanFalseRep`)
    BinaryBoolean {
        /// True-value wire representation (`dfdl:binaryBooleanTrueRep`).
        true_rep: BinaryBooleanRep,
        /// False-value wire representation (`dfdl:binaryBooleanFalseRep`).
        false_rep: BinaryBooleanRep,
        /// Constant explicit bit length in bits if statically known, else `None`.
        explicit_bits: Option<usize>,
        /// `true` when bit length is determined at runtime.
        dynamic_length: bool,
        /// Static or expression-driven byte order.
        byte_order: RuntimeValue<ByteOrder>,
        /// Effective bit order within bytes.
        bit_order: BitOrder,
    },
    /// Raw opaque binary octets (`xs:hexBinary`).
    ///
    /// Transfers raw bytes without character decoding or numeric interpretation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`xs:hexBinary`)
    BinaryHex {
        /// Constant explicit bit length in bits if statically known, else `None`.
        explicit_bits: Option<usize>,
        /// `true` when length must be resolved dynamically or delimited at runtime.
        dynamic_length: bool,
        /// Static or expression-driven byte order.
        byte_order: RuntimeValue<ByteOrder>,
    },
    /// Binary calendar value (`xs:date`, `xs:time`, `xs:dateTime`).
    ///
    /// Interprets epoch-offset seconds/milliseconds or packed/BCD timestamp digits according
    /// to `dfdl:binaryCalendarRep`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (`dfdl:binaryCalendarRep`)
    BinaryCalendar {
        /// Calendar simple type (`Date`, `Time`, or `DateTime`).
        simple_type: DfdlSimpleType,
        /// `dfdl:binaryCalendarRep` mode (`binarySeconds`, `binaryMilliseconds`, `packed`, `bcd`,
        /// or `ibm4690Packed`).
        rep: BinaryCalendarRep,
    },
    /// Explicit binary-mode string carrier (`xs:string` when binary codec is invoked directly).
    ///
    /// Standard schema lowering forces `xs:string` into `TextString`; this variant exists only
    /// when `from_binary_simple_type` is invoked directly for binary-string test or runtime paths.
    BinaryString {
        /// Constant explicit bit length in bits if statically known, else `None`.
        explicit_bits: Option<usize>,
    },
    /// Text-represented `xs:string` scalar.
    ///
    /// Carries precomputed length metadata and the `is_plain_raw_text` eligibility flag so JIT
    /// and fast-path decoders can copy fixed raw ASCII or byte/bit-measured UTF-8 directly.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (String properties)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`textTrimKind`, `textPadKind`, `truncateSpecifiedLengthString`)
    TextString {
        /// Static or expression-driven character encoding.
        encoding: RuntimeValue<EncodingKind>,
        /// Length determination mode (`dfdl:lengthKind`).
        length_kind: LengthKind,
        /// Declared `dfdl:lengthUnits` (`Bits`, `Bytes`, or `Characters`).
        length_units: LengthUnits,
        /// Fixed length in bits for statically bounded fixed strings (`Explicit` or exact
        /// `Implicit` facets), else `None`.
        fixed_bit_length: Option<usize>,
        /// `true` when `xs:string` uses static ASCII or non-character-unit UTF-8 without padding,
        /// trimming, truncation, custom sub-byte char widths, or error-policy decoding.
        is_plain_raw_text: bool,
        /// Effective resolved text trimming mode (`dfdl:textTrimKind`, with `PadChar` resolved
        /// from justification).
        trim_kind: TextTrimKind,
        /// Whether string content is validated as well-formed XML (`dfdlx:stringAsXml`).
        string_as_xml: bool,
    },
    /// Text-represented numeric scalar (`xs:byte`..`xs:unsignedLong`, `xs:integer`, `xs:decimal`,
    /// `xs:float`, `xs:double`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`dfdl:textNumberRep`, `dfdl:textStandardBase`)
    TextNumber {
        /// Underlying XSD/DFDL numeric simple type.
        simple_type: DfdlSimpleType,
        /// Static or expression-driven character encoding.
        encoding: RuntimeValue<EncodingKind>,
        /// Text number representation (`Standard` vs `Zoned`).
        rep: TextNumberRep,
        /// Standard integer radix (`dfdl:textStandardBase`: typically 2, 8, 10, or 16).
        base: u8,
        /// Effective signedness derived from `simple_type` and `dfdl:decimalSigned`.
        signed: bool,
        /// Effective resolved text trimming mode (`dfdl:textTrimKind`).
        trim_kind: TextTrimKind,
    },
    /// Text-represented boolean scalar (`xs:boolean`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (`dfdl:textBooleanTrueRep`, `dfdl:textBooleanFalseRep`)
    TextBoolean {
        /// Static or expression-driven character encoding.
        encoding: RuntimeValue<EncodingKind>,
        /// Effective resolved text trimming mode (`dfdl:textTrimKind`).
        trim_kind: TextTrimKind,
    },
    /// Text-represented calendar scalar (`xs:date`, `xs:time`, `xs:dateTime`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Text calendar properties)
    TextCalendar {
        /// Calendar simple type (`Date`, `Time`, or `DateTime`).
        simple_type: DfdlSimpleType,
        /// Static or expression-driven character encoding.
        encoding: RuntimeValue<EncodingKind>,
        /// Effective resolved text trimming mode (`dfdl:textTrimKind`).
        trim_kind: TextTrimKind,
    },
    /// Text-represented `xs:hexBinary` fallback when invoked explicitly in text mode.
    ///
    /// Standard schema lowering overrides `xs:hexBinary` to `BinaryHex`; this variant handles
    /// explicit calls to `from_text_simple_type` with `DfdlSimpleType::HexBinary`.
    TextHexBinary {
        /// Static or expression-driven character encoding.
        encoding: RuntimeValue<EncodingKind>,
        /// Effective resolved text trimming mode (`dfdl:textTrimKind`).
        trim_kind: TextTrimKind,
    },
    /// `dfdlx:repType` enumeration mapping wrapping a precompiled wire codec plan.
    ///
    /// Separates the logical infoset type (`logical_type`, typically `xs:string` for named
    /// enumerations) from the physical wire representation (`wire_plan`, typically an integer)
    /// so backends decode/encode the physical wire value before mapping via `facets.rep_values`.
    RepType {
        /// Logical element simple type exposed in the infoset.
        logical_type: DfdlSimpleType,
        /// Resolved simple type of the physical wire representation, if explicitly resolved.
        rep_simple_type: Option<DfdlSimpleType>,
        /// Precompiled wire codec plan for parsing/unparsing the underlying representation value.
        wire_plan: Box<PhysicalCodecPlan>,
    },
}

impl PhysicalCodecPlan {
    /// Classifies an element's `PhysicalCodecPlan` from its schema simple type and resolved
    /// properties, wrapping `dfdlx:repType` enumerations in `Self::RepType` and applying
    /// mandatory representation overrides (`xs:string` to text, `xs:hexBinary` to binary).
    ///
    /// # Arguments
    ///
    /// - `simple_type`: Logical XSD/DFDL simple type of the element in the infoset.
    /// - `props`: Fully inherited and defaulted DFDL `ResolvedProperties` for the element.
    ///
    /// # Returns
    ///
    /// A `PhysicalCodecPlan::RepType` wrapper when `dfdlx:repType` (or its resolved
    /// `rep_simple_type`) is paired with non-empty `facets.rep_values`; otherwise the direct
    /// wire `PhysicalCodecPlan` produced by `Self::from_wire_simple_type`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`xs:string` / `xs:hexBinary` length & representation rules)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Numeric binary representations)
    #[must_use]
    pub fn from_simple_type(simple_type: DfdlSimpleType, props: &ResolvedProperties) -> Self {
        // Wrap enumerations backed by `dfdlx:repType` only when at least one `repValues` mapping
        // exists; otherwise fall through to direct wire classification.
        if (props.rep_type().is_some() || props.rep_simple_type().is_some())
            && !props.facets.rep_values.is_empty()
        {
            // Fall back to `simple_type` when `rep_simple_type` was not separately resolved.
            let rep_simple_type = props.rep_simple_type();
            let eff_wire_st = rep_simple_type.unwrap_or(simple_type);
            let wire_plan = Box::new(Self::from_wire_simple_type(eff_wire_st, props));
            return Self::RepType {
                logical_type: simple_type,
                rep_simple_type,
                wire_plan,
            };
        }
        Self::from_wire_simple_type(simple_type, props)
    }

    /// Classifies the wire `PhysicalCodecPlan` for `simple_type` with mandatory DFDL
    /// representation overrides (without `RepType` wrapping).
    ///
    /// # Arguments
    ///
    /// - `simple_type`: Wire XSD/DFDL simple type to encode or decode.
    /// - `props`: Resolved DFDL properties governing representation, length, encoding, and order.
    ///
    /// # Returns
    ///
    /// A binary or text `PhysicalCodecPlan` variant matching the effective representation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation`)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`xs:string` is always text)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`xs:hexBinary` is always binary)
    #[must_use]
    pub fn from_wire_simple_type(simple_type: DfdlSimpleType, props: &ResolvedProperties) -> Self {
        // Per DFDL 1.0, `xs:string` always has text representation and `xs:hexBinary` always has
        // binary representation, overriding any inherited `dfdl:representation` property.
        let eff_rep = if simple_type == DfdlSimpleType::String {
            Representation::Text
        } else if simple_type == DfdlSimpleType::HexBinary {
            Representation::Binary
        } else {
            props.representation
        };

        // Dispatch to the representation-specific classifier.
        match eff_rep {
            Representation::Binary => Self::from_binary_simple_type(simple_type, props),
            Representation::Text => Self::from_text_simple_type(simple_type, props),
        }
    }

    /// Classifies a binary `PhysicalCodecPlan` directly from `simple_type` and `props`.
    ///
    /// Used both by `Self::from_simple_type` and by standalone binary codec tests that supply
    /// `ResolvedProperties` directly without a `CompiledTerm`.
    ///
    /// # Arguments
    ///
    /// - `simple_type`: Target simple type to classify under binary representation rules.
    /// - `props`: Resolved DFDL properties providing `binaryNumberRep`, `lengthKind`, `length`,
    ///   `lengthUnits`, `byteOrder`, `bitOrder`, `binaryFloatRep`, and boolean/calendar reps.
    ///
    /// # Returns
    ///
    /// One of the `Binary*` variants of `PhysicalCodecPlan`. Note that `is_binary_number_type`
    /// intercepts packed and BCD formats (`Packed`, `Ibm4690Packed`, `Bcd`) before standard
    /// two's-complement / arbitrary-precision binary dispatch.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`, `dfdl:bitOrder`)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`dfdl:binaryNumberRep`, `dfdl:decimalSigned`, `dfdl:binaryDecimalVirtualPoint`)
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`dfdl:binaryBooleanTrueRep`, `dfdl:binaryBooleanFalseRep`)
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (`dfdl:binaryCalendarRep`)
    #[must_use]
    pub fn from_binary_simple_type(simple_type: DfdlSimpleType, props: &ResolvedProperties) -> Self {
        // Precompute shared length and endianness descriptors across binary variants.
        let explicit_bits = compute_static_explicit_bits(props);
        let dynamic_length = is_dynamic_binary_length(props);
        let byte_order = resolve_byte_order_prop(props);
        let bit_order = props.bit_order;

        // Integer and decimal types check `dfdl:binaryNumberRep` first because `packed`,
        // `ibm4690Packed`, and `bcd` override standard fixed-width integer/decimal layouts.
        if is_binary_number_type(simple_type) {
            match props.binary_number_rep {
                BinaryNumberRep::Packed | BinaryNumberRep::Ibm4690Packed => {
                    // IBM packed decimal: `virtual_point` applies only to `xs:decimal` (0 otherwise).
                    return Self::BinaryPacked {
                        simple_type,
                        ibm4690: props.binary_number_rep == BinaryNumberRep::Ibm4690Packed,
                        signed: effective_binary_signed(simple_type, props.decimal_signed),
                        virtual_point: effective_virtual_point(
                            simple_type,
                            props.binary_decimal_virtual_point,
                        ),
                    };
                }
                BinaryNumberRep::Bcd => {
                    // Unsigned BCD: nibble digits, optional virtual decimal point for `xs:decimal`.
                    return Self::BinaryBcd {
                        simple_type,
                        virtual_point: effective_virtual_point(
                            simple_type,
                            props.binary_decimal_virtual_point,
                        ),
                    };
                }
                // `BinaryNumberRep::Binary` falls through to the simple-type match below.
                BinaryNumberRep::Binary => {}
            }
        }

        // Standard binary layouts keyed by `DfdlSimpleType` with DFDL implicit bit widths.
        match simple_type {
            // 8-bit signed integer (`xs:byte`).
            DfdlSimpleType::Byte => Self::BinaryStandardInt {
                simple_type,
                signed: true,
                implicit_bits: 8,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // 8-bit unsigned integer (`xs:unsignedByte`).
            DfdlSimpleType::UnsignedByte => Self::BinaryStandardInt {
                simple_type,
                signed: false,
                implicit_bits: 8,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // 16-bit signed integer (`xs:short`).
            DfdlSimpleType::Short => Self::BinaryStandardInt {
                simple_type,
                signed: true,
                implicit_bits: 16,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // 16-bit unsigned integer (`xs:unsignedShort`).
            DfdlSimpleType::UnsignedShort => Self::BinaryStandardInt {
                simple_type,
                signed: false,
                implicit_bits: 16,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // 32-bit signed integer (`xs:int`).
            DfdlSimpleType::Int => Self::BinaryStandardInt {
                simple_type,
                signed: true,
                implicit_bits: 32,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // 32-bit unsigned integer (`xs:unsignedInt`).
            DfdlSimpleType::UnsignedInt => Self::BinaryStandardInt {
                simple_type,
                signed: false,
                implicit_bits: 32,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // 64-bit signed integer (`xs:long`).
            DfdlSimpleType::Long => Self::BinaryStandardInt {
                simple_type,
                signed: true,
                implicit_bits: 64,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // 64-bit unsigned integer (`xs:unsignedLong`).
            DfdlSimpleType::UnsignedLong => Self::BinaryStandardInt {
                simple_type,
                signed: false,
                implicit_bits: 64,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // Unbounded binary integers and fixed-point binary decimals (`xs:decimal` consults
            // `decimal_signed` and `binary_decimal_virtual_point`; integer subtypes clamp virtual
            // point to 0 and force signedness from the XSD type).
            DfdlSimpleType::Decimal
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger => Self::BinaryDecimalOrBigInt {
                simple_type,
                signed: effective_binary_signed(simple_type, props.decimal_signed),
                virtual_point: effective_virtual_point(
                    simple_type,
                    props.binary_decimal_virtual_point,
                ),
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // 32-bit `xs:float` or 64-bit `xs:double` (IEEE 754 or IBM 390 hex float).
            DfdlSimpleType::Float | DfdlSimpleType::Double => Self::BinaryFloat {
                is_double: simple_type == DfdlSimpleType::Double,
                float_rep: resolve_float_rep_prop(props),
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // Binary boolean comparing integer bit patterns against true/false rep values.
            DfdlSimpleType::Boolean => Self::BinaryBoolean {
                true_rep: props.binary_boolean_true_rep(),
                false_rep: props.binary_boolean_false_rep(),
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            // Opaque binary octet stream (`xs:hexBinary`).
            DfdlSimpleType::HexBinary => Self::BinaryHex {
                explicit_bits,
                dynamic_length,
                byte_order,
            },
            // Binary calendar representation (`binarySeconds`, `binaryMilliseconds`, or packed/BCD).
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
                Self::BinaryCalendar {
                    simple_type,
                    rep: props.binary_calendar_rep(),
                }
            }
            // Direct binary-mode string carrier when `from_binary_simple_type` is called explicitly.
            DfdlSimpleType::String => Self::BinaryString { explicit_bits },
        }
    }

    /// Classifies a text `PhysicalCodecPlan` from `simple_type` and `props`.
    ///
    /// Resolves character encoding (`RuntimeValue<EncodingKind>`) and effective trimming mode
    /// (`PadChar` mapped to `Leading`/`Trailing`/`Both` via type-specific justification), then
    /// constructs the matching `Text*` variant.
    ///
    /// # Arguments
    ///
    /// - `simple_type`: Target simple type to classify under text representation rules.
    /// - `props`: Resolved DFDL properties providing `encoding`, `textTrimKind`, `textPadKind`,
    ///   `lengthKind`, `lengthUnits`, `textNumberRep`, `textStandardBase`, and string facets.
    ///
    /// # Returns
    ///
    /// One of the `Text*` variants of `PhysicalCodecPlan`. Numeric simple types fall into the
    /// `_` arm producing `TextNumber`, with `text_standard_base` safely narrowed to `u8`
    /// (defaulting to base `10` if out of `u8` range).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encoding`)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`dfdl:textTrimKind`, `dfdl:textPadKind`)
    /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (`xs:string` properties)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`dfdl:textNumberRep`, `dfdl:textStandardBase`)
    #[must_use]
    pub fn from_text_simple_type(simple_type: DfdlSimpleType, props: &ResolvedProperties) -> Self {
        let encoding = resolve_encoding_prop(props);
        let trim_kind = props.effective_trim_kind(simple_type);

        match simple_type {
            DfdlSimpleType::String => {
                // Compute fixed bit width for JIT/fast-path fixed-length string codecs.
                let fixed_bit_length = compute_fixed_text_bit_length(simple_type, props);
                // Plain raw text eligibility requires static ASCII (or byte/bit-measured UTF-8)
                // with no sub-byte char widths, error-policy decoding, trimming, padding, or
                // specified-length truncation.
                let is_plain_raw_text = !props.encoding_prop.is_expression()
                    && (props.encoding == EncodingKind::Ascii
                        || (props.encoding == EncodingKind::Utf8
                            && props.length_units != LengthUnits::Characters))
                    && props.encoding_char_bits.is_none()
                    && !props.encoding_error_policy_error
                    && props.text_trim_kind == TextTrimKind::None
                    && props.text_pad_kind == TextPadKind::None
                    && !props.truncate_specified_length_string;

                Self::TextString {
                    encoding,
                    length_kind: props.length_kind,
                    length_units: props.length_units,
                    fixed_bit_length,
                    is_plain_raw_text,
                    trim_kind,
                    string_as_xml: props.string_as_xml,
                }
            }
            DfdlSimpleType::Boolean => Self::TextBoolean {
                encoding,
                trim_kind,
            },
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
                Self::TextCalendar {
                    simple_type,
                    encoding,
                    trim_kind,
                }
            }
            DfdlSimpleType::HexBinary => Self::TextHexBinary {
                encoding,
                trim_kind,
            },
            // Remaining simple types (`Byte`..`UnsignedLong`, `Integer`, `Decimal`, `Float`,
            // `Double`) are numeric and share `TextNumber`.
            _ => Self::TextNumber {
                simple_type,
                encoding,
                rep: props.text_number_rep,
                // Fall back to decimal radix 10 if `text_standard_base` cannot fit in `u8`.
                base: u8::try_from(props.text_standard_base).unwrap_or(10),
                signed: effective_binary_signed(simple_type, props.decimal_signed),
                trim_kind,
            },
        }
    }

    /// Returns the effective `Representation` (`Text` or `Binary`) of this codec plan.
    ///
    /// For `RepType` plans, inspects the underlying `wire_plan` recursively because wire I/O
    /// follows the representation of the physical wire type rather than the logical infoset type.
    ///
    /// # Returns
    ///
    /// `Representation::Text` for `Text*` variants, `Representation::Binary` for `Binary*`
    /// variants, and the wire plan's effective representation for `RepType`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation`)
    #[inline]
    #[must_use]
    pub fn effective_representation(&self) -> Representation {
        match self {
            Self::TextString { .. }
            | Self::TextNumber { .. }
            | Self::TextBoolean { .. }
            | Self::TextCalendar { .. }
            | Self::TextHexBinary { .. } => Representation::Text,
            Self::BinaryStandardInt { .. }
            | Self::BinaryDecimalOrBigInt { .. }
            | Self::BinaryPacked { .. }
            | Self::BinaryBcd { .. }
            | Self::BinaryFloat { .. }
            | Self::BinaryBoolean { .. }
            | Self::BinaryHex { .. }
            | Self::BinaryCalendar { .. }
            | Self::BinaryString { .. } => Representation::Binary,
            // `RepType` inherits its physical representation from the wrapped wire codec.
            Self::RepType { wire_plan, .. } => wire_plan.effective_representation(),
        }
    }

    /// Returns the static `ByteOrder` when this codec carries a constant `byte_order` property.
    ///
    /// # Returns
    ///
    /// `Some(ByteOrder)` for binary variants with a `RuntimeValue::Static(ByteOrder)`, delegating
    /// recursively through `RepType::wire_plan`. Returns `None` when `byte_order` is dynamic
    /// (`{ expr }`) or when the variant does not carry a `byte_order` field (text codecs,
    /// `BinaryPacked`, `BinaryBcd`, `BinaryCalendar`, `BinaryString`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
    #[inline]
    #[must_use]
    pub fn static_byte_order(&self) -> Option<ByteOrder> {
        match self {
            Self::BinaryStandardInt { byte_order, .. }
            | Self::BinaryDecimalOrBigInt { byte_order, .. }
            | Self::BinaryFloat { byte_order, .. }
            | Self::BinaryBoolean { byte_order, .. }
            | Self::BinaryHex { byte_order, .. } => byte_order.static_copied(),
            // Forward through `RepType` to inspect the underlying wire codec's byte order.
            Self::RepType { wire_plan, .. } => wire_plan.static_byte_order(),
            _ => None,
        }
    }

    /// Binds dynamic `RuntimeValue` slots on this codec plan to their lowered `ExprId` handles.
    ///
    /// Called during semantic lowering after `TermExprPlan` has compiled any expression-valued
    /// properties on the enclosing element term (`byte_order_expr`, `binary_float_rep_expr`,
    /// `encoding_expr`). Static slots ignore `bind_expr_id` as a no-op.
    ///
    /// # Arguments
    ///
    /// - `ep`: Lowered expression plan containing compiled `ExprId` handles for this term.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (DFDL expressions in property values)
    pub fn bind_expr_ids(&mut self, ep: &TermExprPlan) {
        match self {
            // Binary variants parameterized only by `byte_order`.
            Self::BinaryStandardInt { byte_order, .. }
            | Self::BinaryDecimalOrBigInt { byte_order, .. }
            | Self::BinaryBoolean { byte_order, .. }
            | Self::BinaryHex { byte_order, .. } => {
                byte_order.bind_expr_id(ep.byte_order_expr);
            }
            // Binary floats may have both `byteOrder` and `binaryFloatRep` expressions.
            Self::BinaryFloat {
                byte_order,
                float_rep,
                ..
            } => {
                byte_order.bind_expr_id(ep.byte_order_expr);
                float_rep.bind_expr_id(ep.binary_float_rep_expr);
            }
            // All text codecs share `encoding` expression binding.
            Self::TextString { encoding, .. }
            | Self::TextNumber { encoding, .. }
            | Self::TextBoolean { encoding, .. }
            | Self::TextCalendar { encoding, .. }
            | Self::TextHexBinary { encoding, .. } => {
                encoding.bind_expr_id(ep.encoding_expr);
            }
            // Propagate expression bindings into the wrapped wire codec plan.
            Self::RepType { wire_plan, .. } => {
                wire_plan.bind_expr_ids(ep);
            }
            // Variants without dynamic `RuntimeValue` fields require no expression binding.
            Self::BinaryPacked { .. }
            | Self::BinaryBcd { .. }
            | Self::BinaryCalendar { .. }
            | Self::BinaryString { .. } => {}
        }
    }
}

/// Computes static explicit length in bits when `lengthKind="explicit"` and `length` is a
/// constant in bits or bytes (returning `None` for expressions or `Characters` units).
///
/// # Arguments
///
/// - `props`: Resolved DFDL properties for the element.
///
/// # Returns
///
/// `Some(bits)` when `length_kind == LengthKind::Explicit`, `length_prop` is not a dynamic
/// expression, `props.length` is `Some(len)`, and `length_units` is `Bits` or `Bytes` (without
/// `usize` multiplication overflow); otherwise `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`lengthKind="explicit"`)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthUnits`)
fn compute_static_explicit_bits(props: &ResolvedProperties) -> Option<usize> {
    // Only `lengthKind="explicit"` carries a static explicit length.
    if props.length_kind != LengthKind::Explicit {
        return None;
    }
    // Defer to runtime evaluation whenever `dfdl:length` is an expression `{ ... }`.
    if props.length_prop.as_ref().is_some_and(DfdlProp::is_expression) {
        return None;
    }
    let len = props.length?;
    match props.length_units {
        LengthUnits::Bits => Some(len),
        // Guard byte-to-bit conversion against `usize` overflow on pathological schema lengths.
        LengthUnits::Bytes => len.checked_mul(8),
        // Binary explicit bit count cannot be derived from character units here.
        LengthUnits::Characters => None,
    }
}

/// Returns `true` when binary length is NOT purely static `Explicit` (constant) or `Implicit`.
///
/// # Arguments
///
/// - `props`: Resolved DFDL properties for the binary element.
///
/// # Returns
///
/// `false` for `LengthKind::Implicit` and constant-length `LengthKind::Explicit`; `true` when
/// `Explicit` uses an expression or lacks a static `length`, or for `Prefixed`, `Delimited`,
/// `EndOfParent`, `Pattern`, and `Expression`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind`)
fn is_dynamic_binary_length(props: &ResolvedProperties) -> bool {
    match props.length_kind {
        // Implicit binary lengths come from the simple type's fixed width (8/16/32/64 bits).
        LengthKind::Implicit => false,
        // Explicit length is dynamic if `length` is an expression or was omitted/unresolved.
        LengthKind::Explicit => {
            props.length_prop.as_ref().is_some_and(DfdlProp::is_expression) || props.length.is_none()
        }
        // Remaining length kinds always depend on runtime input framing or expressions.
        LengthKind::Prefixed
        | LengthKind::Delimited
        | LengthKind::EndOfParent
        | LengthKind::Pattern
        | LengthKind::Expression => true,
    }
}

/// Preserves dynamic status from `props.byte_order_prop`, falling back to `props.byte_order`
/// for hand-built test `ResolvedProperties` that only set the scalar field.
///
/// # Arguments
///
/// - `props`: Resolved DFDL properties containing both `byte_order_prop` and scalar `byte_order`.
///
/// # Returns
///
/// `RuntimeValue::Dynamic(None)` if `byte_order_prop` is an expression (to be bound later via
/// `bind_expr_ids`), else `RuntimeValue::Static(props.byte_order)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
fn resolve_byte_order_prop(props: &ResolvedProperties) -> RuntimeValue<ByteOrder> {
    if props.byte_order_prop.is_expression() {
        RuntimeValue::Dynamic(None)
    } else {
        RuntimeValue::Static(props.byte_order)
    }
}

/// Preserves dynamic status from `props.encoding_prop`, falling back to `props.encoding`
/// for hand-built test `ResolvedProperties`.
///
/// # Arguments
///
/// - `props`: Resolved DFDL properties containing `encoding_prop` and resolved `encoding`.
///
/// # Returns
///
/// `RuntimeValue::Dynamic(None)` if `encoding_prop` is an expression, else
/// `RuntimeValue::Static(props.encoding.clone())`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encoding`)
fn resolve_encoding_prop(props: &ResolvedProperties) -> RuntimeValue<EncodingKind> {
    if props.encoding_prop.is_expression() {
        RuntimeValue::Dynamic(None)
    } else {
        RuntimeValue::Static(props.encoding)
    }
}

/// Preserves dynamic status from `props.binary_float_rep_prop()`, falling back to the static
/// `props.binary_float_rep()` value.
///
/// # Arguments
///
/// - `props`: Resolved DFDL properties containing optional `binary_float_rep_prop` and default
///   `binary_float_rep`.
///
/// # Returns
///
/// `RuntimeValue::Dynamic(None)` when `binary_float_rep_prop()` is `Some(prop)` with an expression,
/// else `RuntimeValue::Static(props.binary_float_rep())`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
fn resolve_float_rep_prop(props: &ResolvedProperties) -> RuntimeValue<BinaryFloatRep> {
    match props.binary_float_rep_prop() {
        Some(prop) if prop.is_expression() => RuntimeValue::Dynamic(None),
        _ => RuntimeValue::Static(props.binary_float_rep()),
    }
}

/// Computes static bit length for fixed-length text strings (`Explicit` or equal min/max facets
/// under `Implicit`).
///
/// Returns `None` for non-string types, runtime-evaluated `encoding` or `length` expressions,
/// variable-width character encodings where character count does not map to a constant bit width,
/// or runtime-framed `lengthKind` values (`Prefixed`, `Delimited`, `EndOfParent`, `Pattern`,
/// `Expression`).
///
/// # Arguments
///
/// - `simple_type`: Schema simple type; any value other than `DfdlSimpleType::String` yields `None`.
/// - `props`: Resolved DFDL properties and XSD facets (`length`, `min_length`, `max_length`).
///
/// # Returns
///
/// `Some(bits)` in bits (`usize`) when a fixed bit width can be proven statically without
/// overflow via `checked_mul`; otherwise `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`lengthKind="explicit"`)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthKind="implicit"` with XSD string length facets)
fn compute_fixed_text_bit_length(
    simple_type: DfdlSimpleType,
    props: &ResolvedProperties,
) -> Option<usize> {
    // Only `xs:string` has facet-based or fixed-character-width text string bit lengths.
    if simple_type != DfdlSimpleType::String {
        return None;
    }
    // Dynamic encoding prevents compile-time bit-width determination.
    if props.encoding_prop.is_expression() {
        return None;
    }
    match props.length_kind {
        LengthKind::Explicit => {
            // Dynamic `dfdl:length` expression cannot yield a static bit width.
            if props.length_prop.as_ref().is_some_and(DfdlProp::is_expression) {
                return None;
            }
            let len = props.length?;
            match props.length_units {
                LengthUnits::Bits => Some(len),
                LengthUnits::Bytes => len.checked_mul(8),
                LengthUnits::Characters => {
                    // Use explicit/sub-byte char width if present; otherwise accept only fixed
                    // 8-bit single-byte encodings (excluding variable-width UTF-8).
                    if let Some(cb) = props.encoding_char_bits.or_else(|| props.encoding.char_bits()) {
                        len.checked_mul(cb)
                    } else if matches!(props.encoding, EncodingKind::Ascii | EncodingKind::Iso8859_1 | EncodingKind::Cp1252 | EncodingKind::Iso8859_13 | EncodingKind::Ebcdic) {
                        len.checked_mul(8)
                    } else {
                        None
                    }
                }
            }
        }
        LengthKind::Implicit => {
            // Under `lengthKind="implicit"`, a string has a fixed length only when XSD `length`
            // is specified or `minLength == maxLength`.
            let facet_chars = if let Some(l) = props.facets.length {
                Some(l)
            } else if let (Some(min_l), Some(max_l)) =
                (props.facets.min_length, props.facets.max_length)
            {
                (min_l == max_l).then_some(min_l)
            } else {
                None
            }?;
            // Convert fixed facet character count to bits using sub-byte `char_bits` or 8-bit
            // unit width for ASCII, UTF-8, and single-byte encodings.
            if let Some(cb) = props.encoding_char_bits.or_else(|| props.encoding.char_bits()) {
                facet_chars.checked_mul(cb)
            } else if matches!(
                props.encoding,
                EncodingKind::Ascii
                    | EncodingKind::Utf8
                    | EncodingKind::Iso8859_1
                    | EncodingKind::Cp1252
                    | EncodingKind::Iso8859_13
                    | EncodingKind::Ebcdic
            ) {
                facet_chars.checked_mul(8)
            } else {
                None
            }
        }
        // Variable, delimited, and expression-based lengths have no static bit width.
        LengthKind::Prefixed
        | LengthKind::Delimited
        | LengthKind::EndOfParent
        | LengthKind::Pattern
        | LengthKind::Expression => None,
    }
}

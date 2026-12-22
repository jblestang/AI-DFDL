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
use crate::schema::types::{
    BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, LengthKind,
    LengthUnits, Representation, TextNumberRep, TextTrimKind,
};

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







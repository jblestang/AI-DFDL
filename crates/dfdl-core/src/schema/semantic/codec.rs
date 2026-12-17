//! Shared physical codec classification (`PhysicalCodecPlan`) for Parser, Unparser, and JIT.
//!
//! Translates [`ResolvedProperties`](crate::schema::ir::ResolvedProperties) and
//! [`DfdlSimpleType`](crate::infoset::DfdlSimpleType) once at schema lowering time into an
//! exhaustive enum that drives all three execution backends without duplicating property-decoding logic.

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
/// Uses [`RuntimeValue<T>`] so static constants and [`ExprId`](super::expr_plan::ExprId)-bound
/// dynamic expressions share one compact representation across
/// [`ParserEngine`](crate::kernel::parser::ParserEngine),
/// [`UnparserEngine`](crate::kernel::unparser::UnparserEngine), and `dfdl-jit` without
/// duplicating AST allocations.
#[derive(Debug, Clone, PartialEq)]
pub enum PhysicalCodecPlan {
    /// Two's-complement or unsigned binary integer (`xs:byte`..`xs:unsignedLong`).
    BinaryStandardInt {
        /// Underlying XSD/DFDL scalar simple type.
        simple_type: DfdlSimpleType,
        /// `true` for signed two's complement, `false` for unsigned binary integer.
        signed: bool,
        /// Natural DFDL implicit bit width (`8`, `16`, `32`, or `64`).
        implicit_bits: u8,
        /// Constant explicit bit length if `lengthKind="explicit"` with static `length` in bits/bytes.
        explicit_bits: Option<usize>,
        /// `true` when bit length must be resolved dynamically at runtime (`{ expr }`, `prefixed`, etc.).
        dynamic_length: bool,
        /// Static or expression-driven byte order.
        byte_order: RuntimeValue<ByteOrder>,
        /// Effective bit order within bytes.
        bit_order: BitOrder,
    },
    /// Arbitrary-precision binary integer or virtual-decimal number (`xs:decimal`, `xs:integer`, `xs:nonNegativeInteger`).
    BinaryDecimalOrBigInt {
        /// Underlying XSD/DFDL scalar simple type.
        simple_type: DfdlSimpleType,
        /// Effective signedness (`dfdl:decimalSigned` for `xs:decimal`, inherent for integer subtypes).
        signed: bool,
        /// Effective `dfdl:binaryDecimalVirtualPoint` (always `0` for integer subtypes).
        virtual_point: i32,
        /// Constant explicit bit length if statically known.
        explicit_bits: Option<usize>,
        /// `true` when bit length is determined at runtime.
        dynamic_length: bool,
        /// Static or expression-driven byte order.
        byte_order: RuntimeValue<ByteOrder>,
        /// Effective bit order within bytes.
        bit_order: BitOrder,
    },
    /// Packed decimal binary integer/decimal (`packed` or `ibm4690Packed`).
    BinaryPacked {
        /// Underlying XSD/DFDL scalar simple type.
        simple_type: DfdlSimpleType,
        /// `true` for IBM 4690 packed decimal; `false` for standard IBM packed decimal.
        ibm4690: bool,
        /// Effective signedness.
        signed: bool,
        /// Effective `dfdl:binaryDecimalVirtualPoint`.
        virtual_point: i32,
    },
    /// Binary Coded Decimal (`binaryNumberRep="bcd"`).
    BinaryBcd {
        /// Underlying XSD/DFDL scalar simple type.
        simple_type: DfdlSimpleType,
        /// Effective `dfdl:binaryDecimalVirtualPoint`.
        virtual_point: i32,
    },
    /// Binary floating-point scalar (`xs:float` or `xs:double`).
    BinaryFloat {
        /// `false` for 32-bit `xs:float`, `true` for 64-bit `xs:double`.
        is_double: bool,
        /// Static or expression-driven `dfdl:binaryFloatRep` (`ieee` vs `ibm390Hex`).
        float_rep: RuntimeValue<BinaryFloatRep>,
        /// Constant explicit bit length if statically known.
        explicit_bits: Option<usize>,
        /// `true` when bit length is determined at runtime.
        dynamic_length: bool,
        /// Static or expression-driven byte order.
        byte_order: RuntimeValue<ByteOrder>,
        /// Effective bit order within bytes.
        bit_order: BitOrder,
    },
    /// Binary boolean scalar (`xs:boolean`).
    BinaryBoolean {
        /// True-value wire representation (`dfdl:binaryBooleanTrueRep`).
        true_rep: BinaryBooleanRep,
        /// False-value wire representation (`dfdl:binaryBooleanFalseRep`).
        false_rep: BinaryBooleanRep,
        /// Constant explicit bit length if statically known.
        explicit_bits: Option<usize>,
        /// `true` when bit length is determined at runtime.
        dynamic_length: bool,
        /// Static or expression-driven byte order.
        byte_order: RuntimeValue<ByteOrder>,
        /// Effective bit order within bytes.
        bit_order: BitOrder,
    },
    /// Raw opaque binary octets (`xs:hexBinary`).
    BinaryHex {
        /// Constant explicit bit length if statically known.
        explicit_bits: Option<usize>,
        /// `true` when length must be resolved dynamically or delimited.
        dynamic_length: bool,
        /// Static or expression-driven byte order.
        byte_order: RuntimeValue<ByteOrder>,
    },
    /// Binary calendar value (`xs:date`, `xs:time`, `xs:dateTime`).
    BinaryCalendar {
        /// Calendar simple type.
        simple_type: DfdlSimpleType,
        /// `dfdl:binaryCalendarRep` mode (`binarySeconds`, `binaryMilliseconds`, `packed`, `bcd`, `ibm4690Packed`).
        rep: BinaryCalendarRep,
    },
    /// Explicit binary-mode string carrier (`xs:string` when binary codec is invoked directly).
    BinaryString {
        /// Constant explicit bit length if statically known.
        explicit_bits: Option<usize>,
    },
    /// Text-represented `xs:string` scalar.
    TextString {
        /// Static or expression-driven character encoding.
        encoding: RuntimeValue<EncodingKind>,
        /// Length determination mode (`dfdl:lengthKind`).
        length_kind: LengthKind,
        /// Declared `dfdl:lengthUnits`.
        length_units: LengthUnits,
        /// Fixed byte/bit length in bits for JIT-compatible fixed strings when statically known.
        fixed_bit_length: Option<usize>,
        /// `true` when `xs:string` uses fixed-width raw ASCII or byte/bit-measured UTF-8 without padding,
        /// trimming, truncation, custom sub-byte char widths, or error-policy decoding.
        is_plain_raw_text: bool,
        /// Effective resolved text trimming mode (`dfdl:textTrimKind`).
        trim_kind: TextTrimKind,
        /// Whether string content is validated as well-formed XML (`dfdlx:stringAsXml`).
        string_as_xml: bool,
    },
    /// Text-represented numeric scalar (`xs:byte`..`xs:unsignedLong`, `xs:integer`, `xs:decimal`,
    /// `xs:float`, `xs:double`).
    TextNumber {
        /// Underlying XSD/DFDL numeric simple type.
        simple_type: DfdlSimpleType,
        /// Static or expression-driven character encoding.
        encoding: RuntimeValue<EncodingKind>,
        /// Text number representation (`standard` vs `zoned`).
        rep: TextNumberRep,
        /// Standard integer radix (`dfdl:textStandardBase`: 2, 8, 10, 16).
        base: u8,
        /// Effective signedness.
        signed: bool,
        /// Effective resolved text trimming mode (`dfdl:textTrimKind`).
        trim_kind: TextTrimKind,
    },
    /// Text-represented boolean scalar (`xs:boolean`).
    TextBoolean {
        /// Static or expression-driven character encoding.
        encoding: RuntimeValue<EncodingKind>,
        /// Effective resolved text trimming mode (`dfdl:textTrimKind`).
        trim_kind: TextTrimKind,
    },
    /// Text-represented calendar scalar (`xs:date`, `xs:time`, `xs:dateTime`).
    TextCalendar {
        /// Calendar simple type (`Date`, `Time`, or `DateTime`).
        simple_type: DfdlSimpleType,
        /// Static or expression-driven character encoding.
        encoding: RuntimeValue<EncodingKind>,
        /// Effective resolved text trimming mode (`dfdl:textTrimKind`).
        trim_kind: TextTrimKind,
    },
    /// Text-represented `xs:hexBinary` fallback when invoked explicitly in text mode.
    TextHexBinary {
        /// Static or expression-driven character encoding.
        encoding: RuntimeValue<EncodingKind>,
        /// Effective resolved text trimming mode (`dfdl:textTrimKind`).
        trim_kind: TextTrimKind,
    },
    /// `dfdlx:repType` enumeration mapping wrapping a precompiled wire codec plan.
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
    /// Classifies an element's [`PhysicalCodecPlan`] from its schema simple type and resolved properties,
    /// wrapping `dfdlx:repType` enumerations in [`Self::RepType`] and applying DFDL 1.0 §12.3 / §13.7
    /// mandatory representation overrides (`xs:string` => text, `xs:hexBinary` => binary).
    #[must_use]
    pub fn from_simple_type(simple_type: DfdlSimpleType, props: &ResolvedProperties) -> Self {
        if (props.rep_type().is_some() || props.rep_simple_type().is_some())
            && !props.facets.rep_values.is_empty()
        {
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

    /// Classifies the wire [`PhysicalCodecPlan`] for `simple_type` with mandatory representation overrides
    /// (without `RepType` wrapping).
    #[must_use]
    pub fn from_wire_simple_type(simple_type: DfdlSimpleType, props: &ResolvedProperties) -> Self {
        let eff_rep = if simple_type == DfdlSimpleType::String {
            Representation::Text
        } else if simple_type == DfdlSimpleType::HexBinary {
            Representation::Binary
        } else {
            props.representation
        };

        match eff_rep {
            Representation::Binary => Self::from_binary_simple_type(simple_type, props),
            Representation::Text => Self::from_text_simple_type(simple_type, props),
        }
    }

    /// Classifies a binary [`PhysicalCodecPlan`] directly from `simple_type` and `props`.
    ///
    /// Used both by [`Self::from_simple_type`] and by standalone binary codec tests that supply
    /// [`ResolvedProperties`] directly without a [`CompiledTerm`](crate::schema::ir::CompiledTerm).
    #[must_use]
    pub fn from_binary_simple_type(simple_type: DfdlSimpleType, props: &ResolvedProperties) -> Self {
        let explicit_bits = compute_static_explicit_bits(props);
        let dynamic_length = is_dynamic_binary_length(props);
        let byte_order = resolve_byte_order_prop(props);
        let bit_order = props.bit_order;

        if is_binary_number_type(simple_type) {
            match props.binary_number_rep {
                BinaryNumberRep::Packed | BinaryNumberRep::Ibm4690Packed => {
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
                    return Self::BinaryBcd {
                        simple_type,
                        virtual_point: effective_virtual_point(
                            simple_type,
                            props.binary_decimal_virtual_point,
                        ),
                    };
                }
                BinaryNumberRep::Binary => {}
            }
        }

        match simple_type {
            DfdlSimpleType::Byte => Self::BinaryStandardInt {
                simple_type,
                signed: true,
                implicit_bits: 8,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            DfdlSimpleType::UnsignedByte => Self::BinaryStandardInt {
                simple_type,
                signed: false,
                implicit_bits: 8,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            DfdlSimpleType::Short => Self::BinaryStandardInt {
                simple_type,
                signed: true,
                implicit_bits: 16,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            DfdlSimpleType::UnsignedShort => Self::BinaryStandardInt {
                simple_type,
                signed: false,
                implicit_bits: 16,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            DfdlSimpleType::Int => Self::BinaryStandardInt {
                simple_type,
                signed: true,
                implicit_bits: 32,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            DfdlSimpleType::UnsignedInt => Self::BinaryStandardInt {
                simple_type,
                signed: false,
                implicit_bits: 32,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            DfdlSimpleType::Long => Self::BinaryStandardInt {
                simple_type,
                signed: true,
                implicit_bits: 64,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            DfdlSimpleType::UnsignedLong => Self::BinaryStandardInt {
                simple_type,
                signed: false,
                implicit_bits: 64,
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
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
            DfdlSimpleType::Float | DfdlSimpleType::Double => Self::BinaryFloat {
                is_double: simple_type == DfdlSimpleType::Double,
                float_rep: resolve_float_rep_prop(props),
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            DfdlSimpleType::Boolean => Self::BinaryBoolean {
                true_rep: props.binary_boolean_true_rep(),
                false_rep: props.binary_boolean_false_rep(),
                explicit_bits,
                dynamic_length,
                byte_order,
                bit_order,
            },
            DfdlSimpleType::HexBinary => Self::BinaryHex {
                explicit_bits,
                dynamic_length,
                byte_order,
            },
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
                Self::BinaryCalendar {
                    simple_type,
                    rep: props.binary_calendar_rep(),
                }
            }
            DfdlSimpleType::String => Self::BinaryString { explicit_bits },
        }
    }

    /// Classifies a text [`PhysicalCodecPlan`] from `simple_type` and `props`.
    #[must_use]
    pub fn from_text_simple_type(simple_type: DfdlSimpleType, props: &ResolvedProperties) -> Self {
        let encoding = resolve_encoding_prop(props);
        let trim_kind = props.effective_trim_kind(simple_type);

        match simple_type {
            DfdlSimpleType::String => {
                let fixed_bit_length = compute_fixed_text_bit_length(simple_type, props);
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
            _ => Self::TextNumber {
                simple_type,
                encoding,
                rep: props.text_number_rep,
                base: u8::try_from(props.text_standard_base).unwrap_or(10),
                signed: effective_binary_signed(simple_type, props.decimal_signed),
                trim_kind,
            },
        }
    }

    /// Returns the effective [`Representation`] of this codec plan.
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
            Self::RepType { wire_plan, .. } => wire_plan.effective_representation(),
        }
    }

    /// Returns the static [`ByteOrder`] when this codec carries a constant `byte_order` property.
    #[inline]
    #[must_use]
    pub fn static_byte_order(&self) -> Option<ByteOrder> {
        match self {
            Self::BinaryStandardInt { byte_order, .. }
            | Self::BinaryDecimalOrBigInt { byte_order, .. }
            | Self::BinaryFloat { byte_order, .. }
            | Self::BinaryBoolean { byte_order, .. }
            | Self::BinaryHex { byte_order, .. } => byte_order.static_copied(),
            Self::RepType { wire_plan, .. } => wire_plan.static_byte_order(),
            _ => None,
        }
    }

    /// Binds dynamic [`RuntimeValue`] slots on this codec plan to their lowered [`ExprId`] handles.
    pub fn bind_expr_ids(&mut self, ep: &TermExprPlan) {
        match self {
            Self::BinaryStandardInt { byte_order, .. }
            | Self::BinaryDecimalOrBigInt { byte_order, .. }
            | Self::BinaryBoolean { byte_order, .. }
            | Self::BinaryHex { byte_order, .. } => {
                byte_order.bind_expr_id(ep.byte_order_expr);
            }
            Self::BinaryFloat {
                byte_order,
                float_rep,
                ..
            } => {
                byte_order.bind_expr_id(ep.byte_order_expr);
                float_rep.bind_expr_id(ep.binary_float_rep_expr);
            }
            Self::TextString { encoding, .. }
            | Self::TextNumber { encoding, .. }
            | Self::TextBoolean { encoding, .. }
            | Self::TextCalendar { encoding, .. }
            | Self::TextHexBinary { encoding, .. } => {
                encoding.bind_expr_id(ep.encoding_expr);
            }
            Self::RepType { wire_plan, .. } => {
                wire_plan.bind_expr_ids(ep);
            }
            Self::BinaryPacked { .. }
            | Self::BinaryBcd { .. }
            | Self::BinaryCalendar { .. }
            | Self::BinaryString { .. } => {}
        }
    }
}

/// Computes static explicit length in bits when `lengthKind="explicit"` and `length` is a
/// constant in bits or bytes (returning `None` for expressions or `Characters` units).
fn compute_static_explicit_bits(props: &ResolvedProperties) -> Option<usize> {
    if props.length_kind != LengthKind::Explicit {
        return None;
    }
    if props.length_prop.as_ref().is_some_and(DfdlProp::is_expression) {
        return None;
    }
    let len = props.length?;
    match props.length_units {
        LengthUnits::Bits => Some(len),
        LengthUnits::Bytes => len.checked_mul(8),
        LengthUnits::Characters => None,
    }
}

/// Returns `true` when binary length is NOT purely static `Explicit` (constant) or `Implicit`.
fn is_dynamic_binary_length(props: &ResolvedProperties) -> bool {
    match props.length_kind {
        LengthKind::Implicit => false,
        LengthKind::Explicit => {
            props.length_prop.as_ref().is_some_and(DfdlProp::is_expression) || props.length.is_none()
        }
        LengthKind::Prefixed
        | LengthKind::Delimited
        | LengthKind::EndOfParent
        | LengthKind::Pattern
        | LengthKind::Expression => true,
    }
}

/// Preserves dynamic status from `props.byte_order_prop`, falling back to `props.byte_order`
/// for hand-built test `ResolvedProperties` that only set the scalar field.
fn resolve_byte_order_prop(props: &ResolvedProperties) -> RuntimeValue<ByteOrder> {
    if props.byte_order_prop.is_expression() {
        RuntimeValue::Dynamic(None)
    } else {
        RuntimeValue::Static(props.byte_order)
    }
}

/// Preserves dynamic status from `props.encoding_prop`, falling back to `props.encoding`
/// for hand-built test `ResolvedProperties`.
fn resolve_encoding_prop(props: &ResolvedProperties) -> RuntimeValue<EncodingKind> {
    if props.encoding_prop.is_expression() {
        RuntimeValue::Dynamic(None)
    } else {
        RuntimeValue::Static(props.encoding.clone())
    }
}

/// Preserves dynamic status from `props.binary_float_rep_prop()`, falling back to static field.
fn resolve_float_rep_prop(props: &ResolvedProperties) -> RuntimeValue<BinaryFloatRep> {
    match props.binary_float_rep_prop() {
        Some(prop) if prop.is_expression() => RuntimeValue::Dynamic(None),
        _ => RuntimeValue::Static(props.binary_float_rep()),
    }
}

/// Computes static bit length for fixed-length text strings (`Explicit` or equal min/max facets under `Implicit`).
fn compute_fixed_text_bit_length(
    simple_type: DfdlSimpleType,
    props: &ResolvedProperties,
) -> Option<usize> {
    if simple_type != DfdlSimpleType::String {
        return None;
    }
    if props.encoding_prop.is_expression() {
        return None;
    }
    match props.length_kind {
        LengthKind::Explicit => {
            if props.length_prop.as_ref().is_some_and(DfdlProp::is_expression) {
                return None;
            }
            let len = props.length?;
            match props.length_units {
                LengthUnits::Bits => Some(len),
                LengthUnits::Bytes => len.checked_mul(8),
                LengthUnits::Characters => {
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
            let facet_chars = if let Some(l) = props.facets.length {
                Some(l)
            } else if let (Some(min_l), Some(max_l)) =
                (props.facets.min_length, props.facets.max_length)
            {
                (min_l == max_l).then_some(min_l)
            } else {
                None
            }?;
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
        LengthKind::Prefixed
        | LengthKind::Delimited
        | LengthKind::EndOfParent
        | LengthKind::Pattern
        | LengthKind::Expression => None,
    }
}

//! Static wire-length bound calculation for codecs, simple elements, and complex elements.

use super::*;

/// Checks if every sequence member is `RequiredSingle` with no delimiters or dynamic expressions.
///
/// Used as a refinement check when a `Sequence` lacks a constant `const_sum` yet every
/// member has `min_bits == max_bits`, allowing `sum_min == max` to collapse to `Exact(max)`.
///
/// # Arguments
///
/// - `seq_props`: Resolved properties of the owning sequence.
/// - `seq_framing`: Framing plan of the owning sequence.
/// - `members`: Slice of member `NodeId`s inside the sequence.
/// - `framings`: Per-slot `FramingPlan` table.
/// - `analyses`: Per-slot `TermAnalysis` table.
///
/// # Returns
///
/// `true` when the sequence is ordered, has clean offset-invariant framing, and every member
/// is a `RequiredSingle` with clean offset-invariant framing.
pub(super) fn min_eq_max_static(
    seq_props: &ResolvedProperties,
    seq_framing: &FramingPlan,
    members: &[NodeId],
    framings: &[Option<FramingPlan>],
    analyses: &[TermAnalysis],
) -> bool {
    // Sequence must be ordered, cleanly framed, and offset-invariant, and every member must
    // occur exactly once without delimiters, skips, or alignment shifts.
    seq_props.sequence_kind == SequenceKind::Ordered
        && seq_framing.has_no_delimiter_or_skip_framing()
        && seq_framing.is_offset_invariant_aligned()
        && members.iter().all(|&mid| {
            analyses
                .get(mid.0 as usize)
                .is_some_and(|a| a.presence == Presence::RequiredSingle)
                && framings
                    .get(mid.0 as usize)
                    .and_then(Option::as_ref)
                    .is_some_and(|mf| {
                        mf.has_no_delimiter_or_skip_framing() && mf.is_offset_invariant_aligned()
                    })
        })
}

/// Computes bit-length bounds from a wire [`PhysicalCodecPlan`] and element [`FramingPlan`].
///
/// Measures the content region width in bits (excluding any outer `dfdl:prefixLength` header).
/// Fixed-width binary codecs with static lengths yield `BitLengthBounds::Exact(bits)`, while
/// dynamic-length, variable-width packed/BCD, and text numeric/boolean/calendar/hex codecs
/// yield bounded or unbounded `BitLengthBounds::Range`.
///
/// # Arguments
///
/// - `codec`: Lowered physical wire codec plan for a simple element.
/// - `framing`: Lowered `FramingPlan` providing explicit length and content boundary info.
///
/// # Returns
///
/// Static `BitLengthBounds` in bits.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties)
/// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Type Physical Representations)
pub(super) fn compute_wire_codec_bounds(
    codec: &PhysicalCodecPlan,
    framing: &FramingPlan,
) -> BitLengthBounds {
    match codec {
        // Binary standard integers: dynamic lengths cap at `implicit_bits`; static use explicit or natural width.
        PhysicalCodecPlan::BinaryStandardInt {
            implicit_bits,
            explicit_bits,
            dynamic_length,
            ..
        } => {
            if *dynamic_length {
                // Dynamic length expressions evaluate to `[0..implicit_bits]` at runtime.
                BitLengthBounds::Range {
                    min: 0,
                    max: Some(*implicit_bits as usize),
                }
            } else {
                // Static length resolves to `explicit_bits` if set, otherwise `implicit_bits`.
                BitLengthBounds::Exact(explicit_bits.unwrap_or(*implicit_bits as usize))
            }
        }
        // IEEE/IBM binary floats: 64 bits for `xs:double`, 32 bits for `xs:float`.
        PhysicalCodecPlan::BinaryFloat {
            is_double,
            explicit_bits,
            dynamic_length,
            ..
        } => {
            // IEEE 754 and IBM float natural widths are 64 bits (`double`) or 32 bits (`float`).
            let natural = if *is_double { 64 } else { 32 };
            if *dynamic_length {
                // Dynamic float width is bounded above by the type's natural precision width.
                BitLengthBounds::Range {
                    min: 0,
                    max: Some(natural),
                }
            } else {
                // Static float width uses explicit `dfdl:length` when specified or natural width.
                BitLengthBounds::Exact(explicit_bits.unwrap_or(natural))
            }
        }
        // Binary booleans default to 32 bits unless explicitly sized.
        PhysicalCodecPlan::BinaryBoolean {
            explicit_bits,
            dynamic_length,
            ..
        } => {
            if *dynamic_length {
                // Dynamic boolean width is capped at the 32-bit default boolean word size.
                BitLengthBounds::Range {
                    min: 0,
                    max: Some(32),
                }
            } else {
                // Static binary boolean width uses explicit bits if given, otherwise 32 bits.
                BitLengthBounds::Exact(explicit_bits.unwrap_or(32))
            }
        }
        // Binary hexBinary and arbitrary-precision decimal/integer require explicit length for exactness.
        PhysicalCodecPlan::BinaryHex {
            explicit_bits,
            dynamic_length,
            ..
        }
        | PhysicalCodecPlan::BinaryDecimalOrBigInt {
            explicit_bits,
            dynamic_length,
            ..
        } => {
            if !*dynamic_length {
                if let Some(bits) = explicit_bits {
                    // Explicit bit length fixes arbitrary-size binary integer/decimal/hex fields.
                    BitLengthBounds::Exact(*bits)
                } else {
                    // Unbounded without explicit length (e.g. delimited or implicit arbitrary integer).
                    BitLengthBounds::Range { min: 0, max: None }
                }
            } else {
                // Dynamic length expressions produce unbounded `[0..None]` static bounds.
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        // Binary calendars have fixed implicit widths for `BinarySeconds` (32) and `BinaryMilliseconds` (64).
        PhysicalCodecPlan::BinaryCalendar { rep, .. } => {
            if let Some(bits) = framing.explicit_bits() {
                // Explicit `dfdl:length` fixes the calendar representation bit width.
                BitLengthBounds::Exact(bits)
            } else if framing.content_boundary == ContentBoundary::Implicit {
                match rep {
                    // Epoch seconds occupy 32 bits; epoch milliseconds occupy 64 bits.
                    BinaryCalendarRep::BinarySeconds => BitLengthBounds::Exact(32),
                    BinaryCalendarRep::BinaryMilliseconds => BitLengthBounds::Exact(64),
                    // Packed/BCD calendars have variable digit lengths under implicit sizing.
                    BinaryCalendarRep::Packed
                    | BinaryCalendarRep::Bcd
                    | BinaryCalendarRep::Ibm4690Packed => {
                        BitLengthBounds::Range { min: 0, max: None }
                    }
                }
            } else {
                // Delimited, prefixed, or pattern-framed binary calendars are unbounded statically.
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        // Packed/BCD decimals and binary strings are exact only when explicit bit width is fixed.
        PhysicalCodecPlan::BinaryPacked { .. } | PhysicalCodecPlan::BinaryBcd { .. } => {
            if let Some(bits) = framing.explicit_bits() {
                // Packed/BCD explicit bit width fixes exact wire size.
                BitLengthBounds::Exact(bits)
            } else {
                // Implicit or variable-length packed/BCD fields remain statically unbounded.
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        // `xs:string` with `binary` representation is exact only under explicit fixed length.
        PhysicalCodecPlan::BinaryString { explicit_bits } => {
            if let Some(bits) = explicit_bits {
                BitLengthBounds::Exact(*bits)
            } else {
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        // Text strings are exact only for fixed-width single-byte encodings (`fixed_bit_length`).
        PhysicalCodecPlan::TextString {
            fixed_bit_length, ..
        } => {
            if let Some(bits) = fixed_bit_length {
                BitLengthBounds::Exact(*bits)
            } else {
                BitLengthBounds::Range { min: 0, max: None }
            }
        }
        // Variable-length text representations cannot guarantee static bit bounds.
        PhysicalCodecPlan::TextNumber { .. }
        | PhysicalCodecPlan::TextBoolean { .. }
        | PhysicalCodecPlan::TextCalendar { .. }
        | PhysicalCodecPlan::TextHexBinary { .. } => BitLengthBounds::Range { min: 0, max: None },
        // `dfdlx:repType` inherits physical wire bounds from its underlying `wire_plan`.
        PhysicalCodecPlan::RepType { wire_plan, .. } => {
            compute_wire_codec_bounds(wire_plan, framing)
        }
    }
}

/// Computes static bounds and sound `constant_content_and_value_bits` for a simple element.
///
/// `inputValueCalc` elements return `(Exact(0), None)`. Non-IVC simple elements compute wire
/// bounds via `compute_wire_codec_bounds`, and only qualify for `Some(constant_bits)` when:
/// - No `DISALLOWED_CONST_LEN_EFFECTS` flag is set locally,
/// - No delimiters or leading/trailing skips are present,
/// - `content_boundary` is `FixedBits` or `Implicit`, and
/// - The codec is a fixed-width scalar (`BinaryStandardInt`, IEEE `BinaryFloat` at natural
///   32/64-bit width, or `BinaryBoolean` in `1..=32` bits with valid non-colliding reps).
///
/// # Arguments
///
/// - `props`: Resolved HIR properties of the simple element.
/// - `framing`: Lowered `FramingPlan` for the element.
/// - `local_effects`: Term-local `EffectFlags`.
/// - `codec_opt`: Precomputed `PhysicalCodecPlan`, if available.
///
/// # Returns
///
/// `(bit_length_bounds, optional_constant_content_and_value_bits)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthUnits`)
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (`dfdl:contentLength` & `dfdl:valueLength`)
pub(super) fn compute_simple_bounds_and_constant(
    props: &ResolvedProperties,
    framing: &FramingPlan,
    local_effects: EffectFlags,
    codec_opt: Option<&PhysicalCodecPlan>,
) -> (BitLengthBounds, Option<usize>) {
    // Calculated IVC elements consume zero physical wire bits and have no wire length constant.
    if props.input_value_calc_prop.is_some() {
        return (BitLengthBounds::Exact(0), None);
    }
    // Missing codec (defensive fallback) cannot guarantee tight bounds.
    let Some(codec) = codec_opt else {
        return (BitLengthBounds::Range { min: 0, max: None }, None);
    };

    // Derive physical wire content bit-length bounds from the scalar codec.
    let bounds = compute_wire_codec_bounds(codec, framing);

    // Only binary fixed-width scalar codecs where `valueLength == contentLength` without padding,
    // delimiters, effects, or suppressed range checks qualify for O(1) constant measurement.
    let effects_ok = !local_effects.intersects(DISALLOWED_CONST_LEN_EFFECTS)
        && framing.has_no_delimiter_or_skip_framing()
        && matches!(
            framing.content_boundary,
            ContentBoundary::FixedBits(_) | ContentBoundary::Implicit
        );

    let constant_bits = if effects_ok {
        match codec {
            // Fixed-width binary standard integers in `[1..=implicit_bits]`, excluding 1-bit signed.
            PhysicalCodecPlan::BinaryStandardInt {
                signed,
                implicit_bits,
                explicit_bits,
                dynamic_length: false,
                ..
            } => {
                let n = explicit_bits.unwrap_or(*implicit_bits as usize);
                // Reject 0-bit, over-wide (> `implicit_bits`), and 1-bit signed integers.
                if n > 0 && n <= (*implicit_bits as usize) && !(*signed && n == 1) {
                    Some(n)
                } else {
                    None
                }
            }
            // IEEE 754 binary floats at exact natural width (32-bit `xs:float` or 64-bit `xs:double`).
            PhysicalCodecPlan::BinaryFloat {
                is_double,
                float_rep: RuntimeValue::Static(BinaryFloatRep::Ieee),
                explicit_bits,
                dynamic_length: false,
                ..
            } => {
                let natural = if *is_double { 64 } else { 32 };
                let n = explicit_bits.unwrap_or(natural);
                // Non-standard IEEE widths cannot be decoded/measured without validation errors.
                (n == natural).then_some(n)
            }
            // Binary booleans in `[1..=32]` bits whose true/false reps fit and do not collide.
            PhysicalCodecPlan::BinaryBoolean {
                true_rep,
                false_rep,
                explicit_bits,
                dynamic_length: false,
                ..
            } => {
                // Default boolean wire width is 32 bits when `explicit_bits` is absent.
                let n = explicit_bits.unwrap_or(32);
                ((1..=32).contains(&n) && boolean_reps_valid_for_bits(*true_rep, *false_rep, n))
                    .then_some(n)
            }
            // Text, packed, BCD, calendar, hex, string, and repType codecs are excluded because
            // trimming/padding or variable representation prevents `valueLength == contentLength`.
            _ => None,
        }
    } else {
        None
    };

    (bounds, constant_bits)
}

/// Computes static bounds and sound `constant_content_and_value_bits` for a complex element.
///
/// When the complex element carries an explicit constant bit width (`framing.explicit_bits()`),
/// returns `(Exact(bits), None)` because unused trailing padding or framing can cause
/// `valueLength != contentLength`. Otherwise propagates `child.bit_length` under clean
/// implicit/prefixed framing and propagates `child.constant_content_and_value_bits()` only
/// when non-nillable, non-suspending, free of disallowed local/subtree effects, and backed by
/// a `RequiredSingle` child with offset-invariant alignment.
///
/// # Arguments
///
/// - `_terms`: HIR term slice (reserved for symmetry with sibling helpers).
/// - `_props`: Resolved HIR properties of the complex element.
/// - `framing`: Lowered `FramingPlan` of the complex element.
/// - `framings`: Per-slot `FramingPlan` table for inspecting child alignment.
/// - `is_nillable`: Whether `nillable="true"` is declared on the complex element.
/// - `child_id`: `NodeId` of the complex type's model group child.
/// - `child`: Already-lowered `TermAnalysis` of `child_id`.
/// - `local_effects`: Term-local `EffectFlags`.
/// - `subtree_effects`: Aggregated subtree `EffectFlags`.
///
/// # Returns
///
/// `(bit_length_bounds, optional_constant_content_and_value_bits)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind`)
/// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (`dfdl:contentLength` & `dfdl:valueLength`)
pub(super) fn compute_complex_element_bounds(
    framing: &FramingPlan,
    framings: &[Option<FramingPlan>],
    is_nillable: bool,
    child_id: NodeId,
    child: &TermAnalysis,
    local_effects: EffectFlags,
    subtree_effects: EffectFlags,
) -> (BitLengthBounds, Option<usize>) {
    // Explicit bit width fixes content bounds, but cannot guarantee `valueLength == contentLength`
    // because unused trailing unused-bits/padding inside the explicit container are excluded from `valueLength`.
    if let Some(bits) = framing.explicit_bits() {
        return (BitLengthBounds::Exact(bits), None);
    }

    // Inherit child's tight bit-length bounds only when framing is implicit,
    // delimiter/skip-free, and alignment does not depend on the starting bit offset.
    // `Prefixed` complex elements include a wire prefix header outside `child.bit_length` (`AUD-C04`).
    let bounds = if framing.has_no_delimiter_or_skip_framing()
        && framing.is_offset_invariant_aligned()
        && matches!(framing.content_boundary, ContentBoundary::Implicit)
    {
        // Clean child boundary preserves exact/tight bounds directly.
        child.bit_length
    } else {
        // Unknown padding, delimiters, skips, prefix headers, or dynamic alignment loosen the upper bound.
        BitLengthBounds::Range {
            min: child.bit_length.min_bits(),
            max: None,
        }
    };

    // Only propagate child's constant content/value bits when no nillability, suspension,
    // alignment shift, delimiter/skip, or side-effect can alter the wrapped group width.
    let child_offset_ok = framings
        .get(child_id.0 as usize)
        .and_then(Option::as_ref)
        .is_some_and(FramingPlan::is_offset_invariant_aligned);
    // All 7 preconditions must hold simultaneously for complex content+value length invariance.
    let can_const_prefix = !is_nillable
        && !child.can_suspend
        && !local_effects.intersects(DISALLOWED_CONST_LEN_EFFECTS)
        && !subtree_effects.intersects(DISALLOWED_CONST_LEN_EFFECTS)
        && framing.has_no_delimiter_or_skip_framing()
        && child_offset_ok
        && matches!(
            framing.content_boundary,
            ContentBoundary::Implicit | ContentBoundary::Prefixed
        )
        && child.presence == Presence::RequiredSingle;

    // Forward child's constant width only when all soundness preconditions hold.
    let const_bits = if can_const_prefix {
        child.constant_content_and_value_bits()
    } else {
        None
    };

    (bounds, const_bits)
}

//! Shared `#![no_std]` static bit-layout helpers for DFDL backends (`dfdl-validator`, `dfdl-jit`).
//!
//! Centralizes static alignment advancement, GFD.240 §11.4 `dfdl:bitOrder` byte-boundary checks,
//! and static explicit/implicit simple-element bit-width computation so ahead-of-time backends
//! share identical normative framing rules instead of duplicating them.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder` changes at byte boundaries)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and `alignmentKind`)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Explicit and implicit lengths)

use super::codec::PhysicalCodecPlan;
use super::framing::FramingPlan;
use super::lowering::{SemanticSchema, SemanticTerm, SemanticTermKind};
use crate::types::{AlignmentKind, BinaryCalendarRep};
use dfdl_core::io::traits::BitOrder;

/// Error returned by [`apply_static_alignment`] when `alignmentKind="manual"` encounters an
/// unaligned static bit cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaticAlignmentError {
    /// Manual alignment requires the preceding layout to end on an exact multiple of `alignment_bits`.
    ManualUnaligned,
}

/// Applies static `dfdl:alignment` to `cursor` (in bits), returning the pad bits inserted.
///
/// For `alignment_bits <= 1`, returns `Ok(0)` without moving `cursor`. For
/// `AlignmentKind::Automatic`, advances `cursor` by `framing.alignment_pad_bits(*cursor)`.
/// For `AlignmentKind::Manual`, verifies `framing.is_aligned(*cursor)` and returns
/// [`StaticAlignmentError::ManualUnaligned`] otherwise.
#[inline]
pub fn apply_static_alignment(
    cursor: &mut usize,
    framing: &FramingPlan,
) -> Result<usize, StaticAlignmentError> {
    if framing.alignment_bits <= 1 {
        return Ok(0);
    }
    match framing.alignment_kind {
        AlignmentKind::Manual => {
            if framing.is_aligned(*cursor) {
                Ok(0)
            } else {
                Err(StaticAlignmentError::ManualUnaligned)
            }
        }
        AlignmentKind::Automatic => {
            let pad = framing.alignment_pad_bits(*cursor);
            *cursor = cursor.saturating_add(pad);
            Ok(pad)
        }
    }
}

/// Validates and updates the active `dfdl:bitOrder` at `cursor` (GFD.240 §11.4).
///
/// Returns `true` when the bit order is unchanged or switches cleanly on a byte boundary
/// (`cursor % 8 == 0`, updating `*current`). Returns `false` when a bit-order change occurs
/// off a byte boundary.
#[inline]
#[must_use]
pub fn check_static_bit_order_change(
    current: &mut BitOrder,
    framing: &FramingPlan,
    cursor: usize,
) -> bool {
    if framing.bit_order == *current {
        return true;
    }
    if !cursor.is_multiple_of(8) {
        return false;
    }
    *current = framing.bit_order;
    true
}

/// Computes the exact static bit width of a fixed-size simple element term, if known.
///
/// Returns `None` for variable-length, delimited, dynamic, or complex terms.
#[must_use]
pub fn static_explicit_or_implicit_bit_width(
    schema: &SemanticSchema,
    term: &SemanticTerm,
) -> Option<usize> {
    let SemanticTermKind::SimpleElement { codec, .. } = &term.kind else {
        return None;
    };
    match codec {
        PhysicalCodecPlan::BinaryStandardInt {
            implicit_bits,
            explicit_bits,
            ..
        } => Some(explicit_bits.unwrap_or(usize::from(*implicit_bits))),
        PhysicalCodecPlan::BinaryFloat { is_double, .. } => Some(if *is_double { 64 } else { 32 }),
        PhysicalCodecPlan::BinaryBoolean { explicit_bits, .. } => Some(explicit_bits.unwrap_or(32)),
        PhysicalCodecPlan::TextString {
            fixed_bit_length: Some(bits),
            ..
        } => Some(*bits),
        PhysicalCodecPlan::BinaryCalendar {
            rep: BinaryCalendarRep::Bcd,
            ..
        } => term
            .calendar_plan(schema)
            .and_then(|c| c.bcd_layout.as_ref())
            .map(|l| usize::from(l.byte_len).saturating_mul(8)),
        _ => None,
    }
}

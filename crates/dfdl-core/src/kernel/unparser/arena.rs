//! Direct zero-allocation unparsing from a reusable [`InfosetArena`].
//!
//! # Architecture Role
//!
//! Walks an [`InfosetArena`] in-place using compact node cursors and encodes directly into
//! [`BitWriter`](crate::io::BitWriter) with zero intermediate `InfosetDocument`, `DfdlValue`,
//! `Vec`, or `String` allocations when [`schema_supports_direct_arena_unparse`] holds:
//! - Eligible schemas unparse directly from [`InfosetArena`] (with zero steady-state heap
//!   allocations when writing to [`FixedSliceByteSink`](crate::io::FixedSliceByteSink) or a
//!   reused [`VecByteSink`](crate::io::VecByteSink)).
//! - Ineligible schemas delegate up-front to [`InfosetArena::to_document`] +
//!   [`UnparserEngine::unparse_document_with_diagnostics`].
//! - Runtime unparse, encoding, or structural mismatches on direct-eligible schemas always
//!   return `Err(DFDLError)` directly and **never** fall back silently.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Alignment)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Unparsing)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)

extern crate alloc;
use alloc::vec::Vec;

use super::framing::write_fill_padding;
use super::UnparserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{
    ArenaElementState, ArenaNode, ArenaNodeId, ArenaValue, ARENA_NONE, DfdlSimpleType,
    InfosetArena,
};
use crate::io::bitstream::BitWriter;
use crate::io::traits::ByteSink;
use crate::io::{BitOrder, ByteOrder};
use crate::kernel::parser::arena::{arena_value_to_usize, extract_bool_reps};
use crate::kernel::shared::binary_scalar::{
    encode_aligned_int_slice, encode_bcd_layout_arena, encode_binary_boolean_bits,
    encode_fixed_ascii_padded, encode_ieee_float32_bits, encode_ieee_float64_bits,
    needs_byte_swap_unparse,
};
use crate::kernel::ValidationMode;
use crate::schema::semantic::arena_eligibility::{
    decode_single_ascii_pad_byte, extract_ovc_count_sibling_local, extract_parent_sibling_local,
    static_ascii_initiator,
};
use crate::schema::semantic::{
    ChoiceUnparseMatch, ContentBoundary, ExprOrigin, FixedBinaryScalarCodec,
    FixedBinarySequencePlan, OccurrencePlan, PhysicalCodecPlan, RuntimeValue, SemanticSchema,
    SemanticTerm, SemanticTermKind,
};
use crate::schema::types::{
    BinaryCalendarRep, NodeId, OccursCountKind, TextJustification, TextPadKind,
};
use crate::types::QName;

/// Cursor tracking unparsed child traversal inside one parent [`ArenaNode`] with zero allocation.
#[derive(Clone, Copy)]
struct ArenaChildCursor {
    /// Next unconsumed child index within the parent node, or [`ARENA_NONE`] at tail.
    next_id: u32,
}

impl ArenaChildCursor {
    /// Creates a cursor positioned at the first child of `parent_id` in `arena`.
    #[inline]
    fn of_parent(arena: &InfosetArena, parent_id: ArenaNodeId) -> Self {
        let first = arena.node(parent_id).map_or(ARENA_NONE, |n| n.first_child);
        Self { next_id: first }
    }

    /// Borrows the current node without advancing.
    #[inline]
    fn peek<'a>(&self, arena: &'a InfosetArena) -> Option<(ArenaNodeId, &'a ArenaNode)> {
        if self.next_id == ARENA_NONE {
            return None;
        }
        let id = ArenaNodeId(self.next_id);
        let node = arena.node(id)?;
        Some((id, node))
    }

    /// Advances the cursor past the current child, returning its `(ArenaNodeId, &ArenaNode)`.
    #[inline]
    fn take<'a>(&mut self, arena: &'a InfosetArena) -> Option<(ArenaNodeId, &'a ArenaNode)> {
        let (id, node) = self.peek(arena)?;
        self.next_id = node.next_sibling;
        Some((id, node))
    }
}

/// Returns `true` when `schema` was statically precomputed as eligible for direct
/// zero-allocation unparsing from [`InfosetArena`].
#[inline]
#[must_use]
pub(crate) const fn schema_supports_direct_arena_unparse(schema: &SemanticSchema) -> bool {
    schema.capabilities().supports_direct_arena_unparse()
}

/// Extracts raw unsigned 64-bit representation of an integer [`ArenaValue`].
#[inline]
fn extract_arena_int_raw_u64(val: ArenaValue) -> Option<u64> {
    match val {
        ArenaValue::Byte(v) => Some(v as i64 as u64),
        ArenaValue::Short(v) => Some(v as i64 as u64),
        ArenaValue::Int(v) => Some(v as i64 as u64),
        ArenaValue::Long(v) => Some(v as u64),
        ArenaValue::UnsignedByte(v) => Some(u64::from(v)),
        ArenaValue::UnsignedShort(v) => Some(u64::from(v)),
        ArenaValue::UnsignedInt(v) => Some(u64::from(v)),
        ArenaValue::UnsignedLong(v) => Some(v),
        _ => None,
    }
}

/// Converts a `usize` count into an integer [`ArenaValue`] matching `st`.
#[inline]
fn usize_to_arena_int(count: usize, st: DfdlSimpleType) -> Option<ArenaValue> {
    match st {
        DfdlSimpleType::Byte => i8::try_from(count).ok().map(ArenaValue::Byte),
        DfdlSimpleType::Short => i16::try_from(count).ok().map(ArenaValue::Short),
        DfdlSimpleType::Int => i32::try_from(count).ok().map(ArenaValue::Int),
        DfdlSimpleType::Long => i64::try_from(count).ok().map(ArenaValue::Long),
        DfdlSimpleType::UnsignedByte => u8::try_from(count).ok().map(ArenaValue::UnsignedByte),
        DfdlSimpleType::UnsignedShort => u16::try_from(count).ok().map(ArenaValue::UnsignedShort),
        DfdlSimpleType::UnsignedInt => u32::try_from(count).ok().map(ArenaValue::UnsignedInt),
        DfdlSimpleType::UnsignedLong => u64::try_from(count).ok().map(ArenaValue::UnsignedLong),
        _ => None,
    }
}

/// Checks whether an [`ArenaValue`] fits and matches a [`FixedBinaryScalarCodec`].
#[inline]
fn arena_value_fits_codec(
    codec: &FixedBinaryScalarCodec,
    val: ArenaValue,
    bytes_slab: &[u8],
) -> bool {
    match *codec {
        FixedBinaryScalarCodec::Int {
            simple_type, bits, ..
        } => {
            let fits_signed = |v: i128| -> bool {
                if bits >= 64 {
                    return true;
                }
                let half = 1i128
                    .checked_shl(u32::from(bits.saturating_sub(1)))
                    .unwrap_or(i128::MAX);
                let min = 0i128.saturating_sub(half);
                let max = half.saturating_sub(1);
                v >= min && v <= max
            };
            let fits_unsigned = |v: u64| -> bool {
                if bits >= 64 {
                    return true;
                }
                v <= (1u64 << u32::from(bits)).saturating_sub(1)
            };
            match (simple_type, val) {
                (DfdlSimpleType::Byte, ArenaValue::Byte(v)) => fits_signed(i128::from(v)),
                (DfdlSimpleType::Short, ArenaValue::Short(v)) => fits_signed(i128::from(v)),
                (DfdlSimpleType::Int, ArenaValue::Int(v)) => fits_signed(i128::from(v)),
                (DfdlSimpleType::Long, ArenaValue::Long(v)) => fits_signed(i128::from(v)),
                (DfdlSimpleType::UnsignedByte, ArenaValue::UnsignedByte(v)) => {
                    fits_unsigned(u64::from(v))
                }
                (DfdlSimpleType::UnsignedShort, ArenaValue::UnsignedShort(v)) => {
                    fits_unsigned(u64::from(v))
                }
                (DfdlSimpleType::UnsignedInt, ArenaValue::UnsignedInt(v)) => {
                    fits_unsigned(u64::from(v))
                }
                (DfdlSimpleType::UnsignedLong, ArenaValue::UnsignedLong(v)) => fits_unsigned(v),
                _ => false,
            }
        }
        FixedBinaryScalarCodec::Float32 { .. } => matches!(val, ArenaValue::Float(_)),
        FixedBinaryScalarCodec::Float64 { .. } => matches!(val, ArenaValue::Double(_)),
        FixedBinaryScalarCodec::Bool { .. } => matches!(val, ArenaValue::Boolean(_)),
        FixedBinaryScalarCodec::FixedAsciiString {
            byte_len,
            pad_byte,
            justification,
            ..
        } => match val {
            ArenaValue::String(span) => {
                let start = span.offset as usize;
                let end = start.saturating_add(span.len as usize);
                let Some(slice) = bytes_slab.get(start..end) else {
                    return false;
                };
                slice.is_ascii()
                    && usize::try_from(byte_len).ok().is_some_and(|len| {
                        slice.len() == len
                            || (pad_byte.is_some()
                                && justification != TextJustification::None
                                && slice.len() < len)
                    })
            }
            _ => false,
        },
        FixedBinaryScalarCodec::BinaryBcdCalendar { simple_type, .. } => matches!(
            (simple_type, val),
            (
                DfdlSimpleType::DateTime,
                ArenaValue::DateTime(_) | ArenaValue::DateTimeRaw(_)
            ) | (
                DfdlSimpleType::Date,
                ArenaValue::Date(_) | ArenaValue::DateRaw(_)
            ) | (
                DfdlSimpleType::Time,
                ArenaValue::Time(_) | ArenaValue::TimeRaw(_)
            )
        ),
    }
}

/// Counts visible non-`Absent` siblings matching `local` under `parent_id` in `arena`.
#[inline]
fn count_parent_siblings(arena: &InfosetArena, parent_id: ArenaNodeId, local: &str) -> usize {
    let mut n: usize = 0;
    for (_, child) in arena.children(parent_id) {
        if !child.is_hidden()
            && child.name.local_name == local
            && !matches!(child.state, ArenaElementState::Absent)
        {
            n = n.saturating_add(1);
        }
    }
    n
}

/// Mutable validation diagnostic collector borrowed when `ValidationMode != Off`.
struct DirectArenaUnparseValidation<'v> {
    /// Diagnostic list accumulating non-fatal validation errors.
    errors: &'v mut Vec<DFDLError>,
    /// Counter tracking diagnostics dropped on allocation failure.
    dropped: &'v mut usize,
}

/// Lightweight, stack-only direct arena unparser (~40 B, zero `UndoMap`/`BTreeMap`/`RefCell`/`Vec`).
///
/// Generic over `BS: ByteSink + ?Sized` so [`unparse_arena`] executes with monomorphized I/O
/// while [`UnparserEngine::unparse_arena_with_diagnostics`] reuses the exact same runner over `dyn ByteSink`.
struct DirectArenaUnparser<'a, 'v, BS: ByteSink + ?Sized> {
    /// Immutable lowered Semantic IR schema.
    schema: &'a SemanticSchema,
    /// Borrowed bit-level output stream.
    writer: &'a mut BitWriter<BS>,
    /// Forces member-by-member execution instead of fixed-binary fusion when `true`.
    force_general_exec: bool,
    /// Counter incremented for each sequence executed via `FixedBinarySequencePlan`.
    fused_sequence_hits: usize,
    /// Optional validation collector (`None` on fast `ValidationMode::Off` stateless runs).
    validation: Option<DirectArenaUnparseValidation<'v>>,
}

/// Unparses directly from a populated [`InfosetArena`] into `writer` without constructing a full
/// [`UnparserEngine`] when the schema supports direct arena unparsing.
///
/// Executes with validation disabled (`ValidationMode::Off`) and static monomorphized I/O over
/// `BitWriter<BS>`, performing zero steady-state heap allocations when paired with a reused
/// [`VecByteSink`](crate::io::VecByteSink) or [`FixedSliceByteSink`](crate::io::FixedSliceByteSink).
/// Ineligible schemas automatically delegate to [`UnparserEngine::unparse_arena`].
///
/// # Arguments
/// - `schema`: Compiled schema (`&SemanticSchema` or wrapper implementing `AsRef<SemanticSchema>`).
/// - `writer`: Mutable [`BitWriter`] receiving encoded wire bits.
/// - `arena`: Populated source [`InfosetArena`] containing a valid root element.
///
/// # Errors
/// Returns any fatal unparse, type mismatch, BCD, frame overflow, or missing-element error.
pub fn unparse_arena<BS: ByteSink, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    writer: &mut BitWriter<BS>,
    arena: &InfosetArena,
) -> DFDLResult<()> {
    let schema = schema.as_ref();
    if !schema_supports_direct_arena_unparse(schema) {
        let mut engine = UnparserEngine::new(schema, writer);
        return engine.unparse_arena(arena);
    }

    let Some(root_arena_id) = arena.root() else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: InfosetArena is empty (no root element)",
        ));
    };
    let root_term_id = schema.root_element_id();
    let mut runner = DirectArenaUnparser {
        schema,
        writer,
        force_general_exec: false,
        fused_sequence_hits: 0,
        validation: None,
    };
    runner.arena_unparse_root(root_term_id, arena, root_arena_id)?;
    runner.writer.flush()
}

impl<'a> UnparserEngine<'a> {
    /// Unparses directly from a reusable [`InfosetArena`], returning validation diagnostics.
    ///
    /// # Errors
    ///
    /// Returns any fatal unparse, type mismatch, BCD, frame overflow, or missing-element error.
    pub fn unparse_arena_with_diagnostics(
        &mut self,
        arena: &InfosetArena,
    ) -> DFDLResult<Vec<DFDLError>> {
        self.validation_errors.clear();
        self.validation_errors_dropped = 0;

        if !schema_supports_direct_arena_unparse(self.schema) {
            let doc = arena.to_document()?;
            let mut buf_sink = crate::io::VecByteSink::new();
            let bit_order = self.writer.bit_order();
            let byte_order = self.writer.byte_order();
            let val_errs = {
                let mut sub_writer = crate::io::BitWriter::new(&mut buf_sink, bit_order, byte_order);
                let mut sub = UnparserEngine::new(self.schema, &mut sub_writer);
                sub.validation_mode = self.validation_mode;
                sub.function_registry = self.function_registry;
                sub.layer_registry = self.layer_registry;
                sub.force_general_exec = self.force_general_exec;
                sub.debug_trace = self.debug_trace;
                sub.active_variable_map = self.active_variable_map.take();
                let res = sub.unparse_document_with_diagnostics(&doc);
                self.active_variable_map = sub.active_variable_map.take();
                self.validation_errors_dropped = self
                    .validation_errors_dropped
                    .saturating_add(sub.validation_errors_dropped);
                self.warnings.extend(core::mem::take(&mut sub.warnings));
                self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(sub.fused_sequence_hits);
                self.fused_sequence_fallbacks = self
                    .fused_sequence_fallbacks
                    .saturating_add(sub.fused_sequence_fallbacks);
                let (_, errs) = res?;
                errs
            };
            self.writer.write_bytes(buf_sink.as_slice())?;
            self.writer.flush()?;
            return Ok(val_errs);
        }

        let Some(root_arena_id) = arena.root() else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Unparse Error: InfosetArena is empty (no root element)",
            ));
        };
        let root_term_id = self.schema.root_element_id();
        let validation = if self.validation_mode != ValidationMode::Off
            && !self.suppress_stop_value_side_effects
        {
            Some(DirectArenaUnparseValidation {
                errors: &mut self.validation_errors,
                dropped: &mut self.validation_errors_dropped,
            })
        } else {
            None
        };
        let unparse_res = {
            let mut runner = DirectArenaUnparser {
                schema: self.schema,
                writer: self.writer,
                force_general_exec: self.force_general_exec,
                fused_sequence_hits: 0,
                validation,
            };
            let res = runner.arena_unparse_root(root_term_id, arena, root_arena_id);
            self.fused_sequence_hits = self
                .fused_sequence_hits
                .saturating_add(runner.fused_sequence_hits);
            res
        };
        unparse_res?;
        self.writer.flush()?;

        if self.validation_mode != ValidationMode::Off {
            Ok(core::mem::take(&mut self.validation_errors))
        } else {
            Ok(Vec::new())
        }
    }

    /// Unparses directly from a reusable [`InfosetArena`], failing on the first validation
    /// error when [`ValidationMode`] is `Limited` or `Full`.
    ///
    /// # Errors
    ///
    /// Propagates unparse/validation errors.
    pub fn unparse_arena(&mut self, arena: &InfosetArena) -> DFDLResult<()> {
        let mut errs = self.unparse_arena_with_diagnostics(arena)?;
        if !errs.is_empty() {
            return Err(errs.remove(0));
        }
        Ok(())
    }
}

impl<'a, 'v, BS: ByteSink + ?Sized> DirectArenaUnparser<'a, 'v, BS> {
    /// Validates byte-boundary alignment before switching `writer`'s `dfdl:bitOrder` (§11.3, §11.4).
    #[inline]
    fn ensure_bit_order(&mut self, target: BitOrder) -> DFDLResult<()> {
        if self.writer.bit_order() != target {
            crate::kernel::shared::framing::check_bit_order_byte_boundary(
                self.writer.position().0,
            )?;
            self.writer.set_bit_order(target);
        }
        Ok(())
    }

    /// Writes a multi-bit binary integer using canonical byte swapping when requested.
    #[inline]
    fn write_ordered_binary_int(
        &mut self,
        raw_u64: u64,
        bits: usize,
        needs_byte_swap: bool,
    ) -> DFDLResult<()> {
        let val_u64 = if needs_byte_swap {
            crate::util::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
        } else {
            raw_u64
        };
        self.writer.write_bits(val_u64, bits)
    }

    /// Records facet and `@fixed` validation diagnostics for an `ArenaValue` when validation is enabled.
    fn validate_unparse_scalar(
        &mut self,
        term: &SemanticTerm,
        arena: &InfosetArena,
        av: &ArenaValue,
        elem_name: &QName,
    ) {
        let Some(ref mut val_state) = self.validation else {
            return;
        };
        let Some(vplan) = self.schema.validation_plan(term.id) else {
            return;
        };
        let check_facets = vplan.has_facet_constraints || vplan.string_as_xml;
        let check_fixed = vplan.has_fixed_constraint;
        if !check_facets && !check_fixed {
            return;
        }
        let val = arena.to_dfdl_value(av);
        if check_facets {
            let dropped = self.schema.push_facet_validation_errors(
                term,
                &val,
                elem_name,
                None,
                val_state.errors,
            );
            *val_state.dropped = val_state.dropped.saturating_add(dropped);
        }
        if check_fixed {
            if let Some(st) = term.simple_type() {
                if !self.schema.push_fixed_value_validation_error(
                    term,
                    &val,
                    st,
                    elem_name,
                    None,
                    val_state.errors,
                ) {
                    *val_state.dropped = val_state.dropped.saturating_add(1);
                }
            }
        }
    }

    /// Aligns the bitstream writer forward to a multiple of `align_bits` using `fill_byte`.
    #[inline]
    fn arena_align_writer(&mut self, align_bits: usize, fill_byte: u8) -> DFDLResult<()> {
        if align_bits > 1 {
            let pos = self.writer.position().0;
            let rem = pos.checked_rem(align_bits).unwrap_or(0);
            if rem != 0 {
                let pad_bits = align_bits.saturating_sub(rem);
                write_fill_padding(self.writer, u64::from(fill_byte), pad_bits)?;
            }
        }
        Ok(())
    }

    /// Emits a static ASCII literal initiator configured on `term`.
    #[inline]
    fn arena_write_initiator(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        let Some(lit) = static_ascii_initiator(self.schema, term) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Non-static initiator encountered on direct arena unparse path",
            ));
        };
        if !lit.is_empty() {
            self.writer.write_bytes(lit)?;
        }
        Ok(())
    }

    /// Unparses the root complex or simple element node (`root_arena_id`).
    fn arena_unparse_root(
        &mut self,
        term_id: NodeId,
        arena: &InfosetArena,
        root_arena_id: ArenaNodeId,
    ) -> DFDLResult<()> {
        let Some(term) = self.schema.semantic_term(term_id) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Root term NodeId missing from schema",
            ));
        };
        let Some(root_node) = arena.node(root_arena_id) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Unparse,
                "Unparse Error: Root node missing from InfosetArena",
            ));
        };
        if root_node.name != term.name {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Expected root element '{}', found '{}'",
                    term.name.local_name, root_node.name.local_name
                ),
            ));
        }
        match &term.kind {
            SemanticTermKind::ComplexElement { child_id, .. } => {
                self.arena_unparse_one_complex(term, *child_id, arena, root_arena_id, root_node)
            }
            SemanticTermKind::SimpleElement {
                simple_type, codec, ..
            } => self.arena_unparse_one_simple(
                term,
                *simple_type,
                codec,
                arena,
                None,
                root_node,
            ),
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema root term must be an element",
            )),
        }
    }

    /// Dispatches one schema term inside `parent_arena_id` advancing `cursor`.
    fn arena_unparse_term(
        &mut self,
        term_id: NodeId,
        arena: &InfosetArena,
        parent_id: ArenaNodeId,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        let Some(term) = self.schema.semantic_term(term_id) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Term NodeId missing from compiled schema",
            ));
        };

        match &term.kind {
            SemanticTermKind::SimpleElement {
                simple_type,
                codec,
                occurrence,
                ..
            } => self.arena_unparse_simple_member(
                term,
                *simple_type,
                codec,
                occurrence,
                arena,
                parent_id,
                cursor,
            ),
            SemanticTermKind::ComplexElement {
                child_id,
                occurrence,
                ..
            } => self.arena_unparse_complex_member(
                term, *child_id, occurrence, arena, parent_id, cursor,
            ),
            SemanticTermKind::Sequence(seq) => {
                self.ensure_bit_order(term.framing.bit_order)?;
                self.arena_align_writer(term.framing.alignment_bits, term.framing.fill_byte)?;
                if !self.force_general_exec {
                    if let Some(ref fb) = seq.fixed_binary {
                        return self.arena_unparse_fixed_binary_seq(fb, arena, cursor);
                    }
                }
                for mp in &seq.members {
                    self.arena_unparse_term(mp.member_id, arena, parent_id, cursor)?;
                }
                Ok(())
            }
            SemanticTermKind::Choice(ch) => {
                self.ensure_bit_order(term.framing.bit_order)?;
                self.arena_align_writer(term.framing.alignment_bits, term.framing.fill_byte)?;
                let Some((_, child)) = cursor.peek(arena) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: Choice expected element occurrence in InfosetArena",
                    ));
                };
                let branch_id = match ch.select_unparse_branch(&child.name) {
                    Some(ChoiceUnparseMatch::Unique(id)) => id,
                    Some(ChoiceUnparseMatch::Ambiguous { first_branch }) => first_branch,
                    None => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Choice found unexpected element '{}'",
                                child.name.local_name
                            ),
                        ));
                    }
                };
                self.arena_unparse_term(branch_id, arena, parent_id, cursor)
            }
            SemanticTermKind::GroupRef(gr) => {
                self.ensure_bit_order(term.framing.bit_order)?;
                self.arena_align_writer(term.framing.alignment_bits, term.framing.fill_byte)?;
                self.arena_unparse_term(gr.ultimate_target, arena, parent_id, cursor)
            }
        }
    }

    /// Unparses one materialized complex element node (`elem_id`).
    fn arena_unparse_one_complex(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        arena: &InfosetArena,
        elem_id: ArenaNodeId,
        elem_node: &ArenaNode,
    ) -> DFDLResult<()> {
        if elem_node.name != term.name {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Expected element '{}', found '{}'",
                    term.name.local_name, elem_node.name.local_name
                ),
            ));
        }
        self.ensure_bit_order(term.framing.bit_order)?;
        self.arena_align_writer(term.framing.alignment_bits, term.framing.fill_byte)?;
        self.arena_write_initiator(term)?;

        let start_bit = self.writer.position().0;
        let mut inner_cursor = ArenaChildCursor::of_parent(arena, elem_id);
        self.arena_unparse_term(child_id, arena, elem_id, &mut inner_cursor)?;

        if inner_cursor.peek(arena).is_some() {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Unconsumed trailing children in complex element '{}'",
                    term.name.local_name
                ),
            ));
        }

        if let ContentBoundary::FixedBits(exp_bits) = term.framing.content_boundary {
            let written = self.writer.position().0.saturating_sub(start_bit);
            if written > exp_bits {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Complex element '{}' wrote {} bits exceeding explicit length {} bits",
                        term.name.local_name, written, exp_bits
                    ),
                ));
            }
            if written < exp_bits {
                let pad_bits = exp_bits.saturating_sub(written);
                write_fill_padding(self.writer, u64::from(term.framing.fill_byte), pad_bits)?;
            }
        }
        Ok(())
    }

    /// Unparses consecutive occurrences of a complex element under `parent_id`.
    fn arena_unparse_complex_member(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        occ: &OccurrencePlan,
        arena: &InfosetArena,
        parent_id: ArenaNodeId,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        let fixed_target = match occ.occurs_count_kind {
            OccursCountKind::Fixed => occ.max_occurs,
            OccursCountKind::Implicit => {
                if occ.max_occurs.is_some_and(|m| occ.min_occurs == m) {
                    occ.max_occurs
                } else {
                    None
                }
            }
            OccursCountKind::Expression => {
                if occ.is_scalar {
                    Some(1)
                } else if let Some(c) = occ.occurs_count_constant {
                    Some(c)
                } else {
                    let local = self
                        .schema
                        .term_expr_ast(term.id, ExprOrigin::OccursCount)
                        .and_then(extract_parent_sibling_local)
                        .ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::InternalInvariant,
                                "Unsupported occursCount AST in direct arena unparser",
                            )
                        })?;
                    let cnt = arena_resolve_sibling_count_value(arena, parent_id, local)?;
                    Some(cnt)
                }
            }
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Unsupported OccursCountKind on complex direct arena unparse",
                ));
            }
        };

        let mut unparsed: usize = 0;
        let max_limit = fixed_target.or(occ.max_occurs).unwrap_or(usize::MAX);
        while unparsed < max_limit {
            let Some((cid, cnode)) = cursor.peek(arena) else {
                break;
            };
            if cnode.name != term.name {
                break;
            }
            if matches!(cnode.state, ArenaElementState::Absent) {
                let _ = cursor.take(arena);
                break;
            }
            let _ = cursor.take(arena);
            self.arena_unparse_one_complex(term, child_id, arena, cid, cnode)?;
            unparsed = unparsed.saturating_add(1);
        }

        if let Some(req) = fixed_target {
            if unparsed != req {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Element '{}' expected {} occurrences, found {}",
                        term.name.local_name, req, unparsed
                    ),
                ));
            }
        } else if unparsed < occ.min_occurs {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Element '{}' expected at least {} occurrences, found {}",
                    term.name.local_name, occ.min_occurs, unparsed
                ),
            ));
        }
        Ok(())
    }

    /// Unparses one or more occurrences of a standalone simple element member.
    #[allow(clippy::too_many_arguments)]
    fn arena_unparse_simple_member(
        &mut self,
        term: &SemanticTerm,
        simple_type: DfdlSimpleType,
        codec: &PhysicalCodecPlan,
        occ: &OccurrencePlan,
        arena: &InfosetArena,
        parent_id: ArenaNodeId,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        let ovc_local = self
            .schema
            .term_expr_ast(term.id, ExprOrigin::OutputValueCalc)
            .and_then(extract_ovc_count_sibling_local);
        if let Some(local) = ovc_local {
            // Compute `fn:count(../<local>)` directly from `parent_id`'s children in `arena`.
            let counted = count_parent_siblings(arena, parent_id, local);
            let computed = usize_to_arena_int(counted, simple_type).ok_or_else(|| {
                DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: fn:count result out of range for target OVC integer type",
                )
            })?;
            // Consume pre-existing OVC placeholder/parsed node at cursor when present.
            if let Some((_, cnode)) = cursor.peek(arena) {
                if cnode.name == term.name {
                    let _ = cursor.take(arena);
                }
            }
            return self.arena_encode_simple_element_value(term, codec, arena, computed);
        }

        let target_count = match occ.occurs_count_kind {
            OccursCountKind::Fixed | OccursCountKind::Implicit => {
                if occ.is_scalar {
                    1
                } else {
                    occ.max_occurs.ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Unbounded non-expression simple array in direct arena unparser",
                        )
                    })?
                }
            }
            OccursCountKind::Expression => {
                if occ.is_scalar {
                    1
                } else if let Some(c) = occ.occurs_count_constant {
                    c
                } else {
                    let local = self
                        .schema
                        .term_expr_ast(term.id, ExprOrigin::OccursCount)
                        .and_then(extract_parent_sibling_local)
                        .ok_or_else(|| {
                            DFDLError::new_static(
                                DFDLErrorKind::InternalInvariant,
                                "Unsupported occursCount AST in direct arena unparser",
                            )
                        })?;
                    arena_resolve_sibling_count_value(arena, parent_id, local)?
                }
            }
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Unsupported OccursCountKind on simple direct arena unparse",
                ));
            }
        };

        for _ in 0..target_count {
            let Some((_, node)) = cursor.take(arena) else {
                return Err(DFDLError::new(
                    DFDLErrorKind::Unparse,
                    &alloc::format!(
                        "Unparse Error: Missing simple element '{}' in InfosetArena",
                        term.name.local_name
                    ),
                ));
            };
            self.arena_unparse_one_simple(
                term,
                simple_type,
                codec,
                arena,
                Some(parent_id),
                node,
            )?;
        }
        Ok(())
    }

    /// Validates, frames, and writes one simple `ArenaNode`'s value.
    fn arena_unparse_one_simple(
        &mut self,
        term: &SemanticTerm,
        _simple_type: DfdlSimpleType,
        codec: &PhysicalCodecPlan,
        arena: &InfosetArena,
        _parent_id: Option<ArenaNodeId>,
        node: &ArenaNode,
    ) -> DFDLResult<()> {
        if node.name != term.name {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Expected element '{}', found '{}'",
                    term.name.local_name, node.name.local_name
                ),
            ));
        }
        let ArenaElementState::Value(av) = node.state else {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &alloc::format!(
                    "Unparse Error: Element '{}' has no scalar value",
                    term.name.local_name
                ),
            ));
        };
        self.arena_encode_simple_element_value(term, codec, arena, av)
    }

    /// Validates (when validation is active) and writes one scalar `ArenaValue`.
    fn arena_encode_simple_element_value(
        &mut self,
        term: &SemanticTerm,
        codec: &PhysicalCodecPlan,
        arena: &InfosetArena,
        av: ArenaValue,
    ) -> DFDLResult<()> {
        self.validate_unparse_scalar(term, arena, &av, &term.name);
        self.ensure_bit_order(term.framing.bit_order)?;
        self.arena_align_writer(term.framing.alignment_bits, term.framing.fill_byte)?;
        if matches!(codec, PhysicalCodecPlan::TextString { .. }) {
            self.arena_align_writer(8, term.framing.fill_byte)?;
        }
        self.arena_write_initiator(term)?;
        self.arena_write_simple_codec(term, codec, arena, av)
    }

    /// Encodes one standalone [`PhysicalCodecPlan`] directly from `ArenaValue` into `self.writer`.
    fn arena_write_simple_codec(
        &mut self,
        term: &SemanticTerm,
        codec: &PhysicalCodecPlan,
        arena: &InfosetArena,
        av: ArenaValue,
    ) -> DFDLResult<()> {
        let err_mismatch = |msg: &'static str| DFDLError::new_static(DFDLErrorKind::Unparse, msg);
        match *codec {
            PhysicalCodecPlan::BinaryStandardInt {
                simple_type,
                implicit_bits,
                explicit_bits,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                let bits = explicit_bits.unwrap_or(usize::from(implicit_bits));
                self.ensure_bit_order(bit_order)?;
                // Verify simple_type matches or is coercible numeric matching general fits rules.
                let raw_u64 = arena_int_for_simple_type(av, simple_type, bits)
                    .ok_or_else(|| err_mismatch("Unparse Error: Integer value does not match element type/width"))?;
                if bit_order == BitOrder::MostSignificantBitFirst
                    && bits % 8 == 0
                    && bits <= 64
                    && self.writer.position().0.is_multiple_of(8)
                {
                    let mut stack = [0u8; 8];
                    let nbytes = bits / 8;
                    if let Some(dst) = stack.get_mut(..nbytes) {
                        if encode_aligned_int_slice(dst, raw_u64, byte_order) {
                            return self.writer.write_bytes(dst);
                        }
                    }
                }
                let swap = needs_byte_swap_unparse(byte_order, bit_order);
                if bits <= 8 {
                    self.writer.write_bits(raw_u64, bits)
                } else {
                    self.write_ordered_binary_int(raw_u64, bits, swap)
                }
            }
            PhysicalCodecPlan::BinaryFloat {
                is_double,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                self.ensure_bit_order(bit_order)?;
                let swap = needs_byte_swap_unparse(byte_order, bit_order);
                match (is_double, av) {
                    (false, ArenaValue::Float(f)) => {
                        let ordered = encode_ieee_float32_bits(f, swap);
                        self.writer.write_bits(u64::from(ordered), 32)
                    }
                    (true, ArenaValue::Double(d)) => {
                        let ordered = encode_ieee_float64_bits(d, swap);
                        self.writer.write_bits(ordered, 64)
                    }
                    _ => Err(err_mismatch("Unparse Error: Expected IEEE float/double value")),
                }
            }
            PhysicalCodecPlan::BinaryBoolean {
                true_rep,
                false_rep,
                explicit_bits,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                let ArenaValue::Boolean(b) = av else {
                    return Err(err_mismatch("Unparse Error: Expected boolean value"));
                };
                let bits = explicit_bits.unwrap_or(32);
                self.ensure_bit_order(bit_order)?;
                let (t_rep, f_rep) = extract_bool_reps(true_rep, false_rep);
                let raw_val = encode_binary_boolean_bits(b, bits, t_rep, f_rep);
                let swap = needs_byte_swap_unparse(byte_order, bit_order);
                self.write_ordered_binary_int(raw_val, bits, swap)
            }
            PhysicalCodecPlan::BinaryHex {
                explicit_bits: Some(bits),
                ..
            } => {
                let ArenaValue::HexBinary(span) = av else {
                    return Err(err_mismatch("Unparse Error: Expected hexBinary value"));
                };
                let raw = arena.bytes_span(span);
                let expected_bytes = bits / 8;
                if raw.len() != expected_bytes {
                    return Err(err_mismatch("Unparse Error: hexBinary length mismatch"));
                }
                self.writer.write_bytes(raw)
            }
            PhysicalCodecPlan::TextString {
                fixed_bit_length: Some(bits),
                ..
            } => {
                let ArenaValue::String(span) = av else {
                    return Err(err_mismatch("Unparse Error: Expected string value"));
                };
                let s = arena.str_span(span);
                let len_usize = bits / 8;
                if s.len() == len_usize && s.is_ascii() {
                    return self.writer.write_bytes(s.as_bytes());
                }
                let tf = term.text_format(self.schema);
                let (pad_byte, justification) = match (term.framing.text_pad_kind, tf) {
                    (TextPadKind::PadChar, Some(t)) => (
                        decode_single_ascii_pad_byte(&t.text_pad_char),
                        t.text_string_justification,
                    ),
                    (TextPadKind::PadChar, None) => (Some(b' '), TextJustification::Left),
                    _ => (None, TextJustification::Left),
                };
                let mut stack = [0u8; 64];
                if let Some(dst) = stack.get_mut(..len_usize) {
                    if !encode_fixed_ascii_padded(dst, s, pad_byte, justification) {
                        return Err(err_mismatch("Unparse Error: ASCII string length/padding mismatch"));
                    }
                    self.writer.write_bytes(dst)
                } else {
                    let mut heap = alloc::vec![0u8; len_usize];
                    if !encode_fixed_ascii_padded(&mut heap, s, pad_byte, justification) {
                        return Err(err_mismatch("Unparse Error: ASCII string length/padding mismatch"));
                    }
                    self.writer.write_bytes(&heap)
                }
            }
            PhysicalCodecPlan::BinaryCalendar {
                rep: BinaryCalendarRep::Bcd,
                ..
            } => {
                let Some(layout) = term
                    .calendar_plan(self.schema)
                    .and_then(|c| c.bcd_layout.as_ref())
                else {
                    return Err(err_mismatch("Missing BcdNumericLayout on BCD unparse"));
                };
                let len = usize::from(layout.byte_len);
                let mut stack = [0u8; 8];
                let Some(dst) = stack.get_mut(..len) else {
                    return Err(err_mismatch("BCD length exceeded 8 bytes"));
                };
                if !encode_bcd_layout_arena(layout, &av, arena.bytes_slab(), dst) {
                    return Err(err_mismatch("Unparse Error: Invalid BCD calendar value"));
                }
                self.writer.write_bytes(dst)
            }
            _ => Err(err_mismatch("Unsupported codec on direct arena unparse")),
        }
    }

    /// Executes a `FixedBinarySequencePlan` directly from `InfosetArena` using stack `[u8; 256]` chunking.
    fn arena_unparse_fixed_binary_seq(
        &mut self,
        fb: &FixedBinarySequencePlan,
        arena: &InfosetArena,
        cursor: &mut ArenaChildCursor,
    ) -> DFDLResult<()> {
        if self.writer.bit_order() != fb.bit_order {
            self.ensure_bit_order(fb.bit_order)?;
        }
        self.arena_align_writer(fb.required_alignment_bits, b'\0')?;

        let validate = self.validation.is_some();
        let bytes_slab = arena.bytes_slab();

        // Fast zero-allocation chunked slice path when byte-aligned (supports arbitrary sizes).
        if fb.all_byte_aligned && self.writer.position().0.is_multiple_of(8) && !validate {
            let mut stack_buf = [0u8; 256];
            let mut off: usize = 0;

            for step in &fb.steps {
                let occ_bytes = step.bits_per_occ / 8;
                if occ_bytes > stack_buf.len() {
                    // Flush pending buffered prefix before large direct write (e.g., long string).
                    if off > 0 {
                        self.writer.write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
                        off = 0;
                    }
                    for _occ in 0..step.repeat_count {
                        let (_, node) = take_expected_step_node(arena, cursor, &step.name)?;
                        let av = extract_arena_scalar(node, &step.name)?;
                        self.arena_write_unbuffered_step(fb, &step.codec, step.bits_per_occ, arena, av)?;
                    }
                    continue;
                }

                for _occ in 0..step.repeat_count {
                    let (_, node) = take_expected_step_node(arena, cursor, &step.name)?;
                    let av = extract_arena_scalar(node, &step.name)?;
                    if !arena_value_fits_codec(&step.codec, av, bytes_slab) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Value of '{}' out of range or wrong type for binary codec",
                                step.name.local_name
                            ),
                        ));
                    }
                    if off.saturating_add(occ_bytes) > stack_buf.len() {
                        self.writer.write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
                        off = 0;
                    }
                    let Some(dst) = stack_buf.get_mut(off..off.saturating_add(occ_bytes)) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Stack staging slice overflow",
                        ));
                    };
                    let ok = match step.codec {
                        FixedBinaryScalarCodec::Int { byte_order, .. } => {
                            let raw_u64 = extract_arena_int_raw_u64(av).unwrap_or(0);
                            encode_aligned_int_slice(dst, raw_u64, byte_order)
                        }
                        FixedBinaryScalarCodec::Float32 { byte_order } => {
                            if let ArenaValue::Float(f) = av {
                                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                                let ordered = encode_ieee_float32_bits(f, swap);
                                if let Some(chunk) = dst.first_chunk_mut::<4>() {
                                    *chunk = ordered.to_be_bytes();
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        }
                        FixedBinaryScalarCodec::Float64 { byte_order } => {
                            if let ArenaValue::Double(d) = av {
                                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                                let ordered = encode_ieee_float64_bits(d, swap);
                                if let Some(chunk) = dst.first_chunk_mut::<8>() {
                                    *chunk = ordered.to_be_bytes();
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        }
                        FixedBinaryScalarCodec::Bool {
                            byte_order,
                            true_rep,
                            false_rep,
                            ..
                        } => {
                            if let ArenaValue::Boolean(b) = av {
                                let raw = encode_binary_boolean_bits(
                                    b,
                                    step.bits_per_occ,
                                    true_rep,
                                    false_rep,
                                );
                                encode_aligned_int_slice(dst, raw, byte_order)
                            } else {
                                false
                            }
                        }
                        FixedBinaryScalarCodec::FixedAsciiString {
                            pad_byte,
                            justification,
                            ..
                        } => {
                            if let ArenaValue::String(span) = av {
                                let s = arena.str_span(span);
                                encode_fixed_ascii_padded(dst, s, pad_byte, justification)
                            } else {
                                false
                            }
                        }
                        FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } => self
                            .schema
                            .calendar(calendar_id)
                            .and_then(|cal| cal.bcd_layout.as_ref())
                            .is_some_and(|layout| {
                                encode_bcd_layout_arena(layout, &av, bytes_slab, dst)
                            }),
                    };
                    if !ok {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Unparse,
                            &alloc::format!(
                                "Unparse Error: Failed to encode fixed-binary field '{}'",
                                step.name.local_name
                            ),
                        ));
                    }
                    off = off.saturating_add(occ_bytes);
                }
            }
            if off > 0 {
                self.writer.write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
            }
            self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
            return Ok(());
        }

        // Bit-level or validation-enabled fused loop.
        self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
        for step in &fb.steps {
            let step_term = if validate && step.has_facets {
                self.schema.semantic_term(step.term_id)
            } else {
                None
            };
            for _occ in 0..step.repeat_count {
                let (_, node) = take_expected_step_node(arena, cursor, &step.name)?;
                let av = extract_arena_scalar(node, &step.name)?;
                if !arena_value_fits_codec(&step.codec, av, bytes_slab) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Unparse,
                        &alloc::format!(
                            "Unparse Error: Value of '{}' out of range or wrong type for binary codec",
                            step.name.local_name
                        ),
                    ));
                }
                if let Some(sterm) = step_term {
                    self.validate_unparse_scalar(sterm, arena, &av, &step.name);
                }
                self.arena_write_unbuffered_step(fb, &step.codec, step.bits_per_occ, arena, av)?;
            }
        }
        Ok(())
    }

    /// Writes one bit-level or unbuffered `FixedBinaryScalarCodec` step to `self.writer`.
    fn arena_write_unbuffered_step(
        &mut self,
        fb: &FixedBinarySequencePlan,
        codec: &FixedBinaryScalarCodec,
        bits_per_occ: usize,
        arena: &InfosetArena,
        av: ArenaValue,
    ) -> DFDLResult<()> {
        match *codec {
            FixedBinaryScalarCodec::Int {
                bits, byte_order, ..
            } => {
                let bits_usize = usize::from(bits);
                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                let raw_u64 = extract_arena_int_raw_u64(av).unwrap_or(0);
                if bits_usize <= 8 {
                    self.writer.write_bits(raw_u64, bits_usize)
                } else {
                    self.write_ordered_binary_int(raw_u64, bits_usize, swap)
                }
            }
            FixedBinaryScalarCodec::Float32 { byte_order } => {
                let ArenaValue::Float(f) = av else {
                    return Err(DFDLError::new_static(DFDLErrorKind::Unparse, "Expected float"));
                };
                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                let ordered = encode_ieee_float32_bits(f, swap);
                self.writer.write_bits(u64::from(ordered), 32)
            }
            FixedBinaryScalarCodec::Float64 { byte_order } => {
                let ArenaValue::Double(d) = av else {
                    return Err(DFDLError::new_static(DFDLErrorKind::Unparse, "Expected double"));
                };
                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                let ordered = encode_ieee_float64_bits(d, swap);
                self.writer.write_bits(ordered, 64)
            }
            FixedBinaryScalarCodec::Bool {
                bits,
                byte_order,
                true_rep,
                false_rep,
            } => {
                let ArenaValue::Boolean(b) = av else {
                    return Err(DFDLError::new_static(DFDLErrorKind::Unparse, "Expected boolean"));
                };
                let bits_usize = usize::from(bits);
                let swap = needs_byte_swap_unparse(byte_order, fb.bit_order);
                let raw = encode_binary_boolean_bits(b, bits_usize, true_rep, false_rep);
                self.write_ordered_binary_int(raw, bits_usize, swap)
            }
            FixedBinaryScalarCodec::FixedAsciiString {
                byte_len,
                pad_byte,
                justification,
                ..
            } => {
                let ArenaValue::String(span) = av else {
                    return Err(DFDLError::new_static(DFDLErrorKind::Unparse, "Expected string"));
                };
                let s = arena.str_span(span);
                let Ok(len_usize) = usize::try_from(byte_len) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Fixed ASCII length exceeds usize",
                    ));
                };
                if s.len() == len_usize {
                    return self.writer.write_bytes(s.as_bytes());
                }
                let mut stack = [0u8; 64];
                if let Some(dst) = stack.get_mut(..len_usize) {
                    if !encode_fixed_ascii_padded(dst, s, pad_byte, justification) {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Invalid fixed ASCII padding",
                        ));
                    }
                    self.writer.write_bytes(dst)
                } else {
                    let mut heap = alloc::vec![0u8; len_usize];
                    if !encode_fixed_ascii_padded(&mut heap, s, pad_byte, justification) {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Invalid fixed ASCII padding",
                        ));
                    }
                    self.writer.write_bytes(&heap)
                }
            }
            FixedBinaryScalarCodec::BinaryBcdCalendar {
                byte_len,
                calendar_id,
                ..
            } => {
                let Ok(len_usize) = usize::try_from(byte_len) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "BCD calendar length exceeds usize",
                    ));
                };
                let _ = bits_per_occ;
                let Some(layout) = self
                    .schema
                    .calendar(calendar_id)
                    .and_then(|c| c.bcd_layout.as_ref())
                else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: Missing BCD layout",
                    ));
                };
                let mut stack = [0u8; 8];
                let Some(dst) = stack.get_mut(..len_usize) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: BCD length exceeds 8 bytes",
                    ));
                };
                if !encode_bcd_layout_arena(layout, &av, arena.bytes_slab(), dst) {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: Invalid BCD calendar value",
                    ));
                }
                self.writer.write_bytes(dst)
            }
        }
    }
}

/// Pops the next child from `cursor` and asserts its `name` and scalar emptiness match `expected_name`.
#[inline]
fn take_expected_step_node<'a>(
    arena: &'a InfosetArena,
    cursor: &mut ArenaChildCursor,
    expected_name: &QName,
) -> DFDLResult<(ArenaNodeId, &'a ArenaNode)> {
    let Some((id, node)) = cursor.take(arena) else {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Missing expected element '{}' in InfosetArena",
                expected_name.local_name
            ),
        ));
    };
    if node.name != *expected_name || node.first_child != ARENA_NONE {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Expected simple element '{}', found '{}'",
                expected_name.local_name, node.name.local_name
            ),
        ));
    }
    Ok((id, node))
}

/// Extracts scalar [`ArenaValue`] from a simple `ArenaNode`, returning `Err` otherwise.
#[inline]
fn extract_arena_scalar(node: &ArenaNode, expected_name: &QName) -> DFDLResult<ArenaValue> {
    match node.state {
        ArenaElementState::Value(av) => Ok(av),
        _ => Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Element '{}' has no scalar value",
                expected_name.local_name
            ),
        )),
    }
}

/// Validates and extracts a `u64` wire value from `av` for standalone `BinaryStandardInt`.
#[inline]
fn arena_int_for_simple_type(av: ArenaValue, st: DfdlSimpleType, bits: usize) -> Option<u64> {
    let fits_signed = |v: i128| -> bool {
        if bits >= 64 {
            return true;
        }
        let half = 1i128
            .checked_shl(bits.saturating_sub(1) as u32)
            .unwrap_or(i128::MAX);
        v >= 0i128.saturating_sub(half) && v <= half.saturating_sub(1)
    };
    let fits_unsigned =
        |v: u64| -> bool { bits >= 64 || v <= (1u64 << (bits as u32)).saturating_sub(1) };
    match (st, av) {
        (DfdlSimpleType::Byte, ArenaValue::Byte(v)) if fits_signed(i128::from(v)) => {
            Some(v as i64 as u64)
        }
        (DfdlSimpleType::Short, ArenaValue::Short(v)) if fits_signed(i128::from(v)) => {
            Some(v as i64 as u64)
        }
        (DfdlSimpleType::Int, ArenaValue::Int(v)) if fits_signed(i128::from(v)) => {
            Some(v as i64 as u64)
        }
        (DfdlSimpleType::Long, ArenaValue::Long(v)) if fits_signed(i128::from(v)) => {
            Some(v as u64)
        }
        (DfdlSimpleType::UnsignedByte, ArenaValue::UnsignedByte(v)) if fits_unsigned(u64::from(v)) => {
            Some(u64::from(v))
        }
        (DfdlSimpleType::UnsignedShort, ArenaValue::UnsignedShort(v))
            if fits_unsigned(u64::from(v)) =>
        {
            Some(u64::from(v))
        }
        (DfdlSimpleType::UnsignedInt, ArenaValue::UnsignedInt(v))
            if fits_unsigned(u64::from(v)) =>
        {
            Some(u64::from(v))
        }
        (DfdlSimpleType::UnsignedLong, ArenaValue::UnsignedLong(v)) if fits_unsigned(v) => Some(v),
        _ => None,
    }
}

/// Resolves an integer occurrence count from sibling `../<local>` inside `parent_id` for unparsing.
fn arena_resolve_sibling_count_value(
    arena: &InfosetArena,
    parent_id: ArenaNodeId,
    local: &str,
) -> DFDLResult<usize> {
    let mut matched: Option<ArenaValue> = None;
    let mut match_count: usize = 0;
    for (_, child) in arena.children(parent_id) {
        if !child.is_hidden() && child.name.local_name == local {
            if let ArenaElementState::Value(v) = child.state {
                matched = Some(v);
                match_count = match_count.saturating_add(1);
            }
        }
    }
    if match_count != 1 {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!(
                "Unparse Error: Expected unique '../{}' count sibling (found {})",
                local, match_count
            ),
        ));
    }
    matched.and_then(arena_value_to_usize).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Unparse,
            &alloc::format!("Unparse Error: Non-integer/negative '../{}' count", local),
        )
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::encoding::EncodingKind;
    use crate::infoset::InfosetArena;
    use crate::io::{BitReader, BitWriter, ByteOrder, FixedSliceByteSink, SliceByteSource, VecByteSink};
    use crate::kernel::parser::ParserEngine;
    use crate::schema::ir::{
        CompiledChoice, CompiledElement, CompiledSequence, CompiledType, DfdlProp,
        ResolvedProperties, TermKind,
    };
    use crate::schema::types::{DfdlPropExpr, LengthKind, LengthUnits, Representation};
    use crate::schema::SchemaBuilder;

    fn bin_props() -> ResolvedProperties {
        ResolvedProperties {
            representation: Representation::Binary,
            encoding: EncodingKind::Ascii,
            byte_order: ByteOrder::BigEndian,
            bit_order: BitOrder::MostSignificantBitFirst,
            length_kind: LengthKind::Implicit,
            length_units: LengthUnits::Bytes,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        }
    }

    #[test]
    fn test_direct_arena_unparse_fixed_binary_parity_and_zero_growth() {
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        let elem_v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 4,
                    max_occurs: Some(4),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![elem_v],
                }),
                props.clone(),
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        assert!(schema_supports_direct_arena_unparse(&schema));

        let data: [u8; 16] = [0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4];
        let mut arena = InfosetArena::with_capacity(16, 64);
        let mut reader = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut reader)
            .parse_into_arena_checked(&mut arena)
            .unwrap();

        let doc = arena.to_document().unwrap();
        let mut gen_sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut gen_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }

        let mut arena_sink = VecByteSink::with_capacity(32);
        {
            let mut w = BitWriter::new(
                &mut arena_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_arena(&arena)
                .unwrap();
        }
        assert_eq!(arena_sink.as_slice(), gen_sink.as_slice());
        assert_eq!(arena_sink.as_slice(), &data);

        // Reuse sink via clear() + FixedSliceByteSink check.
        arena_sink.clear();
        {
            let mut w = BitWriter::new(
                &mut arena_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_arena(&arena)
                .unwrap();
        }
        assert_eq!(arena_sink.as_slice(), &data);

        let mut fixed_out = [0u8; 16];
        {
            let mut fsink = FixedSliceByteSink::new(&mut fixed_out);
            let mut w = BitWriter::new(
                &mut fsink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_arena(&arena)
                .unwrap();
        }
        assert_eq!(fixed_out, data);
    }

    #[test]
    fn test_direct_arena_unparse_ovc_count_choice_and_fill_byte() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        let mut count_props = base.clone();
        count_props.output_value_calc_prop = Some(DfdlProp::Expression(alloc::boxed::Box::new(
            DfdlPropExpr {
                raw: alloc::string::String::from("{ fn:count(../item) }"),
                ast: crate::expr::parse_expr("fn:count(../item)").unwrap(),
            },
        )));
        let count_el = sb
            .add_term_with_props(
                QName::local("count"),
                TermKind::Element(CompiledElement {
                    name: QName::local("count"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                count_props,
            )
            .unwrap();
        let mut item_props = base.clone();
        item_props.occurs_count_kind = OccursCountKind::Expression;
        item_props.occurs_count_prop = Some(DfdlProp::Expression(alloc::boxed::Box::new(
            DfdlPropExpr {
                raw: alloc::string::String::from("{ ../count }"),
                ast: crate::expr::parse_expr("../count").unwrap(),
            },
        )));
        let item_el = sb
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(3),
                    is_nillable: false,
                    default_value: None,
                }),
                item_props,
            )
            .unwrap();
        let ack_seq = sb
            .add_term_with_props(
                QName::local("ack_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![count_el, item_el],
                }),
                base.clone(),
            )
            .unwrap();
        let mut branch_a_props = base.clone();
        branch_a_props.initiator_prop =
            Some(DfdlProp::Constant(alloc::string::String::from("A")));
        branch_a_props.choice_branch_key = Some(alloc::string::String::from("65"));
        let branch_a = sb
            .add_term_with_props(
                QName::local("ack"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ack"),
                    type_ir: CompiledType::Complex(ack_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                branch_a_props,
            )
            .unwrap();
        let mut choice_props = base.clone();
        choice_props.in_scope_namespaces = alloc::vec![(
            alloc::string::String::from("dfdlx"),
            alloc::string::String::from("http://www.ogf.org/dfdl/dfdl-1.0/extensions"),
        )];
        choice_props.choice_dispatch_key =
            Some(alloc::string::String::from("{ dfdlx:lookAhead(0, 8) }"));
        choice_props.choice_dispatch_key_ast = crate::expr::parse_expr("dfdlx:lookAhead(0, 8)")
            .ok()
            .map(alloc::boxed::Box::new);
        let ch = sb
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![branch_a],
                }),
                choice_props,
            )
            .unwrap();
        let mut frame_props = base;
        frame_props.length_kind = LengthKind::Explicit;
        frame_props.length_prop = Some(DfdlProp::Constant(8));
        frame_props.fill_byte = b'X';
        let root = sb
            .add_term_with_props(
                QName::local("frame"),
                TermKind::Element(CompiledElement {
                    name: QName::local("frame"),
                    type_ir: CompiledType::Complex(ch),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                frame_props,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        assert!(schema_supports_direct_arena_unparse(&schema));

        let data: [u8; 8] = [b'A', 2, 0x01, 0x02, 0x03, 0x04, b'X', b'X'];
        let mut arena = InfosetArena::new();
        let mut r = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r)
            .parse_into_arena_checked(&mut arena)
            .unwrap();

        let doc = arena.to_document().unwrap();
        let mut gen_sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut gen_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }
        let mut arena_sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut arena_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_arena(&arena)
                .unwrap();
        }
        assert_eq!(arena_sink.as_slice(), gen_sink.as_slice());
        assert_eq!(arena_sink.as_slice(), &data);

        // Stateless entry point matches choice + OVC unparsing.
        let mut stateless_sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut stateless_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&schema, &mut w, &arena).unwrap();
        }
        assert_eq!(stateless_sink.as_slice(), &data);

        // Wrong root element must error strictly (no silent fallback).
        let mut bad_arena = InfosetArena::new();
        bad_arena
            .start_element(QName::local("wrong"), false, None)
            .unwrap();
        bad_arena.end_element(&QName::local("wrong")).unwrap();
        let mut bad_sink = VecByteSink::new();
        let mut bad_w = BitWriter::new(
            &mut bad_sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(UnparserEngine::new(&schema, &mut bad_w)
            .unparse_arena(&bad_arena)
            .is_err());
    }

    #[test]
    fn test_direct_arena_unparse_delegates_delimited_text_cleanly() {
        let mut sb = SchemaBuilder::new();
        let p = ResolvedProperties {
            representation: Representation::Text,
            encoding: crate::encoding::EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };

        let el_a = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p.clone(),
            )
            .unwrap();
        let mut seq_p = p.clone();
        seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![el_a],
                }),
                seq_p,
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();
        assert!(!schema_supports_direct_arena_unparse(&schema));

        let mut arena = InfosetArena::new();
        let mut reader = BitReader::new(
            SliceByteSource::new(b"hello"),
            BitOrder::MostSignificantBitFirst,
            crate::io::ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut reader)
            .parse_into_arena_checked(&mut arena)
            .unwrap();

        let doc = arena.to_document().unwrap();
        let mut expected_sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut expected_sink,
                BitOrder::MostSignificantBitFirst,
                crate::io::ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_document(&doc)
                .unwrap();
        }
        let mut actual_sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut actual_sink,
                BitOrder::MostSignificantBitFirst,
                crate::io::ByteOrder::BigEndian,
            );
            UnparserEngine::new(&schema, &mut w)
                .unparse_arena(&arena)
                .unwrap();
        }
        assert_eq!(actual_sink.as_slice(), expected_sink.as_slice());
        assert_eq!(actual_sink.as_slice(), b"hello");
    }

    #[test]
    fn test_stateless_unparse_arena_layout_parity_and_empty_err() {
        assert!(core::mem::size_of::<DirectArenaUnparser<'_, '_, VecByteSink>>() <= 64);

        // Eligible fixed-binary schema parity + empty arena error.
        let mut sb = SchemaBuilder::new();
        let props = bin_props();
        let elem_v = sb
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![elem_v],
                }),
                props.clone(),
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        sb.set_root(root);
        let schema = sb.build_semantic().unwrap();

        let empty_arena = InfosetArena::new();
        let mut err_sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut err_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            assert!(crate::unparse_arena(&schema, &mut w, &empty_arena).is_err());
        }

        let wire: [u8; 4] = [0xAA, 0xBB, 0xCC, 0xDD];
        let mut arena = InfosetArena::new();
        let mut r = BitReader::new(
            SliceByteSource::new(&wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::parse_into_arena(&schema, &mut r, &mut arena).unwrap();

        let mut sink = VecByteSink::new();
        {
            let mut w = BitWriter::new(
                &mut sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&schema, &mut w, &arena).unwrap();
        }
        assert_eq!(sink.as_slice(), &wire);

        // Ineligible delimited-text schema delegates cleanly via `crate::unparse_arena`.
        let mut sb2 = SchemaBuilder::new();
        let txt_p = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };
        let t1 = sb2
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                txt_p.clone(),
            )
            .unwrap();
        let mut seq_p = txt_p.clone();
        seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
        let tseq = sb2
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![t1],
                }),
                seq_p,
            )
            .unwrap();
        let troot = sb2
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(tseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                txt_p,
            )
            .unwrap();
        sb2.set_root(troot);
        let delim_schema = sb2.build_semantic().unwrap();
        assert!(!schema_supports_direct_arena_unparse(&delim_schema));
        let mut delim_arena = InfosetArena::new();
        let mut r_delim = BitReader::new(
            SliceByteSource::new(b"world"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::parse_into_arena(&delim_schema, &mut r_delim, &mut delim_arena).unwrap();
        let mut delim_sink = VecByteSink::new();
        {
            let mut w_delim = BitWriter::new(
                &mut delim_sink,
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            crate::unparse_arena(&delim_schema, &mut w_delim, &delim_arena).unwrap();
        }
        assert_eq!(delim_sink.as_slice(), b"world");
    }
}

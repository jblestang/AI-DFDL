//! Direct zero-allocation parsing into a reusable [`InfosetArena`].
//!
//! # Architecture Role
//!
//! Bypasses per-node `InfosetElement` / `Vec` / `String` heap allocations completely for schemas
//! covered by [`schema_supports_direct_arena`]. Eligibility is decided statically up-front:
//! - Eligible schemas parse directly into the flat node table and byte slab of [`InfosetArena`],
//!   with **zero steady-state heap allocations** once the arena has warmed up.
//! - Ineligible schemas delegate up-front to [`ParserEngine::parse_document_with_diagnostics`]
//!   followed by [`InfosetArena::ingest_document`].
//! - Runtime parse or decode errors on direct-eligible schemas always return `Err(DFDLError)`
//!   directly and **never** fall back to the general [`InfosetBuilder`](crate::infoset::InfosetBuilder).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing Overview)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Alignment)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Occurrence)

extern crate alloc;
use alloc::vec::Vec;

use super::element;
use super::{check_eof_leftover, ParserEngine};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{
    ArenaElementState, ArenaNodeId, ArenaValue, CalendarDate, CalendarDateTime, CalendarTime,
    DfdlSimpleType, DfdlValue, InfosetArena,
};
use crate::io::bitstream::BitReader;
use crate::io::traits::ByteSource;
use crate::io::{BitOrder, ByteOrder};
use crate::kernel::shared::binary_scalar::{
    decode_aligned_int_slice, decode_aligned_raw_u64, decode_bcd_layout_strict,
    decode_binary_boolean_bits, decode_binary_standard_int_bits, decode_fixed_ascii_bytes,
    effective_int_byte_order_parse, reorder_float32_bits_parse, reorder_float64_bits_parse,
    trim_fixed_ascii_slice,
};
use crate::kernel::ValidationMode;
use crate::schema::semantic::arena_eligibility::{
    decode_single_ascii_pad_byte, extract_parent_sibling_local, has_dot_pattern_discriminator_only,
    static_ascii_initiator,
};
use crate::schema::semantic::{
    ChoiceParseDispatch, ContentBoundary, ExprOrigin, FixedBinaryScalarCodec,
    FixedBinarySequencePlan, OccurrencePlan, PhysicalCodecPlan, RuntimeValue, SemanticSchema,
    SemanticTerm, SemanticTermKind,
};
use crate::schema::types::{
    BinaryBooleanRep, BinaryCalendarRep, CalendarCheckPolicy, NodeId, OccursCountKind,
    TextJustification, TextTrimKind,
};

/// Returns `true` when `schema` was statically precomputed as eligible for direct
/// zero-allocation parsing into [`InfosetArena`].
#[inline]
#[must_use]
pub(crate) const fn schema_supports_direct_arena(schema: &SemanticSchema) -> bool {
    schema.capabilities().supports_direct_arena_parse()
}

/// Converts a stack-only scalar `DfdlValue` into an [`ArenaValue`] with zero heap allocation.
#[inline]
pub(crate) fn scalar_dfdl_to_arena(val: &DfdlValue) -> Option<ArenaValue> {
    match val {
        DfdlValue::Int(v) => Some(ArenaValue::Int(*v)),
        DfdlValue::Long(v) => Some(ArenaValue::Long(*v)),
        DfdlValue::Short(v) => Some(ArenaValue::Short(*v)),
        DfdlValue::Byte(v) => Some(ArenaValue::Byte(*v)),
        DfdlValue::UnsignedLong(v) => Some(ArenaValue::UnsignedLong(*v)),
        DfdlValue::UnsignedInt(v) => Some(ArenaValue::UnsignedInt(*v)),
        DfdlValue::UnsignedShort(v) => Some(ArenaValue::UnsignedShort(*v)),
        DfdlValue::UnsignedByte(v) => Some(ArenaValue::UnsignedByte(*v)),
        DfdlValue::Boolean(v) => Some(ArenaValue::Boolean(*v)),
        DfdlValue::Float(v) => Some(ArenaValue::Float(*v)),
        DfdlValue::Double(v) => Some(ArenaValue::Double(*v)),
        DfdlValue::DateTime(CalendarDateTime::Binary(dt)) => Some(ArenaValue::DateTime(*dt)),
        DfdlValue::Date(CalendarDate::Binary(d)) => Some(ArenaValue::Date(*d)),
        DfdlValue::Time(CalendarTime::Binary(t)) => Some(ArenaValue::Time(*t)),
        _ => None,
    }
}

/// Extracts an integer occurrence count from an [`ArenaValue`].
#[inline]
pub(crate) fn arena_value_to_usize(val: ArenaValue) -> Option<usize> {
    let signed: i64 = match val {
        ArenaValue::Int(v) => i64::from(v),
        ArenaValue::Long(v) => v,
        ArenaValue::Short(v) => i64::from(v),
        ArenaValue::Byte(v) => i64::from(v),
        ArenaValue::UnsignedInt(v) => i64::from(v),
        ArenaValue::UnsignedShort(v) => i64::from(v),
        ArenaValue::UnsignedByte(v) => i64::from(v),
        ArenaValue::UnsignedLong(v) => i64::try_from(v).ok()?,
        _ => return None,
    };
    usize::try_from(signed).ok()
}

/// Resolves a relative `../<local>` occurrence count directly from `parent_id`'s children in `arena`.
fn resolve_parent_sibling_occurs_count(
    arena: &InfosetArena,
    parent_id: Option<ArenaNodeId>,
    local: &str,
) -> DFDLResult<usize> {
    let Some(pid) = parent_id else {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Missing parent element resolving occursCount '../{}'", local),
        ));
    };
    let mut matched: Option<ArenaValue> = None;
    let mut match_count: usize = 0;
    for (_, child) in arena.children(pid) {
        if !child.is_hidden() && child.name.local_name == local {
            if let ArenaElementState::Value(v) = child.state {
                matched = Some(v);
                match_count = match_count.saturating_add(1);
            }
        }
    }
    if match_count == 0 {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &alloc::format!("Parse Error: Missing sibling '../{}' for occursCount", local),
        ));
    }
    if match_count > 1 {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: Ambiguous unpredicated path '../{}' ({} matches)",
                local, match_count
            ),
        ));
    }
    matched
        .and_then(arena_value_to_usize)
        .ok_or_else(|| {
            DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid negative/non-integer occursCount in '../{}'", local),
            )
        })
}

/// Resolves optional `true_rep`/`false_rep` `u64` integer values from `BinaryBooleanRep`.
#[inline]
pub(crate) fn extract_bool_reps(
    true_rep: BinaryBooleanRep,
    false_rep: BinaryBooleanRep,
) -> (Option<u64>, Option<u64>) {
    let t = match true_rep {
        BinaryBooleanRep::Value(v) => u64::try_from(v).ok(),
        _ => None,
    };
    let f = match false_rep {
        BinaryBooleanRep::Value(v) => u64::try_from(v).ok(),
        _ => None,
    };
    (t, f)
}

/// Mutable validation diagnostic collector borrowed when `ValidationMode != Off`.
struct DirectArenaParseValidation<'v> {
    /// Active validation strictness (`Limited` or `Full`).
    mode: ValidationMode,
    /// Diagnostic list accumulating non-fatal validation errors.
    errors: &'v mut Vec<DFDLError>,
    /// Counter tracking diagnostics dropped on allocation failure.
    dropped: &'v mut usize,
}

/// Lightweight, stack-only direct arena parser (~48 B, zero `Vec`/`BTreeMap`/`RegexScratch`).
///
/// Generic over `B: ByteSource + ?Sized` so [`parse_into_arena`] executes with monomorphized I/O
/// while [`ParserEngine::parse_into_arena`] reuses the exact same implementation over `dyn ByteSource`.
struct DirectArenaParser<'a, 'v, B: ByteSource + ?Sized> {
    /// Immutable lowered Semantic IR schema.
    schema: &'a SemanticSchema,
    /// Borrowed bit-level input stream.
    reader: &'a mut BitReader<B>,
    /// Whether XPath expression results may be implicitly coerced (`!disallow_expression_result_coercion`).
    allow_expression_result_coercion: bool,
    /// Forces member-by-member execution instead of fixed-binary fusion when `true`.
    force_general_exec: bool,
    /// Whether dynamic calendar overrides were configured on an enclosing `ParserEngine`.
    has_calendar_overrides: bool,
    /// Counter incremented for each sequence executed via `FixedBinarySequencePlan`.
    fused_sequence_hits: usize,
    /// Optional validation state (`None` on fast `ValidationMode::Off` stateless runs).
    validation: Option<DirectArenaParseValidation<'v>>,
}

/// Emits facet and `@fixed` validation diagnostics for an `ArenaValue` when validation is enabled.
fn push_arena_scalar_validation(
    schema: &SemanticSchema,
    validation: &mut Option<DirectArenaParseValidation<'_>>,
    term: &SemanticTerm,
    arena: &InfosetArena,
    val: &ArenaValue,
    end_byte: usize,
) {
    let Some(val_state) = validation.as_mut() else {
        return;
    };
    if val_state.mode == ValidationMode::Off {
        return;
    }
    let Some(vplan) = schema.validation_plan(term.id) else {
        return;
    };
    let check_facets = vplan.has_facet_constraints || vplan.string_as_xml;
    let check_fixed = vplan.has_fixed_constraint;
    if !check_facets && !check_fixed {
        return;
    }
    let dfdl_val = arena.to_dfdl_value(val);
    if check_facets {
        let dropped = schema.push_facet_validation_errors(
            term,
            &dfdl_val,
            &term.name,
            Some(end_byte),
            val_state.errors,
        );
        *val_state.dropped = val_state.dropped.saturating_add(dropped);
    }
    if check_fixed {
        if let Some(st) = term.simple_type() {
            if !schema.push_fixed_value_validation_error(
                term,
                &dfdl_val,
                st,
                &term.name,
                Some(end_byte),
                val_state.errors,
            ) {
                *val_state.dropped = val_state.dropped.saturating_add(1);
            }
        }
    }
}

/// Parses an entire input bitstream into a reusable [`InfosetArena`] without constructing a
/// full [`ParserEngine`] when the schema supports direct arena execution.
///
/// Resets `arena` in-place (preserving allocated node and byte-slab capacity) so steady-state
/// iterations perform zero heap allocations on direct-arena-eligible schemas, with validation
/// disabled (`ValidationMode::Off`) and static monomorphized I/O over `BitReader<B>`.
/// Ineligible schemas automatically delegate to [`ParserEngine::parse_into_arena_checked`].
///
/// # Arguments
/// - `schema`: Compiled schema (`&SemanticSchema` or wrapper implementing `AsRef<SemanticSchema>`).
/// - `reader`: Mutable [`BitReader`] positioned at the start of the input payload.
/// - `arena`: Reusable destination [`InfosetArena`] reset in-place prior to parsing.
///
/// # Errors
/// Returns any fatal parse, decode, EOF, leftover-data, or schema definition error.
pub fn parse_into_arena<B: ByteSource, S: AsRef<SemanticSchema> + ?Sized>(
    schema: &S,
    reader: &mut BitReader<B>,
    arena: &mut InfosetArena,
) -> DFDLResult<()> {
    let schema = schema.as_ref();
    if !schema_supports_direct_arena(schema) {
        let mut engine = ParserEngine::new(schema, reader);
        return engine.parse_into_arena_checked(arena);
    }

    arena.reset();
    let root_id = schema.root_element_id();
    let mut runner = DirectArenaParser {
        schema,
        reader,
        allow_expression_result_coercion: !schema.tunables().disallow_expression_result_coercion,
        force_general_exec: false,
        has_calendar_overrides: false,
        fused_sequence_hits: 0,
        validation: None,
    };
    runner.arena_parse_term(root_id, arena, None)?;
    check_eof_leftover(schema, runner.reader, root_id)
}

impl<'a> ParserEngine<'a> {
    /// Parses the entire input stream into a reusable [`InfosetArena`], returning validation
    /// diagnostics without mutating arena capacities on repeated calls when eligible.
    ///
    /// # Errors
    ///
    /// Returns any fatal parse, decode, EOF, leftover-data, or schema definition error.
    pub fn parse_into_arena(&mut self, arena: &mut InfosetArena) -> DFDLResult<Vec<DFDLError>> {
        arena.reset();
        self.validation_errors.clear();
        self.validation_errors_dropped = 0;

        if !schema_supports_direct_arena(self.schema) {
            let (doc, errs) = self.parse_document_with_diagnostics()?;
            arena.ingest_document(&doc)?;
            return Ok(errs);
        }

        let root_id = self.schema.root_element_id();
        let has_calendar_overrides = self.dynamic_overrides.calendar_language.is_some()
            || self.dynamic_overrides.calendar_time_zone.is_some();
        let validation = if self.validation_mode != ValidationMode::Off {
            Some(DirectArenaParseValidation {
                mode: self.validation_mode,
                errors: &mut self.validation_errors,
                dropped: &mut self.validation_errors_dropped,
            })
        } else {
            None
        };
        let res = {
            let mut runner = DirectArenaParser {
                schema: self.schema,
                reader: self.reader,
                allow_expression_result_coercion: self.allow_expression_result_coercion,
                force_general_exec: self.force_general_exec,
                has_calendar_overrides,
                fused_sequence_hits: 0,
                validation,
            };
            let parse_res = runner.arena_parse_term(root_id, arena, None);
            self.fused_sequence_hits = self
                .fused_sequence_hits
                .saturating_add(runner.fused_sequence_hits);
            parse_res
        };
        res?;
        self.finish_document_parse(root_id)
    }

    /// Parses into a reusable [`InfosetArena`] and enforces [`ValidationMode`] checks strictly.
    ///
    /// # Errors
    ///
    /// Propagates any parse/decode error, or returns the first validation diagnostic when
    /// `validation_mode != ValidationMode::Off`.
    pub fn parse_into_arena_checked(&mut self, arena: &mut InfosetArena) -> DFDLResult<()> {
        let errs = self.parse_into_arena(arena)?;
        if self.validation_mode != ValidationMode::Off {
            if let Some(first) = errs.into_iter().next() {
                return Err(first);
            }
        }
        Ok(())
    }
}

impl<'a, 'v, B: ByteSource + ?Sized> DirectArenaParser<'a, 'v, B> {
    /// Validates byte-boundary alignment before switching `dfdl:bitOrder` (§11.3, §11.4).
    #[inline]
    fn ensure_bit_order(&mut self, target: BitOrder) -> DFDLResult<()> {
        if self.reader.bit_order() != target {
            crate::kernel::shared::framing::check_bit_order_byte_boundary(
                self.reader.position().0,
            )?;
            self.reader.set_bit_order(target);
        }
        Ok(())
    }

    /// Aligns the bitstream reader forward to a multiple of `align_bits` (when `align_bits > 1`).
    #[inline]
    fn arena_align_to(&mut self, align_bits: usize) -> DFDLResult<()> {
        if align_bits > 1 {
            let bit_pos = self.reader.position().0;
            let rem = bit_pos.checked_rem(align_bits).unwrap_or(0);
            if rem != 0 {
                self.reader.skip_bits(align_bits.saturating_sub(rem))?;
            }
        }
        Ok(())
    }

    /// Matches and consumes a static ASCII literal initiator when configured on `term`.
    #[inline]
    fn arena_consume_initiator(&mut self, term: &SemanticTerm) -> DFDLResult<()> {
        let Some(lit) = static_ascii_initiator(self.schema, term) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Non-static initiator encountered on direct arena path",
            ));
        };
        if lit.is_empty() {
            return Ok(());
        }
        let len = lit.len();
        if let Some(peeked) = self.reader.peek_bytes(len).filter(|p| p.len() == len) {
            if peeked != lit {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Expected static initiator did not match input",
                ));
            }
            return self.reader.skip_bits(len.saturating_mul(8));
        }
        let mut stack = [0u8; 32];
        if let Some(buf) = stack.get_mut(..len) {
            self.reader.read_bytes(buf)?;
            if buf != lit {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Expected static initiator did not match input",
                ));
            }
            Ok(())
        } else {
            Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Static initiator exceeded 32-byte stack buffer",
            ))
        }
    }

    /// Dispatches one schema term cleanly into `arena` without general `InfosetBuilder` fallback.
    fn arena_parse_term(
        &mut self,
        term_id: NodeId,
        arena: &mut InfosetArena,
        parent_id: Option<ArenaNodeId>,
    ) -> DFDLResult<()> {
        let Some(term) = self.schema.semantic_term(term_id) else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Missing SemanticTerm during direct arena parse",
            ));
        };

        match &term.kind {
            SemanticTermKind::SimpleElement {
                codec, occurrence, ..
            } => self.arena_parse_simple_element(term, codec, occurrence, arena, parent_id),
            SemanticTermKind::ComplexElement {
                child_id,
                occurrence,
                ..
            } => self.arena_parse_complex_element(term, *child_id, occurrence, arena, parent_id),
            SemanticTermKind::Sequence(seq) => {
                self.ensure_bit_order(term.framing.bit_order)?;
                self.arena_align_to(term.framing.alignment_bits)?;
                if !self.force_general_exec {
                    if let Some(ref fb) = seq.fixed_binary {
                        return self.arena_parse_fixed_binary_seq(fb, arena);
                    }
                }
                for mp in &seq.members {
                    self.arena_parse_term(mp.member_id, arena, parent_id)?;
                }
                Ok(())
            }
            SemanticTermKind::Choice(ch) => {
                self.ensure_bit_order(term.framing.bit_order)?;
                self.arena_align_to(term.framing.alignment_bits)?;
                let ChoiceParseDispatch::Direct {
                    key_ranges,
                    lookahead: Some(la),
                    ..
                } = &ch.parse_dispatch
                else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Choice without lookahead dispatch on direct arena path",
                    ));
                };
                if !la.cast_to_string && !self.allow_expression_result_coercion {
                    element::validate_expression_result_coercion(
                        &DfdlValue::UnsignedLong(0),
                        &DfdlSimpleType::String,
                    )?;
                }
                let raw_u128 = self
                    .reader
                    .lookahead_bits(la.offset_bits, usize::from(la.bit_count))?;
                let raw = u64::try_from(raw_u128).map_err(|_| {
                    DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Look-ahead dispatch width exceeded 64 bits",
                    )
                })?;
                let branch_id = la.lookup_u64(raw, key_ranges).ok_or_else(|| {
                    DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Choice dispatch key ({}) failed to match any of the branch keys",
                            raw
                        ),
                    )
                })?;
                self.arena_parse_term(branch_id, arena, parent_id)
            }
            SemanticTermKind::GroupRef(gr) => {
                self.ensure_bit_order(term.framing.bit_order)?;
                self.arena_align_to(term.framing.alignment_bits)?;
                self.arena_parse_term(gr.ultimate_target, arena, parent_id)
            }
        }
    }

    /// Parses zero or more occurrences of a complex element directly into `arena`.
    fn arena_parse_complex_element(
        &mut self,
        term: &SemanticTerm,
        child_id: NodeId,
        occ: &OccurrencePlan,
        arena: &mut InfosetArena,
        parent_id: Option<ArenaNodeId>,
    ) -> DFDLResult<()> {
        let dot_discrim = has_dot_pattern_discriminator_only(self.schema, term, true);
        let expected_bits = match term.framing.content_boundary {
            ContentBoundary::FixedBits(b) => Some(b),
            ContentBoundary::Implicit => None,
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Unsupported ContentBoundary on direct arena complex element",
                ));
            }
        };

        let target_count = if dot_discrim {
            None
        } else {
            Some(self.arena_resolve_occurs_count(term, occ, arena, parent_id)?)
        };
        let max_iters = target_count
            .or(occ.max_occurs)
            .unwrap_or(usize::MAX);

        let mut parsed_count: usize = 0;
        while parsed_count < max_iters {
            if dot_discrim && self.reader.is_eof() {
                if parsed_count < occ.min_occurs {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Discriminator pattern '.' failed at EOF for element '{}'",
                            term.name.local_name
                        ),
                    ));
                }
                break;
            }
            self.ensure_bit_order(term.framing.bit_order)?;
            self.arena_align_to(term.framing.alignment_bits)?;
            self.arena_consume_initiator(term)?;

            let start_bit = self.reader.position().0;
            let elem_id = arena.start_element(term.name.clone(), false, None)?;

            let prev_limit = self.reader.bit_limit();
            let new_limit = expected_bits.map(|exp_bits| {
                let target = start_bit.saturating_add(exp_bits);
                match prev_limit {
                    Some(prev) => prev.min(target),
                    None => target,
                }
            });
            if new_limit != prev_limit {
                self.reader.set_bit_limit(new_limit);
            }
            let child_res = self.arena_parse_term(child_id, arena, Some(elem_id));
            self.reader.set_bit_limit(prev_limit);
            child_res?;

            if let Some(exp_bits) = expected_bits {
                let cur = self.reader.position().0;
                let target_bit = start_bit.saturating_add(exp_bits);
                if cur < target_bit {
                    self.ensure_bit_order(term.framing.bit_order)?;
                    let to_skip = target_bit.saturating_sub(cur);
                    if self.reader.skip_bits(to_skip).is_err() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Insufficient bits in data. Needed {} bit(s) for complex element '{}'",
                                exp_bits, term.name.local_name
                            ),
                        ));
                    }
                } else if cur > target_bit {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Complex element child data exceeded explicit length",
                    ));
                }
            }

            arena.end_element(&term.name)?;
            let end_bit = self.reader.position().0;
            arena.set_node_location(elem_id, start_bit, end_bit.saturating_sub(start_bit));
            parsed_count = parsed_count.saturating_add(1);
        }

        Ok(())
    }

    /// Resolves exact loop count for `Fixed`, `Implicit` (when `min==max`), or `Expression`.
    fn arena_resolve_occurs_count(
        &self,
        term: &SemanticTerm,
        occ: &OccurrencePlan,
        arena: &InfosetArena,
        parent_id: Option<ArenaNodeId>,
    ) -> DFDLResult<usize> {
        match occ.occurs_count_kind {
            OccursCountKind::Fixed | OccursCountKind::Implicit => {
                if occ.is_scalar {
                    Ok(1)
                } else {
                    occ.max_occurs.ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Unbounded Fixed/Implicit array on direct arena path",
                        )
                    })
                }
            }
            OccursCountKind::Expression => {
                if occ.is_scalar {
                    return Ok(1);
                }
                if let Some(c) = occ.occurs_count_constant {
                    return Ok(c);
                }
                let ast = self
                    .schema
                    .term_expr_ast(term.id, ExprOrigin::OccursCount)
                    .ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Missing occursCount AST on direct arena path",
                        )
                    })?;
                let local = extract_parent_sibling_local(ast).ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Unsupported occursCount expression on direct arena path",
                    )
                })?;
                resolve_parent_sibling_occurs_count(arena, parent_id, local)
            }
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Unsupported OccursCountKind on direct arena path",
            )),
        }
    }

    /// Parses one or more occurrences of a standalone simple element directly into `arena`.
    fn arena_parse_simple_element(
        &mut self,
        term: &SemanticTerm,
        codec: &PhysicalCodecPlan,
        occ: &OccurrencePlan,
        arena: &mut InfosetArena,
        parent_id: Option<ArenaNodeId>,
    ) -> DFDLResult<()> {
        let count = self.arena_resolve_occurs_count(term, occ, arena, parent_id)?;
        if let Some(ref mut val_state) = self.validation {
            if occ.occurs_count_kind == OccursCountKind::Expression
                && (count < occ.min_occurs || occ.max_occurs.is_some_and(|m| count > m))
            {
                let msg = match occ.max_occurs {
                    Some(max) => alloc::format!(
                        "Validation Error: Invalid content: element '{}' occurs {} times, expected between '{}' and '{}'",
                        term.name.local_name, count, occ.min_occurs, max
                    ),
                    None => alloc::format!(
                        "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {}",
                        term.name.local_name, count, occ.min_occurs
                    ),
                };
                if crate::util::try_push(val_state.errors, DFDLError::new(DFDLErrorKind::Validation, &msg))
                    .is_err()
                {
                    *val_state.dropped = val_state.dropped.saturating_add(1);
                }
            }
        }

        for _ in 0..count {
            self.ensure_bit_order(term.framing.bit_order)?;
            self.arena_align_to(term.framing.alignment_bits)?;
            if matches!(codec, PhysicalCodecPlan::TextString { .. }) {
                self.arena_align_to(8)?;
            }
            self.arena_consume_initiator(term)?;
            let start_bit = self.reader.position().0;
            let (arena_val, bit_len) = self.arena_decode_simple_codec(term, codec, arena)?;
            let end_bit = start_bit.saturating_add(bit_len);
            push_arena_scalar_validation(
                self.schema,
                &mut self.validation,
                term,
                arena,
                &arena_val,
                end_bit / 8,
            );
            arena.push_simple_arena_value(
                term.name.clone(),
                arena_val,
                false,
                Some((start_bit, bit_len)),
            )?;
        }
        Ok(())
    }

    /// Decodes a standalone [`PhysicalCodecPlan`] scalar value directly into an [`ArenaValue`].
    fn arena_decode_simple_codec(
        &mut self,
        term: &SemanticTerm,
        codec: &PhysicalCodecPlan,
        arena: &mut InfosetArena,
    ) -> DFDLResult<(ArenaValue, usize)> {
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
                let val = if bit_order == BitOrder::MostSignificantBitFirst
                    && bits % 8 == 0
                    && bits <= 64
                    && self.reader.is_byte_aligned()
                {
                    let nbytes = bits / 8;
                    if let Some(slice) = self.reader.peek_bytes(nbytes).filter(|s| s.len() == nbytes)
                    {
                        let dv = decode_aligned_int_slice(slice, simple_type, byte_order)
                            .ok_or_else(|| {
                                DFDL_INTERNAL_ERR("Aligned binary int width mismatch")
                            })?;
                        self.reader.skip_bits(bits)?;
                        dv
                    } else {
                        let raw_u64 = self.reader.read_bits(bits)?;
                        let int_bo = effective_int_byte_order_parse(byte_order, bit_order);
                        decode_binary_standard_int_bits(raw_u64, simple_type, bits, int_bo)
                    }
                } else {
                    let raw_u64 = self.reader.read_bits(bits)?;
                    let int_bo = effective_int_byte_order_parse(byte_order, bit_order);
                    decode_binary_standard_int_bits(raw_u64, simple_type, bits, int_bo)
                };
                let av = scalar_dfdl_to_arena(&val)
                    .ok_or_else(|| DFDL_INTERNAL_ERR("Non-scalar int variant"))?;
                Ok((av, bits))
            }
            PhysicalCodecPlan::BinaryFloat {
                is_double,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                let bits = if is_double { 64 } else { 32 };
                self.ensure_bit_order(bit_order)?;
                let raw_u64 = self.reader.read_bits(bits)?;
                let int_bo = effective_int_byte_order_parse(byte_order, bit_order);
                let av = if is_double {
                    ArenaValue::Double(f64::from_bits(reorder_float64_bits_parse(raw_u64, int_bo)))
                } else {
                    ArenaValue::Float(f32::from_bits(reorder_float32_bits_parse(
                        raw_u64 as u32,
                        int_bo,
                    )))
                };
                Ok((av, bits))
            }
            PhysicalCodecPlan::BinaryBoolean {
                true_rep,
                false_rep,
                explicit_bits,
                byte_order: RuntimeValue::Static(byte_order),
                bit_order,
                ..
            } => {
                let bits = explicit_bits.unwrap_or(32);
                self.ensure_bit_order(bit_order)?;
                let raw_u64 = self.reader.read_bits(bits)?;
                let int_bo = effective_int_byte_order_parse(byte_order, bit_order);
                let (t_rep, f_rep) = extract_bool_reps(true_rep, false_rep);
                let b = decode_binary_boolean_bits(raw_u64, bits, int_bo, t_rep, f_rep)?;
                Ok((ArenaValue::Boolean(b), bits))
            }
            PhysicalCodecPlan::BinaryHex {
                explicit_bits: Some(bits),
                ..
            } => {
                let nbytes = bits / 8;
                let span = self.arena_read_bytes_to_slab(nbytes, arena)?;
                Ok((ArenaValue::HexBinary(span), bits))
            }
            PhysicalCodecPlan::TextString {
                fixed_bit_length: Some(bits),
                trim_kind,
                ..
            } => {
                let nbytes = bits / 8;
                let tf = term.text_format(self.schema);
                let (trim_pad_byte, justification) = match tf {
                    Some(t) => (
                        if trim_kind == TextTrimKind::PadChar {
                            decode_single_ascii_pad_byte(&t.text_pad_char)
                        } else {
                            None
                        },
                        t.text_string_justification,
                    ),
                    None => (
                        if trim_kind == TextTrimKind::PadChar {
                            Some(b' ')
                        } else {
                            None
                        },
                        TextJustification::Left,
                    ),
                };
                let span = self.arena_read_ascii_to_slab(
                    nbytes,
                    !term.framing.encoding_error_policy_error,
                    trim_pad_byte,
                    justification,
                    arena,
                )?;
                Ok((ArenaValue::String(span), bits))
            }
            PhysicalCodecPlan::BinaryCalendar {
                rep: BinaryCalendarRep::Bcd,
                ..
            } => {
                let Some(cal) = term.calendar_plan(self.schema) else {
                    return Err(DFDL_INTERNAL_ERR("Missing CalendarPlan on BCD element"));
                };
                let Some(layout) = cal.bcd_layout.as_ref() else {
                    return Err(DFDL_INTERNAL_ERR("Missing BcdNumericLayout on BCD element"));
                };
                let nbytes = usize::from(layout.byte_len);
                let dv = self.arena_decode_bcd_slice(layout, nbytes)?;
                let av = scalar_dfdl_to_arena(&dv)
                    .ok_or_else(|| DFDL_INTERNAL_ERR("BCD decode did not yield binary calendar"))?;
                Ok((av, nbytes.saturating_mul(8)))
            }
            _ => Err(DFDL_INTERNAL_ERR("Unsupported PhysicalCodecPlan on direct arena path")),
        }
    }

    /// Reads `nbytes` from `self.reader` directly into `arena`'s byte slab via `peek_bytes` or stack chunks.
    fn arena_read_bytes_to_slab(
        &mut self,
        nbytes: usize,
        arena: &mut InfosetArena,
    ) -> DFDLResult<crate::infoset::ArenaBytesSpan> {
        if let Some(raw) = self.reader.peek_bytes(nbytes).filter(|s| s.len() == nbytes) {
            let span = arena.push_bytes(raw)?;
            self.reader.skip_bits(nbytes.saturating_mul(8))?;
            return Ok(span);
        }
        let mut stack = [0u8; 64];
        if let Some(sub) = stack.get_mut(..nbytes) {
            self.reader.read_bytes(sub)?;
            arena.push_bytes(sub)
        } else {
            let mut rem = nbytes;
            let start = arena.bytes_len();
            while rem > 0 {
                let take = rem.min(stack.len());
                let Some(sub) = stack.get_mut(..take) else {
                    break;
                };
                self.reader.read_bytes(sub)?;
                let _ = arena.push_bytes(sub)?;
                rem = rem.saturating_sub(take);
            }
            let offset = u32::try_from(start).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "InfosetArena byte slab exceeded 4 GiB offset",
                )
            })?;
            let len = u32::try_from(nbytes).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::ImplementationLimit,
                    "InfosetArena byte span exceeded u32::MAX bytes",
                )
            })?;
            Ok(crate::infoset::ArenaBytesSpan { offset, len })
        }
    }

    /// Reads fixed ASCII wire bytes, trims padding, and interns into `arena`'s slab with 0 `String` allocations.
    fn arena_read_ascii_to_slab(
        &mut self,
        nbytes: usize,
        replace_invalid: bool,
        trim_pad_byte: Option<u8>,
        justification: TextJustification,
        arena: &mut InfosetArena,
    ) -> DFDLResult<crate::infoset::ArenaBytesSpan> {
        if let Some(raw) = self.reader.peek_bytes(nbytes).filter(|s| s.len() == nbytes) {
            let trimmed = trim_fixed_ascii_slice(raw, trim_pad_byte, justification);
            let span = if trimmed.is_ascii() {
                arena.push_bytes(trimmed)?
            } else {
                let decoded = decode_fixed_ascii_bytes(trimmed, replace_invalid)?;
                arena.push_str(&decoded)?
            };
            self.reader.skip_bits(nbytes.saturating_mul(8))?;
            return Ok(span);
        }
        let mut stack = [0u8; 64];
        if let Some(sub) = stack.get_mut(..nbytes) {
            self.reader.read_bytes(sub)?;
            let trimmed = trim_fixed_ascii_slice(sub, trim_pad_byte, justification);
            if trimmed.is_ascii() {
                arena.push_bytes(trimmed)
            } else {
                let decoded = decode_fixed_ascii_bytes(trimmed, replace_invalid)?;
                arena.push_str(&decoded)
            }
        } else {
            let mut heap_buf = alloc::vec![0u8; nbytes];
            self.reader.read_bytes(&mut heap_buf)?;
            let trimmed = trim_fixed_ascii_slice(&heap_buf, trim_pad_byte, justification);
            if trimmed.is_ascii() {
                arena.push_bytes(trimmed)
            } else {
                let decoded = decode_fixed_ascii_bytes(trimmed, replace_invalid)?;
                arena.push_str(&decoded)
            }
        }
    }

    /// Reads and validates a strict packed-BCD byte slice from `self.reader`.
    fn arena_decode_bcd_slice(
        &mut self,
        layout: &crate::schema::semantic::BcdNumericLayout,
        nbytes: usize,
    ) -> DFDLResult<DfdlValue> {
        if let Some(raw) = self.reader.peek_bytes(nbytes).filter(|s| s.len() == nbytes) {
            let dv = decode_bcd_layout_strict(layout, raw)?;
            self.reader.skip_bits(nbytes.saturating_mul(8))?;
            return Ok(dv);
        }
        let mut stack = [0u8; 8];
        let Some(sub) = stack.get_mut(..nbytes) else {
            return Err(DFDL_INTERNAL_ERR("BCD calendar length exceeded 8 bytes"));
        };
        self.reader.read_bytes(sub)?;
        decode_bcd_layout_strict(layout, sub)
    }

    /// Executes a `FixedBinarySequencePlan` directly into `arena` without per-occurrence `DfdlValue`/`String` allocations.
    fn arena_parse_fixed_binary_seq(
        &mut self,
        fb: &FixedBinarySequencePlan,
        arena: &mut InfosetArena,
    ) -> DFDLResult<()> {
        self.ensure_bit_order(fb.bit_order)?;
        let start_pos = self.reader.position().0;
        if !start_pos.is_multiple_of(fb.required_alignment_bits) {
            let rem = start_pos
                .checked_rem(fb.required_alignment_bits)
                .unwrap_or(0);
            if rem != 0 {
                self.reader
                    .skip_bits(fb.required_alignment_bits.saturating_sub(rem))?;
            }
        }
        if self.reader.available_bits() < fb.total_bits {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Insufficient bits in data. Needed {} bit(s) for fixed-binary sequence but only {} available",
                    fb.total_bits,
                    self.reader.available_bits()
                ),
            ));
        }

        self.fused_sequence_hits = self.fused_sequence_hits.saturating_add(1);
        let validate = self.validation.is_some();
        let can_use_aligned_slice = fb.all_byte_aligned
            && self.reader.is_byte_aligned()
            && !self.has_calendar_overrides
            && fb.steps.iter().all(|s| match s.codec {
                FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } => self
                    .schema
                    .calendar(calendar_id)
                    .is_some_and(|c| {
                        c.bcd_layout.is_some() && c.check_policy == CalendarCheckPolicy::Strict
                    }),
                _ => true,
            });

        if can_use_aligned_slice {
            let total_bytes = fb.total_bits / 8;
            if let Some(wire) = self
                .reader
                .peek_bytes(total_bytes)
                .filter(|w| w.len() == total_bytes)
            {
                let base_bit = self.reader.position().0;
                let mut off: usize = 0;
                let mut slice_err: Option<DFDLError> = None;

                'aligned_steps: for step in &fb.steps {
                    let occ_bytes = step.bits_per_occ / 8;
                    let step_term = if validate && step.has_facets {
                        match self.schema.semantic_term(step.term_id) {
                            Some(t) => Some(t),
                            None => {
                                slice_err = Some(DFDL_INTERNAL_ERR(
                                    "Missing SemanticTerm for fixed-binary arena step",
                                ));
                                break 'aligned_steps;
                            }
                        }
                    } else {
                        None
                    };
                    for _occ_idx in 0..step.repeat_count {
                        let start_bit = base_bit.saturating_add(off.saturating_mul(8));
                        let Some(occ_slice) = wire.get(off..off.saturating_add(occ_bytes)) else {
                            slice_err = Some(DFDL_INTERNAL_ERR(
                                "Fixed-binary aligned wire slice out of bounds",
                            ));
                            break 'aligned_steps;
                        };
                        let arena_val = match step.codec {
                            FixedBinaryScalarCodec::Int {
                                simple_type,
                                byte_order,
                                ..
                            } => {
                                let Some(dv) =
                                    decode_aligned_int_slice(occ_slice, simple_type, byte_order)
                                else {
                                    slice_err = Some(DFDL_INTERNAL_ERR(
                                        "Fixed-binary aligned int width mismatch",
                                    ));
                                    break 'aligned_steps;
                                };
                                match scalar_dfdl_to_arena(&dv) {
                                    Some(av) => av,
                                    None => {
                                        slice_err = Some(DFDL_INTERNAL_ERR("Non-scalar int"));
                                        break 'aligned_steps;
                                    }
                                }
                            }
                            FixedBinaryScalarCodec::Float32 { byte_order } => {
                                let Ok(arr): Result<[u8; 4], _> = occ_slice.try_into() else {
                                    slice_err = Some(DFDL_INTERNAL_ERR(
                                        "Fixed-binary Float32 slice width mismatch",
                                    ));
                                    break 'aligned_steps;
                                };
                                let f = match byte_order {
                                    ByteOrder::BigEndian => f32::from_be_bytes(arr),
                                    ByteOrder::LittleEndian => f32::from_le_bytes(arr),
                                };
                                ArenaValue::Float(f)
                            }
                            FixedBinaryScalarCodec::Float64 { byte_order } => {
                                let Ok(arr): Result<[u8; 8], _> = occ_slice.try_into() else {
                                    slice_err = Some(DFDL_INTERNAL_ERR(
                                        "Fixed-binary Float64 slice width mismatch",
                                    ));
                                    break 'aligned_steps;
                                };
                                let d = match byte_order {
                                    ByteOrder::BigEndian => f64::from_be_bytes(arr),
                                    ByteOrder::LittleEndian => f64::from_le_bytes(arr),
                                };
                                ArenaValue::Double(d)
                            }
                            FixedBinaryScalarCodec::Bool {
                                byte_order,
                                true_rep,
                                false_rep,
                                ..
                            } => {
                                let Some(raw_u64) = decode_aligned_raw_u64(occ_slice, byte_order)
                                else {
                                    slice_err = Some(DFDL_INTERNAL_ERR(
                                        "Fixed-binary boolean slice width mismatch",
                                    ));
                                    break 'aligned_steps;
                                };
                                match decode_binary_boolean_bits(
                                    raw_u64,
                                    step.bits_per_occ,
                                    ByteOrder::BigEndian,
                                    true_rep,
                                    false_rep,
                                ) {
                                    Ok(b) => ArenaValue::Boolean(b),
                                    Err(e) => {
                                        off = off.saturating_add(occ_bytes);
                                        slice_err = Some(e);
                                        break 'aligned_steps;
                                    }
                                }
                            }
                            FixedBinaryScalarCodec::FixedAsciiString {
                                replace_invalid,
                                trim_pad_byte,
                                justification,
                                ..
                            } => {
                                let trimmed = trim_fixed_ascii_slice(
                                    occ_slice,
                                    trim_pad_byte,
                                    justification,
                                );
                                let span_res = if trimmed.is_ascii() {
                                    arena.push_bytes(trimmed)
                                } else {
                                    match decode_fixed_ascii_bytes(trimmed, replace_invalid) {
                                        Ok(s) => arena.push_str(&s),
                                        Err(e) => {
                                            off = off.saturating_add(occ_bytes);
                                            slice_err = Some(e);
                                            break 'aligned_steps;
                                        }
                                    }
                                };
                                match span_res {
                                    Ok(span) => ArenaValue::String(span),
                                    Err(e) => {
                                        slice_err = Some(e);
                                        break 'aligned_steps;
                                    }
                                }
                            }
                            FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. } => {
                                let Some(layout) = self
                                    .schema
                                    .calendar(calendar_id)
                                    .and_then(|c| c.bcd_layout.as_ref())
                                else {
                                    slice_err = Some(DFDL_INTERNAL_ERR(
                                        "Fixed-binary BCD layout missing after precheck",
                                    ));
                                    break 'aligned_steps;
                                };
                                match decode_bcd_layout_strict(layout, occ_slice) {
                                    Ok(dv) => match scalar_dfdl_to_arena(&dv) {
                                        Some(av) => av,
                                        None => {
                                            slice_err =
                                                Some(DFDL_INTERNAL_ERR("BCD returned non-scalar"));
                                            break 'aligned_steps;
                                        }
                                    },
                                    Err(e) => {
                                        off = off.saturating_add(occ_bytes);
                                        slice_err = Some(e);
                                        break 'aligned_steps;
                                    }
                                }
                            }
                        };
                        off = off.saturating_add(occ_bytes);
                        if let Some(sterm) = step_term {
                            let end_bit = start_bit.saturating_add(step.bits_per_occ);
                            push_arena_scalar_validation(
                                self.schema,
                                &mut self.validation,
                                sterm,
                                arena,
                                &arena_val,
                                end_bit / 8,
                            );
                        }
                        if let Err(e) = arena.push_simple_arena_value(
                            step.name.clone(),
                            arena_val,
                            false,
                            Some((start_bit, step.bits_per_occ)),
                        ) {
                            slice_err = Some(e);
                            break 'aligned_steps;
                        }
                    }
                }
                if off > 0 {
                    self.reader.skip_bits(off.saturating_mul(8))?;
                }
                if let Some(err) = slice_err {
                    return Err(err);
                }
                return Ok(());
            }
        }

        // Bit-level execution for unaligned cursors, sub-byte steps, or non-slice byte sources.
        for step in &fb.steps {
            let step_term = if validate && step.has_facets {
                Some(
                    self.schema
                        .semantic_term(step.term_id)
                        .ok_or_else(|| DFDL_INTERNAL_ERR("Missing SemanticTerm for validation"))?,
                )
            } else {
                None
            };
            for _occ in 0..step.repeat_count {
                let start_bit = self.reader.position().0;
                let arena_val = match step.codec {
                    FixedBinaryScalarCodec::Int {
                        simple_type,
                        bits,
                        byte_order,
                        ..
                    } => {
                        let bits_usize = usize::from(bits);
                        let raw_u64 = self.reader.read_bits(bits_usize)?;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        let dv =
                            decode_binary_standard_int_bits(raw_u64, simple_type, bits_usize, int_bo);
                        scalar_dfdl_to_arena(&dv)
                            .ok_or_else(|| DFDL_INTERNAL_ERR("Non-scalar int"))?
                    }
                    FixedBinaryScalarCodec::Float32 { byte_order } => {
                        let raw_u32 = self.reader.read_bits(32)? as u32;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        ArenaValue::Float(f32::from_bits(reorder_float32_bits_parse(
                            raw_u32, int_bo,
                        )))
                    }
                    FixedBinaryScalarCodec::Float64 { byte_order } => {
                        let raw_u64 = self.reader.read_bits(64)?;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        ArenaValue::Double(f64::from_bits(reorder_float64_bits_parse(
                            raw_u64, int_bo,
                        )))
                    }
                    FixedBinaryScalarCodec::Bool {
                        bits,
                        byte_order,
                        true_rep,
                        false_rep,
                    } => {
                        let bits_usize = usize::from(bits);
                        let raw_u64 = self.reader.read_bits(bits_usize)?;
                        let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                        let b = decode_binary_boolean_bits(
                            raw_u64,
                            bits_usize,
                            int_bo,
                            true_rep,
                            false_rep,
                        )?;
                        ArenaValue::Boolean(b)
                    }
                    FixedBinaryScalarCodec::FixedAsciiString {
                        byte_len,
                        replace_invalid,
                        trim_pad_byte,
                        justification,
                        pad_byte: _,
                    } => {
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::ImplementationLimit,
                                "Fixed ASCII field length exceeds addressable usize",
                            ));
                        };
                        let span = self.arena_read_ascii_to_slab(
                            len_usize,
                            replace_invalid,
                            trim_pad_byte,
                            justification,
                            arena,
                        )?;
                        ArenaValue::String(span)
                    }
                    FixedBinaryScalarCodec::BinaryBcdCalendar {
                        byte_len,
                        calendar_id,
                        ..
                    } => {
                        let Ok(len_usize) = usize::try_from(byte_len) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::ImplementationLimit,
                                "Fixed BCD calendar field length exceeds addressable usize",
                            ));
                        };
                        let Some(layout) = self
                            .schema
                            .calendar(calendar_id)
                            .and_then(|c| c.bcd_layout.as_ref())
                        else {
                            return Err(DFDL_INTERNAL_ERR(
                                "Missing BcdNumericLayout on direct arena BCD step",
                            ));
                        };
                        let dv = self.arena_decode_bcd_slice(layout, len_usize)?;
                        scalar_dfdl_to_arena(&dv)
                            .ok_or_else(|| DFDL_INTERNAL_ERR("BCD non-scalar"))?
                    }
                };
                if let Some(sterm) = step_term {
                    let end_bit = start_bit.saturating_add(step.bits_per_occ);
                    push_arena_scalar_validation(
                        self.schema,
                        &mut self.validation,
                        sterm,
                        arena,
                        &arena_val,
                        end_bit / 8,
                    );
                }
                arena.push_simple_arena_value(
                    step.name.clone(),
                    arena_val,
                    false,
                    Some((start_bit, step.bits_per_occ)),
                )?;
            }
        }
        Ok(())
    }
}

/// Helper constructing static `InternalInvariant` errors concisely inside `arena.rs`.
#[allow(non_snake_case)]
#[inline]
const fn DFDL_INTERNAL_ERR(msg: &'static str) -> DFDLError {
    DFDLError::new_static(DFDLErrorKind::InternalInvariant, msg)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::encoding::EncodingKind;
    use crate::infoset::InfosetArena;
    use crate::io::{BitReader, SliceByteSource};
    use crate::schema::ir::{
        CompiledChoice, CompiledElement, CompiledSequence, CompiledType, DfdlProp,
        ResolvedProperties, TermKind,
    };
    use crate::schema::types::{LengthKind, LengthUnits, Representation};
    use crate::schema::SchemaBuilder;
    use crate::types::QName;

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
    fn test_direct_arena_pad_entity_r00() {
        assert_eq!(decode_single_ascii_pad_byte("%#r00;"), Some(0));
        assert_eq!(decode_single_ascii_pad_byte("%SP;"), Some(b' '));
        assert_eq!(decode_single_ascii_pad_byte(" "), Some(b' '));
        assert_eq!(decode_single_ascii_pad_byte("%#r80;"), None);
    }

    #[test]
    fn test_direct_arena_parse_fixed_binary_parity_and_reuse() {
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
        assert!(schema_supports_direct_arena(&schema));

        let data: [u8; 16] = [0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4];
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1).parse_document().unwrap();

        let mut arena = InfosetArena::with_capacity(16, 64);
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        let cap_nodes = arena.nodes_capacity();
        let cap_bytes = arena.bytes_capacity();
        let mut r3 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r3)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.nodes_capacity(), cap_nodes);
        assert_eq!(arena.bytes_capacity(), cap_bytes);

        // Truncated input must return Err directly without falling back.
        let mut r_bad = BitReader::new(
            SliceByteSource::new(&data[..12]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&schema, &mut r_bad)
            .parse_into_arena_checked(&mut arena)
            .is_err());
    }

    #[test]
    fn test_direct_arena_parse_choice_lookahead_initiator_and_expr_occurs() {
        let mut sb = SchemaBuilder::new();
        let base = bin_props();

        // Branch 'a': initiator="A", seq(count: u8, item: u16[occursCount={ ../count }]) inside 8B explicit frame.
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
                base.clone(),
            )
            .unwrap();
        let mut item_props = base.clone();
        item_props.occurs_count_kind = OccursCountKind::Expression;
        item_props.occurs_count_prop = Some(DfdlProp::Expression(alloc::boxed::Box::new(
            crate::schema::types::DfdlPropExpr {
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
        choice_props.choice_dispatch_key_ast =
            crate::expr::parse_expr("dfdlx:lookAhead(0, 8)")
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
        assert!(schema_supports_direct_arena(&schema));

        // 8 bytes: 'A' (65), count=2, item[0]=0x0102, item[1]=0x0304, trailing pad 'XX'
        let data: [u8; 8] = [b'A', 2, 0x01, 0x02, 0x03, 0x04, b'X', b'X'];
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1).parse_document().unwrap();

        let mut arena = InfosetArena::new();
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        // Stateless entry point matches `ParserEngine` on choice + lookahead + expression occurs.
        let mut r3 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::parse_into_arena(&schema, &mut r3, &mut arena).unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        // Wrong lookahead dispatch byte must error strictly.
        let bad = [b'Z', 1, 0, 1, 0, 0, 0, 0];
        let mut r_bad = BitReader::new(
            SliceByteSource::new(&bad),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(ParserEngine::new(&schema, &mut r_bad)
            .parse_into_arena_checked(&mut arena)
            .is_err());
    }

    #[test]
    fn test_direct_arena_delegates_delimited_text_cleanly() {
        let mut sb = SchemaBuilder::new();
        let p = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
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
        assert!(!schema_supports_direct_arena(&schema));

        let data = b"hello";
        let mut r1 = BitReader::new(
            SliceByteSource::new(data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1).parse_document().unwrap();
        let mut arena = InfosetArena::new();
        let mut r2 = BitReader::new(
            SliceByteSource::new(data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        ParserEngine::new(&schema, &mut r2)
            .parse_into_arena_checked(&mut arena)
            .unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);
    }

    #[test]
    fn test_stateless_parse_into_arena_layout_parity_and_leftover() {
        assert!(core::mem::size_of::<DirectArenaParser<'_, '_, SliceByteSource<'_>>>() <= 64);

        // Fixed-binary eligible schema parity + leftover error.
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

        let data: [u8; 4] = [0x01, 0x02, 0x03, 0x04];
        let mut r1 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let expected = ParserEngine::new(&schema, &mut r1).parse_document().unwrap();

        let mut arena = InfosetArena::new();
        let mut r2 = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::parse_into_arena(&schema, &mut r2, &mut arena).unwrap();
        assert_eq!(arena.to_document().unwrap(), expected);

        // Trailing unconsumed byte must fail DFDL §9.1/§9.3 leftover check.
        let extra: [u8; 5] = [0x01, 0x02, 0x03, 0x04, 0xFF];
        let mut r_extra = BitReader::new(
            SliceByteSource::new(&extra),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert!(crate::parse_into_arena(&schema, &mut r_extra, &mut arena).is_err());

        // Ineligible delimited-text schema delegates cleanly via `crate::parse_into_arena`.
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
        assert!(!schema_supports_direct_arena(&delim_schema));
        let mut r_delim = BitReader::new(
            SliceByteSource::new(b"hello"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        crate::parse_into_arena(&delim_schema, &mut r_delim, &mut arena).unwrap();
        let doc = arena.to_document().unwrap();
        assert_eq!(doc.total_nodes, 2);
    }
}

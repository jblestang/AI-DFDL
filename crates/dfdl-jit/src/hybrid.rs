//! Hybrid JIT + Interpreter execution runtime for DFDL schemas.
//!
//! Compiles every `JIT_ELIGIBLE` complex element subtree in a [`CompiledSchema`] into native
//! Cranelift machine code ([`JitDecoder`] + [`JitEncoder`]) while routing non-JIT subtrees,
//! variable-length framing, expressions, and choices seamlessly through [`ParserEngine`] and
//! [`UnparserEngine`].

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::parser::ParserEngine;
use dfdl_core::kernel::unparser::UnparserEngine;
use dfdl_core::schema::ir::{CompiledSchema, CompiledType, NodeId, TermKind};
use dfdl_core::types::QName;

use crate::compiler::{
    compile_encoder_with_options, compile_record_with_options, JitDecoder, JitEncoder,
};
use crate::error::JitResult;
use crate::layout::JitRecordLayout;
use crate::optimizer::JitOptimizationLevel;

/// Static JIT compilation eligibility classification for one complex element subtree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitEligibility {
    /// Subtree was lowered and compiled cleanly to native machine code.
    Eligible {
        /// Exact minimum wire payload size in bytes.
        min_wire_bytes: usize,
        /// Host decoded record buffer size in bytes.
        record_size: usize,
        /// Number of flat or unrolled scalar fields.
        field_count: usize,
        /// Number of fixed-count scalar arrays.
        array_count: usize,
        /// Number of choice branches (`0` for flat sequences).
        branch_count: usize,
    },
    /// Subtree requires interpreter execution because of dynamic framing, expressions, or layout bounds.
    InterpreterOnly {
        /// Diagnostic reason explaining why JIT compilation declined this subtree.
        reason: String,
    },
}

/// Per-subtree eligibility entry recorded by [`HybridRuntime::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtreeEligibility {
    /// Compiled term node identifier in the [`CompiledSchema`].
    pub node_id: NodeId,
    /// Local element name of the subtree root.
    pub name: String,
    /// Classification result.
    pub eligibility: JitEligibility,
}

struct CompiledSubtree {
    decoder: JitDecoder,
    encoder: JitEncoder,
    direct_doc_eligible: bool,
}

/// Hybrid execution runtime pairing compiled Cranelift codecs for every JIT-eligible subtree
/// with full [`ParserEngine`] / [`UnparserEngine`] fallback for interpreter-only constructs.
pub struct HybridRuntime<'a> {
    schema: &'a CompiledSchema,
    reports: Vec<SubtreeEligibility>,
    subtrees: Vec<Option<CompiledSubtree>>,
}

impl<'a> HybridRuntime<'a> {
    /// Analyzes every complex element subtree in `schema` and precompiles all `JIT_ELIGIBLE`
    /// subtrees into native decoders and encoders.
    #[must_use]
    pub fn new(schema: &'a CompiledSchema) -> Self {
        let max_id = schema
            .terms()
            .iter()
            .map(|t| t.id.0 as usize)
            .max()
            .unwrap_or(0);
        let slot_len = if schema.terms().is_empty() {
            0
        } else {
            max_id.saturating_add(1)
        };
        let mut subtrees = Vec::with_capacity(slot_len);
        subtrees.resize_with(slot_len, || None);
        let mut reports = Vec::new();

        for term in schema.terms() {
            let TermKind::Element(ref elem) = term.kind else {
                continue;
            };
            if !matches!(elem.type_ir, CompiledType::Complex(_)) {
                continue;
            }
            let name = elem.name.local_name.clone();
            let layout = match JitRecordLayout::from_subtree(schema, term.id) {
                Ok(l) => l,
                Err(err) => {
                    reports.push(SubtreeEligibility {
                        node_id: term.id,
                        name,
                        eligibility: JitEligibility::InterpreterOnly {
                            reason: err.to_string(),
                        },
                    });
                    continue;
                }
            };
            let min_wire_bytes = layout.min_wire_bytes;
            let record_size = layout.record_size;
            let field_count = layout.fields.len();
            let array_count = layout.arrays.len();
            let branch_count = layout.choice_branches.len();
            let decoder =
                match compile_record_with_options(layout.clone(), JitOptimizationLevel::Aggressive) {
                    Ok(d) => d,
                    Err(err) => {
                        reports.push(SubtreeEligibility {
                            node_id: term.id,
                            name,
                            eligibility: JitEligibility::InterpreterOnly {
                                reason: err.to_string(),
                            },
                        });
                        continue;
                    }
                };
            let encoder =
                match compile_encoder_with_options(layout, JitOptimizationLevel::Aggressive) {
                    Ok(e) => e,
                    Err(err) => {
                        reports.push(SubtreeEligibility {
                            node_id: term.id,
                            name,
                            eligibility: JitEligibility::InterpreterOnly {
                                reason: err.to_string(),
                            },
                        });
                        continue;
                    }
                };
            let direct_doc_eligible =
                is_direct_doc_eligible(schema, term.id, decoder.layout());
            reports.push(SubtreeEligibility {
                node_id: term.id,
                name,
                eligibility: JitEligibility::Eligible {
                    min_wire_bytes,
                    record_size,
                    field_count,
                    array_count,
                    branch_count,
                },
            });
            if let Some(slot) = subtrees.get_mut(term.id.0 as usize) {
                *slot = Some(CompiledSubtree {
                    decoder,
                    encoder,
                    direct_doc_eligible,
                });
            }
        }

        Self {
            schema,
            reports,
            subtrees,
        }
    }

    /// Returns the JIT eligibility classification for every complex element in the schema.
    #[must_use]
    pub fn eligibility_report(&self) -> &[SubtreeEligibility] {
        &self.reports
    }

    /// Returns `true` when subtree `node_id` compiled cleanly to native Cranelift codecs.
    #[must_use]
    pub fn is_jit_eligible(&self, node_id: NodeId) -> bool {
        self.subtrees
            .get(node_id.0 as usize)
            .is_some_and(Option::is_some)
    }

    /// Decodes a compiled subtree buffer directly into host record buffer `dst`, returning `None`
    /// if `node_id` requires interpreter execution.
    pub fn decode_subtree_raw(
        &self,
        node_id: NodeId,
        src: &[u8],
        dst: &mut [u8],
    ) -> Option<JitResult<usize>> {
        let compiled = self.subtrees.get(node_id.0 as usize)?.as_ref()?;
        Some(compiled.decoder.decode(src, dst))
    }

    /// Encodes host record buffer `src` into wire buffer `dst` for compiled subtree `node_id`,
    /// returning `None` if `node_id` requires interpreter execution.
    pub fn encode_subtree_raw(
        &self,
        node_id: NodeId,
        src: &[u8],
        dst: &mut [u8],
    ) -> Option<JitResult<usize>> {
        let compiled = self.subtrees.get(node_id.0 as usize)?.as_ref()?;
        Some(compiled.encoder.encode(src, dst))
    }

    /// Parses `input` via native Cranelift JIT when the root document qualifies for direct infoset
    /// materialization, otherwise delegating seamlessly to [`ParserEngine`].
    ///
    /// # Errors
    /// Returns [`DFDLError`] if decoding or parsing fails.
    pub fn parse_document(&self, input: &[u8]) -> DFDLResult<InfosetDocument> {
        let root_id = self.schema.root_element_id();
        if let Some(Some(compiled)) = self.subtrees.get(root_id.0 as usize) {
            if compiled.direct_doc_eligible && input.len() == compiled.decoder.min_wire_bytes() {
                if let Some(doc) = try_jit_parse_flat_doc(self.schema, root_id, &compiled.decoder, input)? {
                    return Ok(doc);
                }
            }
        }
        let source = SliceByteSource::new(input);
        let mut reader = BitReader::new(source, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        ParserEngine::new(self.schema, &mut reader).parse_document()
    }

    /// Unparses `doc` via native Cranelift JIT when the root document qualifies for direct packing,
    /// otherwise delegating seamlessly to [`UnparserEngine`].
    ///
    /// # Errors
    /// Returns [`DFDLError`] if encoding or unparsing fails.
    pub fn unparse_document(&self, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
        let root_id = self.schema.root_element_id();
        if let Some(Some(compiled)) = self.subtrees.get(root_id.0 as usize) {
            if compiled.direct_doc_eligible {
                if let Some(bytes) =
                    try_jit_unparse_flat_doc(self.schema, root_id, &compiled.encoder, doc)
                {
                    return Ok(bytes);
                }
            }
        }
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(self.schema, &mut writer).unparse_document(doc)?;
        Ok(writer.into_sink().into_vec())
    }
}

/// Returns `true` only when `root_id` has a flat direct-child sequence of JIT numeric/boolean/`hexBinary`
/// elements and arrays whose infoset representation matches [`ParserEngine`] 1:1.
fn is_direct_doc_eligible(schema: &CompiledSchema, root_id: NodeId, layout: &JitRecordLayout) -> bool {
    if !layout.choice_branches.is_empty() {
        return false;
    }
    let Some(root_term) = schema.get_term(root_id) else {
        return false;
    };
    let TermKind::Element(ref elem) = root_term.kind else {
        return false;
    };
    let CompiledType::Complex(seq_id) = elem.type_ir else {
        return false;
    };
    let Some(seq_term) = schema.get_term(seq_id) else {
        return false;
    };
    let TermKind::Sequence(ref seq) = seq_term.kind else {
        return false;
    };
    let mut seq_terms_ok = true;
    for &mid in &seq.members {
        let Some(mterm) = schema.get_term(mid) else {
            seq_terms_ok = false;
            break;
        };
        let TermKind::Element(ref child_el) = mterm.kind else {
            seq_terms_ok = false;
            break;
        };
        let CompiledType::Simple(st) = child_el.type_ir else {
            seq_terms_ok = false;
            break;
        };
        if !matches!(
            st,
            DfdlSimpleType::Boolean
                | DfdlSimpleType::Byte
                | DfdlSimpleType::UnsignedByte
                | DfdlSimpleType::Short
                | DfdlSimpleType::UnsignedShort
                | DfdlSimpleType::Int
                | DfdlSimpleType::UnsignedInt
                | DfdlSimpleType::Long
                | DfdlSimpleType::UnsignedLong
                | DfdlSimpleType::Float
                | DfdlSimpleType::Double
                | DfdlSimpleType::HexBinary
        ) {
            seq_terms_ok = false;
            break;
        }
    }
    seq_terms_ok
        && layout.fields.iter().all(|f| !f.name.contains('.'))
        && layout.arrays.iter().all(|a| !a.name.contains('.'))
}

fn direct_child_qname<'a>(schema: &'a CompiledSchema, root_id: NodeId, local_name: &str) -> Option<&'a QName> {
    let root_term = schema.get_term(root_id)?;
    let TermKind::Element(ref elem) = root_term.kind else {
        return None;
    };
    let CompiledType::Complex(seq_id) = elem.type_ir else {
        return None;
    };
    let TermKind::Sequence(ref seq) = schema.get_term(seq_id)?.kind else {
        return None;
    };
    seq.members.iter().find_map(|&mid| {
        let mterm = schema.get_term(mid)?;
        if let TermKind::Element(ref child_el) = mterm.kind {
            if child_el.name.local_name == local_name {
                return Some(&child_el.name);
            }
        }
        None
    })
}

fn try_jit_parse_flat_doc(
    schema: &CompiledSchema,
    root_id: NodeId,
    decoder: &JitDecoder,
    input: &[u8],
) -> DFDLResult<Option<InfosetDocument>> {
    let root_term = match schema.get_term(root_id) {
        Some(t) => t,
        None => return Ok(None),
    };
    let CompiledType::Complex(seq_id) = (match root_term.kind {
        TermKind::Element(ref el) => &el.type_ir,
        _ => return Ok(None),
    }) else {
        return Ok(None);
    };
    let Some(TermKind::Sequence(ref seq)) = schema.get_term(*seq_id).map(|t| &t.kind) else {
        return Ok(None);
    };

    let mut dst = vec![0u8; decoder.record_size()];
    decoder
        .decode(input, &mut dst)
        .map_err(|_| DFDLError::new_static(DFDLErrorKind::Parse, "JIT decode failed"))?;

    let mut root_el = InfosetElement::complex(root_term.name.clone());
    for &mid in &seq.members {
        let Some(mterm) = schema.get_term(mid) else {
            return Ok(None);
        };
        let TermKind::Element(ref child_el) = mterm.kind else {
            return Ok(None);
        };
        let CompiledType::Simple(st) = child_el.type_ir else {
            return Ok(None);
        };
        let qn = direct_child_qname(schema, root_id, &child_el.name.local_name)
            .cloned()
            .unwrap_or_else(|| child_el.name.clone());
        if let Some(arr) = decoder
            .arrays()
            .iter()
            .find(|a| a.name == child_el.name.local_name)
        {
            for idx in 0..arr.count {
                let Some(val) = read_array_dfdl_value(decoder, &dst, arr.name.as_str(), idx, st) else {
                    return Ok(None);
                };
                root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
                    qn.clone(),
                    ElementState::Value(val),
                )))?;
            }
        } else if let Some(val) = read_field_dfdl_value(decoder, &dst, child_el.name.local_name.as_str(), st) {
            root_el.try_add_child(InfosetNode::Element(InfosetElement::simple(
                qn,
                ElementState::Value(val),
            )))?;
        } else {
            return Ok(None);
        }
    }

    Ok(Some(InfosetDocument::with_root(root_el)))
}

fn read_field_dfdl_value(
    decoder: &JitDecoder,
    dst: &[u8],
    name: &str,
    st: DfdlSimpleType,
) -> Option<DfdlValue> {
    match st {
        DfdlSimpleType::Boolean => decoder.get_value::<u8>(dst, name).map(|v| DfdlValue::Boolean(v != 0)),
        DfdlSimpleType::Byte => decoder.get_value::<i8>(dst, name).map(DfdlValue::Byte),
        DfdlSimpleType::UnsignedByte => decoder.get_value::<u8>(dst, name).map(DfdlValue::UnsignedByte),
        DfdlSimpleType::Short => decoder.get_value::<i16>(dst, name).map(DfdlValue::Short),
        DfdlSimpleType::UnsignedShort => decoder.get_value::<u16>(dst, name).map(DfdlValue::UnsignedShort),
        DfdlSimpleType::Int => decoder.get_value::<i32>(dst, name).map(DfdlValue::Int),
        DfdlSimpleType::UnsignedInt => decoder.get_value::<u32>(dst, name).map(DfdlValue::UnsignedInt),
        DfdlSimpleType::Long => decoder.get_value::<i64>(dst, name).map(DfdlValue::Long),
        DfdlSimpleType::UnsignedLong => decoder.get_value::<u64>(dst, name).map(DfdlValue::UnsignedLong),
        DfdlSimpleType::Float => decoder.get_value::<f32>(dst, name).map(DfdlValue::Float),
        DfdlSimpleType::Double => decoder.get_value::<f64>(dst, name).map(DfdlValue::Double),
        DfdlSimpleType::HexBinary => decoder
            .get_bytes(dst, name)
            .map(|b| DfdlValue::HexBinary(b.to_vec())),
        _ => None,
    }
}

fn read_array_dfdl_value(
    decoder: &JitDecoder,
    dst: &[u8],
    name: &str,
    idx: usize,
    st: DfdlSimpleType,
) -> Option<DfdlValue> {
    match st {
        DfdlSimpleType::Boolean => decoder
            .get_array_value::<u8>(dst, name, idx)
            .map(|v| DfdlValue::Boolean(v != 0)),
        DfdlSimpleType::Byte => decoder.get_array_value::<i8>(dst, name, idx).map(DfdlValue::Byte),
        DfdlSimpleType::UnsignedByte => decoder
            .get_array_value::<u8>(dst, name, idx)
            .map(DfdlValue::UnsignedByte),
        DfdlSimpleType::Short => decoder.get_array_value::<i16>(dst, name, idx).map(DfdlValue::Short),
        DfdlSimpleType::UnsignedShort => decoder
            .get_array_value::<u16>(dst, name, idx)
            .map(DfdlValue::UnsignedShort),
        DfdlSimpleType::Int => decoder.get_array_value::<i32>(dst, name, idx).map(DfdlValue::Int),
        DfdlSimpleType::UnsignedInt => decoder
            .get_array_value::<u32>(dst, name, idx)
            .map(DfdlValue::UnsignedInt),
        DfdlSimpleType::Long => decoder.get_array_value::<i64>(dst, name, idx).map(DfdlValue::Long),
        DfdlSimpleType::UnsignedLong => decoder
            .get_array_value::<u64>(dst, name, idx)
            .map(DfdlValue::UnsignedLong),
        DfdlSimpleType::Float => decoder.get_array_value::<f32>(dst, name, idx).map(DfdlValue::Float),
        DfdlSimpleType::Double => decoder.get_array_value::<f64>(dst, name, idx).map(DfdlValue::Double),
        _ => None,
    }
}

fn try_jit_unparse_flat_doc(
    schema: &CompiledSchema,
    root_id: NodeId,
    encoder: &JitEncoder,
    doc: &InfosetDocument,
) -> Option<Vec<u8>> {
    let root_term = schema.get_term(root_id)?;
    let TermKind::Element(ref elem) = root_term.kind else {
        return None;
    };
    let doc_root = doc.root.as_ref()?;
    if doc_root.name.local_name != elem.name.local_name {
        return None;
    }
    let CompiledType::Complex(seq_id) = elem.type_ir else {
        return None;
    };
    let TermKind::Sequence(ref seq) = schema.get_term(seq_id)?.kind else {
        return None;
    };

    let mut src = vec![0u8; encoder.record_size()];
    let mut cursor = 0usize;
    let children = &doc_root.children;

    for &mid in &seq.members {
        let mterm = schema.get_term(mid)?;
        let TermKind::Element(ref child_el) = mterm.kind else {
            return None;
        };
        let CompiledType::Simple(st) = child_el.type_ir else {
            return None;
        };
        if let Some(arr) = encoder
            .arrays()
            .iter()
            .find(|a| a.name == child_el.name.local_name)
        {
            for idx in 0..arr.count {
                let InfosetNode::Element(el) = children.get(cursor)?;
                if el.name.local_name != child_el.name.local_name {
                    return None;
                }
                let ElementState::Value(ref val) = el.state else {
                    return None;
                };
                if !write_array_dfdl_value(encoder, &mut src, arr.name.as_str(), idx, st, val) {
                    return None;
                }
                cursor = cursor.saturating_add(1);
            }
        } else {
            let InfosetNode::Element(el) = children.get(cursor)?;
            if el.name.local_name != child_el.name.local_name {
                return None;
            }
            let ElementState::Value(ref val) = el.state else {
                return None;
            };
            if !write_field_dfdl_value(encoder, &mut src, child_el.name.local_name.as_str(), st, val) {
                return None;
            }
            cursor = cursor.saturating_add(1);
        }
    }

    if cursor != children.len() {
        return None;
    }

    let mut wire = vec![0u8; encoder.min_wire_bytes()];
    encoder.encode(&src, &mut wire).ok()?;
    Some(wire)
}

fn write_field_dfdl_value(
    encoder: &JitEncoder,
    src: &mut [u8],
    name: &str,
    st: DfdlSimpleType,
    val: &DfdlValue,
) -> bool {
    match (st, val) {
        (DfdlSimpleType::Boolean, DfdlValue::Boolean(b)) => {
            encoder.set_value::<u8>(src, name, u8::from(*b))
        }
        (DfdlSimpleType::Byte, DfdlValue::Byte(v)) => encoder.set_value::<i8>(src, name, *v),
        (DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(v)) => {
            encoder.set_value::<u8>(src, name, *v)
        }
        (DfdlSimpleType::Short, DfdlValue::Short(v)) => encoder.set_value::<i16>(src, name, *v),
        (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(v)) => {
            encoder.set_value::<u16>(src, name, *v)
        }
        (DfdlSimpleType::Int, DfdlValue::Int(v)) => encoder.set_value::<i32>(src, name, *v),
        (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(v)) => {
            encoder.set_value::<u32>(src, name, *v)
        }
        (DfdlSimpleType::Long, DfdlValue::Long(v)) => encoder.set_value::<i64>(src, name, *v),
        (DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(v)) => {
            encoder.set_value::<u64>(src, name, *v)
        }
        (DfdlSimpleType::Float, DfdlValue::Float(v)) => encoder.set_value::<f32>(src, name, *v),
        (DfdlSimpleType::Double, DfdlValue::Double(v)) => encoder.set_value::<f64>(src, name, *v),
        (DfdlSimpleType::HexBinary, DfdlValue::HexBinary(b)) => encoder.set_bytes(src, name, b),
        _ => false,
    }
}

fn write_array_dfdl_value(
    encoder: &JitEncoder,
    src: &mut [u8],
    name: &str,
    idx: usize,
    st: DfdlSimpleType,
    val: &DfdlValue,
) -> bool {
    match (st, val) {
        (DfdlSimpleType::Boolean, DfdlValue::Boolean(b)) => {
            encoder.set_array_value::<u8>(src, name, idx, u8::from(*b))
        }
        (DfdlSimpleType::Byte, DfdlValue::Byte(v)) => encoder.set_array_value::<i8>(src, name, idx, *v),
        (DfdlSimpleType::UnsignedByte, DfdlValue::UnsignedByte(v)) => {
            encoder.set_array_value::<u8>(src, name, idx, *v)
        }
        (DfdlSimpleType::Short, DfdlValue::Short(v)) => encoder.set_array_value::<i16>(src, name, idx, *v),
        (DfdlSimpleType::UnsignedShort, DfdlValue::UnsignedShort(v)) => {
            encoder.set_array_value::<u16>(src, name, idx, *v)
        }
        (DfdlSimpleType::Int, DfdlValue::Int(v)) => encoder.set_array_value::<i32>(src, name, idx, *v),
        (DfdlSimpleType::UnsignedInt, DfdlValue::UnsignedInt(v)) => {
            encoder.set_array_value::<u32>(src, name, idx, *v)
        }
        (DfdlSimpleType::Long, DfdlValue::Long(v)) => encoder.set_array_value::<i64>(src, name, idx, *v),
        (DfdlSimpleType::UnsignedLong, DfdlValue::UnsignedLong(v)) => {
            encoder.set_array_value::<u64>(src, name, idx, *v)
        }
        (DfdlSimpleType::Float, DfdlValue::Float(v)) => encoder.set_array_value::<f32>(src, name, idx, *v),
        (DfdlSimpleType::Double, DfdlValue::Double(v)) => encoder.set_array_value::<f64>(src, name, idx, *v),
        _ => false,
    }
}

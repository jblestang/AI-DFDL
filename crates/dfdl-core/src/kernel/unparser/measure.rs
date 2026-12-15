//! Content- and value-length bit/character measurement for DFDL unparsing (§17, §18.5.3).
//!
//! Normative reference: [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150), [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212), [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225).

extern crate alloc;

use super::UnparserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetDocument, InfosetElement};
use crate::infoset::value::DfdlValue;
use crate::io::bitstream::BitWriter;
use crate::io::sink::VecByteSink;
use crate::schema::ir::{CompiledSchema, TermKind};

/// Evaluation context for content/value length measurement during parsing and unparsing.
#[derive(Clone, Copy)]
pub(crate) struct MeasurementRequest<'a> {
    pub schema: &'a CompiledSchema,
    pub doc: Option<&'a InfosetDocument>,
    pub elem: &'a InfosetElement,
    pub path: &'a crate::types::InfosetPath,
    pub vmap: Option<&'a crate::expr::variables::VariableMap>,
    pub cache: Option<&'a core::cell::RefCell<crate::expr::eval::context::ContentLengthCache>>,
    pub include_element_unused: bool,
    pub start_bit_offset: usize,
    pub occurs_index: usize,
    pub in_array_context: bool,
    pub ovc_values: Option<&'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>>,
    pub unparsed_start_bits: Option<&'a alloc::collections::BTreeMap<alloc::string::String, usize>>,
    pub in_scope_namespaces: &'a [(alloc::string::String, alloc::string::String)],
    pub function_registry: Option<&'a crate::expr::FunctionRegistry>,
    pub layer_registry: Option<&'a crate::kernel::layer::LayerRegistry>,
}

/// Measures the exact value length in bits of an infoset element according to schema (§17).
///
/// For complex elements, unparses children with their alignment and formatting, but excludes
/// outer initiator, terminator, and outer framing.
/// For simple elements, unparses the value without framing.
pub fn measure_element_content_bits(
    schema: &CompiledSchema,
    doc: Option<&InfosetDocument>,
    elem: &InfosetElement,
    path: &crate::types::InfosetPath,
    vmap: Option<&crate::expr::variables::VariableMap>,
) -> DFDLResult<usize> {
    measure_element_content_bits_with_cache(schema, doc, elem, path, vmap, None)
}

/// Memoized version of [`measure_element_content_bits`] that avoids quadratic re-measurement
/// on nested length-prefixed containers.
pub fn measure_element_content_bits_with_cache(
    schema: &CompiledSchema,
    doc: Option<&InfosetDocument>,
    elem: &InfosetElement,
    path: &crate::types::InfosetPath,
    vmap: Option<&crate::expr::variables::VariableMap>,
    cache: Option<&core::cell::RefCell<crate::expr::eval::context::ContentLengthCache>>,
) -> DFDLResult<usize> {
    measure_element_content_bits_ex(&MeasurementRequest {
        schema,
        doc,
        elem,
        path,
        vmap,
        cache,
        include_element_unused: true,
        start_bit_offset: 0,
        occurs_index: 1,
        in_array_context: false,
        ovc_values: None,
        unparsed_start_bits: None,
        in_scope_namespaces: &[],
        function_registry: None,
        layer_registry: None,
    })
}

/// Measures an element's serialized content length in bits using full evaluation context.
///
/// When `include_element_unused` is `true` (`dfdl:contentLength`), explicit-length complex
/// `fillByte` padding after children is included; when `false` (`dfdl:valueLength`), it is omitted.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

#[inline]
fn fnv_mix_bytes(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(FNV_PRIME);
    }
}

#[inline]
fn fnv_mix_usize(h: &mut u64, v: usize) {
    fnv_mix_bytes(h, &v.to_le_bytes());
}

/// Mixes a [`DfdlValue`] directly into the FNV-1a hash state without heap allocation.
fn fnv_mix_dfdl_value(h: &mut u64, val: &DfdlValue) {
    match val {
        DfdlValue::String(s) => {
            fnv_mix_bytes(h, &[0]);
            fnv_mix_usize(h, s.len());
            fnv_mix_bytes(h, s.as_bytes());
        }
        DfdlValue::Int(v) => {
            fnv_mix_bytes(h, &[1]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        DfdlValue::Long(v) => {
            fnv_mix_bytes(h, &[2]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        DfdlValue::Short(v) => {
            fnv_mix_bytes(h, &[3]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        DfdlValue::Byte(v) => {
            fnv_mix_bytes(h, &[4, *v as u8]);
        }
        DfdlValue::UnsignedLong(v) => {
            fnv_mix_bytes(h, &[5]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        DfdlValue::UnsignedInt(v) => {
            fnv_mix_bytes(h, &[6]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        DfdlValue::UnsignedShort(v) => {
            fnv_mix_bytes(h, &[7]);
            fnv_mix_bytes(h, &v.to_le_bytes());
        }
        DfdlValue::UnsignedByte(v) => {
            fnv_mix_bytes(h, &[8, *v]);
        }
        DfdlValue::Boolean(b) => {
            fnv_mix_bytes(h, &[9, u8::from(*b)]);
        }
        DfdlValue::Float(f) => {
            fnv_mix_bytes(h, &[10]);
            fnv_mix_bytes(h, &f.to_bits().to_le_bytes());
        }
        DfdlValue::Double(d) => {
            fnv_mix_bytes(h, &[11]);
            fnv_mix_bytes(h, &d.to_bits().to_le_bytes());
        }
        DfdlValue::HexBinary(b) => {
            fnv_mix_bytes(h, &[12]);
            fnv_mix_usize(h, b.len());
            fnv_mix_bytes(h, b);
        }
        DfdlValue::DateTime(s) => {
            fnv_mix_bytes(h, &[13]);
            fnv_mix_usize(h, s.len());
            fnv_mix_bytes(h, s.as_bytes());
        }
        DfdlValue::Date(s) => {
            fnv_mix_bytes(h, &[14]);
            fnv_mix_usize(h, s.len());
            fnv_mix_bytes(h, s.as_bytes());
        }
        DfdlValue::Time(s) => {
            fnv_mix_bytes(h, &[15]);
            fnv_mix_usize(h, s.len());
            fnv_mix_bytes(h, s.as_bytes());
        }
        DfdlValue::Decimal(s) => {
            fnv_mix_bytes(h, &[16]);
            fnv_mix_usize(h, s.len());
            fnv_mix_bytes(h, s.as_bytes());
        }
    }
}

fn fnv_mix_elem(h: &mut u64, elem: &InfosetElement) {
    fnv_mix_bytes(h, elem.name.local_name.as_bytes());
    let tag: u8 = match &elem.state {
        ElementState::Absent => 0,
        ElementState::Empty => 1,
        ElementState::Nil => 2,
        ElementState::NoValue => 3,
        ElementState::Value(_) => 4,
    };
    fnv_mix_bytes(h, &[tag]);
    if let ElementState::Value(ref val) = elem.state {
        fnv_mix_dfdl_value(h, val);
    }
    fnv_mix_usize(h, elem.children.len());
    for crate::infoset::InfosetNode::Element(child) in &elem.children {
        fnv_mix_elem(h, child);
    }
}

fn hash_element_state(path: &crate::types::InfosetPath, elem: &InfosetElement) -> u64 {
    let mut h = FNV_OFFSET;
    fnv_mix_bytes(&mut h, &[u8::from(path.is_absolute())]);
    fnv_mix_usize(&mut h, path.segments().len());
    for seg in path.segments() {
        fnv_mix_usize(&mut h, seg.len());
        fnv_mix_bytes(&mut h, seg.as_bytes());
    }
    fnv_mix_elem(&mut h, elem);
    h
}

fn hash_env_state(
    vmap: Option<&crate::expr::variables::VariableMap>,
    ovc_values: Option<&alloc::collections::BTreeMap<alloc::string::String, DfdlValue>>,
    unparsed_start_bits: Option<&alloc::collections::BTreeMap<alloc::string::String, usize>>,
) -> u64 {
    let mut h = FNV_OFFSET;
    if let Some(vm) = vmap {
        fnv_mix_usize(&mut h, vm.variables.len());
        for v in &vm.variables {
            fnv_mix_bytes(&mut h, v.name.local_name.as_bytes());
            let st_tag = match v.state.get() {
                crate::expr::variables::VariableState::Undefined => 0u8,
                crate::expr::variables::VariableState::Defined => 1,
                crate::expr::variables::VariableState::Evaluating => 2,
                crate::expr::variables::VariableState::ReadDefault => 3,
                crate::expr::variables::VariableState::Read => 4,
                crate::expr::variables::VariableState::Set => 5,
            };
            fnv_mix_bytes(&mut h, &[st_tag]);
            if let Some(ref cur) = v.current_value {
                fnv_mix_dfdl_value(&mut h, cur);
            }
        }
    }
    if let Some(ovc) = ovc_values {
        fnv_mix_usize(&mut h, ovc.len());
        for (k, val) in ovc {
            fnv_mix_usize(&mut h, k.len());
            fnv_mix_bytes(&mut h, k.as_bytes());
            fnv_mix_dfdl_value(&mut h, val);
        }
    }
    if let Some(usb) = unparsed_start_bits {
        fnv_mix_usize(&mut h, usb.len());
        for (k, &pos) in usb {
            fnv_mix_usize(&mut h, k.len());
            fnv_mix_bytes(&mut h, k.as_bytes());
            fnv_mix_usize(&mut h, pos);
        }
    }
    h
}

/// Collects the sequence/choice/group chain from `curr_id` down to `target_id`.
/// DFS helper collecting all group NodeIds enclosing `target_id` under `curr_id`.
pub(crate) fn collect_enclosing_group_chain(
    schema: &CompiledSchema,
    curr_id: crate::schema::ir::NodeId,
    target_id: crate::schema::ir::NodeId,
    visited: &mut alloc::vec::Vec<crate::schema::ir::NodeId>,
    chain: &mut alloc::vec::Vec<crate::schema::ir::NodeId>,
) -> bool {
    if curr_id == target_id {
        return true;
    }
    if visited.contains(&curr_id) {
        return false;
    }
    visited.push(curr_id);
    let Some(curr) = schema.get_term(curr_id) else {
        return false;
    };
    let found = match &curr.kind {
        TermKind::Sequence(seq) => seq.members.iter().any(|&m_id| {
            collect_enclosing_group_chain(schema, m_id, target_id, visited, chain)
        }),
        TermKind::Choice(ch) => ch.branches.iter().any(|&b_id| {
            collect_enclosing_group_chain(schema, b_id, target_id, visited, chain)
        }),
        TermKind::GroupRef(ref_id) => {
            collect_enclosing_group_chain(schema, *ref_id, target_id, visited, chain)
        }
        TermKind::Element(_) => false,
    };
    if found {
        chain.push(curr_id);
    }
    found
}

/// Evaluates and pushes delimiter tokens from `delim_prop` onto `unparser.active_delimiters`.
fn push_measurement_delim_tokens(
    unparser: &mut UnparserEngine<'_>,
    prop_name: &str,
    delim_prop: Option<&crate::schema::ir::DfdlProp<alloc::string::String>>,
    props: &crate::schema::ir::ResolvedProperties,
    allow_defer: bool,
) -> DFDLResult<()> {
    let Some(prop) = delim_prop else {
        return Ok(());
    };
    let raw = prop.as_str();
    if raw.is_empty() {
        return Ok(());
    }
    let is_dyn = prop.is_expression();
    match unparser.extract_delimiter_tokens(prop_name, raw, props) {
        Ok(tokens) => {
            unparser
                .active_delimiters
                .extend(tokens.into_iter().map(|(tok, ic)| (tok, ic, is_dyn)));
            Ok(())
        }
        Err(e) if allow_defer && is_dyn && e.is_suspension_retryable() => Ok(()),
        Err(e) => Err(e),
    }
}

/// Seeds `unparser.active_delimiters` with enclosing and own terminators/separators for delimited measurement.
fn seed_measurement_active_delimiters<'a>(
    unparser: &mut UnparserEngine<'a>,
    schema: &'a CompiledSchema,
    path: &crate::types::InfosetPath,
    term: &'a crate::schema::ir::CompiledTerm,
) -> DFDLResult<()> {
    let is_complex = matches!(
        term.kind,
        TermKind::Element(ref el)
            if matches!(el.type_ir, crate::schema::ir::CompiledType::Complex(_))
    );
    if is_complex
        && matches!(
            term.properties.length_kind,
            crate::schema::ir::LengthKind::Explicit
                | crate::schema::ir::LengthKind::Prefixed
                | crate::schema::ir::LengthKind::Pattern
        )
    {
        return Ok(());
    }
    if !is_complex && term.properties.length_kind != crate::schema::ir::LengthKind::Delimited {
        return Ok(());
    }

    let orig_props = unparser.current_props;
    let orig_namespaces = unparser.current_namespaces;
    let mut ancestors: alloc::vec::Vec<(crate::types::InfosetPath, &crate::schema::ir::CompiledTerm)> =
        alloc::vec::Vec::new();
    let mut cur_path = path.clone();
    let mut last_id = term.id;
    while let Some(parent_path) = cur_path.parent_path() {
        if let Some(anc_term) = schema.find_term_by_path(&parent_path) {
            if anc_term.id != last_id {
                last_id = anc_term.id;
                ancestors.push((parent_path.clone(), anc_term));
            }
        }
        cur_path = parent_path;
    }
    ancestors.reverse();

    for (idx, (anc_path, anc_term)) in ancestors.iter().enumerate() {
        let next_elem_id = ancestors
            .get(idx.saturating_add(1))
            .map(|(_, t)| t.id)
            .unwrap_or(term.id);
        unparser.base_path = anc_path.clone();
        unparser.current_path = anc_path.clone();
        unparser.current_props = Some(&anc_term.properties);
        if !anc_term.properties.in_scope_namespaces.is_empty() {
            unparser.current_namespaces = &anc_term.properties.in_scope_namespaces;
        }
        if matches!(
            anc_term.properties.length_kind,
            crate::schema::ir::LengthKind::Explicit
                | crate::schema::ir::LengthKind::Prefixed
                | crate::schema::ir::LengthKind::Pattern
        ) {
            unparser.active_delimiters.clear();
        } else {
            push_measurement_delim_tokens(
                unparser,
                "terminator",
                anc_term.properties.terminator_prop.as_ref(),
                &anc_term.properties,
                true,
            )?;
        }
        if let TermKind::Element(ref pe) = anc_term.kind {
            if let crate::schema::ir::CompiledType::Complex(group_id) = pe.type_ir {
                let mut visited = alloc::vec::Vec::new();
                let mut chain = alloc::vec::Vec::new();
                if collect_enclosing_group_chain(
                    schema,
                    group_id,
                    next_elem_id,
                    &mut visited,
                    &mut chain,
                ) {
                    for &g_id in chain.iter().rev() {
                        if let Some(g_term) = schema.get_term(g_id) {
                            if matches!(g_term.kind, TermKind::Choice(_))
                                && g_term.properties.choice_length_kind
                                    == crate::schema::ir::LengthKind::Explicit
                            {
                                unparser.active_delimiters.clear();
                                continue;
                            }
                            unparser.current_props = Some(&g_term.properties);
                            if !g_term.properties.in_scope_namespaces.is_empty() {
                                unparser.current_namespaces =
                                    &g_term.properties.in_scope_namespaces;
                            }
                            push_measurement_delim_tokens(
                                unparser,
                                "separator",
                                g_term.properties.separator_prop.as_ref(),
                                &g_term.properties,
                                true,
                            )?;
                            push_measurement_delim_tokens(
                                unparser,
                                "terminator",
                                g_term.properties.terminator_prop.as_ref(),
                                &g_term.properties,
                                true,
                            )?;
                        }
                    }
                }
            } else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Value is not a valid xs:hexBinary",
                ));
            }
        }
    }

    unparser.base_path = path.clone();
    unparser.current_path = path.clone();
    unparser.current_props = orig_props;
    unparser.current_namespaces = orig_namespaces;
    push_measurement_delim_tokens(
        unparser,
        "terminator",
        term.properties.terminator_prop.as_ref(),
        &term.properties,
        is_complex,
    )?;
    Ok(())
}

/// Core runner for `dfdl:contentLength` / `dfdl:valueLength` measurement, returning `(bits, bytes, encoding, utf16_width)`.
fn measure_element_content_core(
    req: &MeasurementRequest<'_>,
    collect_bytes: bool,
) -> DFDLResult<(usize, alloc::vec::Vec<u8>, crate::encoding::EncodingKind, crate::schema::ir::Utf16Width)> {
    let MeasurementRequest {
        schema,
        doc,
        elem,
        path,
        vmap,
        cache,
        include_element_unused,
        start_bit_offset,
        occurs_index,
        in_array_context,
        ovc_values,
        unparsed_start_bits,
        in_scope_namespaces,
        function_registry,
        layer_registry,
    } = *req;
    let term = schema
        .find_term_by_path(path)
        .or_else(|| {
            schema
                .find_term_by_name(&elem.name.local_name)
                .and_then(|id| schema.get_term(id))
        })
        .ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Term not found for measurement",
            )
        })?;

    let sink = VecByteSink::new();
    let mut writer = BitWriter::with_bit_offset(
        sink,
        term.properties.bit_order,
        term.properties.byte_order,
        start_bit_offset,
    );
    let mut unparser = UnparserEngine::new(schema, &mut writer);
    unparser.measuring_length = true;
    unparser.function_registry = function_registry;
    unparser.layer_registry = layer_registry;
    unparser.current_occurs_index = occurs_index;
    unparser.in_array_context = in_array_context;
    unparser.current_props = Some(&term.properties);
    unparser.current_namespaces = if !term.properties.in_scope_namespaces.is_empty() {
        &term.properties.in_scope_namespaces
    } else {
        in_scope_namespaces
    };
    if let Some(vm) = vmap {
        unparser.active_variable_map = Some(vm.clone_without_undo_log());
    }
    if let Some(ovc) = ovc_values {
        unparser.ovc_values.replace_map(ovc.clone());
    }
    if let Some(usb) = unparsed_start_bits {
        unparser.unparsed_start_bits = usb.clone();
    }
    if let Some(c) = cache {
        *unparser.content_length_cache.borrow_mut() = c.borrow().clone();
    }
    unparser.doc = doc;
    unparser.base_path = path.clone();
    let has_nvi = !term.properties.new_variable_instances_compiled.is_empty();
    if has_nvi {
        let parent_path = path
            .parent_path()
            .unwrap_or_else(crate::types::InfosetPath::root);
        unparser.base_path = parent_path.clone();
        unparser.current_path = parent_path;
        unparser.execute_new_variable_instances(term)?;
        unparser.base_path = path.clone();
    }
    unparser.current_path = path.clone();
    seed_measurement_active_delimiters(&mut unparser, schema, path, term)?;

    let body_res: DFDLResult<crate::encoding::EncodingKind> = (|| {
        if let TermKind::Element(ref el) = term.kind {
            let is_simple_non_hex = !matches!(
                el.type_ir,
                crate::schema::ir::CompiledType::Simple(
                    crate::infoset::DfdlSimpleType::HexBinary
                        | crate::infoset::DfdlSimpleType::String
                )
            ) && matches!(el.type_ir, crate::schema::ir::CompiledType::Simple(_));
            let reads_byte_order = term.properties.representation
                == crate::schema::ir::Representation::Binary
                && is_simple_non_hex;
            unparser.evaluate_unparse_dynamic_bo_enc(&term.properties, reads_byte_order)?;
            let enc = unparser.eff_encoding(&term.properties);
            match el.type_ir {
                crate::schema::ir::CompiledType::Complex(child_id) => {
                    if matches!(elem.state, ElementState::Nil) {
                        if let Some(nil_val) = term.properties.nil_value_str() {
                            let mut stripped_nil_props;
                            let nil_props = if !include_element_unused
                                && term.properties.nil_kind
                                    == crate::schema::ir::NilKind::LiteralValue
                            {
                                stripped_nil_props = (*term.properties).clone();
                                stripped_nil_props.text_pad_kind =
                                    crate::schema::ir::TextPadKind::None;
                                stripped_nil_props.length_kind =
                                    crate::schema::ir::LengthKind::Delimited;
                                stripped_nil_props.length = None;
                                stripped_nil_props.length_prop = None;
                                &stripped_nil_props
                            } else {
                                &term.properties
                            };
                            unparser.unparse_nil_payload_for_term(
                                Some(term.id),
                                Some(el),
                                nil_val,
                                nil_props,
                            )?;
                        } else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Element in Nil state but nilValue property is not defined in schema",
                            ));
                        }
                    } else {
                        unparser.unparse_term(child_id, elem)?;
                        if include_element_unused
                            && term.properties.length_kind == crate::schema::ir::LengthKind::Explicit
                        {
                            if let Some(l) = unparser.resolve_explicit_length(&term.properties)? {
                                let explicit_bits = match term.properties.length_units {
                                    crate::schema::ir::LengthUnits::Bits => l,
                                    crate::schema::ir::LengthUnits::Bytes => l.saturating_mul(8),
                                    crate::schema::ir::LengthUnits::Characters => {
                                        let eff_enc_ref = unparser.eff_encoding_ref(&term.properties);
                                        l.saturating_mul(crate::encoding::encoding_char_width_bits(
                                            eff_enc_ref,
                                        ))
                                    }
                                };
                                let written =
                                    unparser.writer.position().0.saturating_sub(start_bit_offset);
                                if written < explicit_bits {
                                    let pad_bits = explicit_bits.saturating_sub(written);
                                    let fill = unparser.eff_fill_byte_value(&term.properties)?;
                                    super::framing::write_fill_padding(
                                        unparser.writer,
                                        fill,
                                        pad_bits,
                                    )?;
                                }
                            }
                        }
                    }
                }
                crate::schema::ir::CompiledType::Simple(st) => {
                    let ovc_fallback_val = if term.properties.output_value_calc_prop.is_some() {
                        let mut meas_ctx = crate::expr::eval::context::ExprContext::new(doc, path, &[]);
                        meas_ctx.schema = Some(schema);
                        meas_ctx.is_parsing = false;
                        meas_ctx.occurs_index = occurs_index;
                        meas_ctx.in_array_context = in_array_context;
                        meas_ctx.in_scope_namespaces = unparser.current_namespaces;
                        meas_ctx.unqualified_path_step_policy = schema.unqualified_path_step_policy();
                        meas_ctx.ovc_values = ovc_values;
                        meas_ctx.variable_map = unparser.active_variable_map.as_ref().or(vmap);
                        meas_ctx.function_registry = function_registry;
                        meas_ctx.layer_registry = layer_registry;
                        meas_ctx.unparsed_start_bits = unparsed_start_bits
                            .map(|_| &unparser.unparsed_start_bits)
                            .or_else(|| ovc_values.map(|_| &unparser.unparsed_start_bits));
                        if let Some(found) = ovc_values.and_then(|m| {
                            crate::expr::eval::navigation::lookup_ovc_map(m, path, &meas_ctx)
                        }) {
                            Some(found.clone())
                        } else if let Some(evaled) =
                            crate::expr::eval::navigation::eval_ovc_for_path(&meas_ctx, path)
                        {
                            Some(evaled)
                        } else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: Unresolved outputValueCalc value during length measurement",
                            )
                            .into_suspension_retryable());
                        }
                    } else {
                        None
                    };
                    // P1-42 / P1-32 / P1-24: For dfdl:valueLength on text (or xs:string under inherited binary,
                    // or hexBinary) elements (!include_element_unused), omit explicit padding while preserving
                    // string truncation when enabled (§13.7, §23.5.3.1).
                    let mut val_props_opt = None;
                    if !include_element_unused
                        && (term.properties.representation == crate::schema::ir::Representation::Text
                            || st == crate::infoset::DfdlSimpleType::String)
                    {
                        let mut stripped = (*term.properties).clone();
                        stripped.text_pad_kind = crate::schema::ir::TextPadKind::None;
                        stripped.length_kind = crate::schema::ir::LengthKind::Delimited;
                        stripped.length = None;
                        stripped.length_prop = None;
                        if st == crate::infoset::DfdlSimpleType::String
                            && term.properties.truncate_specified_length_string
                            && matches!(
                                term.properties.length_kind,
                                crate::schema::ir::LengthKind::Explicit
                                    | crate::schema::ir::LengthKind::Implicit
                            )
                        {
                            let trunc_str = match ovc_fallback_val.as_ref() {
                                Some(DfdlValue::String(s)) => Some(s),
                                _ => match elem.state {
                                    ElementState::Value(DfdlValue::String(ref s)) => Some(s),
                                    _ => None,
                                },
                            };
                            if let Some(s) = trunc_str {
                                let target_len = if term.properties.length_kind
                                    == crate::schema::ir::LengthKind::Explicit
                                {
                                    unparser.resolve_explicit_length(&term.properties)?
                                } else {
                                    term.properties.implicit_string_length()
                                };
                                if let Some(tl) = target_len {
                                    let esc_s = if let Some(ref scheme) = term.properties.escape_scheme {
                                        let eff_enc = unparser.eff_encoding(&term.properties);
                                        alloc::borrow::Cow::Owned(
                                            unparser.apply_escape_scheme_with_delims(
                                                s,
                                                scheme,
                                                false,
                                                Some(&eff_enc),
                                            )?,
                                        )
                                    } else {
                                        alloc::borrow::Cow::Borrowed(s.as_str())
                                    };
                                    let eff_enc_ref = unparser.eff_encoding_ref(&term.properties);
                                    let cur_len = match term.properties.length_units {
                                        crate::schema::ir::LengthUnits::Bits => {
                                            if let Some(cb) = eff_enc_ref.char_bits() {
                                                esc_s.chars().count().saturating_mul(cb)
                                            } else {
                                                crate::encoding::encode_text_string(&esc_s, eff_enc_ref)
                                                    .len()
                                                    .saturating_mul(8)
                                            }
                                        }
                                        crate::schema::ir::LengthUnits::Bytes => {
                                            crate::encoding::encode_text_string(&esc_s, eff_enc_ref)
                                                .len()
                                        }
                                        _ => {
                                            if matches!(
                                                eff_enc_ref,
                                                crate::encoding::EncodingKind::Utf16Be
                                                    | crate::encoding::EncodingKind::Utf16Le
                                            ) && term.properties.utf16_width()
                                                == crate::schema::ir::Utf16Width::Fixed
                                            {
                                                esc_s.encode_utf16().count()
                                            } else {
                                                esc_s.chars().count()
                                            }
                                        }
                                    };
                                    if cur_len > tl {
                                        stripped.length_kind = term.properties.length_kind;
                                        stripped.length = term.properties.length;
                                        stripped.length_prop = term.properties.length_prop.clone();
                                    }
                                }
                            }
                        }
                        val_props_opt = Some(stripped);
                    } else if !include_element_unused
                        && st == crate::infoset::DfdlSimpleType::HexBinary
                    {
                        let mut stripped = (*term.properties).clone();
                        if stripped.length_kind == crate::schema::ir::LengthKind::Explicit {
                            stripped.length_kind = crate::schema::ir::LengthKind::Implicit;
                            stripped.length = None;
                            stripped.length_prop = None;
                        }
                        stripped.facets.min_length = None;
                        stripped.facets.length = None;
                        val_props_opt = Some(stripped);
                    }
                    let eff_props = val_props_opt.as_ref().unwrap_or(&term.properties);
                    let wire_codec_plan = schema.codec_plan(term.id).map(|p| match p {
                        crate::schema::semantic::PhysicalCodecPlan::RepType {
                            wire_plan, ..
                        } => wire_plan.as_ref(),
                        other => other,
                    });
                    if let Some(val_ref) = ovc_fallback_val.as_ref().or(match &elem.state {
                        ElementState::Value(v) => Some(v),
                        _ => None,
                    }) {
                        let coerced = st.coerce_value(val_ref).unwrap_or_else(|| val_ref.clone());
                        unparser.unparse_simple_payload_with_plan(
                            wire_codec_plan,
                            &coerced,
                            eff_props,
                            Some(st),
                            true,
                        )?;
                    } else if matches!(elem.state, ElementState::Nil) {
                        if let Some(nil_val) = term.properties.nil_value_str() {
                            let nil_props = if term.properties.nil_kind
                                == crate::schema::ir::NilKind::LiteralCharacter
                            {
                                &term.properties
                            } else {
                                eff_props
                            };
                            unparser.unparse_nil_payload_for_term(
                                Some(term.id),
                                Some(el),
                                nil_val,
                                nil_props,
                            )?;
                        } else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Element in Nil state but nilValue property is not defined in schema",
                            ));
                        }
                    } else if matches!(elem.state, ElementState::Empty | ElementState::NoValue) {
                        if matches!(elem.state, ElementState::NoValue) {
                            if let Some(def_val) =
                                super::effective_default_value(el, &term.properties)
                            {
                                let coerced =
                                    st.coerce_value(def_val).unwrap_or_else(|| def_val.clone());
                                unparser.unparse_simple_payload_with_plan(
                                    wire_codec_plan,
                                    &coerced,
                                    eff_props,
                                    Some(st),
                                    true,
                                )?;
                            } else if st == crate::infoset::DfdlSimpleType::String {
                                unparser.unparse_simple_payload_with_plan(
                                    wire_codec_plan,
                                    &DfdlValue::String(alloc::string::String::new()),
                                    eff_props,
                                    Some(st),
                                    true,
                                )?;
                            } else if st == crate::infoset::DfdlSimpleType::HexBinary {
                                unparser.unparse_simple_payload_with_plan(
                                    wire_codec_plan,
                                    &DfdlValue::HexBinary(alloc::vec::Vec::new()),
                                    eff_props,
                                    Some(st),
                                    true,
                                )?;
                            }
                        } else if st == crate::infoset::DfdlSimpleType::String {
                            unparser.unparse_simple_payload_with_plan(
                                wire_codec_plan,
                                &DfdlValue::String(alloc::string::String::new()),
                                eff_props,
                                Some(st),
                                true,
                            )?;
                        } else if st == crate::infoset::DfdlSimpleType::HexBinary {
                            unparser.unparse_simple_payload_with_plan(
                                wire_codec_plan,
                                &DfdlValue::HexBinary(alloc::vec::Vec::new()),
                                eff_props,
                                Some(st),
                                true,
                            )?;
                        } else if let Some(def_val) =
                            super::effective_default_value(el, &term.properties)
                        {
                            let coerced = st.coerce_value(def_val).unwrap_or_else(|| def_val.clone());
                            unparser.unparse_simple_payload_with_plan(
                                wire_codec_plan,
                                &coerced,
                                eff_props,
                                Some(st),
                                true,
                            )?;
                        }
                    }
                }
            }
            Ok(enc)
        } else {
            Ok(term.properties.encoding.clone())
        }
    })();
    if has_nvi {
        unparser.pop_new_variable_instances(term);
    }
    let eff_enc = body_res?;
    if let Some(c) = cache {
        let mut guard = c.borrow_mut();
        for (k, &v) in unparser.content_length_cache.borrow().iter() {
            guard.insert(k.clone(), v);
        }
    }
    drop(unparser);
    let measured = writer.position().0.saturating_sub(start_bit_offset);
    let bytes = if collect_bytes {
        writer.flush()?;
        let all_bytes = writer.into_sink().into_vec();
        // P0-14: BitWriter::with_bit_offset seeds only `start_bit_offset % 8` pad bits into
        // an empty sink, so never skip `start_bit_offset / 8` payload bytes.
        let pad = start_bit_offset % 8;
        let out_byte_len = measured.div_ceil(8);
        if pad == 0 {
            all_bytes.get(..out_byte_len).unwrap_or(&all_bytes).to_vec()
        } else if measured == 0 {
            alloc::vec::Vec::new()
        } else {
            let mut out = alloc::vec::Vec::with_capacity(out_byte_len);
            let is_lsbf =
                term.properties.bit_order == crate::io::traits::BitOrder::LeastSignificantBitFirst;
            let shift_rest = 8usize.saturating_sub(pad);
            for i in 0..out_byte_len {
                let b0 = all_bytes.get(i).copied().unwrap_or(0);
                let b1 = all_bytes.get(i.saturating_add(1)).copied().unwrap_or(0);
                let shifted = if is_lsbf {
                    (b0 >> pad) | (b1 << shift_rest)
                } else {
                    (b0 << pad) | (b1 >> shift_rest)
                };
                out.push(shifted);
            }
            let rem = measured % 8;
            if rem != 0 {
                if let Some(last) = out.last_mut() {
                    let mask = if is_lsbf {
                        (1u8 << rem).wrapping_sub(1)
                    } else {
                        !((1u8 << 8usize.saturating_sub(rem)).wrapping_sub(1))
                    };
                    *last &= mask;
                }
            }
            out
        }
    } else {
        alloc::vec::Vec::new()
    };
    Ok((measured, bytes, eff_enc, term.properties.utf16_width()))
}

/// Measures the exact content/value length in bits of `elem` according to schema (§17, §18.5.3).
///
/// Leading `prefixLength` framing is always excluded.
pub(crate) fn measure_element_content_bits_ex(req: &MeasurementRequest<'_>) -> DFDLResult<usize> {
    let MeasurementRequest {
        schema,
        elem,
        path,
        vmap,
        cache,
        include_element_unused,
        start_bit_offset,
        occurs_index,
        in_array_context,
        ovc_values,
        unparsed_start_bits,
        ..
    } = *req;
    let term = schema
        .find_term_by_path(path)
        .or_else(|| {
            schema
                .find_term_by_name(&elem.name.local_name)
                .and_then(|id| schema.get_term(id))
        })
        .ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Term not found for measurement",
            )
        })?;

    if let ElementState::Value(ref val) = elem.state {
        if let TermKind::Element(ref el) = term.kind {
            if let crate::schema::ir::CompiledType::Simple(st) = el.type_ir {
                if let Some(exact_bits) = schema
                    .term_analysis(term.id)
                    .and_then(crate::schema::semantic::TermAnalysis::constant_content_and_value_bits)
                {
                    let coerced = st.coerce_value(val).unwrap_or_else(|| val.clone());
                    if crate::kernel::unparser::element::binary_value_fits_exact_bits(
                        &coerced,
                        st,
                        exact_bits,
                        &term.properties,
                        schema.disallow_signed_integer_length_1bit(),
                    ) {
                        return Ok(exact_bits);
                    }
                }
            }
        }
    }

    let cache_key = crate::expr::eval::context::ContentLengthCacheKey {
        elem_ptr: elem as *const InfosetElement as usize,
        term_id: term.id.0,
        include_element_unused,
        start_bit_offset,
        occurs_index,
        in_array_context,
        state_hash: hash_element_state(path, elem),
        env_hash: hash_env_state(vmap, ovc_values, unparsed_start_bits),
    };
    if let Some(c) = cache {
        if let Some(&bits) = c.borrow().get(&cache_key) {
            return Ok(bits);
        }
    }

    let (measured, _, _, _) = measure_element_content_core(req, false)?;
    if let Some(c) = cache {
        c.borrow_mut().insert(cache_key, measured);
    }
    Ok(measured)
}

/// Measures character count of `elem` during unparse by decoding the rendered byte sequence in its effective encoding (§18.5.3).
pub(crate) fn measure_element_content_chars_ex(req: &MeasurementRequest<'_>) -> DFDLResult<usize> {
    let (bits, bytes, eff_enc, utf16_width) = measure_element_content_core(req, true)?;
    if let Some(cb) = eff_enc.char_bits() {
        return Ok(bits.checked_div(cb.max(1)).unwrap_or(0));
    }
    if matches!(
        eff_enc,
        crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
    ) && utf16_width == crate::schema::ir::Utf16Width::Fixed
    {
        return Ok(bytes.len() / 2);
    }
    Ok(eff_enc.decode_text_bytes(&bytes)?.chars().count())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{fnv_mix_dfdl_value, FNV_OFFSET};
    use crate::infoset::value::DfdlValue;

    fn hash_val(v: &DfdlValue) -> u64 {
        let mut h = FNV_OFFSET;
        fnv_mix_dfdl_value(&mut h, v);
        h
    }

    #[test]
    fn fnv_value_hash_distinguishes_variants_and_values() {
        assert_ne!(hash_val(&DfdlValue::Int(5)), hash_val(&DfdlValue::Long(5)));
        assert_ne!(
            hash_val(&DfdlValue::String(alloc::string::String::from("5"))),
            hash_val(&DfdlValue::Decimal(alloc::string::String::from("5")))
        );
        assert_ne!(
            hash_val(&DfdlValue::Float(0.0)),
            hash_val(&DfdlValue::Float(-0.0))
        );
        assert_ne!(
            hash_val(&DfdlValue::Boolean(true)),
            hash_val(&DfdlValue::Boolean(false))
        );
        assert_eq!(hash_val(&DfdlValue::Long(42)), hash_val(&DfdlValue::Long(42)));
        assert_ne!(
            hash_val(&DfdlValue::HexBinary(alloc::vec![0xAA])),
            hash_val(&DfdlValue::HexBinary(alloc::vec![0xAB]))
        );
    }

    #[test]
    fn test_measure_constant_binary_fast_path_soundness() {
        use super::{measure_element_content_bits_ex, measure_element_content_core, MeasurementRequest};
        use crate::infoset::{DfdlSimpleType, ElementState, InfosetDocument, InfosetElement};
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            AlignmentKind, AlignmentUnits, CompiledElement, CompiledType, LengthKind, LengthUnits,
            Representation, ResolvedProperties, TermKind,
        };
        use crate::types::{InfosetPath, QName};

        let mut sb = SchemaBuilder::new();
        let bin_int_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(4),
            length_units: LengthUnits::Bits,
            alignment: 1,
            alignment_units: AlignmentUnits::Bits,
            alignment_kind: AlignmentKind::Automatic,
            ..Default::default()
        };
        let int4 = sb
            .add_term_with_props(
                QName::local("nibble"),
                TermKind::Element(CompiledElement {
                    name: QName::local("nibble"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_int_props,
            )
            .unwrap();
        sb.set_root(int4);
        let schema = sb.build().unwrap();
        assert_eq!(
            schema
                .term_analysis(int4)
                .and_then(crate::schema::semantic::TermAnalysis::constant_content_and_value_bits),
            Some(4)
        );

        let path = InfosetPath::parse("/nibble");

        // In-range value hits O(1) constant fast path and matches full core measurement even at bit offset 3.
        let elem_ok = InfosetElement::simple(QName::local("nibble"), ElementState::Value(DfdlValue::UnsignedInt(9)));
        let doc_ok = InfosetDocument::with_root(elem_ok.clone());
        let req_ok = MeasurementRequest {
            schema: &schema,
            doc: Some(&doc_ok),
            elem: &elem_ok,
            path: &path,
            vmap: None,
            cache: None,
            include_element_unused: true,
            start_bit_offset: 3,
            occurs_index: 1,
            in_array_context: false,
            ovc_values: None,
            unparsed_start_bits: None,
            in_scope_namespaces: &[],
            function_registry: None,
            layer_registry: None,
        };
        assert_eq!(measure_element_content_bits_ex(&req_ok).unwrap(), 4);
        assert_eq!(measure_element_content_core(&req_ok, false).unwrap().0, 4);

        // Out-of-range value does NOT bypass range checking: falls through and errors cleanly.
        let elem_oob =
            InfosetElement::simple(QName::local("nibble"), ElementState::Value(DfdlValue::UnsignedInt(99)));
        let doc_oob = InfosetDocument::with_root(elem_oob.clone());
        let req_oob = MeasurementRequest {
            doc: Some(&doc_oob),
            elem: &elem_oob,
            ..req_ok
        };
        assert!(measure_element_content_bits_ex(&req_oob).is_err());
    }
}

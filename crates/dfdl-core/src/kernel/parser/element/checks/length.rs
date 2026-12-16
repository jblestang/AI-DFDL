//! Dynamic and pattern length property evaluation for elements.
//!
//! Normative reference: [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150), [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155), [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::super::ParserEngine;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::InfosetBuilder;
use crate::schema::ir::ResolvedProperties;
use crate::util::try_push;

impl<'a> ParserEngine<'a> {
    /// Evaluates the length expression / implicit length for an element under `props.representation`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn evaluate_length_property(
        &mut self,
        props: &ResolvedProperties,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
    ) -> DFDLResult<Option<usize>> {
        self.evaluate_length_property_for_term_rep(
            None,
            props,
            elem_name,
            builder,
            props.representation,
        )
    }

    /// Evaluates the length expression / implicit length for compiled term `term_id` under `props.representation`.
    pub(crate) fn evaluate_length_property_for_term(
        &mut self,
        term_id: crate::schema::ir::NodeId,
        props: &ResolvedProperties,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
    ) -> DFDLResult<Option<usize>> {
        self.evaluate_length_property_for_term_rep(
            Some(term_id),
            props,
            elem_name,
            builder,
            props.representation,
        )
    }

    /// Evaluates the length expression / implicit length with optional compiled `term_id` for O(1) [`VarSlot`] lookup.
    #[inline]
    pub(crate) fn evaluate_length_property_for_term_rep(
        &mut self,
        term_id: Option<crate::schema::ir::NodeId>,
        props: &ResolvedProperties,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
        rep: crate::schema::ir::Representation,
    ) -> DFDLResult<Option<usize>> {
        match props.length_kind {
            crate::schema::ir::LengthKind::Explicit => match props.length_prop {
                Some(crate::schema::ir::DfdlProp::Constant(l)) => Ok(Some(l)),
                None => Ok(props.length),
                Some(crate::schema::ir::DfdlProp::Expression(_)) => self
                    .evaluate_length_property_slow(term_id, props, elem_name, builder, rep),
            },
            crate::schema::ir::LengthKind::Implicit => {
                if rep == crate::schema::ir::Representation::Text {
                    Ok(props.implicit_string_length())
                } else {
                    Ok(None)
                }
            }
            crate::schema::ir::LengthKind::Delimited
            | crate::schema::ir::LengthKind::Expression => Ok(None),
            crate::schema::ir::LengthKind::Prefixed
            | crate::schema::ir::LengthKind::Pattern
            | crate::schema::ir::LengthKind::EndOfParent => {
                self.evaluate_length_property_slow(term_id, props, elem_name, builder, rep)
            }
        }
    }

    /// Outlined slow path for prefixed, pattern, endOfParent, and expression length properties.
    #[cold]
    fn evaluate_length_property_slow(
        &mut self,
        term_id: Option<crate::schema::ir::NodeId>,
        props: &ResolvedProperties,
        elem_name: Option<&str>,
        builder: &InfosetBuilder,
        rep: crate::schema::ir::Representation,
    ) -> DFDLResult<Option<usize>> {
        if props.length_kind == crate::schema::ir::LengthKind::Prefixed {
            let owned_fallback;
            let desc = if let Some(d) = props.prefix_length_type.as_deref() {
                d
            } else {
                owned_fallback = crate::schema::ir::PrefixLengthDescriptor::for_builtin("xs:unsignedShort");
                &owned_fallback
            };
            let parent_enc = self.eff_encoding_ref(props).clone();
            let req = super::prefix::PrefixLengthReadReq {
                desc,
                props,
                elem_name,
                include_prefix_len: props.prefix_includes_prefix_length,
                parent_units: props.length_units,
                parent_encoding: &parent_enc,
                builder,
            };
            let (effective_len, _, _) = self.read_prefix_length_desc(&req)?;
            return Ok(Some(effective_len));
        }

        if props.length_kind == crate::schema::ir::LengthKind::Pattern {
            if let Some(lp_str) = props.length_pattern() {
                return self.evaluate_pattern_length(props, lp_str).map(Some);
            }
        }

        if props.length_kind == crate::schema::ir::LengthKind::EndOfParent {
            // DFDL §12.3.8: dfdl:lengthUnits does not apply to endOfParent; return exact bit span.
            return Ok(Some(self.reader.available_bits()));
        }

        if props.length_kind != crate::schema::ir::LengthKind::Explicit {
            if props.length_kind == crate::schema::ir::LengthKind::Implicit
                && rep == crate::schema::ir::Representation::Text
            {
                return Ok(props.implicit_string_length());
            }
            return Ok(None);
        }

        if let Some(ref prop) = props.length_prop {
            match prop {
                crate::schema::ir::DfdlProp::Constant(l) => Ok(Some(*l)),
                crate::schema::ir::DfdlProp::Expression(expr) => {
                    // Fast path for direct variable references (e.g. {$word-padding-bits})
                    if let crate::expr::ast::ExprAst::Variable(ref qname) = expr.ast {
                        let ptr = alloc::sync::Arc::as_ptr(qname.inner()) as usize;
                        if let Some((cached_ptr, cached_len)) = self.cached_var_length {
                            if cached_ptr == ptr {
                                return Ok(Some(cached_len));
                            }
                        }
                        let variable_map = self
                            .active_variable_map
                            .as_ref()
                            .unwrap_or_else(|| self.schema.variable_map());
                        let val = if let Some(slot) = term_id
                            .and_then(|id| self.schema.expr_plan(id))
                            .and_then(|p| p.direct_length_var)
                        {
                            variable_map.get_variable_validated_slot(slot, true)?
                        } else {
                            let len_ns = props.binding_namespaces(crate::expr::PropertyKey::Length);
                            let (resolved_qn, has_explicit) =
                                crate::expr::eval::resolve_var_qname_in_scope(
                                    qname,
                                    len_ns,
                                )?;
                            match variable_map.get_variable_validated_qname(&resolved_qn, true) {
                                Ok(v) => v,
                                Err(e)
                                    if e.code == Some(crate::error::DFDLErrorCode::UndefinedVariable)
                                        && !has_explicit
                                        && qname.prefix.is_none() =>
                                {
                                    if let Some(tns) = crate::expr::eval::schema_target_namespace(
                                        len_ns,
                                        Some(self.schema),
                                    ) {
                                        let tns_qn = crate::types::QName::with_namespace(
                                            tns,
                                            qname.local_name.as_str(),
                                            None,
                                        );
                                        variable_map.get_variable_validated_qname(&tns_qn, true)?
                                    } else {
                                        return Err(e);
                                    }
                                }
                                Err(e) => return Err(e),
                            }
                        };
                        let len = super::super::coerce_length_expr_value(&val)?;
                        self.cached_var_length = Some((ptr, len));
                        return Ok(Some(len));
                    }

                    let current_path = if expr.ast.needs_full_current_path() {
                        builder.try_current_path_for_element(elem_name)?
                    } else {
                        crate::types::InfosetPath::root()
                    };
                    let len_ns = props.binding_namespaces(crate::expr::PropertyKey::Length);
                    let force_general =
                        self.force_general_exec || self.is_general_expr_eval_forced();
                    let len_entry = term_id.and_then(|id| {
                        self.schema
                            .term_expr_entry(id, crate::schema::semantic::ExprOrigin::Length)
                    });
                    let val = self.with_expr_context(
                        builder,
                        &current_path,
                        Some(props),
                        Some(len_ns),
                        |ctx| {
                            ctx.evaluating_length_expr = true;
                            match len_entry {
                                Some(entry) => {
                                    crate::expr::eval_compiled_expr(entry, ctx, force_general)
                                }
                                None => crate::expr::eval_expr(&expr.ast, ctx),
                            }
                        },
                    )?;
                    let len = super::super::coerce_length_expr_value(&val)?;
                    Ok(Some(len))
                }
            }
        } else {
            Ok(props.length)
        }
    }

    /// Evaluates a `dfdl:lengthKind="pattern"` lookahead at the current stream position (DFDL §12.3.5).
    fn evaluate_pattern_length(
        &mut self,
        props: &ResolvedProperties,
        lp_str: &str,
    ) -> DFDLResult<usize> {
        let eff_encoding = self.dynamic_overrides.encoding_or(props).clone();
        self.enforce_mandatory_text_alignment(&eff_encoding, props.alignment_kind)?;
        let sub_byte_bits = self.eff_encoding_char_bits(props);
        let reader_cp = self.reader.checkpoint();
        let req_bo = if sub_byte_bits.is_some() {
            eff_encoding.required_bit_order()
        } else {
            None
        };
        let prev_bo = self.reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
            self.ensure_bit_order(bo)?;
        }
        let mut bytes = Vec::new();
        let mut sub_byte_text = String::new();
        let mut sub_byte_char_count: usize = 0;
        let mut first_sub_byte_unmapped: Option<usize> = None;
        // DFDL §12.3.5 (lengthKind="pattern"):
        // Read up to 1 MiB lookahead window without failing unless a match actually
        // hits the buffer boundary before EOF.
        const MAX_PATTERN_LOOKAHEAD_BYTES: usize = 1_048_576; // 1 MiB
        let mut exceeded_limit = false;
        while !self.reader.is_eof() {
            if let Some(cb) = sub_byte_bits {
                if sub_byte_text.len() >= MAX_PATTERN_LOOKAHEAD_BYTES {
                    exceeded_limit = true;
                    break;
                }
                match self.reader.read_bits(cb) {
                    Ok(code) => {
                        if let Some(ch) =
                            crate::encoding::decode_sub_byte_char_strict(code, &eff_encoding)
                        {
                            sub_byte_text.push(ch);
                        } else {
                            if first_sub_byte_unmapped.is_none() {
                                first_sub_byte_unmapped = Some(sub_byte_char_count);
                            }
                            sub_byte_text.push(crate::encoding::decode_sub_byte_char(
                                code,
                                &eff_encoding,
                            ));
                        }
                        sub_byte_char_count = sub_byte_char_count.saturating_add(1);
                    }
                    Err(_) => break,
                }
            } else {
                if bytes.len() >= MAX_PATTERN_LOOKAHEAD_BYTES {
                    exceeded_limit = true;
                    break;
                }
                if let Ok(b) = self.reader.read_bits(8) {
                    let _ = try_push(&mut bytes, b as u8);
                } else {
                    break;
                }
            }
        }
        let _ = self.reader.rollback(reader_cp);
        if switched_bo {
            self.reader.set_bit_order(prev_bo);
        }
        // DFDL §12.3.5 (lengthKind="pattern"):
        // Peek ahead and decode text according to the element's encoding while tracking
        // byte offsets so character positions accurately map to source bytes or bits.
        let (text_peek, offsets) = if sub_byte_bits.is_some() {
            (sub_byte_text, Vec::new())
        } else {
            crate::encoding::decode_text_bytes_with_offsets(&bytes, &eff_encoding)
        };
        let fallback_re;
        let compiled_re = if let Some(cached) = props.length_pattern_regex() {
            Some(cached.as_ref())
        } else if let Ok(re) = crate::pattern::DfdlRegex::new(lp_str) {
            fallback_re = re;
            Some(&fallback_re)
        } else {
            None
        };
        if let Some(re) = compiled_re {
            let match_opt = re
                .try_match_prefix_len_with_scratch(&text_peek, &mut self.regex_scratch)
                .map_err(|err| {
                    DFDLError::new(
                        DFDLErrorKind::ImplementationLimit,
                        &alloc::format!(
                            "Implementation Limit: dfdl:lengthPattern evaluation aborted: {}",
                            err
                        ),
                    )
                })?;
            if exceeded_limit && match_opt == Some(text_peek.len()) {
                let msg = alloc::format!(
                    "Implementation Limit: dfdl:lengthPattern lookahead exceeded maximum buffer window ({} bytes)",
                    MAX_PATTERN_LOOKAHEAD_BYTES
                );
                return Err(DFDLError::new(DFDLErrorKind::ImplementationLimit, &msg));
            }
            if let Some(m_end) = match_opt.filter(|&n| n > 0) {
                let matched_slice = text_peek.get(..m_end).unwrap_or("");
                let chars = matched_slice.chars().count();
                let is_utf16_fixed = matches!(
                    eff_encoding,
                    crate::encoding::EncodingKind::Utf16Be
                        | crate::encoding::EncodingKind::Utf16Le
                ) && props.utf16_width() == crate::schema::ir::Utf16Width::Fixed;
                let result_len = match sub_byte_bits {
                    // DFDL §12.3.5: lengthUnits does not apply to lengthKind="pattern";
                    // return exact bit count so sub-byte lengths never round up to bytes.
                    Some(cb) => chars.saturating_mul(cb),
                    // Byte-aligned and multi-byte text (UTF-8, UTF-16, UTF-32, ISO-8859-*, ASCII, EBCDIC):
                    None => match props.length_units {
                        crate::schema::ir::LengthUnits::Characters => {
                            if is_utf16_fixed {
                                matched_slice.encode_utf16().count()
                            } else {
                                chars
                            }
                        }
                        crate::schema::ir::LengthUnits::Bytes => {
                            offsets.get(chars).copied().unwrap_or(chars)
                        }
                        crate::schema::ir::LengthUnits::Bits => {
                            offsets.get(chars).copied().unwrap_or(chars).saturating_mul(8)
                        }
                    },
                };
                if props.encoding_error_policy_error {
                    let has_malformed = if sub_byte_bits.is_some() {
                        first_sub_byte_unmapped.is_some_and(|idx| idx < chars)
                    } else {
                        let matched_bytes = offsets.get(chars).copied().unwrap_or(chars);
                        let slice_to_check =
                            bytes.get(..matched_bytes.min(bytes.len())).unwrap_or(&[]);
                        crate::encoding::has_malformed_input(slice_to_check, &eff_encoding)
                    };
                    if has_malformed {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Malformed input for encoding {} with encodingErrorPolicy 'error'",
                                eff_encoding
                            ),
                        ));
                    }
                }
                return Ok(result_len);
            }
            if props.encoding_error_policy_error {
                let first_char_malformed = if sub_byte_bits.is_some() {
                    first_sub_byte_unmapped == Some(0)
                } else if !bytes.is_empty() {
                    let first_end = offsets
                        .get(1)
                        .copied()
                        .unwrap_or_else(|| {
                            if exceeded_limit && bytes.len() > 4 {
                                bytes.len().saturating_sub(4)
                            } else {
                                bytes.len()
                            }
                        })
                        .min(bytes.len());
                    let slice_to_check = bytes.get(..first_end).unwrap_or(&[]);
                    crate::encoding::has_malformed_input(slice_to_check, &eff_encoding)
                } else {
                    false
                };
                if first_char_malformed {
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &alloc::format!(
                            "Parse Error: Malformed input for encoding {} with encodingErrorPolicy 'error'",
                            eff_encoding
                        ),
                    ));
                }
            }
        }
        // DFDL 1.0 §12.3.4: If the regular expression does not match at the current position,
        // the length of the element is zero.
        Ok(0)
    }
}

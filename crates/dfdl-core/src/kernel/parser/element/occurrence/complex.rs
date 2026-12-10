//! Complex element bounded-length scoping and child model-group dispatch (§9, §12.3).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::OccurrenceFrameState;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::events::InfosetEvent;
use crate::infoset::InfosetBuilder;
use crate::kernel::parser::ParserEngine;
use crate::schema::ir::{CompiledElement, CompiledTerm};
use crate::util::try_push;

impl<'a> ParserEngine<'a> {
    /// Parses a complex-typed element's model-group content and skips unused explicit/prefixed padding.
    pub(super) fn parse_complex_occurrence(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        child_id: crate::schema::ir::NodeId,
        builder: &mut InfosetBuilder,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<()> {
        let inner_res = (|| -> DFDLResult<()> {
        let complex_len = self.evaluate_length_property(
            &term.properties,
            Some(&elem.name.local_name),
            builder,
        )?;
        let enc_len_cp = self.enclosing_complex_elements.len();
        let complex_len_units = if term.properties.length_kind
            == crate::schema::ir::LengthKind::EndOfParent
            || (term.properties.length_kind == crate::schema::ir::LengthKind::Pattern
                && self.eff_encoding_char_bits(&term.properties).is_some())
        {
            crate::schema::ir::LengthUnits::Bits
        } else {
            term.properties.length_units
        };
        if let Some(l) = complex_len {
            let mut enc_path = builder.current_path();
            let _ = enc_path.try_push(&elem.name.local_name);
            let enc_str = crate::expr::eval::navigation::strip_path_namespaces(&enc_path);
            let eff_enc = self.eff_encoding(&term.properties);
            let _ = try_push(
                &mut self.enclosing_complex_elements,
                (
                    enc_str,
                    l,
                    complex_len_units,
                    eff_enc,
                ),
            );
        }
        let run_complex = (|| -> DFDLResult<()> {
        let start_bit = self.reader.position().0;
        let expected_bits = match (term.properties.length_kind, complex_len) {
            (
                crate::schema::ir::LengthKind::Explicit
                | crate::schema::ir::LengthKind::Prefixed
                | crate::schema::ir::LengthKind::Pattern
                | crate::schema::ir::LengthKind::EndOfParent,
                Some(l),
            ) => {
                let bits = match complex_len_units {
                    crate::schema::ir::LengthUnits::Bits => l,
                    crate::schema::ir::LengthUnits::Bytes => l.saturating_mul(8),
                    // Per GFD.240 §12.3.7 (page 104):
                    // "When lengthUnits is 'characters':
                    // For variable-width encodings, the representation length is determined
                    // by scanning characters in the specified encoding until the specified
                    // number of characters is reached."
                    crate::schema::ir::LengthUnits::Characters => {
                        let eff_enc = self.eff_encoding(&term.properties);
                        if eff_enc == crate::encoding::EncodingKind::Utf8 {
                            // Scan `l` UTF-8 characters to compute the exact bit width.
                            let cp = self.reader.checkpoint();
                            let mut dummy = Vec::new();
                            let mut ok = true;
                            for _ in 0..l {
                                if self.read_utf8_char_bytes(&mut dummy, Some(l)).is_err() {
                                    ok = false;
                                    break;
                                }
                            }
                            let consumed_bits = self.reader.position().0.saturating_sub(start_bit);
                            let _ = self.reader.rollback(cp);
                            if !ok {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Insufficient data for complex element character length",
                                ));
                            }
                            if term.properties.encoding_error_policy_error
                                && crate::encoding::has_malformed_input(&dummy, &eff_enc)
                            {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Parse Error: Malformed character data under encodingErrorPolicy='error'",
                                ));
                            }
                            consumed_bits
                        } else if matches!(
                            eff_enc,
                            crate::encoding::EncodingKind::Utf16Be
                                | crate::encoding::EncodingKind::Utf16Le
                        ) && term.properties.utf16_width()
                            == crate::schema::ir::Utf16Width::Variable
                        {
                            let cp = self.reader.checkpoint();
                            let is_be = eff_enc == crate::encoding::EncodingKind::Utf16Be;
                            let mut scanned = Vec::new();
                            let mut ok = true;
                            for _ in 0..l {
                                let mut pair = [0u8; 2];
                                let mut got = 0usize;
                                for slot in &mut pair {
                                    if self.reader.available_bits() < 8 {
                                        if got > 0 && !term.properties.encoding_error_policy_error {
                                            break;
                                        }
                                        ok = false;
                                        break;
                                    }
                                    let Ok(b_u64) = self.reader.read_bits(8) else {
                                        ok = false;
                                        break;
                                    };
                                    let b = b_u64 as u8;
                                    *slot = b;
                                    got = got.saturating_add(1);
                                    if try_push(&mut scanned, b).is_err() {
                                        ok = false;
                                        break;
                                    }
                                }
                                if !ok {
                                    break;
                                }
                                if got == 2 {
                                    let u0 = if is_be {
                                        u16::from_be_bytes(pair)
                                    } else {
                                        u16::from_le_bytes(pair)
                                    };
                                    if (0xD800..=0xDBFF).contains(&u0) {
                                        let surr_cp = self.reader.checkpoint();
                                        if let (Ok(sb0), Ok(sb1)) = (
                                            self.reader.read_bits(8),
                                            self.reader.read_bits(8),
                                        ) {
                                            let sb0 = sb0 as u8;
                                            let sb1 = sb1 as u8;
                                            let u1 = if is_be {
                                                u16::from_be_bytes([sb0, sb1])
                                            } else {
                                                u16::from_le_bytes([sb0, sb1])
                                            };
                                            if (0xDC00..=0xDFFF).contains(&u1) {
                                                if try_push(&mut scanned, sb0).is_err()
                                                    || try_push(&mut scanned, sb1).is_err()
                                                {
                                                    ok = false;
                                                    break;
                                                }
                                            } else {
                                                let _ = self.reader.rollback(surr_cp);
                                            }
                                        } else {
                                            let _ = self.reader.rollback(surr_cp);
                                        }
                                    }
                                }
                            }
                            let consumed_bits =
                                self.reader.position().0.saturating_sub(start_bit);
                            let _ = self.reader.rollback(cp);
                            if !ok {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Insufficient data for complex element character length",
                                ));
                            }
                            if term.properties.encoding_error_policy_error
                                && crate::encoding::has_malformed_input(&scanned, &eff_enc)
                            {
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::Parse,
                                    "Parse Error: Malformed character data under encodingErrorPolicy='error'",
                                ));
                            }
                            consumed_bits
                        } else if crate::encoding::is_variable_width_encoding(&eff_enc) {
                            let msg = alloc::format!(
                                "Runtime Schema Definition Error: Variable width character encoding '{}' with lengthUnits 'characters' is not supported for complex types on element '{}'",
                                eff_enc,
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg).with_element_context());
                        } else {
                            // For fixed-width encodings, character length = length * character width in bits.
                            l.saturating_mul(crate::encoding::encoding_char_width_bits(
                                &eff_enc,
                            ))
                        }
                    }
                };
                Some(bits)
            }
            _ => None,
        };
        builder.push_event_with_hidden(
            InfosetEvent::StartElement {
                name: elem.name.clone(),
                is_nil: false,
            },
            state.is_hidden,
        )?;
        state.complex_elem_open = true;
        let eval_term = if expected_bits.is_none() {
            if let Some(ref term_prop) = term.properties.terminator_prop {
                if term_prop.as_constant().is_some_and(String::is_empty) {
                    None
                } else {
                    let evaluated = self.evaluate_delim_prop_at(
                        term_prop,
                        "terminator",
                        builder,
                        None,
                        Some(&term.properties.in_scope_namespaces),
                    )?;
                    if term.properties.length_kind == crate::schema::ir::LengthKind::Delimited
                        && evaluated
                            .split_whitespace()
                            .any(Self::delim_token_matches_empty)
                    {
                        if evaluated.split_whitespace().any(|t| t == "%ES;") {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:terminator cannot contain %ES; when dfdl:lengthKind=\"delimited\" (ES entity cannot appear on its own)",
                            ));
                        }
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: dfdl:terminator cannot match empty string when dfdl:lengthKind=\"delimited\" (%WSP*; can match empty string)",
                        ));
                    }
                    if evaluated.is_empty() {
                        None
                    } else {
                        Some(evaluated)
                    }
                }
            } else {
                None
            }
        } else {
            None
        };
        let pushed_complex_term = expected_bits.is_none() && eval_term.is_some();
        if pushed_complex_term {
            if let Some(ref t) = eval_term {
                let eff_enc = self.eff_encoding(&term.properties);
                self.push_in_scope_terminator(t.clone(), term.properties.ignore_case, eff_enc.clone());
                self.push_in_scope_delimiter(t.clone(), term.properties.ignore_case, eff_enc);
            }
        }
            let prev_bit_limit = self.reader.bit_limit();
            let avail_at_start = self.reader.available_bits();
            let saved_bounded_delims = if let Some(exp_bits) = expected_bits {
                let limit = start_bit.saturating_add(exp_bits);
                self.reader.set_bit_limit(Some(match prev_bit_limit {
                    Some(l) => l.min(limit),
                    None => limit,
                }));
                let has_own_term = term
                    .properties
                    .terminator_prop
                    .as_ref()
                    .is_some_and(|p| !p.as_constant().is_some_and(String::is_empty));
                let prev_outer = self.outer_bounded_terminators;
                let prev_following = self.has_following_enclosing_sibling;
                self.has_following_enclosing_sibling = false;
                let d = core::mem::take(&mut self.in_scope_delimiters);
                let t = core::mem::take(&mut self.in_scope_terminators);
                if !t.is_empty() || has_own_term {
                    self.outer_bounded_terminators =
                        self.outer_bounded_terminators.saturating_add(1);
                }
                Some((d, t, prev_outer, prev_following))
            } else {
                None
            };
            if let Some(ref esc) = term.properties.escape_scheme {
                for raw in [&esc.escape_character, &esc.escape_escape_character]
                    .into_iter()
                    .flatten()
                {
                    let trimmed = raw
                        .trim()
                        .strip_prefix('{')
                        .and_then(|s| s.strip_suffix('}'))
                        .map(str::trim)
                        .unwrap_or("");
                    if let Some(var_ref) = trimmed.strip_prefix('$') {
                        if !var_ref.is_empty() && !var_ref.chars().any(char::is_whitespace) {
                            let raw_qn = if let Some((pfx, local)) = var_ref.split_once(':')
                            {
                                crate::types::QName::new(
                                    local,
                                    Some(alloc::string::String::from(pfx)),
                                    None,
                                )
                            } else {
                                crate::types::QName::local(var_ref)
                            };
                            if let Ok((resolved_qn, has_explicit)) =
                                crate::expr::eval::resolve_var_qname_in_scope(
                                    &raw_qn,
                                    &term.properties.in_scope_namespaces,
                                )
                            {
                                let ns_clone = term.properties.in_scope_namespaces.clone();
                                let schema_ref = self.schema;
                                let found = self
                                    .variable_map_mut()
                                    .mark_default_read_if_defined_qname(&resolved_qn);
                                if !found && !has_explicit && raw_qn.prefix.is_none() {
                                    if let Some(tns) =
                                        crate::expr::eval::schema_target_namespace(
                                            &ns_clone,
                                            Some(schema_ref),
                                        )
                                    {
                                        let tns_qn = crate::types::QName::with_namespace(
                                            tns,
                                            raw_qn.local_name.as_str(),
                                            None,
                                        );
                                        let _ = self
                                            .variable_map_mut()
                                            .mark_default_read_if_defined_qname(&tns_qn);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let child_res = self.parse_term(child_id, builder);
            if let Some((d, t, prev_outer, prev_following)) = saved_bounded_delims {
                self.in_scope_delimiters = d;
                self.in_scope_terminators = t;
                self.outer_bounded_terminators = prev_outer;
                self.has_following_enclosing_sibling = prev_following;
            }
            if expected_bits.is_some() {
                self.reader.set_bit_limit(prev_bit_limit);
            }
            if pushed_complex_term {
                let _ = self.in_scope_terminators.pop();
                let _ = self.in_scope_delimiters.pop();
            }
            if child_res.is_ok() {
                if let Some(exp_bits) = expected_bits {
                    let current_bit = self.reader.position().0;
                    let target_bit = start_bit.saturating_add(exp_bits);
                    if current_bit < target_bit {
                        self.ensure_bit_order(term.properties.bit_order)?;
                        let to_skip = target_bit.saturating_sub(current_bit);
                        if self.reader.skip_bits(to_skip).is_err() {
                            let avail = self.reader.available_bits();
                            let msg = alloc::format!(
                                "Parse Error: Insufficient bits in data. Needed {} bit(s) but found only {} available for complex element '{}'",
                                exp_bits,
                                current_bit.saturating_sub(start_bit).saturating_add(avail),
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::Parse, &msg).with_shortage_bits(exp_bits));
                        }
                    } else if current_bit > target_bit {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Complex element child data exceeded explicit length",
                        ));
                    }
                }
                builder.end_element(&elem.name)?;
                state.complex_elem_open = false;
                let end_bit = self.reader.position().0;
                builder.set_last_element_location(start_bit, end_bit.saturating_sub(start_bit));
            }
            child_res.map_err(|e| {
                let msg_str = alloc::format!("{}", e);
                let shortage = match expected_bits {
                    Some(exp_bits)
                        if avail_at_start < exp_bits && e.shortage_bits() != Some(exp_bits) =>
                    {
                        Some((
                            exp_bits,
                            alloc::format!(
                                " (Insufficient bits in data. Needed {} bit(s) but found only {} available)",
                                exp_bits, avail_at_start
                            ),
                        ))
                    }
                    _ => None,
                };
                let (exp_opt, shortage_suffix) = match shortage {
                    Some((bits, text)) => (Some(bits), text),
                    None => (None, String::new()),
                };
                if e.has_populate_context() {
                    if let Some(bits) = exp_opt {
                        e.wrap_message(alloc::format!("{}{}", msg_str, shortage_suffix))
                            .with_shortage_bits(bits)
                    } else {
                        e
                    }
                } else {
                    let qname = term.properties.format_element_qname(&elem.name);
                    let wrapped = e
                        .wrap_message(alloc::format!(
                            "Parse Error: Failed to populate {}: {}{}",
                            qname, msg_str, shortage_suffix
                        ))
                        .with_populate_context();
                    if let Some(bits) = exp_opt {
                        wrapped.with_shortage_bits(bits)
                    } else {
                        wrapped
                    }
                }
            })
        })();
        self.enclosing_complex_elements.truncate(enc_len_cp);
        run_complex
        })();
        inner_res
    }
}

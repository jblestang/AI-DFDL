//! Serialization and validation of DFDL simple and complex elements.

extern crate alloc;

mod binary;
mod text;
mod validation;

pub use validation::{measure_element_content_bits, measure_element_content_bits_with_cache};
pub(crate) use validation::{remap_pua_to_raw_chars, validate_unparse_value};
#[cfg(test)]
pub(crate) use validation::validate_text_number_rounding;

use super::UnparserEngine;
use crate::error::DFDLResult;
use crate::infoset::value::DfdlValue;
use crate::io::traits::ByteSink;
use crate::schema::ir::{Representation, ResolvedProperties};

impl<'a, S: ByteSink> UnparserEngine<'a, S> {
    pub(crate) fn unparse_simple_value(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        let remapped_val;
        let val = if let DfdlValue::String(ref s) = val {
            if s.chars().any(|c| {
                (0xE000..=0xE01F).contains(&(c as u32))
                    || c == '\u{E07F}'
                    || (0xE080..=0xE09F).contains(&(c as u32))
            }) {
                remapped_val = DfdlValue::String(remap_pua_to_raw_chars(s));
                &remapped_val
            } else {
                val
            }
        } else {
            val
        };

        if props.length_kind == crate::schema::ir::LengthKind::Prefixed {
            let sink = crate::io::VecByteSink::new();
            let mut sub_writer = crate::io::bitstream::BitWriter::new(
                sink,
                self.writer.bit_order(),
                self.eff_byte_order(props),
            );
            let mut sub_unparser = UnparserEngine::new(self.schema, &mut sub_writer);
            sub_unparser.doc = self.doc;
            sub_unparser.base_path = self.base_path.clone();
            sub_unparser.current_path = self.current_path.clone();
            sub_unparser.path_stack = self.path_stack.clone();
            sub_unparser.active_delimiters = core::mem::take(&mut self.active_delimiters);
            sub_unparser.current_namespaces = self.current_namespaces;
            sub_unparser.current_occurs_index = self.current_occurs_index;
            sub_unparser.active_variable_map = self.active_variable_map.take();
            sub_unparser.ovc_values = core::mem::take(&mut self.ovc_values);
            sub_unparser.validation_mode = self.validation_mode;
            sub_unparser.dynamic_overrides = self.dynamic_overrides.clone();
            sub_unparser.measuring_length = self.measuring_length;
            sub_unparser.debug_trace = self.debug_trace;

            let sub_res = sub_unparser.unparse_simple_payload(val, props);
            self.active_delimiters = core::mem::take(&mut sub_unparser.active_delimiters);
            self.active_variable_map = sub_unparser.active_variable_map.take();
            self.ovc_values = core::mem::take(&mut sub_unparser.ovc_values);
            self.validation_errors.append(&mut sub_unparser.validation_errors);
            self.warnings.append(&mut sub_unparser.warnings);
            drop(sub_unparser);
            sub_res?;

            let payload_bits = sub_writer.position().0;
            sub_writer.flush()?;
            let payload_bytes = sub_writer.into_sink().into_vec();

            let val_len = match props.length_units {
                crate::schema::ir::LengthUnits::Bits => payload_bits,
                crate::schema::ir::LengthUnits::Bytes => payload_bits.div_ceil(8),
                crate::schema::ir::LengthUnits::Characters => {
                    if let Some(cb) = self.eff_encoding_char_bits(props) {
                        payload_bits.checked_div(cb).unwrap_or(0)
                    } else {
                        match self.eff_encoding(props) {
                            crate::encoding::EncodingKind::Utf16Be
                            | crate::encoding::EncodingKind::Utf16Le => {
                                payload_bytes.len().checked_div(2).unwrap_or(0)
                            }
                            crate::encoding::EncodingKind::Utf32Be
                            | crate::encoding::EncodingKind::Utf32Le => {
                                payload_bytes.len().checked_div(4).unwrap_or(0)
                            }
                            _ => core::str::from_utf8(&payload_bytes)
                                .map_or(payload_bytes.len(), |s| s.chars().count()),
                        }
                    }
                }
            };
            self.write_prefix_length(val_len, props)?;
            return super::suspensions::write_bit_chunk(self.writer, &payload_bytes, payload_bits);
        }

        self.unparse_simple_payload(val, props)
    }

    fn unparse_simple_payload(
        &mut self,
        val: &DfdlValue,
        props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        match props.representation {
            Representation::Binary => self.unparse_binary_value(val, props),
            Representation::Text => {
                // DFDL 1.0 §13.7: Raw binary data (xs:hexBinary or blob bytes) must always
                // be unparsed using binary byte output even if representation defaulted to text.
                if let DfdlValue::HexBinary(_) = val {
                    self.unparse_binary_value(val, props)
                } else {
                    self.unparse_text_value(val, props)
                }
            }
        }
    }

    pub(crate) fn resolve_explicit_length(&mut self, props: &ResolvedProperties) -> DFDLResult<Option<usize>> {
        if let Some(ref prop) = props.length_prop {
            match prop {
                crate::schema::ir::DfdlProp::Constant(l) => return Ok(Some(*l)),
                crate::schema::ir::DfdlProp::Expression(expr) => {
                    let mut ctx = self.make_expr_context();
                    let val = crate::expr::eval_expr(&expr.ast, &mut ctx)?;
                    let len_opt = match val {
                        DfdlValue::Int(v) if v >= 0 => Some(v as usize),
                        DfdlValue::Long(v) if v >= 0 => Some(v as usize),
                        DfdlValue::UnsignedInt(v) => Some(v as usize),
                        DfdlValue::UnsignedLong(v) => Some(v as usize),
                        DfdlValue::UnsignedShort(v) => Some(v as usize),
                        DfdlValue::UnsignedByte(v) => Some(v as usize),
                        DfdlValue::Short(v) if v >= 0 => Some(v as usize),
                        DfdlValue::Byte(v) if v >= 0 => Some(v as usize),
                        DfdlValue::String(s) => s.trim().parse::<usize>().ok(),
                        _ => None,
                    };
                    if len_opt.is_some() {
                        return Ok(len_opt);
                    }
                }
            }
        } else if let Some(l) = props.length {
            return Ok(Some(l));
        }
        Ok(None)
    }

}

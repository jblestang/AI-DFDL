//! Nillable element representation matching (`nilKind`, `nilValue`, `nilValueDelimiterPolicy`, §13.15).
//!
//! Normative reference: [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109), [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179), [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180).

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::OccurrenceFrameState;
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::events::InfosetEvent;
use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use crate::kernel::parser::delimiters::split_delimiter_alternatives;
use crate::kernel::parser::ParserEngine;
use crate::schema::ir::{CompiledElement, CompiledTerm, Representation};
use crate::util::try_push;

/// Options for logical-value nil matching.
struct LogicalNilSpec<'b> {
    nil_raw: &'b str,
    alternatives: &'b [String],
    eff_nil_rep: Representation,
    expect_terminator: bool,
}

/// Specification for sub-byte character nil text reading.
struct NilSubByteSpec {
    expect_terminator: bool,
    char_bits: usize,
}

/// Options controlling decoded nil text alternative matching.
struct NilDecodedMatchOpts {
    expect_terminator: bool,
    is_delimited: bool,
    sub_byte_malformed: bool,
}

impl<'a> ParserEngine<'a> {
    /// Validates static/runtime constraints on `dfdl:nilKind` and `dfdl:nilValue` for `elem`.
    fn validate_nil_config(term: &CompiledTerm, elem: &CompiledElement) -> DFDLResult<()> {
        if matches!(elem.type_ir, crate::schema::ir::CompiledType::Complex(_)) {
            if term.properties.nil_kind != crate::schema::ir::NilKind::LiteralValue {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Complex nillable element '{}' only supports nilKind='literalValue'",
                        elem.name.local_name
                    ),
                ));
            }
            if let Some(nv) = term.properties.nil_value_str() {
                if nv.trim() != "%ES;" {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Complex nillable element '{}' only supports nilValue='%ES;', found '{}'",
                            elem.name.local_name,
                            nv
                        ),
                    ));
                }
            }
        }
        if term.properties.nil_kind == crate::schema::ir::NilKind::LiteralCharacter {
            if let Some(nil_raw) = term.properties.nil_value_str() {
                crate::expr::properties::resolution::nil::validate_literal_character_nil_value(
                    nil_raw,
                )?;
            }
        }
        Ok(())
    }

    /// Matches `dfdl:nilKind="logicalValue"` by decoding with the normal simple-type representation
    /// and comparing logically against candidate nil values (§13.15).
    fn try_match_nil_logical_value(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        spec: LogicalNilSpec<'_>,
        nil_bit_span: &mut (usize, usize),
    ) -> DFDLResult<bool> {
        let LogicalNilSpec {
            nil_raw,
            alternatives,
            eff_nil_rep,
            expect_terminator,
        } = spec;
        let mut nil_matched = false;
        crate::expr::properties::resolution::nil::validate_logical_value_nil_value(
            nil_raw,
        )?;
        let st = match &elem.type_ir {
            crate::schema::ir::CompiledType::Simple(st) => *st,
            crate::schema::ir::CompiledType::Complex(_) => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: nilKind='logicalValue' cannot be used on complex elements",
                ));
            }
        };
        let mut logical_nil_targets: Vec<DfdlValue> =
            Vec::with_capacity(alternatives.len());
        for alt in alternatives {
            let nil_str = alt.as_str();
            if alt == "%ES;" || nil_str.is_empty() {
                match st {
                    DfdlSimpleType::String => {
                        logical_nil_targets.push(DfdlValue::String(String::new()));
                    }
                    DfdlSimpleType::HexBinary => {
                        logical_nil_targets
                            .push(DfdlValue::HexBinary(Vec::new()));
                    }
                    _ => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: nilValue '{}' cannot be converted to element type for nilKind='logicalValue'",
                                alt
                            ),
                        ));
                    }
                }
            } else {
                let decoded =
                    crate::expr::properties::decode_dfdl_character_entities(
                        nil_str,
                    );
                let Some(nil_typed) =
                    crate::kernel::parser::element::coercion::parse_typed_literal_token(
                        &decoded,
                        st,
                        &term.properties,
                    )
                else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: nilValue '{}' cannot be converted to element type for nilKind='logicalValue'",
                            alt
                        ),
                    ));
                };
                logical_nil_targets.push(nil_typed);
            }
        }
        if eff_nil_rep == crate::schema::ir::Representation::Text
            && term.properties.length_kind
                != crate::schema::ir::LengthKind::Prefixed
            && term.properties.rep_type().is_none()
            && term.properties.rep_simple_type().is_none()
        {
            let enc = self.eff_encoding(&term.properties);
            self.enforce_mandatory_text_alignment(
                &enc,
                term.properties.alignment_kind,
            )?;
        }
        let nil_term = if expect_terminator {
            if let Some(ref term_prop) = term.properties.terminator_prop {
                if term_prop.as_constant().is_some_and(String::is_empty) {
                    None
                } else {
                    let t = self.evaluate_delim_prop_at(
                        term_prop,
                        "terminator",
                        builder,
                        Some(&elem.name.local_name),
                        Some(&term.properties.in_scope_namespaces),
                    )?;
                    Self::validate_delimited_terminator(
                        term.properties.length_kind,
                        &t,
                    )?;
                    (!t.is_empty()).then_some(t)
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(ref t) = nil_term {
            let eff_enc = self.eff_encoding(&term.properties);
            self.push_in_scope_terminator(
                t.clone(),
                term.properties.ignore_case,
                eff_enc.clone(),
            );
            self.push_in_scope_delimiter(
                t.clone(),
                term.properties.ignore_case,
                eff_enc,
            );
        }
        let prev_suppress = self.suppress_own_terminator;
        if !expect_terminator {
            self.suppress_own_terminator = true;
        }
        let parse_attempt = self.parse_simple_value_with_plan(
            Some(term.id),
            st,
            Some(&elem.name.local_name),
            &term.properties,
            builder,
        );
        self.suppress_own_terminator = prev_suppress;
        if nil_term.is_some() {
            let _ = self.in_scope_terminators.pop();
            let _ = self.in_scope_delimiters.pop();
        }
        match parse_attempt {
            Ok((parsed_val, val_start_bit)) => {
                let val_end_bit = self.reader.position().0;
                for nil_typed in &logical_nil_targets {
                    if crate::kernel::parser::element::coercion::dfdl_values_logically_equal(
                        &parsed_val,
                        nil_typed,
                        st,
                        term.properties.ignore_case,
                    ) {
                        nil_bit_span.0 = val_start_bit;
                        nil_bit_span.1 = val_end_bit;
                        nil_matched = true;
                        break;
                    }
                }
            }
            Err(e) if e.is_fatal() => return Err(e),
            Err(_) => {}
        }

        Ok(nil_matched)
    }

    /// Matches `dfdl:nilKind="literalValue"|"literalCharacter"` under effective `Text` representation.
    fn try_match_nil_text(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        alternatives: &[String],
        expect_terminator: bool,
        nil_content_start_bit: &mut usize,
    ) -> DFDLResult<bool> {
        if term.properties.length_kind != crate::schema::ir::LengthKind::Prefixed
            && term.properties.rep_type().is_none()
            && term.properties.rep_simple_type().is_none()
        {
            let enc = self.eff_encoding(&term.properties);
            self.enforce_mandatory_text_alignment(&enc, term.properties.alignment_kind)?;
        }
        let mut text_start_cp = self.reader.checkpoint();
        *nil_content_start_bit = text_start_cp.bit_position.0;
        if matches!(
            elem.type_ir,
            crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String)
        ) && term.properties.length_kind == crate::schema::ir::LengthKind::Implicit
            && term.properties.implicit_string_length().is_none()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
            ));
        }
        let is_delimited = term.properties.length_kind == crate::schema::ir::LengthKind::Delimited
            || (term.properties.length_kind == crate::schema::ir::LengthKind::Implicit
                && term.properties.implicit_string_length().is_none());
        let mut nil_truncated = false;
        let mut sub_byte_malformed = false;
        let text_bytes = if let Some(cb) = self.eff_encoding_char_bits(&term.properties) {
            self.read_nil_text_sub_byte(
                term,
                elem,
                builder,
                NilSubByteSpec {
                    expect_terminator,
                    char_bits: cb,
                },
                (&mut text_start_cp, nil_content_start_bit),
                (&mut nil_truncated, &mut sub_byte_malformed),
            )?
        } else if is_delimited {
            self.read_nil_text_delimited(term, elem, builder, expect_terminator)?
        } else if matches!(
            term.properties.length_kind,
            crate::schema::ir::LengthKind::Explicit
                | crate::schema::ir::LengthKind::Prefixed
                | crate::schema::ir::LengthKind::Pattern
                | crate::schema::ir::LengthKind::EndOfParent
                | crate::schema::ir::LengthKind::Implicit
        ) {
            self.read_nil_text_bounded(
                term,
                elem,
                builder,
                &mut text_start_cp,
                nil_content_start_bit,
                &mut nil_truncated,
            )?
        } else {
            Vec::new()
        };

        if nil_truncated {
            let _ = self.reader.rollback(text_start_cp);
            return Ok(false);
        }

        // P0-14 / DFDL §6.3.1.3 & §13.15: Match raw-byte `%#rXX;` nilValue
        // alternatives at byte level before text decoding / malformed checks.
        let mut nil_matched = self.eff_encoding_char_bits(&term.properties).is_none()
            && self.match_nil_raw_byte_alternatives(term, elem, alternatives, &text_bytes);

        if !nil_matched {
            nil_matched = self.match_nil_decoded_text_alternatives(
                term,
                elem,
                alternatives,
                NilDecodedMatchOpts {
                    expect_terminator,
                    is_delimited,
                    sub_byte_malformed,
                },
                &text_bytes,
            )?;
        }

        if !nil_matched {
            let _ = self.reader.rollback(text_start_cp);
        }

        Ok(nil_matched)
    }

    fn eval_nil_delimited_terminator(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &InfosetBuilder,
        expect_terminator: bool,
    ) -> DFDLResult<Option<String>> {
        if !expect_terminator {
            return Ok(None);
        }
        let Some(ref term_prop) = term.properties.terminator_prop else {
            return Ok(None);
        };
        if term_prop.as_constant().is_some_and(String::is_empty) {
            return Ok(None);
        }
        let t = self.evaluate_delim_prop_at(
            term_prop,
            "terminator",
            builder,
            Some(&elem.name.local_name),
            Some(&term.properties.in_scope_namespaces),
        )?;
        Self::validate_delimited_terminator(term.properties.length_kind, &t)?;
        Ok((!t.is_empty()).then_some(t))
    }

    fn read_nil_text_sub_byte(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &InfosetBuilder,
        spec: NilSubByteSpec,
        start_refs: (&mut crate::io::Checkpoint, &mut usize),
        flags: (&mut bool, &mut bool),
    ) -> DFDLResult<Vec<u8>> {
        let NilSubByteSpec {
            expect_terminator,
            char_bits: cb,
        } = spec;
        let (text_start_cp, nil_content_start_bit) = start_refs;
        let (nil_truncated, sub_byte_malformed) = flags;
        let sub_bounded_len = if term.properties.length_kind == crate::schema::ir::LengthKind::Implicit
        {
            term.properties.implicit_string_length()
        } else {
            self.evaluate_length_property_for_term(
                term.id,
                &term.properties,
                Some(&elem.name.local_name),
                builder,
            )?
        };
        if term.properties.length_kind == crate::schema::ir::LengthKind::Prefixed {
            *text_start_cp = self.reader.checkpoint();
            *nil_content_start_bit = text_start_cp.bit_position.0;
        }
        let eff_enc = self.eff_encoding(&term.properties);
        let req_bo = eff_enc.required_bit_order();
        let prev_bo = self.reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
            self.ensure_bit_order(bo)?;
        }
        let mut sub_s = String::new();
        if let Some(len) = sub_bounded_len {
            let effective_units = if matches!(
                term.properties.length_kind,
                crate::schema::ir::LengthKind::Pattern | crate::schema::ir::LengthKind::EndOfParent
            ) {
                crate::schema::ir::LengthUnits::Bits
            } else {
                term.properties.length_units
            };
            let num_chars = match effective_units {
                crate::schema::ir::LengthUnits::Bits => len.checked_div(cb).unwrap_or(0),
                crate::schema::ir::LengthUnits::Characters => len,
                crate::schema::ir::LengthUnits::Bytes => {
                    (len.saturating_mul(8)).checked_div(cb).unwrap_or(0)
                }
            };
            for _ in 0..num_chars {
                if let Ok(code) = self.reader.read_bits(cb) {
                    if let Some(ch) = crate::encoding::decode_sub_byte_char_strict(code, &eff_enc)
                    {
                        sub_s.push(ch);
                    } else {
                        if term.properties.encoding_error_policy_error {
                            *sub_byte_malformed = true;
                        }
                        sub_s.push(crate::encoding::decode_sub_byte_char(code, &eff_enc));
                    }
                } else {
                    *nil_truncated = true;
                    break;
                }
            }
            if !*nil_truncated {
                let unused_bits = match effective_units {
                    crate::schema::ir::LengthUnits::Bits => len.checked_rem(cb).unwrap_or(0),
                    crate::schema::ir::LengthUnits::Bytes => {
                        (len.saturating_mul(8)).checked_rem(cb).unwrap_or(0)
                    }
                    crate::schema::ir::LengthUnits::Characters => 0,
                };
                if unused_bits > 0 && self.reader.skip_bits(unused_bits).is_err() {
                    *nil_truncated = true;
                }
            }
        } else {
            let sub_nil_term =
                self.eval_nil_delimited_terminator(term, elem, builder, expect_terminator)?;
            while !self.reader.is_eof() {
                if let Some(ref term_str) = sub_nil_term {
                    if self.peek_literal_delimiter(term_str) {
                        break;
                    }
                }
                if self.peek_any_in_scope_delimiter() {
                    break;
                }
                if let Ok(code) = self.reader.read_bits(cb) {
                    if let Some(ch) = crate::encoding::decode_sub_byte_char_strict(code, &eff_enc)
                    {
                        sub_s.push(ch);
                    } else {
                        if term.properties.encoding_error_policy_error {
                            *sub_byte_malformed = true;
                        }
                        sub_s.push(crate::encoding::decode_sub_byte_char(code, &eff_enc));
                    }
                } else {
                    break;
                }
            }
        }
        if switched_bo && self.alignment_bit_position().is_multiple_of(8) {
            self.reader.set_bit_order(prev_bo);
        }
        Ok(sub_s.into_bytes())
    }

    fn read_nil_text_delimited(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &InfosetBuilder,
        expect_terminator: bool,
    ) -> DFDLResult<Vec<u8>> {
        let mut text_bytes = Vec::new();
        let eff_enc_kind = self.eff_encoding_ref(&term.properties).clone();
        let unit_bytes: usize = match eff_enc_kind {
            crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le => 2,
            crate::encoding::EncodingKind::Utf32Be | crate::encoding::EncodingKind::Utf32Le => 4,
            _ => 1,
        };
        let unit_bits = unit_bytes.saturating_mul(8);
        let delim_nil_term =
            self.eval_nil_delimited_terminator(term, elem, builder, expect_terminator)?;
        while !self.reader.is_eof() {
            if let Some(ref term_str) = delim_nil_term {
                if self.peek_literal_delimiter(term_str) {
                    break;
                }
            }
            if self.peek_any_in_scope_delimiter() {
                break;
            }
            if self.reader.available_bits() < unit_bits {
                let tail_bytes = self.reader.available_bits() / 8;
                for _ in 0..tail_bytes {
                    if let Ok(b) = self.reader.read_bits(8) {
                        try_push(&mut text_bytes, b as u8)?;
                    }
                }
                break;
            }
            for _ in 0..unit_bytes {
                if let Ok(b) = self.reader.read_bits(8) {
                    try_push(&mut text_bytes, b as u8)?;
                } else {
                    break;
                }
            }
        }
        Ok(text_bytes)
    }

    fn read_nil_text_bounded(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &InfosetBuilder,
        text_start_cp: &mut crate::io::Checkpoint,
        nil_content_start_bit: &mut usize,
        nil_truncated: &mut bool,
    ) -> DFDLResult<Vec<u8>> {
        let mut text_bytes = Vec::new();
        let bounded_len = if term.properties.length_kind == crate::schema::ir::LengthKind::Implicit {
            term.properties.implicit_string_length()
        } else {
            self.evaluate_length_property_for_term(
                term.id,
                &term.properties,
                Some(&elem.name.local_name),
                builder,
            )?
        };
        let Some(len) = bounded_len else {
            return Ok(text_bytes);
        };
        if term.properties.length_kind == crate::schema::ir::LengthKind::Prefixed {
            let enc = self.eff_encoding(&term.properties);
            self.enforce_mandatory_text_alignment(&enc, term.properties.alignment_kind)?;
            *text_start_cp = self.reader.checkpoint();
            *nil_content_start_bit = text_start_cp.bit_position.0;
        }
        let eff_enc = self.eff_encoding_ref(&term.properties).clone();
        let eff_nil_text_units = if term.properties.length_kind
            == crate::schema::ir::LengthKind::EndOfParent
            || (term.properties.length_kind == crate::schema::ir::LengthKind::Pattern
                && self.eff_encoding_char_bits(&term.properties).is_some())
        {
            crate::schema::ir::LengthUnits::Bits
        } else {
            term.properties.length_units
        };
        match eff_nil_text_units {
            crate::schema::ir::LengthUnits::Characters => {
                if eff_enc == crate::encoding::EncodingKind::Utf8 {
                    for _ in 0..len {
                        if self.read_utf8_char_bytes(&mut text_bytes, Some(len)).is_err() {
                            *nil_truncated = true;
                            break;
                        }
                    }
                } else if matches!(
                    eff_enc,
                    crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le
                ) {
                    let is_be = eff_enc == crate::encoding::EncodingKind::Utf16Be;
                    let is_var =
                        term.properties.utf16_width() == crate::schema::ir::Utf16Width::Variable;
                    for _ in 0..len {
                        let (Ok(b0), Ok(b1)) = (self.reader.read_bits(8), self.reader.read_bits(8))
                        else {
                            *nil_truncated = true;
                            break;
                        };
                        let p = [b0 as u8, b1 as u8];
                        try_push(&mut text_bytes, p[0])?;
                        try_push(&mut text_bytes, p[1])?;
                        if is_var {
                            let u1 = if is_be {
                                u16::from_be_bytes(p)
                            } else {
                                u16::from_le_bytes(p)
                            };
                            if (0xD800..=0xDBFF).contains(&u1) && self.reader.available_bits() >= 16
                            {
                                let cp = self.reader.checkpoint();
                                let b2 = self.reader.read_bits(8)? as u8;
                                let b3 = self.reader.read_bits(8)? as u8;
                                let u2 = if is_be {
                                    u16::from_be_bytes([b2, b3])
                                } else {
                                    u16::from_le_bytes([b2, b3])
                                };
                                if (0xDC00..=0xDFFF).contains(&u2) {
                                    try_push(&mut text_bytes, b2)?;
                                    try_push(&mut text_bytes, b3)?;
                                } else {
                                    let _ = self.reader.rollback(cp);
                                }
                            }
                        }
                    }
                } else {
                    let bit_len =
                        len.saturating_mul(crate::encoding::encoding_char_width_bits(&eff_enc));
                    let byte_len = bit_len.div_ceil(8);
                    for _ in 0..byte_len {
                        if let Ok(b) = self.reader.read_bits(8) {
                            try_push(&mut text_bytes, b as u8)?;
                        } else {
                            *nil_truncated = true;
                            break;
                        }
                    }
                }
            }
            crate::schema::ir::LengthUnits::Bits => {
                if len > self.reader.available_bits() {
                    *nil_truncated = true;
                } else {
                    let full_bytes = len / 8;
                    let rem_bits = len % 8;
                    for _ in 0..full_bytes {
                        let b = self.reader.read_bits(8)? as u8;
                        try_push(&mut text_bytes, b)?;
                    }
                    if rem_bits > 0 {
                        self.reader.skip_bits(rem_bits)?;
                    }
                }
            }
            crate::schema::ir::LengthUnits::Bytes => {
                for _ in 0..len {
                    if let Ok(b) = self.reader.read_bits(8) {
                        try_push(&mut text_bytes, b as u8)?;
                    } else {
                        *nil_truncated = true;
                        break;
                    }
                }
            }
        }
        Ok(text_bytes)
    }

    fn nil_pad_char_and_trim<'p>(
        term: &'p CompiledTerm,
        elem: &CompiledElement,
    ) -> (&'p str, crate::schema::ir::TextTrimKind) {
        let pad_char_str = if let crate::schema::ir::CompiledType::Simple(st) = elem.type_ir {
            if st.is_numeric() {
                term.properties
                    .text_number_pad_character()
                    .unwrap_or(&term.properties.text_pad_char)
            } else if matches!(
                st,
                DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
            ) {
                term.properties
                    .text_calendar_pad_character()
                    .unwrap_or(&term.properties.text_pad_char)
            } else if st == DfdlSimpleType::Boolean {
                term.properties
                    .text_boolean_pad_character()
                    .unwrap_or(&term.properties.text_pad_char)
            } else {
                &term.properties.text_pad_char
            }
        } else {
            &term.properties.text_pad_char
        };
        let trim_kind = match &elem.type_ir {
            crate::schema::ir::CompiledType::Simple(st) => term.properties.effective_trim_kind(*st),
            crate::schema::ir::CompiledType::Complex(_) => crate::schema::ir::TextTrimKind::None,
        };
        (pad_char_str, trim_kind)
    }

    fn match_nil_raw_byte_alternatives(
        &self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        alternatives: &[String],
        text_bytes: &[u8],
    ) -> bool {
        let raw_eff_enc = self.eff_encoding(&term.properties);
        let (raw_pad_str, raw_trim_kind) = Self::nil_pad_char_and_trim(term, elem);
        let raw_pad_bytes =
            if let Some(rb) = crate::expr::properties::parse_raw_byte_entity(raw_pad_str) {
                alloc::vec![rb]
            } else {
                crate::encoding::encode_text_string(raw_pad_str, &raw_eff_enc)
            };
        for alt in alternatives {
            let Ok(tokens) = crate::schema::ir::parse_single_delim_tokens(alt.as_str()) else {
                continue;
            };
            if !tokens
                .iter()
                .any(|t| matches!(t, crate::schema::ir::DelimToken::RawByte(_)))
            {
                continue;
            }
            let matched_raw =
                if term.properties.nil_kind == crate::schema::ir::NilKind::LiteralCharacter {
                    matches!(
                        tokens.as_slice(),
                        [crate::schema::ir::DelimToken::RawByte(raw_b)]
                            if !text_bytes.is_empty() && text_bytes.iter().all(|&b| b == *raw_b)
                    )
                } else {
                    let mut trimmed_bytes = text_bytes;
                    if !raw_pad_bytes.is_empty() {
                        if matches!(
                            raw_trim_kind,
                            crate::schema::ir::TextTrimKind::Head
                                | crate::schema::ir::TextTrimKind::Both
                                | crate::schema::ir::TextTrimKind::PadChar
                        ) {
                            while let Some(rest) =
                                trimmed_bytes.strip_prefix(raw_pad_bytes.as_slice())
                            {
                                trimmed_bytes = rest;
                            }
                        }
                        if matches!(
                            raw_trim_kind,
                            crate::schema::ir::TextTrimKind::Tail
                                | crate::schema::ir::TextTrimKind::Both
                                | crate::schema::ir::TextTrimKind::PadChar
                        ) {
                            while let Some(rest) =
                                trimmed_bytes.strip_suffix(raw_pad_bytes.as_slice())
                            {
                                trimmed_bytes = rest;
                            }
                        }
                    }
                    let mut tmp_reader = crate::io::bitstream::BitReader::new(
                        crate::io::SliceByteSource::new(trimmed_bytes),
                        crate::io::traits::BitOrder::MostSignificantBitFirst,
                        crate::io::traits::ByteOrder::BigEndian,
                    );
                    ParserEngine::match_single_delim_tokens_on(
                        &mut tmp_reader,
                        &raw_eff_enc,
                        &tokens,
                        term.properties.ignore_case,
                    )
                    .is_ok()
                        && tmp_reader.is_eof()
                };
            if matched_raw {
                return true;
            }
        }
        false
    }

    fn match_nil_decoded_text_alternatives(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        alternatives: &[String],
        opts: NilDecodedMatchOpts,
        text_bytes: &[u8],
    ) -> DFDLResult<bool> {
        let NilDecodedMatchOpts {
            expect_terminator,
            is_delimited,
            sub_byte_malformed,
        } = opts;
        let (pad_char_str, eff_nil_trim) = Self::nil_pad_char_and_trim(term, elem);
        let pad_raw_byte = crate::expr::properties::parse_raw_byte_entity(pad_char_str);
        let (raw_dec_res, raw_malformed) =
            if self.eff_encoding_char_bits(&term.properties).is_some() {
                (
                    crate::encoding::decode_text_bytes(
                        text_bytes,
                        &crate::encoding::EncodingKind::Utf8,
                    ),
                    sub_byte_malformed,
                )
            } else {
                let eff_enc = self.eff_encoding_ref(&term.properties);
                let mut dec_slice: &[u8] =
                    if term.properties.nil_kind == crate::schema::ir::NilKind::LiteralCharacter {
                        let unit_bytes = match eff_enc {
                            crate::encoding::EncodingKind::Utf16Be
                            | crate::encoding::EncodingKind::Utf16Le => 2,
                            crate::encoding::EncodingKind::Utf32Be
                            | crate::encoding::EncodingKind::Utf32Le => 4,
                            _ => 1,
                        };
                        if unit_bytes > 1 {
                            let aligned_len = text_bytes.len().saturating_sub(
                                text_bytes.len().checked_rem(unit_bytes).unwrap_or(0),
                            );
                            text_bytes.get(..aligned_len).unwrap_or(&[])
                        } else {
                            text_bytes
                        }
                    } else {
                        text_bytes
                    };
                if term.properties.nil_kind != crate::schema::ir::NilKind::LiteralCharacter {
                    if let Some(rb) = pad_raw_byte {
                        crate::kernel::shared::framing::check_raw_byte_pad_encoding(rb, eff_enc)?;
                        let trim_l = matches!(
                            eff_nil_trim,
                            crate::schema::ir::TextTrimKind::Head
                                | crate::schema::ir::TextTrimKind::Both
                                | crate::schema::ir::TextTrimKind::PadChar
                        );
                        let trim_r = matches!(
                            eff_nil_trim,
                            crate::schema::ir::TextTrimKind::Tail
                                | crate::schema::ir::TextTrimKind::Both
                                | crate::schema::ir::TextTrimKind::PadChar
                        );
                        let orig_non_empty = !dec_slice.is_empty();
                        let start = if trim_l {
                            dec_slice
                                .iter()
                                .position(|&b| b != rb)
                                .unwrap_or(dec_slice.len())
                        } else {
                            0
                        };
                        let end = if trim_r {
                            dec_slice
                                .get(start..)
                                .and_then(|s| {
                                    s.iter().rposition(|&b| b != rb).map(|i| {
                                        start.saturating_add(i).saturating_add(1)
                                    })
                                })
                                .unwrap_or(start)
                        } else {
                            dec_slice.len()
                        };
                        let is_numeric_zero = matches!(
                            elem.type_ir,
                            crate::schema::ir::CompiledType::Simple(st) if st.is_numeric()
                        );
                        dec_slice = if is_numeric_zero
                            && orig_non_empty
                            && crate::encoding::decode_text_bytes(&[rb], eff_enc)
                                .is_ok_and(|d| d == "0")
                            && start >= end
                        {
                            dec_slice.get(..1).unwrap_or(&[])
                        } else {
                            dec_slice.get(start..end).unwrap_or(&[])
                        };
                    }
                }
                let malformed = term.properties.encoding_error_policy_error
                    && crate::encoding::has_malformed_input(dec_slice, eff_enc);
                (
                    crate::encoding::decode_text_bytes(dec_slice, eff_enc),
                    malformed,
                )
            };
        if raw_malformed {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Malformed character data in nil value under encodingErrorPolicy='error'",
            ));
        }
        let Ok(raw_str) = raw_dec_res else {
            return Ok(false);
        };
        let trimmed_str = if pad_raw_byte.is_some() {
            raw_str.as_str()
        } else {
            match eff_nil_trim {
                crate::schema::ir::TextTrimKind::None => raw_str.as_str(),
                crate::schema::ir::TextTrimKind::Head => {
                    raw_str.trim_start_matches(|c: char| pad_char_str.contains(c))
                }
                crate::schema::ir::TextTrimKind::Tail => {
                    raw_str.trim_end_matches(|c: char| pad_char_str.contains(c))
                }
                crate::schema::ir::TextTrimKind::Both | crate::schema::ir::TextTrimKind::PadChar => {
                    raw_str.trim_matches(|c: char| pad_char_str.contains(c))
                }
            }
        };

        let matches_target = |s: &str, target: &str| -> bool {
            if term.properties.ignore_case {
                crate::kernel::parser::delimiters::eq_unicode_ignore_case(s, target)
            } else {
                s == target
            }
        };

        let wsp_str = if pad_char_str.chars().any(char::is_whitespace) {
            raw_str.as_str()
        } else {
            trimmed_str
        };

        for alt in alternatives {
            let nil_str = alt.as_str();
            let is_matched = match nil_str {
                "%WSP;" => {
                    wsp_str.chars().count() == 1
                        && wsp_str
                            .chars()
                            .all(crate::kernel::parser::delimiters::is_dfdl_whitespace)
                }
                "%WSP+;" => {
                    !wsp_str.is_empty()
                        && wsp_str
                            .chars()
                            .all(crate::kernel::parser::delimiters::is_dfdl_whitespace)
                }
                "%WSP*;" => wsp_str
                    .chars()
                    .all(crate::kernel::parser::delimiters::is_dfdl_whitespace),
                "%NL;" => matches!(trimmed_str, "\r\n" | "\n" | "\r" | "\u{0085}" | "\u{2028}"),
                "%ES;" | "" => {
                    if matches!(elem.type_ir, crate::schema::ir::CompiledType::Complex(_)) {
                        let has_terminator =
                            term.properties.terminator_str().is_some_and(|t| !t.is_empty());
                        trimmed_str.is_empty()
                            && (!is_delimited
                                || (expect_terminator && has_terminator)
                                || self.reader.is_eof()
                                || self.peek_any_in_scope_delimiter())
                    } else {
                        trimmed_str.is_empty()
                    }
                }
                _ => {
                    let unescaped =
                        crate::expr::properties::decode_dfdl_character_entities(nil_str);
                    if term.properties.nil_kind == crate::schema::ir::NilKind::LiteralCharacter {
                        // DFDL §13.15: literalCharacter applies before padding removal so
                        // space nil characters are not stripped by text pad trimming.
                        let target = if !unescaped.is_empty() {
                            &unescaped
                        } else {
                            nil_str
                        };
                        !raw_str.is_empty()
                            && raw_str.chars().all(|c| {
                                let mut buf = [0u8; 4];
                                let c_str = c.encode_utf8(&mut buf);
                                matches_target(c_str, target)
                            })
                    } else {
                        let match_haystack = if nil_str.contains("%WSP") {
                            wsp_str
                        } else {
                            trimmed_str
                        };
                        crate::kernel::parser::delimiters::match_dfdl_string_literal(
                            nil_str,
                            match_haystack,
                            term.properties.ignore_case,
                        )
                    }
                }
            };
            if is_matched {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Matches `dfdl:nilKind="literalValue"|"literalCharacter"` under effective `Binary` representation.
    fn try_match_nil_binary(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        alternatives: &[String],
        expect_terminator: bool,
        nil_content_start_bit: &mut usize,
    ) -> DFDLResult<bool> {
        let mut nil_matched = false;
        // Evaluate explicit/prefixed length once before testing alternatives
        // so a lengthKind="prefixed" stream prefix is never consumed twice.
        let non_text_explicit_len = if matches!(
            term.properties.length_kind,
            crate::schema::ir::LengthKind::Explicit
                | crate::schema::ir::LengthKind::Prefixed
                | crate::schema::ir::LengthKind::Pattern
                | crate::schema::ir::LengthKind::EndOfParent
        ) {
            self.evaluate_length_property_for_term(
                term.id,
                &term.properties,
                Some(&elem.name.local_name),
                builder,
            )?
        } else {
            None
        };
        *nil_content_start_bit = self.reader.position().0;
        let eff_nil_units = if term.properties.length_kind
            == crate::schema::ir::LengthKind::EndOfParent
            || (term.properties.length_kind
                == crate::schema::ir::LengthKind::Pattern
                && self.eff_encoding_char_bits(&term.properties).is_some())
        {
            crate::schema::ir::LengthUnits::Bits
        } else {
            term.properties.length_units
        };
        let bounded_bits_opt = non_text_explicit_len
            .map(|l| match eff_nil_units {
                crate::schema::ir::LengthUnits::Bits => l,
                crate::schema::ir::LengthUnits::Bytes => l.saturating_mul(8),
                crate::schema::ir::LengthUnits::Characters => l.saturating_mul(
                    self.eff_encoding_char_width_bits(&term.properties),
                ),
            })
            .or_else(|| {
                (term.properties.length_kind
                    == crate::schema::ir::LengthKind::Implicit)
                    .then(|| {
                        crate::kernel::parser::element::coercion::implicit_binary_nil_bytes(
                            &elem.type_ir,
                            &term.properties,
                        )
                        .map(|b| b.saturating_mul(8))
                    })
                    .flatten()
            });
        let eff_enc_for_nil = self.eff_encoding(&term.properties);
        let is_delim_or_implicit_complex = term.properties.length_kind
            == crate::schema::ir::LengthKind::Delimited
            || (term.properties.length_kind
                == crate::schema::ir::LengthKind::Implicit
                && matches!(
                    elem.type_ir,
                    crate::schema::ir::CompiledType::Complex(_)
                ));
        let eval_delim_term_opt = if bounded_bits_opt.is_none()
            && is_delim_or_implicit_complex
            && expect_terminator
        {
            if let Some(ref term_prop) = term.properties.terminator_prop {
                if term_prop.as_constant().is_some_and(String::is_empty) {
                    None
                } else {
                    let t = self.evaluate_delim_prop_at(
                        term_prop,
                        "terminator",
                        builder,
                        Some(&elem.name.local_name),
                        Some(&term.properties.in_scope_namespaces),
                    )?;
                    Self::validate_delimited_terminator(
                        term.properties.length_kind,
                        &t,
                    )?;
                    (!t.is_empty() && t != "%ES;").then_some(t)
                }
            } else {
                None
            }
        } else {
            None
        };
        for alt in alternatives {
            let nil_str = alt.as_str();
            match term.properties.nil_kind {
                crate::schema::ir::NilKind::LiteralCharacter => {
                    if !nil_str.is_empty() {
                        let rep_count =
                            crate::kernel::parser::element::coercion::literal_character_repeat_count(
                                non_text_explicit_len,
                                Some(&elem.type_ir),
                                &term.properties,
                                &eff_enc_for_nil,
                                nil_str,
                            );
                        if rep_count > 0 {
                            let alt_cp = self.reader.checkpoint();
                            let before_bits = self.reader.position().0;
                            let mut expected_nil = String::new();
                            for _ in 0..rep_count {
                                expected_nil.push_str(nil_str);
                            }
                            if self.match_literal_delimiter(&expected_nil).is_ok() {
                                let consumed = self
                                    .reader
                                    .position()
                                    .0
                                    .saturating_sub(before_bits);
                                let trailing_ok = match bounded_bits_opt {
                                    Some(exp_bits) if consumed < exp_bits => self
                                        .reader
                                        .skip_bits(exp_bits.saturating_sub(consumed))
                                        .is_ok(),
                                    _ => true,
                                };
                                if trailing_ok {
                                    nil_matched = true;
                                    break;
                                }
                            }
                            let _ = self.reader.rollback(alt_cp);
                        }
                    }
                }
                crate::schema::ir::NilKind::LiteralValue
                | crate::schema::ir::NilKind::LogicalValue => {
                    if nil_str.is_empty() || nil_str == "%ES;" {
                        if bounded_bits_opt == Some(0) {
                            nil_matched = true;
                            break;
                        }
                        if bounded_bits_opt.is_some_and(|b| b != 0)
                            || !is_delim_or_implicit_complex
                        {
                            continue;
                        }
                        if let Some(ref term_eval) = eval_delim_term_opt {
                            if self.peek_literal_delimiter(term_eval)
                                || self.can_omit_document_final_terminator(
                                    &term.properties,
                                )
                            {
                                nil_matched = true;
                                break;
                            }
                        } else {
                            if self.reader.is_eof() {
                                nil_matched = true;
                                break;
                            }
                            let is_delim = self.in_scope_delimiters.iter().rev().any(|delim| {
                                !delim.text.is_empty()
                                    && delim.text != "%ES;"
                                    && match delim.compiled {
                                        Some(ref compiled) => Self::peek_compiled_delimiter_bits_on(
                                            self.reader,
                                            &delim.encoding,
                                            delim.ignore_case,
                                            compiled,
                                        )
                                        .is_some(),
                                        None => Self::peek_literal_delimiter_bits_on(
                                            self.reader,
                                            &delim.encoding,
                                            delim.ignore_case,
                                            &delim.text,
                                        )
                                        .is_some(),
                                    }
                            });
                            if is_delim {
                                nil_matched = true;
                                break;
                            }
                        }
                    } else {
                        let alt_cp = self.reader.checkpoint();
                        let before_bits = alt_cp.bit_position.0;
                        if self.match_literal_delimiter(nil_str).is_ok() {
                            let consumed =
                                self.reader.position().0.saturating_sub(before_bits);
                            let delim_boundary_ok = if bounded_bits_opt.is_some()
                                || !is_delim_or_implicit_complex
                            {
                                true
                            } else if let Some(ref term_eval) = eval_delim_term_opt
                            {
                                self.peek_literal_delimiter(term_eval)
                                    || self.can_omit_document_final_terminator(
                                        &term.properties,
                                    )
                            } else {
                                self.reader.is_eof()
                                    || self.peek_any_in_scope_delimiter()
                            };
                            if bounded_bits_opt.is_none_or(|b| consumed == b)
                                && delim_boundary_ok
                            {
                                nil_matched = true;
                                break;
                            }
                        }
                        let _ = self.reader.rollback(alt_cp);
                    }
                }
            }
        }

        Ok(nil_matched)
    }

    /// Attempts to match a nil representation for nillable `elem`, returning `Ok(true)` if matched
    /// and post-element statements completed.
    pub(super) fn try_parse_nil(
        &mut self,
        term: &CompiledTerm,
        elem: &CompiledElement,
        builder: &mut InfosetBuilder,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<bool> {
        if !elem.is_nillable {
            return Ok(false);
        }
        Self::validate_nil_config(term, elem)?;
        let Some(nil_raw) = term.properties.nil_value_str() else {
            return Ok(false);
        };
        let parent_initiated_content = state.parent_initiated_content;
        let alternatives = split_delimiter_alternatives(nil_raw);
        let nvdp = term.properties.nil_value_delimiter_policy;
        let expect_initiator = matches!(
            nvdp,
            crate::schema::ir::NilValueDelimiterPolicy::Both
                | crate::schema::ir::NilValueDelimiterPolicy::Initiator
        );
        let expect_terminator = matches!(
            nvdp,
            crate::schema::ir::NilValueDelimiterPolicy::Both
                | crate::schema::ir::NilValueDelimiterPolicy::Terminator
        );

        let nil_reader_cp = self.reader.checkpoint();
        let mut nil_matched_initiator = false;
        let mut nil_content_start_bit = nil_reader_cp.bit_position.0;
        let mut nil_content_end_bit = nil_content_start_bit;

        let mut try_nil = || -> DFDLResult<bool> {
        if expect_initiator {
            if let Some(ref init_prop) = term.properties.initiator_prop {
                if !init_prop.as_constant().is_some_and(String::is_empty) {
                    let init = self.evaluate_delim_prop_at(
                        init_prop,
                        "initiator",
                        builder,
                        Some(&elem.name.local_name),
                        Some(&term.properties.in_scope_namespaces),
                    )?;
                    if !init.is_empty() {
                        let init_is_empty = Self::is_empty_only_delimiter(&init);
                        if parent_initiated_content
                            && init.split_whitespace().any(Self::is_empty_only_delimiter)
                        {
                            let msg = alloc::format!(
                                "Runtime Schema Definition Error: Dynamic initiator for element '{}' resolved to empty-only delimiter '{}' under dfdl:initiatedContent='yes'",
                                elem.name.local_name,
                                init
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        let pre_mta_cp = self.reader.checkpoint();
                        if !init_is_empty {
                            let enc = self.eff_encoding(&term.properties);
                            self.enforce_mandatory_text_alignment(
                                &enc,
                                term.properties.alignment_kind,
                            )?;
                        }
                        let post_mta_pos = self.reader.position().0;
                        self.match_literal_delimiter(&init)?;
                        if !init_is_empty && self.reader.position().0 == post_mta_pos {
                            let _ = self.reader.rollback(pre_mta_cp);
                        }
                        nil_matched_initiator = true;
                    }
                }
            }
        }

            nil_content_start_bit = self.reader.position().0;
            let eff_nil_rep = crate::kernel::parser::element::coercion::effective_nil_representation(
                Some(&elem.type_ir),
                &term.properties,
            );
            let mut nil_span = (nil_content_start_bit, nil_content_end_bit);
            let nil_matched = if term.properties.nil_kind == crate::schema::ir::NilKind::LogicalValue {
                let matched = self.try_match_nil_logical_value(
                    term,
                    elem,
                    builder,
                    LogicalNilSpec {
                        nil_raw,
                        alternatives: &alternatives,
                        eff_nil_rep,
                        expect_terminator,
                    },
                    &mut nil_span,
                )?;
                nil_content_start_bit = nil_span.0;
                nil_content_end_bit = nil_span.1;
                matched
            } else if eff_nil_rep == crate::schema::ir::Representation::Text {
                self.try_match_nil_text(
                    term,
                    elem,
                    builder,
                    &alternatives,
                    expect_terminator,
                    &mut nil_content_start_bit,
                )?
            } else {
                self.try_match_nil_binary(
                    term,
                    elem,
                    builder,
                    &alternatives,
                    expect_terminator,
                    &mut nil_content_start_bit,
                )?
            };
        if nil_matched && term.properties.nil_kind != crate::schema::ir::NilKind::LogicalValue {
            nil_content_end_bit = self.reader.position().0;
        }
        let skip_nil_term =
            self.can_omit_document_final_terminator(&term.properties);
        if nil_matched && expect_terminator && !skip_nil_term {
            if let Some(ref term_prop) = term.properties.terminator_prop {
                if !term_prop.as_constant().is_some_and(String::is_empty) {
                    let term_str = self.evaluate_delim_prop_at(
                        term_prop,
                        "terminator",
                        builder,
                        Some(&elem.name.local_name),
                        Some(&term.properties.in_scope_namespaces),
                    )?;
                    Self::validate_delimited_terminator(
                        term.properties.length_kind,
                        &term_str,
                    )?;
                    if !term_str.is_empty() {
                        let term_is_empty = Self::is_empty_only_delimiter(&term_str);
                        let pre_mta_cp = self.reader.checkpoint();
                        if !term_is_empty {
                            if term.properties.alignment_kind
                                == crate::schema::ir::AlignmentKind::Automatic
                            {
                                let enc = self.eff_encoding(&term.properties);
                                self.align_mandatory_text(&enc)?;
                            }
                            self.ensure_bit_order(term.properties.bit_order)?;
                            if term.properties.alignment_kind
                                == crate::schema::ir::AlignmentKind::Manual
                            {
                                let enc = self.eff_encoding(&term.properties);
                                self.check_mandatory_alignment(&enc)?;
                            }
                        }
                        let post_mta_pos = self.reader.position().0;
                        self.match_own_terminator(&term_str).map_err(|e| {
                            DFDLError::new(
                                DFDLErrorKind::Parse,
                                &alloc::format!("Terminator '{}' not found: {}", term_prop.as_str(), e.message),
                            )
                        })?;
                        if !term_is_empty && self.reader.position().0 == post_mta_pos {
                            let _ = self.reader.rollback(pre_mta_cp);
                        }
                    }
                }
            }
        }

            Ok(nil_matched)
        };

        let nil_matched = match try_nil() {
            Ok(matched) => matched,
            Err(e) if e.is_fatal() => return Err(e),
            Err(_) => false,
        };
        if nil_matched {
            builder.push_event_with_hidden(
                InfosetEvent::StartElement {
                    name: elem.name.clone(),
                    is_nil: true,
                },
                state.is_hidden,
            )?;
            builder.end_element(&elem.name)?;
            builder.set_last_element_location(
                nil_content_start_bit,
                nil_content_end_bit.saturating_sub(nil_content_start_bit),
            );
            if nil_matched_initiator {
                self.on_initiator_matched(state.is_occurrence_pou, state.parent_initiated_content);
            }
            if state.apply_framing {
                if let Err(ts_err) = self.apply_term_trailing_skip(term) {
                    self.run_on_error_expr_discriminator(
                        term,
                        Some(&elem.name.local_name),
                        &ts_err,
                        builder,
                    )?;
                    return Err(ts_err);
                }
            }
            self.run_post_occurrence_statements(term, elem, builder, state)?;
            return Ok(true);
        }
        let _ = self.reader.rollback(nil_reader_cp);
        Ok(false)
    }
}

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
use crate::schema::ir::{parse_single_delim_tokens, DelimToken, ResolvedProperties};
use crate::schema::semantic::SemanticTerm;
use crate::schema::types::{
    AlignmentKind, LengthKind, LengthUnits, NilKind, NilValueDelimiterPolicy, Representation,
    TextTrimKind, Utf16Width,
};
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
    /// Validates static/runtime constraints on `dfdl:nilKind` and `dfdl:nilValue` for `term`.
    fn validate_nil_config(
        term: &SemanticTerm,
        props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        if term.complex_child_id().is_some() {
            if props.nil_kind != NilKind::LiteralValue {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Complex nillable element '{}' only supports nilKind='literalValue'",
                        term.name.local_name
                    ),
                ));
            }
            if let Some(nv) = props.nil_value_str() {
                if nv.trim() != "%ES;" {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Complex nillable element '{}' only supports nilValue='%ES;', found '{}'",
                            term.name.local_name,
                            nv
                        ),
                    ));
                }
            }
        }
        if props.nil_kind == NilKind::LiteralCharacter {
            if let Some(nil_raw) = props.nil_value_str() {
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
        term: &SemanticTerm,
        props: &ResolvedProperties,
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
        let Some(st) = term.simple_type() else {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: nilKind='logicalValue' cannot be used on complex elements",
            ));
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
                        props,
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
        if eff_nil_rep == Representation::Text
            && props.length_kind != LengthKind::Prefixed
            && props.rep_type().is_none()
            && props.rep_simple_type().is_none()
        {
            let enc = self.eff_encoding(props);
            self.enforce_mandatory_text_alignment(&enc, props.alignment_kind)?;
        }
        let nil_term = if expect_terminator {
            if let Some(ref term_prop) = props.terminator_prop {
                if term_prop.as_constant().is_some_and(String::is_empty) {
                    None
                } else {
                    let t = self.evaluate_delim_prop_at(
                        term_prop,
                        "terminator",
                        builder,
                        Some(&term.name.local_name),
                        Some(&props.in_scope_namespaces),
                    )?;
                    Self::validate_delimited_terminator(props.length_kind, &t)?;
                    (!t.is_empty()).then_some(t)
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(ref t) = nil_term {
            let eff_enc = self.eff_encoding(props);
            self.push_in_scope_terminator_and_delimiter(
                t.clone(),
                props.ignore_case,
                eff_enc,
            );
        }
        let prev_suppress = self.suppress_own_terminator;
        if !expect_terminator {
            self.suppress_own_terminator = true;
        }
        let parse_attempt = self.parse_simple_value_with_plan(
            term.id,
            st,
            Some(&term.name.local_name),
            props,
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
                        props.ignore_case,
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
        term: &SemanticTerm,
        props: &ResolvedProperties,
        builder: &mut InfosetBuilder,
        alternatives: &[String],
        expect_terminator: bool,
        nil_content_start_bit: &mut usize,
    ) -> DFDLResult<bool> {
        if props.length_kind != LengthKind::Prefixed
            && props.rep_type().is_none()
            && props.rep_simple_type().is_none()
        {
            let enc = self.eff_encoding(props);
            self.enforce_mandatory_text_alignment(&enc, props.alignment_kind)?;
        }
        let mut text_start_cp = self.reader.checkpoint();
        *nil_content_start_bit = text_start_cp.bit_position.0;
        if term.simple_type() == Some(DfdlSimpleType::String)
            && props.length_kind == LengthKind::Implicit
            && props.implicit_string_length().is_none()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: xs:string with dfdl:lengthKind='implicit' requires xs:length or xs:maxLength facet (DFDL-12-054R)",
            ));
        }
        let is_delimited = props.length_kind == LengthKind::Delimited
            || (props.length_kind == LengthKind::Implicit
                && props.implicit_string_length().is_none());
        let mut nil_truncated = false;
        let mut sub_byte_malformed = false;
        let text_bytes = if let Some(cb) = self.eff_encoding_char_bits(props) {
            self.read_nil_text_sub_byte(
                term,
                props,
                builder,
                NilSubByteSpec {
                    expect_terminator,
                    char_bits: cb,
                },
                (&mut text_start_cp, nil_content_start_bit),
                (&mut nil_truncated, &mut sub_byte_malformed),
            )?
        } else if is_delimited {
            self.read_nil_text_delimited(term, props, builder, expect_terminator)?
        } else if matches!(
            props.length_kind,
            LengthKind::Explicit
                | LengthKind::Prefixed
                | LengthKind::Pattern
                | LengthKind::EndOfParent
                | LengthKind::Implicit
        ) {
            self.read_nil_text_bounded(
                term,
                props,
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
        let mut nil_matched = self.eff_encoding_char_bits(props).is_none()
            && self.match_nil_raw_byte_alternatives(term, props, alternatives, &text_bytes);

        if !nil_matched {
            nil_matched = self.match_nil_decoded_text_alternatives(
                term,
                props,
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
        term: &SemanticTerm,
        props: &ResolvedProperties,
        builder: &InfosetBuilder,
        expect_terminator: bool,
    ) -> DFDLResult<Option<String>> {
        if !expect_terminator {
            return Ok(None);
        }
        let Some(ref term_prop) = props.terminator_prop else {
            return Ok(None);
        };
        if term_prop.as_constant().is_some_and(String::is_empty) {
            return Ok(None);
        }
        let t = self.evaluate_delim_prop_at(
            term_prop,
            "terminator",
            builder,
            Some(&term.name.local_name),
            Some(&props.in_scope_namespaces),
        )?;
        Self::validate_delimited_terminator(props.length_kind, &t)?;
        Ok((!t.is_empty()).then_some(t))
    }

    fn read_nil_text_sub_byte(
        &mut self,
        term: &SemanticTerm,
        props: &ResolvedProperties,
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
        let sub_bounded_len = if props.length_kind == LengthKind::Implicit {
            props.implicit_string_length()
        } else {
            self.evaluate_length_property_for_term(
                term.id,
                props,
                Some(&term.name.local_name),
                builder,
            )?
        };
        if props.length_kind == LengthKind::Prefixed {
            *text_start_cp = self.reader.checkpoint();
            *nil_content_start_bit = text_start_cp.bit_position.0;
        }
        let eff_enc = self.eff_encoding(props);
        let req_bo = eff_enc.required_bit_order();
        let prev_bo = self.reader.bit_order();
        let switched_bo = req_bo.is_some_and(|bo| bo != prev_bo);
        if let Some(bo) = req_bo.filter(|&bo| bo != prev_bo) {
            self.ensure_bit_order(bo)?;
        }
        let mut sub_s = String::new();
        if let Some(len) = sub_bounded_len {
            let effective_units =
                if matches!(props.length_kind, LengthKind::Pattern | LengthKind::EndOfParent) {
                    LengthUnits::Bits
                } else {
                    props.length_units
                };
            let num_chars = match effective_units {
                LengthUnits::Bits => len.checked_div(cb).unwrap_or(0),
                LengthUnits::Characters => len,
                LengthUnits::Bytes => (len.saturating_mul(8)).checked_div(cb).unwrap_or(0),
            };
            for _ in 0..num_chars {
                if let Ok(code) = self.reader.read_bits(cb) {
                    if let Some(ch) = crate::encoding::decode_sub_byte_char_strict(code, &eff_enc)
                    {
                        sub_s.push(ch);
                    } else {
                        if props.encoding_error_policy_error {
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
                    LengthUnits::Bits => len.checked_rem(cb).unwrap_or(0),
                    LengthUnits::Bytes => (len.saturating_mul(8)).checked_rem(cb).unwrap_or(0),
                    LengthUnits::Characters => 0,
                };
                if unused_bits > 0 && self.reader.skip_bits(unused_bits).is_err() {
                    *nil_truncated = true;
                }
            }
        } else {
            let sub_nil_term =
                self.eval_nil_delimited_terminator(term, props, builder, expect_terminator)?;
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
                        if props.encoding_error_policy_error {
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
        term: &SemanticTerm,
        props: &ResolvedProperties,
        builder: &InfosetBuilder,
        expect_terminator: bool,
    ) -> DFDLResult<Vec<u8>> {
        let mut text_bytes = Vec::new();
        let eff_enc_kind = self.eff_encoding_ref(props).clone();
        let unit_bytes: usize = match eff_enc_kind {
            crate::encoding::EncodingKind::Utf16Be | crate::encoding::EncodingKind::Utf16Le => 2,
            crate::encoding::EncodingKind::Utf32Be | crate::encoding::EncodingKind::Utf32Le => 4,
            _ => 1,
        };
        let unit_bits = unit_bytes.saturating_mul(8);
        let delim_nil_term =
            self.eval_nil_delimited_terminator(term, props, builder, expect_terminator)?;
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
        term: &SemanticTerm,
        props: &ResolvedProperties,
        builder: &InfosetBuilder,
        text_start_cp: &mut crate::io::Checkpoint,
        nil_content_start_bit: &mut usize,
        nil_truncated: &mut bool,
    ) -> DFDLResult<Vec<u8>> {
        let mut text_bytes = Vec::new();
        let bounded_len = if props.length_kind == LengthKind::Implicit {
            props.implicit_string_length()
        } else {
            self.evaluate_length_property_for_term(
                term.id,
                props,
                Some(&term.name.local_name),
                builder,
            )?
        };
        let Some(len) = bounded_len else {
            return Ok(text_bytes);
        };
        if props.length_kind == LengthKind::Prefixed {
            let enc = self.eff_encoding(props);
            self.enforce_mandatory_text_alignment(&enc, props.alignment_kind)?;
            *text_start_cp = self.reader.checkpoint();
            *nil_content_start_bit = text_start_cp.bit_position.0;
        }
        let eff_enc = self.eff_encoding_ref(props).clone();
        let eff_nil_text_units = if props.length_kind == LengthKind::EndOfParent
            || (props.length_kind == LengthKind::Pattern
                && self.eff_encoding_char_bits(props).is_some())
        {
            LengthUnits::Bits
        } else {
            props.length_units
        };
        match eff_nil_text_units {
            LengthUnits::Characters => {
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
                    let is_var = props.utf16_width() == Utf16Width::Variable;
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
            LengthUnits::Bits => {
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
            LengthUnits::Bytes => {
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
        term: &SemanticTerm,
        props: &'p ResolvedProperties,
    ) -> (&'p str, TextTrimKind) {
        let pad_char_str = if let Some(st) = term.simple_type() {
            if st.is_numeric() {
                props
                    .text_number_pad_character()
                    .unwrap_or(&props.text_pad_char)
            } else if matches!(
                st,
                DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
            ) {
                props
                    .text_calendar_pad_character()
                    .unwrap_or(&props.text_pad_char)
            } else if st == DfdlSimpleType::Boolean {
                props
                    .text_boolean_pad_character()
                    .unwrap_or(&props.text_pad_char)
            } else {
                &props.text_pad_char
            }
        } else {
            &props.text_pad_char
        };
        let trim_kind = match term.simple_type() {
            Some(st) => props.effective_trim_kind(st),
            None => TextTrimKind::None,
        };
        (pad_char_str, trim_kind)
    }

    fn match_nil_raw_byte_alternatives(
        &self,
        term: &SemanticTerm,
        props: &ResolvedProperties,
        alternatives: &[String],
        text_bytes: &[u8],
    ) -> bool {
        let raw_eff_enc = self.eff_encoding(props);
        let (raw_pad_str, raw_trim_kind) = Self::nil_pad_char_and_trim(term, props);
        let raw_pad_bytes =
            if let Some(rb) = crate::expr::properties::parse_raw_byte_entity(raw_pad_str) {
                alloc::vec![rb]
            } else {
                crate::encoding::encode_text_string(raw_pad_str, &raw_eff_enc)
            };
        for alt in alternatives {
            let Ok(tokens) = parse_single_delim_tokens(alt.as_str()) else {
                continue;
            };
            if !tokens
                .iter()
                .any(|t| matches!(t, DelimToken::RawByte(_)))
            {
                continue;
            }
            let matched_raw = if props.nil_kind == NilKind::LiteralCharacter {
                matches!(
                    tokens.as_slice(),
                    [DelimToken::RawByte(raw_b)]
                        if !text_bytes.is_empty() && text_bytes.iter().all(|&b| b == *raw_b)
                )
            } else {
                let mut trimmed_bytes = text_bytes;
                if !raw_pad_bytes.is_empty() {
                    if matches!(
                        raw_trim_kind,
                        TextTrimKind::Head | TextTrimKind::Both | TextTrimKind::PadChar
                    ) {
                        while let Some(rest) =
                            trimmed_bytes.strip_prefix(raw_pad_bytes.as_slice())
                        {
                            trimmed_bytes = rest;
                        }
                    }
                    if matches!(
                        raw_trim_kind,
                        TextTrimKind::Tail | TextTrimKind::Both | TextTrimKind::PadChar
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
                    props.ignore_case,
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
        term: &SemanticTerm,
        props: &ResolvedProperties,
        alternatives: &[String],
        opts: NilDecodedMatchOpts,
        text_bytes: &[u8],
    ) -> DFDLResult<bool> {
        let NilDecodedMatchOpts {
            expect_terminator,
            is_delimited,
            sub_byte_malformed,
        } = opts;
        let (pad_char_str, eff_nil_trim) = Self::nil_pad_char_and_trim(term, props);
        let pad_raw_byte = crate::expr::properties::parse_raw_byte_entity(pad_char_str);
        let (raw_dec_res, raw_malformed) = if self.eff_encoding_char_bits(props).is_some() {
            (
                crate::encoding::decode_text_bytes(
                    text_bytes,
                    &crate::encoding::EncodingKind::Utf8,
                ),
                sub_byte_malformed,
            )
        } else {
            let eff_enc = self.eff_encoding_ref(props);
            let mut dec_slice: &[u8] = if props.nil_kind == NilKind::LiteralCharacter {
                let unit_bytes = match eff_enc {
                    crate::encoding::EncodingKind::Utf16Be
                    | crate::encoding::EncodingKind::Utf16Le => 2,
                    crate::encoding::EncodingKind::Utf32Be
                    | crate::encoding::EncodingKind::Utf32Le => 4,
                    _ => 1,
                };
                if unit_bytes > 1 {
                    let aligned_len = text_bytes
                        .len()
                        .saturating_sub(text_bytes.len().checked_rem(unit_bytes).unwrap_or(0));
                    text_bytes.get(..aligned_len).unwrap_or(&[])
                } else {
                    text_bytes
                }
            } else {
                text_bytes
            };
            if props.nil_kind != NilKind::LiteralCharacter {
                if let Some(rb) = pad_raw_byte {
                    crate::kernel::shared::framing::check_raw_byte_pad_encoding(rb, eff_enc)?;
                    let trim_l = matches!(
                        eff_nil_trim,
                        TextTrimKind::Head | TextTrimKind::Both | TextTrimKind::PadChar
                    );
                    let trim_r = matches!(
                        eff_nil_trim,
                        TextTrimKind::Tail | TextTrimKind::Both | TextTrimKind::PadChar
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
                                s.iter()
                                    .rposition(|&b| b != rb)
                                    .map(|i| start.saturating_add(i).saturating_add(1))
                            })
                            .unwrap_or(start)
                    } else {
                        dec_slice.len()
                    };
                    let is_numeric_zero =
                        term.simple_type().is_some_and(|st| st.is_numeric());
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
            let malformed = props.encoding_error_policy_error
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
                TextTrimKind::None => raw_str.as_str(),
                TextTrimKind::Head => {
                    raw_str.trim_start_matches(|c: char| pad_char_str.contains(c))
                }
                TextTrimKind::Tail => {
                    raw_str.trim_end_matches(|c: char| pad_char_str.contains(c))
                }
                TextTrimKind::Both | TextTrimKind::PadChar => {
                    raw_str.trim_matches(|c: char| pad_char_str.contains(c))
                }
            }
        };

        let matches_target = |s: &str, target: &str| -> bool {
            if props.ignore_case {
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
                    if term.complex_child_id().is_some() {
                        let has_terminator = props.terminator_str().is_some_and(|t| !t.is_empty());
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
                    if props.nil_kind == NilKind::LiteralCharacter {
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
                            props.ignore_case,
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
        term: &SemanticTerm,
        props: &ResolvedProperties,
        builder: &mut InfosetBuilder,
        alternatives: &[String],
        expect_terminator: bool,
        nil_content_start_bit: &mut usize,
    ) -> DFDLResult<bool> {
        let mut nil_matched = false;
        // Evaluate explicit/prefixed length once before testing alternatives
        // so a lengthKind="prefixed" stream prefix is never consumed twice.
        let non_text_explicit_len = if matches!(
            props.length_kind,
            LengthKind::Explicit | LengthKind::Prefixed | LengthKind::Pattern | LengthKind::EndOfParent
        ) {
            self.evaluate_length_property_for_term(
                term.id,
                props,
                Some(&term.name.local_name),
                builder,
            )?
        } else {
            None
        };
        *nil_content_start_bit = self.reader.position().0;
        let eff_nil_units = if props.length_kind == LengthKind::EndOfParent
            || (props.length_kind == LengthKind::Pattern
                && self.eff_encoding_char_bits(props).is_some())
        {
            LengthUnits::Bits
        } else {
            props.length_units
        };
        let bounded_bits_opt = non_text_explicit_len
            .map(|l| match eff_nil_units {
                LengthUnits::Bits => l,
                LengthUnits::Bytes => l.saturating_mul(8),
                LengthUnits::Characters => l.saturating_mul(self.eff_encoding_char_width_bits(props)),
            })
            .or_else(|| {
                (props.length_kind == LengthKind::Implicit)
                    .then(|| {
                        term.simple_type().and_then(|st| {
                            crate::kernel::parser::element::coercion::implicit_binary_nil_bytes_simple(
                                st, props,
                            )
                            .map(|b| b.saturating_mul(8))
                        })
                    })
                    .flatten()
            });
        let eff_enc_for_nil = self.eff_encoding(props);
        let is_delim_or_implicit_complex = props.length_kind == LengthKind::Delimited
            || (props.length_kind == LengthKind::Implicit && term.complex_child_id().is_some());
        let eval_delim_term_opt = if bounded_bits_opt.is_none()
            && is_delim_or_implicit_complex
            && expect_terminator
        {
            if let Some(ref term_prop) = props.terminator_prop {
                if term_prop.as_constant().is_some_and(String::is_empty) {
                    None
                } else {
                    let t = self.evaluate_delim_prop_at(
                        term_prop,
                        "terminator",
                        builder,
                        Some(&term.name.local_name),
                        Some(&props.in_scope_namespaces),
                    )?;
                    Self::validate_delimited_terminator(props.length_kind, &t)?;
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
            match props.nil_kind {
                NilKind::LiteralCharacter => {
                    if !nil_str.is_empty() {
                        let rep_count =
                            crate::kernel::parser::element::coercion::literal_character_repeat_count_simple(
                                non_text_explicit_len,
                                term.simple_type(),
                                props,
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
                NilKind::LiteralValue | NilKind::LogicalValue => {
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
                                || self.can_omit_document_final_terminator(props)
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
                            let delim_boundary_ok =
                                if bounded_bits_opt.is_some() || !is_delim_or_implicit_complex {
                                    true
                                } else if let Some(ref term_eval) = eval_delim_term_opt {
                                    self.peek_literal_delimiter(term_eval)
                                        || self.can_omit_document_final_terminator(props)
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

    /// Attempts to match a nil representation for nillable `term`, returning `Ok(true)` if matched
    /// and post-element statements completed.
    pub(super) fn try_parse_nil(
        &mut self,
        term: &SemanticTerm,
        props: &ResolvedProperties,
        builder: &mut InfosetBuilder,
        state: &mut OccurrenceFrameState,
    ) -> DFDLResult<bool> {
        if !term.is_nillable() {
            return Ok(false);
        }
        Self::validate_nil_config(term, props)?;
        let Some(nil_raw) = props.nil_value_str() else {
            return Ok(false);
        };
        let parent_initiated_content = state.parent_initiated_content;
        let alternatives = split_delimiter_alternatives(nil_raw);
        let nvdp = props.nil_value_delimiter_policy;
        let expect_initiator = matches!(
            nvdp,
            NilValueDelimiterPolicy::Both | NilValueDelimiterPolicy::Initiator
        );
        let expect_terminator = matches!(
            nvdp,
            NilValueDelimiterPolicy::Both | NilValueDelimiterPolicy::Terminator
        );

        let nil_reader_cp = self.reader.checkpoint();
        let mut nil_matched_initiator = false;
        let mut nil_content_start_bit = nil_reader_cp.bit_position.0;
        let mut nil_content_end_bit = nil_content_start_bit;

        let mut try_nil = || -> DFDLResult<bool> {
        if expect_initiator {
            if let Some(ref init_prop) = props.initiator_prop {
                if !init_prop.as_constant().is_some_and(String::is_empty) {
                    let init = self.evaluate_delim_prop_at(
                        init_prop,
                        "initiator",
                        builder,
                        Some(&term.name.local_name),
                        Some(&props.in_scope_namespaces),
                    )?;
                    if !init.is_empty() {
                        let init_is_empty = Self::is_empty_only_delimiter(&init);
                        if parent_initiated_content
                            && init.split_whitespace().any(Self::is_empty_only_delimiter)
                        {
                            let msg = alloc::format!(
                                "Runtime Schema Definition Error: Dynamic initiator for element '{}' resolved to empty-only delimiter '{}' under dfdl:initiatedContent='yes'",
                                term.name.local_name,
                                init
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        let pre_mta_cp = self.reader.checkpoint();
                        if !init_is_empty {
                            let enc = self.eff_encoding(props);
                            self.enforce_mandatory_text_alignment(&enc, props.alignment_kind)?;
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
            let eff_nil_rep = crate::kernel::parser::element::coercion::effective_nil_representation_simple(
                term.simple_type(),
                props,
            );
            let mut nil_span = (nil_content_start_bit, nil_content_end_bit);
            let nil_matched = if props.nil_kind == NilKind::LogicalValue {
                let matched = self.try_match_nil_logical_value(
                    term,
                    props,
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
            } else if eff_nil_rep == Representation::Text {
                self.try_match_nil_text(
                    term,
                    props,
                    builder,
                    &alternatives,
                    expect_terminator,
                    &mut nil_content_start_bit,
                )?
            } else {
                self.try_match_nil_binary(
                    term,
                    props,
                    builder,
                    &alternatives,
                    expect_terminator,
                    &mut nil_content_start_bit,
                )?
            };
        if nil_matched && props.nil_kind != NilKind::LogicalValue {
            nil_content_end_bit = self.reader.position().0;
        }
        let skip_nil_term = self.can_omit_document_final_terminator(props);
        if nil_matched && expect_terminator && !skip_nil_term {
            if let Some(ref term_prop) = props.terminator_prop {
                if !term_prop.as_constant().is_some_and(String::is_empty) {
                    let term_str = self.evaluate_delim_prop_at(
                        term_prop,
                        "terminator",
                        builder,
                        Some(&term.name.local_name),
                        Some(&props.in_scope_namespaces),
                    )?;
                    Self::validate_delimited_terminator(props.length_kind, &term_str)?;
                    if !term_str.is_empty() {
                        let term_is_empty = Self::is_empty_only_delimiter(&term_str);
                        let pre_mta_cp = self.reader.checkpoint();
                        if !term_is_empty {
                            if props.alignment_kind == AlignmentKind::Automatic {
                                let enc = self.eff_encoding(props);
                                self.align_mandatory_text(&enc)?;
                            }
                            self.ensure_bit_order(props.bit_order)?;
                            if props.alignment_kind == AlignmentKind::Manual {
                                let enc = self.eff_encoding(props);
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
                    name: term.name.clone(),
                    is_nil: true,
                },
                state.is_hidden,
            )?;
            builder.end_element(&term.name)?;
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
                        props,
                        Some(&term.name.local_name),
                        &ts_err,
                        builder,
                    )?;
                    return Err(ts_err);
                }
            }
            self.run_post_occurrence_statements(term, props, builder, state)?;
            return Ok(true);
        }
        let _ = self.reader.rollback(nil_reader_cp);
        Ok(false)
    }
}

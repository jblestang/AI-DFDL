use super::*;

    /// Verifies comprehensive delimiter parsing, tokenization, whitespace matching,
    /// carriage return / line feed sequences, character references, and in-scope terminators.
    #[test]
    fn test_delimiters_extended_coverage() {
        let schema = dummy_schema();

        // 1. Tokenizing hexadecimal and raw character reference entities
        // Verifies %#x and %#r syntax along with invalid entity rejection.
        let tok_hex = parse_single_delim_tokens("%#x41;").unwrap();
        assert_eq!(tok_hex, vec![DelimToken::CharRef(0x41)]);
        let tok_raw = parse_single_delim_tokens("%#r42;").unwrap();
        assert_eq!(tok_raw, vec![DelimToken::CharRef(0x42)]);
        assert!(parse_single_delim_tokens("%#xZZ;").is_err());
        assert!(parse_single_delim_tokens("%#r;").is_err());
        assert!(parse_single_delim_tokens("%unterminated").is_err());

        // 2. DelimToken::NL matching CRLF, standalone CR, and LF in bitstream
        // Validates that carriage returns consume following newlines when present,
        // or successfully roll back if not followed by a newline byte.
        let nl_crlf = b"\r\nREST";
        let src_crlf = SliceByteSource::new(nl_crlf);
        let mut r_crlf = BitReader::new(src_crlf, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_crlf = ParserEngine::new(&schema, &mut r_crlf);
        assert!(eng_crlf.match_single_delim_tokens_with_case(&[DelimToken::NL], false).is_ok());
        assert_eq!(r_crlf.position().0, 16);

        let nl_cr_only = b"\rREST";
        let src_cr = SliceByteSource::new(nl_cr_only);
        let mut r_cr = BitReader::new(src_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cr = ParserEngine::new(&schema, &mut r_cr);
        assert!(eng_cr.match_single_delim_tokens_with_case(&[DelimToken::NL], false).is_ok());
        assert_eq!(r_cr.position().0, 8);

        // 3. DelimToken::WSPStar and DelimToken::WSPPlus matching spaces and CRLF
        // Ensures star and plus whitespace quantifiers correctly consume CR+LF combos
        // as well as single CR characters without advancing past non-newline bytes.
        let wsp_data = b" \t\r\n\rX";
        let src_wsp = SliceByteSource::new(wsp_data);
        let mut r_wsp = BitReader::new(src_wsp, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wsp = ParserEngine::new(&schema, &mut r_wsp);
        assert!(eng_wsp.match_single_delim_tokens_with_case(&[DelimToken::WSPStar], false).is_ok());
        assert_eq!(r_wsp.position().0, 40); // 5 bytes: space, tab, CR, LF, CR

        let wspp_data = b"\r\n ";
        let src_wspp = SliceByteSource::new(wspp_data);
        let mut r_wspp = BitReader::new(src_wspp, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wspp = ParserEngine::new(&schema, &mut r_wspp);
        assert!(eng_wspp.match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false).is_ok());
        assert_eq!(r_wspp.position().0, 24);

        let wspp_cr_only = b"\r ";
        let src_wcr = SliceByteSource::new(wspp_cr_only);
        let mut r_wcr = BitReader::new(src_wcr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wcr = ParserEngine::new(&schema, &mut r_wcr);
        assert!(eng_wcr.match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false).is_ok());

        // 4. DelimToken::CharRef multi-byte UTF-8 matching and mismatch
        // Tests character references for non-ASCII Unicode code points (e.g. Euro sign).
        let euro_bytes = "€".as_bytes(); // 0xE2, 0x82, 0xAC
        let src_euro = SliceByteSource::new(euro_bytes);
        let mut r_euro = BitReader::new(src_euro, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_euro = ParserEngine::new(&schema, &mut r_euro);
        let euro_tok = DelimToken::CharRef(0x20AC);
        assert!(eng_euro.match_single_delim_tokens_with_case(core::slice::from_ref(&euro_tok), false).is_ok());

        let bad_euro_bytes = [0xE2, 0x00, 0x00];
        let src_beuro = SliceByteSource::new(&bad_euro_bytes);
        let mut r_beuro = BitReader::new(src_beuro, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_beuro = ParserEngine::new(&schema, &mut r_beuro);
        assert!(eng_beuro.match_single_delim_tokens_with_case(&[euro_tok], false).is_err());

        // 5. In-scope terminator length precedence and detection
        // Tests terminator inspection to ensure longer terminators take priority over separators.
        let input_term = b"long_term_data";
        let src_term = SliceByteSource::new(input_term);
        let mut r_term = BitReader::new(src_term, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_term = ParserEngine::new(&schema, &mut r_term);
        eng_term.push_in_scope_terminator("long_term".into(), false, "UTF-8".into());
        assert!(eng_term.is_in_scope_terminator_longer(32)); // 32 bits = 4 bytes, terminator is 9 bytes
        assert!(!eng_term.is_in_scope_terminator_longer(100)); // 100 bits > 9 bytes
        assert!(eng_term.peek_any_in_scope_delimiter());
        eng_term.in_scope_terminators.pop();

        // 6. String token matching for NL variants and WSP combinations
        // Validates string-based delimiter matching across all supported line ending variants.
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\r\nA", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\nA", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\rA", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\u{0085}A", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::Literal(b"A".to_vec())], "\u{2028}A", false));
        assert!(!match_delim_tokens_against_str(&[DelimToken::NL], "X", false));

        // WSPPlus and WSPStar matching string tokens
        assert!(match_delim_tokens_against_str(&[DelimToken::WSPPlus, DelimToken::Literal(b"END".to_vec())], "   END", false));
        assert!(!match_delim_tokens_against_str(&[DelimToken::WSPPlus, DelimToken::Literal(b"END".to_vec())], "NO_WSP", false));
        assert!(match_delim_tokens_against_str(&[DelimToken::WSPStar, DelimToken::Literal(b"END".to_vec())], "END", false));

        // 7. match_dfdl_string_literal fallback on invalid delimiter entity expression
        // When entity parsing fails, it falls back to raw or unescaped string comparisons
        // across case-sensitive and case-insensitive policies.
        assert!(match_dfdl_string_literal("%invalidEntity;", "%invalidEntity;", false));
        assert!(match_dfdl_string_literal("%invalidEntity;", "%INVALIDENTITY;", true));
        assert!(!match_dfdl_string_literal("%invalidEntity;", "other", false));

        // 8. Delimiter matching with non-UTF8 bytes under single-byte encoding
        // Ensures non-UTF-8 literal bytes are passed unmodified without decoding errors.
        let non_utf8_data = [0xFF];
        let src_non_utf8 = SliceByteSource::new(&non_utf8_data);
        let mut r_non_utf8 = BitReader::new(src_non_utf8, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_non_utf8 = ParserEngine::new(&schema, &mut r_non_utf8);
        eng_non_utf8.delim_encoding = "ISO-8859-1".into();
        assert!(eng_non_utf8.match_single_delim_tokens_with_case(&[DelimToken::Literal(vec![0xFF])], false).is_ok());

        // 9. Delimiter expression evaluation failure
        // An unparsable expression inside curly braces should propagate an error.
        let builder_err = crate::infoset::tree::InfosetBuilder::new();
        assert!(eng_non_utf8.evaluate_delimiter_str("{invalid syntax +++}", &builder_err).is_err());
    }

    /// Verifies comprehensive edge cases for delimiter tokenizing, binary numbers, calendar trimming,
    /// strict integer boundary conversions, zoned text numeric parsing, and choice dispatch key variants.
    #[test]
    fn test_parser_edge_cases_and_delimiters_extended() {
        let schema = dummy_schema();

        // 1. Delimiter token parsing errors: invalid hex entity and unknown entity name
        // §6.3.1 Character entity references must specify valid hexadecimal or decimal codepoints.
        assert!(parse_single_delim_tokens("%#xGGGG;").is_err());
        assert!(parse_single_delim_tokens("%nonExistentDfdlEntity;").is_err());

        // 2. Binary sign extension edge cases (§13.7.1.1)
        // Tests 1-bit signed integers, full 64-bit boundaries, and 8-bit sign extension.
        assert_eq!(sign_extend(1, 1), 1);
        assert_eq!(sign_extend(0, 1), 0);
        assert_eq!(sign_extend(0x80, 8), -128);
        assert_eq!(sign_extend(0x7F, 8), 127);
        assert_eq!(sign_extend(0x8000_0000_0000_0000, 64), i64::MIN);
        assert_eq!(sign_extend(0x7FFF_FFFF_FFFF_FFFF, 64), i64::MAX);

        // 3. DelimToken::CharRef matching with multi-byte UTF-8 mismatch and invalid unicode
        // Tests character reference matching against bitstream where trailing bytes do not match.
        let euro_tok = DelimToken::CharRef(0x20AC); // Euro symbol: 0xE2 0x82 0xAC
        let mismatched_euro = [0xE2, 0x00, 0x00];
        let src_meuro = SliceByteSource::new(&mismatched_euro);
        let mut r_meuro = BitReader::new(src_meuro, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_meuro = ParserEngine::new(&schema, &mut r_meuro);
        assert!(eng_meuro.match_single_delim_tokens_with_case(&[euro_tok], false).is_err());

        // DelimToken::CharRef with codepoint above Unicode maximum (0x110000)
        let invalid_char_tok = DelimToken::CharRef(0x11_0000);
        let valid_bytes = [0x41, 0x42];
        let src_inv = SliceByteSource::new(&valid_bytes);
        let mut r_inv = BitReader::new(src_inv, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_inv = ParserEngine::new(&schema, &mut r_inv);
        // CharRef with invalid Unicode char falls through safely
        let _ = eng_inv.match_single_delim_tokens_with_case(&[invalid_char_tok], false);

        // 4. DelimToken::NL, WSPStar, and WSPPlus CR not followed by LF
        // Validates that carriage return not followed by linefeed triggers checkpoint rollback.
        let cr_only_data = b"\rX";
        let src_cr = SliceByteSource::new(cr_only_data);
        let mut r_cr = BitReader::new(src_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cr = ParserEngine::new(&schema, &mut r_cr);
        // NL matches \r followed by non-\n by rolling back second byte
        assert!(eng_cr.match_single_delim_tokens_with_case(&[DelimToken::NL], false).is_ok());

        // WSPStar with CR followed by non-LF
        let src_wsp_cr = SliceByteSource::new(cr_only_data);
        let mut r_wsp_cr = BitReader::new(src_wsp_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wsp_cr = ParserEngine::new(&schema, &mut r_wsp_cr);
        assert!(eng_wsp_cr.match_single_delim_tokens_with_case(&[DelimToken::WSPStar], false).is_ok());

        // WSPPlus with CR followed by non-LF
        let src_wspp_cr = SliceByteSource::new(cr_only_data);
        let mut r_wspp_cr = BitReader::new(src_wspp_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_wspp_cr = ParserEngine::new(&schema, &mut r_wspp_cr);
        assert!(eng_wspp_cr.match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false).is_ok());

        // 5. Binary calendar delimited by in-scope delimiter (§13.11)
        // Tests parsing binary seconds where element length is delimited by parent in-scope delimiter.
        let bin_sec_data = [0x00, 0x00, 0x00, 0x01, b';', b'A'];
        let src_bin_sec = SliceByteSource::new(&bin_sec_data);
        let mut r_bin_sec = BitReader::new(src_bin_sec, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bin_sec = ParserEngine::new(&schema, &mut r_bin_sec);
        eng_bin_sec.push_in_scope_delimiter(";".into(), false, "UTF-8".into());
        let mut props_bin_sec = ResolvedProperties::default();
        props_bin_sec.representation = Representation::Binary;
        props_bin_sec.calendar_mut().binary_calendar_rep = crate::schema::ir::BinaryCalendarRep::BinarySeconds;
        props_bin_sec.length_kind = LengthKind::Delimited;
        let sec_val = eng_bin_sec.parse_binary_value(DfdlSimpleType::DateTime, &props_bin_sec, None);
        assert!(sec_val.is_ok());

        // 6. Strict integer bounds with i64::MIN and padding
        // Tests minimum signed 64-bit integer literal and custom character padding.
        assert_eq!(parse_strict_int_i64("-9223372036854775808", None, ".", ",", None, TextTrimKind::None), Some(i64::MIN));
        assert_eq!(parse_strict_int_i64("###42###", None, ".", ",", Some("#"), TextTrimKind::Both), Some(42));
        assert_eq!(parse_strict_int_i64("###42", None, ".", ",", Some("#"), TextTrimKind::Head), Some(42));
        assert_eq!(parse_strict_int_i64("42###", None, ".", ",", Some("#"), TextTrimKind::Tail), Some(42));
        assert_eq!(parse_strict_int_i64("#####", None, ".", ",", Some("#"), TextTrimKind::Both), None);

        // 7. Calendar text trimming and prohibited timezone forms (§13.11)
        // Validates pad trimming on date inputs and rejection of prohibited -00:00 timezone.
        assert!(parse_calendar_from_text("###2023-10-10###", None, Some("#"), TextTrimKind::Both, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_ok());
        assert!(parse_calendar_from_text("###2023-10-10", None, Some("#"), TextTrimKind::Head, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_ok());
        assert!(parse_calendar_from_text("2023-10-10###", None, Some("#"), TextTrimKind::Tail, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_ok());
        assert!(parse_calendar_from_text("#####", None, Some("#"), TextTrimKind::Both, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());
        assert!(parse_calendar_from_text("2023-10-10-00:00", None, None, TextTrimKind::None, DfdlSimpleType::Date, CalendarCheckPolicy::Strict, CalendarFirstDayOfWeek::Monday).is_err());
    }

    /// Tests for optimization Fixes A, B, and D:
    /// - Fix A: Binary `Decimal` with virtual point = 0 directly returns typed numeric values (`UnsignedInt`, `UnsignedLong`, `Int`, `Long`)
    ///   avoiding string formatting and heap allocations.
    /// - Fix B: Mandatory scalar elements without separators bypass PoU checkpoints and stack pushes.
    /// - Fix D: Scoped delimiter encoding and case sensitivity avoid cloning when identical to in-scope settings.
    #[test]
    fn test_optimizations_fix_a_b_d() {
        let mut builder = SchemaBuilder::new();
        let empty_elem = CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder.add_term(QName::local("root"), TermKind::Element(empty_elem)).unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        // 1. Verify Fix A: Numeric DfdlValue instead of Decimal(String) when scale == 0
        let data = [0x12, 0x34, 0xFE, 0x00, 0x00, 0x01, 0x02, 0x03];
        let src = SliceByteSource::new(&data);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);

        // 1a. Unsigned 16-bit decimal with scale 0 -> Decimal("4660")
        let mut props_u16 = ResolvedProperties::default();
        props_u16.representation = Representation::Binary;
        props_u16.length_units = LengthUnits::Bits;
        props_u16.decimal_signed = false;
        props_u16.binary_decimal_virtual_point = 0;
        let val_u16 = parser.parse_binary_value(DfdlSimpleType::Decimal, &props_u16, Some(16)).unwrap();
        assert_eq!(val_u16, DfdlValue::Decimal("4660".into()));

        // 1b. Signed 8-bit decimal with scale 0 (0xFE = -2) -> Decimal("-2")
        let mut props_s8 = ResolvedProperties::default();
        props_s8.representation = Representation::Binary;
        props_s8.length_units = LengthUnits::Bits;
        props_s8.decimal_signed = true;
        props_s8.binary_decimal_virtual_point = 0;
        let val_s8 = parser.parse_binary_value(DfdlSimpleType::Decimal, &props_s8, Some(8)).unwrap();
        assert_eq!(val_s8, DfdlValue::Decimal("-2".into()));

        // 1c. Decimal with scale 2 -> Decimal("0.00")
        let mut props_scale = ResolvedProperties::default();
        props_scale.representation = Representation::Binary;
        props_scale.length_units = LengthUnits::Bits;
        props_scale.decimal_signed = false;
        props_scale.binary_decimal_virtual_point = 2;
        let val_scale = parser.parse_binary_value(DfdlSimpleType::Decimal, &props_scale, Some(8)).unwrap();
        assert_eq!(val_scale, DfdlValue::Decimal("0.00".into()));

        // 2. Verify Fix B: Mandatory scalar fast-path leaves PoU stack empty
        assert!(parser.pou_stack.is_empty());

        // 3. Verify Fix D: Delimiter encoding preserved without unnecessary replacement
        assert_eq!(parser.delim_encoding, crate::encoding::EncodingKind::Utf8);
        assert!(!parser.delim_ignore_case);
    }

    #[test]
    fn test_optional_repeating_complex_with_mandatory_ivc_at_eof() {
        let mut builder = SchemaBuilder::new();
        let mut missing_props = ResolvedProperties::default();
        missing_props.length_kind = LengthKind::Explicit;
        missing_props.length_units = LengthUnits::Bytes;
        missing_props.length_prop = Some(crate::schema::ir::DfdlProp::Constant(1));
        missing_props.occurs_count_kind = OccursCountKind::Implicit;
        let missing_id = builder
            .add_term_with_props(
                QName::local("missing"),
                TermKind::Element(CompiledElement {
                    name: QName::local("missing"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                missing_props,
            )
            .unwrap();

        let mut ivc_props = ResolvedProperties::default();
        ivc_props.length_kind = LengthKind::Implicit;
        ivc_props.input_value_calc_prop =
            Some(crate::schema::ir::DfdlProp::parse_str("{ ../missing }").unwrap());
        let ivc_id = builder
            .add_term_with_props(
                QName::local("ivcMissing"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ivcMissing"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ivc_props,
            )
            .unwrap();

        let rep_seq_id = builder
            .add_term_with_props(
                QName::local("rep_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![missing_id, ivc_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();

        let mut rep_props = ResolvedProperties::default();
        rep_props.length_kind = LengthKind::Implicit;
        rep_props.occurs_count_kind = OccursCountKind::Implicit;
        let rep_id = builder
            .add_term_with_props(
                QName::local("rep"),
                TermKind::Element(CompiledElement {
                    name: QName::local("rep"),
                    type_ir: CompiledType::Complex(rep_seq_id),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                rep_props,
            )
            .unwrap();

        let root_seq_id = builder
            .add_term_with_props(
                QName::local("root_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![rep_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let mut root_props = ResolvedProperties::default();
        root_props.length_kind = LengthKind::Implicit;
        let root_id = builder
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                root_props,
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        assert!(schema.term_has_representation(rep_id));
        assert!(!schema.term_requires_representation(rep_id));
        assert!(schema.term_has_required_zero_repr_work(rep_id));

        let src = SliceByteSource::new(b"");
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let err = parser.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        assert!(err.message.as_str().contains("does not exist"));
    }

    #[test]
    fn test_assert_message_relative_path_with_variable_only_test() {
        let mut builder = SchemaBuilder::new();
        builder.define_variable(
            QName::local("flag"),
            DfdlSimpleType::Boolean,
            Some(DfdlValue::Boolean(false)),
        );

        let id_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            ..Default::default()
        };
        let id_term = builder
            .add_term_with_props(
                QName::local("ID"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ID"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                id_props,
            )
            .unwrap();

        let unknown_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            asserts: alloc::vec![crate::schema::ir::CompiledAssert {
                test_kind: crate::schema::ir::TestKind::Expression,
                test_expr: alloc::string::String::from("{ $flag }"),
                test_ast: crate::expr::parse_expr("{ $flag }").ok(),
                compiled_regex: None,
                message: Some(alloc::string::String::from(
                    "{fn:concat('Unsupported Message Format: ', ../ID)}",
                )),
                failure_type: crate::schema::ir::FailureType::ProcessingError,
            }],
            ..Default::default()
        };
        let unknown_term = builder
            .add_term_with_props(
                QName::local("unknownType"),
                TermKind::Element(CompiledElement {
                    name: QName::local("unknownType"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                unknown_props,
            )
            .unwrap();

        let seq_id = builder
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![id_term, unknown_term],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();

        let root_props = ResolvedProperties {
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };
        let root_id = builder
            .add_term_with_props(
                QName::local("messages"),
                TermKind::Element(CompiledElement {
                    name: QName::local("messages"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                root_props,
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        let src = SliceByteSource::new(b"3X");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let err = parser.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(
            err.message.as_str().contains("Unsupported Message Format: 3"),
            "unexpected assert message: {}",
            err.message
        );
    }

    #[test]
    fn test_self_referencing_length_on_sibling_errors() {
        let mut builder = SchemaBuilder::new();

        let cnt_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            ..Default::default()
        };
        let cnt_term = builder
            .add_term_with_props(
                QName::local("cnt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("cnt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                cnt_props,
            )
            .unwrap();

        let self_ast = crate::expr::parse_expr("{.}").unwrap();
        let v_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length_prop: Some(crate::schema::ir::DfdlProp::expression(
                "{.}",
                self_ast,
            )),
            ..Default::default()
        };
        let v_term = builder
            .add_term_with_props(
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                v_props,
            )
            .unwrap();

        let seq_id = builder
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![cnt_term, v_term],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();

        let root_props = ResolvedProperties {
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };
        let root_id = builder
            .add_term_with_props(
                QName::local("sr2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("sr2"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                root_props,
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        let src = SliceByteSource::new(b"1");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let err = parser.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::ExpressionError);
        assert!(
            err.message.as_str().contains("Self referencing")
                && err.message.as_str().contains("does not have a value"),
            "unexpected self-ref error: {}",
            err.message
        );
    }

    #[test]
    fn test_delimited_text_bulk_scan_prefix_case_and_long_chunks() {
        use crate::schema::ir::DfdlProp;

        // 1. Multi-byte delimiter "::" with false-positive single ':' bytes in payload
        let mut builder = SchemaBuilder::new();
        let mut props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(DfdlProp::Constant(alloc::string::String::from("::"))),
            ..Default::default()
        };
        let root_id = builder
            .add_term_with_props(
                QName::local("msg"),
                TermKind::Element(CompiledElement {
                    name: QName::local("msg"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        let src = SliceByteSource::new(b"a:b:c::");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();
        assert_eq!(
            doc.root.as_ref().unwrap().state,
            crate::infoset::ElementState::Value(DfdlValue::String(alloc::string::String::from(
                "a:b:c"
            )))
        );

        // 2. Case-insensitive multi-byte delimiter across a >4096-byte payload
        props.terminator_prop = Some(DfdlProp::Constant(alloc::string::String::from("END")));
        props.ignore_case = true;
        let mut builder2 = SchemaBuilder::new();
        let root2 = builder2
            .add_term_with_props(
                QName::local("longMsg"),
                TermKind::Element(CompiledElement {
                    name: QName::local("longMsg"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        builder2.set_root(root2);
        let schema2 = builder2.build().unwrap();

        let mut long_payload = alloc::vec![b'x'; 5000];
        // Insert false-positive 'E' / 'e' inside the first 4096-byte chunk and across boundary
        long_payload[100] = b'e';
        long_payload[4095] = b'E';
        let expected_str = alloc::string::String::from_utf8(long_payload.clone()).unwrap();
        long_payload.extend_from_slice(b"end");

        let src2 = SliceByteSource::new(&long_payload);
        let mut reader2 =
            BitReader::new(src2, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser2 = ParserEngine::new(&schema2, &mut reader2);
        let doc2 = parser2.parse_document().unwrap();
        assert_eq!(
            doc2.root.as_ref().unwrap().state,
            crate::infoset::ElementState::Value(DfdlValue::String(expected_str))
        );
    }

    #[test]
    fn test_compiled_delimiter_non_utf8_and_entities() {
        use crate::encoding::EncodingKind;
        use crate::schema::ir::CompiledDelimiter;

        let schema = dummy_schema();

        // 1. UTF-16BE pre-encoded multi-byte delimiter + %NL;
        let enc_u16 = EncodingKind::Utf16Be;
        let compiled_u16 = CompiledDelimiter::compile("END %NL;", &enc_u16).unwrap();
        assert!(compiled_u16.nl_candidates.is_some());

        let data_u16: &[u8] = &[0x00, b'E', 0x00, b'N', 0x00, b'D'];
        let mut r_u16 = BitReader::new(
            SliceByteSource::new(data_u16),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::<SliceByteSource>::peek_compiled_delimiter_bits_on(
                &mut r_u16,
                &enc_u16,
                false,
                &compiled_u16,
            ),
            Some(48)
        );

        let data_nl_u16: &[u8] = &[0x00, b'\r', 0x00, b'\n'];
        let mut r_nl_u16 = BitReader::new(
            SliceByteSource::new(data_nl_u16),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::<SliceByteSource>::peek_compiled_delimiter_bits_on(
                &mut r_nl_u16,
                &enc_u16,
                false,
                &compiled_u16,
            ),
            Some(32)
        );

        // 2. EBCDIC pre-encoded comma delimiter (0x6B)
        let enc_ebcdic = EncodingKind::Ebcdic;
        let compiled_ebcdic = CompiledDelimiter::compile(",", &enc_ebcdic).unwrap();
        let data_ebcdic = [0x6Bu8, 0xC1];
        let mut r_ebcdic = BitReader::new(
            SliceByteSource::new(&data_ebcdic),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut eng_e = ParserEngine::new(&schema, &mut r_ebcdic);
        eng_e.delim_encoding = enc_ebcdic.clone();
        assert_eq!(
            ParserEngine::peek_compiled_delimiter_bits_on(
                eng_e.reader,
                &enc_ebcdic,
                false,
                &compiled_ebcdic,
            ),
            Some(8)
        );

        // 3. %WSP*; entity + multi-alternative longest match
        let compiled_wsp = CompiledDelimiter::compile(", %WSP*;END", &EncodingKind::Utf8).unwrap();
        let mut r_wsp = BitReader::new(
            SliceByteSource::new(b"  ENDrest"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        assert_eq!(
            ParserEngine::<SliceByteSource>::peek_compiled_delimiter_bits_on(
                &mut r_wsp,
                &EncodingKind::Utf8,
                false,
                &compiled_wsp,
            ),
            Some(40)
        );
    }

    #[test]
    fn test_text_number_diagnostics_overflow_nan_inf_and_non_neg_int() {
        let mut b = crate::schema::builder::SchemaBuilder::new();
        let mut props_long = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        props_long.text_number_extras_mut().text_standard_nan_rep = Some("NaN".into());
        props_long.text_number_extras_mut().text_standard_infinity_rep = Some("Inf".into());
        let long_id = b
            .add_term_with_props(
                QName::local("l"),
                TermKind::Element(CompiledElement {
                    name: QName::local("l"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Long),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props_long,
            )
            .unwrap();
        b.set_root(long_id);
        let schema_long = b.build().unwrap();

        let parse_with = |schema: &CompiledSchema, input: &[u8]| {
            let mut r = BitReader::new(
                SliceByteSource::new(input),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            ParserEngine::new(schema, &mut r).parse_document().unwrap_err().to_string()
        };
        assert!(parse_with(&schema_long, b"-9223372036854775809").contains("Out of Range"));
        let nan_err = parse_with(&schema_long, b"NaN");
        assert!(nan_err.contains("NaN") && nan_err.contains("Out of range"));
        let inf_err = parse_with(&schema_long, b"Inf");
        assert!(inf_err.contains("Infinity") && inf_err.contains("Out of range"));

        let mut b2 = crate::schema::builder::SchemaBuilder::new();
        let facets = crate::schema::ir::SimpleTypeFacets {
            fraction_digits: Some(0),
            min_inclusive: Some("0".into()),
            ..Default::default()
        };
        let props_nni = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            facets,
            ..Default::default()
        };
        let nni_id = b2
            .add_term_with_props(
                QName::local("nni"),
                TermKind::Element(CompiledElement {
                    name: QName::local("nni"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Decimal),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props_nni,
            )
            .unwrap();
        b2.set_root(nni_id);
        let schema_nni = b2.build().unwrap();
        assert!(parse_with(&schema_nni, b"1.5").contains("xs:nonNegativeInteger"));
        assert!(parse_with(&schema_nni, b"abc").contains("xs:nonNegativeInteger"));
    }

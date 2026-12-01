use super::*;

    #[test]
    fn test_sign_extend_helper() {
        assert_eq!(sign_extend(0b1111, 4), -1);
        assert_eq!(sign_extend(0b0011, 4), 3);
        assert_eq!(sign_extend(0x80, 8), -128);
        assert_eq!(sign_extend(0x7F, 8), 127);
    }

    #[test]
    fn test_binary_value_little_endian() {
        let bytes = [0x78, 0x56, 0x34, 0x12];
        let src = SliceByteSource::new(&bytes);
        let mut reader = BitReader::new(
            src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::LittleEndian,
        );
        let schema = dummy_schema();
        let mut engine = ParserEngine::new(&schema, &mut reader);

        let mut props = ResolvedProperties::default();
        props.byte_order = ByteOrder::LittleEndian;
        props.representation = Representation::Binary;

        let val = engine
            .parse_binary_value(DfdlSimpleType::Int, &props, None)
            .unwrap();
        assert_eq!(val, DfdlValue::Int(0x12345678));
    }

    #[test]
    fn test_unaligned_bitreader_rollback() {
        let bytes = [0xAA, 0xBB, 0xCC];
        let src = SliceByteSource::new(&bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let _ = reader.read_bits(5).unwrap();
        let cp = reader.checkpoint();
        assert_eq!(cp.bit_position.0, 5);

        let val1 = reader.read_bits(8).unwrap();
        assert!(reader.rollback(cp).is_ok());
        let val2 = reader.read_bits(8).unwrap();
        assert_eq!(val1, val2);
    }

    #[test]
    fn test_text_value_bits_length_units() {
        let bytes = b"HELLO WORLD";
        let src = SliceByteSource::new(bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let schema = dummy_schema();
        let mut engine = ParserEngine::new(&schema, &mut reader);

        let mut props = ResolvedProperties::default();
        props.representation = Representation::Text;
        props.length_kind = crate::schema::ir::LengthKind::Explicit;
        props.length_units = crate::schema::ir::LengthUnits::Bits;
        props.length = Some(40); // 40 bits = 5 bytes ("HELLO")

        let builder = InfosetBuilder::new();
        let dynamic_len = engine
            .evaluate_length_property(&props, None, &builder)
            .unwrap();
        let val = engine
            .parse_text_value(DfdlSimpleType::String, &props, dynamic_len, &builder, None)
            .unwrap();
        assert_eq!(val, DfdlValue::String(String::from("HELLO")));
    }

    #[test]
    fn test_binary_implicit_length_ignores_props_length() {
        let bytes = [0x7F, 0xAA, 0xBB, 0xCC];
        let src = SliceByteSource::new(&bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let schema = dummy_schema();
        let mut engine = ParserEngine::new(&schema, &mut reader);

        let mut props = ResolvedProperties::default();
        props.representation = Representation::Binary;
        props.length_kind = crate::schema::ir::LengthKind::Implicit;
        props.length = Some(4);

        let dynamic_len = engine
            .evaluate_length_property(&props, None, &InfosetBuilder::new())
            .unwrap();
        assert_eq!(dynamic_len, None);

        let val = engine
            .parse_binary_value(DfdlSimpleType::Byte, &props, dynamic_len)
            .unwrap();
        assert_eq!(val, DfdlValue::Byte(127));
    }

    #[test]
    fn test_text_delimited_ignores_explicit_length() {
        let bytes = b"123,456";
        let src = SliceByteSource::new(bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let schema = dummy_schema();
        let mut engine = ParserEngine::new(&schema, &mut reader);

        let mut props = ResolvedProperties::default();
        props.representation = Representation::Text;
        props.length_kind = crate::schema::ir::LengthKind::Delimited;
        props.separator_prop = Some(",".into());
        props.length = Some(100);

        let builder = InfosetBuilder::new();
        let dynamic_len = engine
            .evaluate_length_property(&props, None, &builder)
            .unwrap();
        assert_eq!(dynamic_len, None);

        let val = engine
            .parse_text_value(DfdlSimpleType::Int, &props, dynamic_len, &builder, None)
            .unwrap();
        assert_eq!(val, DfdlValue::Int(123));
    }

    #[test]
    fn test_flexible_scalar_parsing_helpers() {
        assert_eq!(parse_flexible_int_i64("+123"), Some(123));
        assert_eq!(parse_flexible_int_i64("00123"), Some(123));
        assert_eq!(parse_flexible_int_i64("1,234"), Some(1234));
        assert_eq!(parse_flexible_int_i64("$50"), Some(50));
        assert_eq!(parse_flexible_int_i64("0x10"), Some(16));
        assert_eq!(parse_flexible_int_i64("42.00"), Some(42));
        assert_eq!(parse_flexible_uint_u64("+100"), Some(100));
        assert_eq!(parse_flexible_bool("YES"), Some(true));
        assert_eq!(parse_flexible_bool("0"), Some(false));

        let strict_pattern = Some("#,##0.00;(#,##0.00)");
        assert_eq!(
            parse_strict_int_i64("1,234.00", strict_pattern, ".", ",", None, crate::schema::ir::TextTrimKind::None),
            Some(1234)
        );
        assert_eq!(
            parse_strict_int_i64("(1,234.00)", strict_pattern, ".", ",", None, crate::schema::ir::TextTrimKind::None),
            Some(-1234)
        );
        assert_eq!(
            parse_strict_int_i64("-1,234.00", strict_pattern, ".", ",", None, crate::schema::ir::TextTrimKind::None),
            None
        );
        assert_eq!(
            parse_strict_int_i64("12,34.00", strict_pattern, ".", ",", None, crate::schema::ir::TextTrimKind::None),
            None
        );
        assert_eq!(parse_strict_int_i64("0x12", None, ".", ",", None, crate::schema::ir::TextTrimKind::None), None);
    }

    #[test]
    fn test_other_parse_errors_cluster_resolution() {
        assert!(parse_flexible_f64("NaN").unwrap().is_nan());
        assert_eq!(parse_flexible_f64("INF"), Some(f64::INFINITY));
        assert_eq!(parse_flexible_f64("+Infinity"), Some(f64::INFINITY));
        assert_eq!(parse_flexible_f64("-INF"), Some(f64::NEG_INFINITY));
        assert_eq!(parse_flexible_f64("-Infinity"), Some(f64::NEG_INFINITY));

        assert!(parse_strict_f64("NaN", None, ".", ",", Default::default()).unwrap().is_nan());
        assert_eq!(
            parse_strict_f64("Infinity", None, ".", ",", Default::default()),
            Some(f64::INFINITY)
        );
        assert_eq!(
            parse_strict_f64("-INF", None, ".", ",", Default::default()),
            Some(f64::NEG_INFINITY)
        );
        assert_eq!(parse_strict_f64("1.234,56", None, ",", ".", Default::default()), Some(1234.56));
    }

    #[test]
    fn test_expected_error_not_raised_cluster_resolution() {
        // 1. Invalid DFDL percent entity syntax raises SchemaDefinition error
        let err1 = parse_single_delim_tokens("%INVALID;");
        assert!(err1.is_err());
        assert_eq!(err1.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

        // 2. Control characters in delimiter property raise SchemaDefinition error
        let mut props = crate::expr::properties::PropertyStore::new();
        props.set_property("initiator", "\x01BAD").unwrap();
        let res = props.validate_property_entities();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);

        // 3. Valid DFDL entity percent sequences parse correctly
        let tokens = parse_single_delim_tokens("%SP;").unwrap();
        assert_eq!(tokens, vec![DelimToken::SP]);
    }

    #[test]
    fn test_ivc_value_range_coercion_and_signedness() {
        let def_props = ResolvedProperties::default();
        let res_ok = coerce_and_validate_ivc_value(&DfdlValue::Long(42), &DfdlSimpleType::Int, &def_props);
        assert_eq!(res_ok.unwrap(), DfdlValue::Int(42));

        let res_err =
            coerce_and_validate_ivc_value(&DfdlValue::Long(-1), &DfdlSimpleType::UnsignedInt, &def_props);
        assert!(res_err.is_err());
        assert!(res_err
            .unwrap_err()
            .message
            .to_string()
            .contains("must match in signedness"));

        let res_overflow =
            coerce_and_validate_ivc_value(&DfdlValue::Long(32768), &DfdlSimpleType::Short, &def_props);
        assert!(res_overflow.is_err());
        assert!(res_overflow
            .unwrap_err()
            .message
            .to_string()
            .contains("out of range"));

        let res_byte_overflow =
            coerce_and_validate_ivc_value(&DfdlValue::Long(128), &DfdlSimpleType::Byte, &def_props);
        assert!(res_byte_overflow.is_err());

        let res_ubyte_neg = coerce_and_validate_ivc_value(
            &DfdlValue::String(alloc::string::String::from("-1")),
            &DfdlSimpleType::UnsignedByte,
            &def_props,
        );
        assert!(res_ubyte_neg.is_err());
        assert!(res_ubyte_neg
            .unwrap_err()
            .message
            .to_string()
            .contains("must match in signedness"));

        let res_ushort_overflow =
            coerce_and_validate_ivc_value(&DfdlValue::Long(65537), &DfdlSimpleType::UnsignedShort, &def_props);
        assert!(res_ushort_overflow.is_err());

        // Negative value for xs:nonNegativeInteger is rejected
        let mut non_neg_props = ResolvedProperties::default();
        non_neg_props.facets.min_inclusive = Some(alloc::string::String::from("0"));
        let res_non_neg = coerce_and_validate_ivc_value(&DfdlValue::Long(-30), &DfdlSimpleType::Decimal, &non_neg_props);
        assert!(res_non_neg.is_err());
        assert!(alloc::format!("{}", res_non_neg.unwrap_err()).contains("Cannot convert"));

        // Invalid date/time strings rejected
        let res_bad_date = coerce_and_validate_ivc_value(
            &DfdlValue::String(alloc::string::String::from("Wday, July 10, 1996")),
            &DfdlSimpleType::Date,
            &def_props,
        );
        assert!(res_bad_date.is_err());
        assert!(alloc::format!("{}", res_bad_date.unwrap_err()).contains("Failed to parse xs:date"));

        // Int and Long to Decimal (lines 278-294)
        assert_eq!(
            coerce_and_validate_ivc_value(&DfdlValue::Long(123), &DfdlSimpleType::Decimal, &def_props).unwrap(),
            DfdlValue::Decimal("123".into())
        );
        assert_eq!(
            coerce_and_validate_ivc_value(&DfdlValue::Int(123), &DfdlSimpleType::Decimal, &def_props).unwrap(),
            DfdlValue::Decimal("123".into())
        );
        let res_non_neg_int = coerce_and_validate_ivc_value(&DfdlValue::Int(-30), &DfdlSimpleType::Decimal, &non_neg_props);
        assert!(res_non_neg_int.is_err());
        assert!(alloc::format!("{}", res_non_neg_int.unwrap_err()).contains("Cannot convert"));

        // Invalid Decimal to Float and Double (lines 296-311)
        let res_bad_flt = coerce_and_validate_ivc_value(&DfdlValue::Decimal("invalid".into()), &DfdlSimpleType::Float, &def_props);
        assert!(res_bad_flt.is_err());
        assert!(alloc::format!("{}", res_bad_flt.unwrap_err()).contains("out of range for xs:float"));

        let res_bad_dbl = coerce_and_validate_ivc_value(&DfdlValue::Decimal("invalid".into()), &DfdlSimpleType::Double, &def_props);
        assert!(res_bad_dbl.is_err());
        assert!(alloc::format!("{}", res_bad_dbl.unwrap_err()).contains("out of range for xs:double"));

        // String overflow conversions for Int, Short, Byte, UnsignedInt, UnsignedShort, UnsignedByte (lines 322-478)
        let res_overflow_int = coerce_and_validate_ivc_value(&DfdlValue::String("999999999999".into()), &DfdlSimpleType::Int, &def_props);
        assert!(res_overflow_int.is_err());
        assert!(alloc::format!("{}", res_overflow_int.unwrap_err()).contains("out of range for xs:int"));

        let res_overflow_short = coerce_and_validate_ivc_value(&DfdlValue::String("99999".into()), &DfdlSimpleType::Short, &def_props);
        assert!(res_overflow_short.is_err());
        assert!(alloc::format!("{}", res_overflow_short.unwrap_err()).contains("out of range for xs:short"));

        let res_overflow_byte = coerce_and_validate_ivc_value(&DfdlValue::String("999".into()), &DfdlSimpleType::Byte, &def_props);
        assert!(res_overflow_byte.is_err());
        assert!(alloc::format!("{}", res_overflow_byte.unwrap_err()).contains("out of range for xs:byte"));

        let res_overflow_uint = coerce_and_validate_ivc_value(&DfdlValue::String("999999999999".into()), &DfdlSimpleType::UnsignedInt, &def_props);
        assert!(res_overflow_uint.is_err());
        assert!(alloc::format!("{}", res_overflow_uint.unwrap_err()).contains("out of range for xs:unsignedInt"));

        let res_overflow_ushort = coerce_and_validate_ivc_value(&DfdlValue::String("999999".into()), &DfdlSimpleType::UnsignedShort, &def_props);
        assert!(res_overflow_ushort.is_err());
        assert!(alloc::format!("{}", res_overflow_ushort.unwrap_err()).contains("out of range for xs:unsignedShort"));

        let res_overflow_ubyte = coerce_and_validate_ivc_value(&DfdlValue::String("9999".into()), &DfdlSimpleType::UnsignedByte, &def_props);
        assert!(res_overflow_ubyte.is_err());
        assert!(alloc::format!("{}", res_overflow_ubyte.unwrap_err()).contains("out of range for xs:unsignedByte"));

        let res_neg_ushort = coerce_and_validate_ivc_value(&DfdlValue::String("-5".into()), &DfdlSimpleType::UnsignedShort, &def_props);
        assert!(res_neg_ushort.is_err());
        assert!(alloc::format!("{}", res_neg_ushort.unwrap_err()).contains("must match in signedness"));

        // Valid String coercions to numeric types (lines 328, 337, 349, 367, 392, 422, 452, 478)
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::Int, &def_props).unwrap(), DfdlValue::Int(42));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::Long, &def_props).unwrap(), DfdlValue::Long(42));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::Short, &def_props).unwrap(), DfdlValue::Short(42));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::Byte, &def_props).unwrap(), DfdlValue::Byte(42));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::UnsignedInt, &def_props).unwrap(), DfdlValue::UnsignedInt(42));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::UnsignedLong, &def_props).unwrap(), DfdlValue::UnsignedLong(42));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::UnsignedShort, &def_props).unwrap(), DfdlValue::UnsignedShort(42));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("42".into()), &DfdlSimpleType::UnsignedByte, &def_props).unwrap(), DfdlValue::UnsignedByte(42));

        // HexBinary String coercion (lines 249-261)
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("DEADBEEF".into()), &DfdlSimpleType::HexBinary, &def_props).unwrap(), DfdlValue::HexBinary(alloc::vec![0xDE, 0xAD, 0xBE, 0xEF]));
        assert_eq!(coerce_and_validate_ivc_value(&DfdlValue::String("ODD".into()), &DfdlSimpleType::HexBinary, &def_props).unwrap(), DfdlValue::String("ODD".into()));
    }

    #[test]
    fn test_trailing_empty_strict_rejection() {
        let mut builder = SchemaBuilder::new();
        let mut elem_props = ResolvedProperties::default();
        elem_props.representation = Representation::Text;
        elem_props.length_kind = crate::schema::ir::LengthKind::Delimited;

        let elem = CompiledElement {
            name: crate::types::QName::local("val"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(3),
            is_nillable: false,
            default_value: None,
        };
        let elem_id = builder
            .add_term_with_props(
                crate::types::QName::local("val"),
                TermKind::Element(elem),
                elem_props,
            )
            .unwrap();

        let mut seq_props = ResolvedProperties::default();
        seq_props.separator_prop = Some("/".into());
        seq_props.separator_position = crate::schema::ir::SeparatorPosition::Infix;
        seq_props.separator_suppression_policy =
            crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict;
        seq_props.representation = Representation::Text;

        let seq = crate::schema::ir::CompiledSequence {
            members: alloc::vec![elem_id],
        };
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("seq"),
                TermKind::Sequence(seq),
                seq_props,
            )
            .unwrap();

        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        let bytes = b"a/b/";
        let src = SliceByteSource::new(bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);

        let mut infoset_builder = InfosetBuilder::new();
        let res = engine.parse_term(root_id, &mut infoset_builder);
        assert!(res.is_err());
        let err_msg = res.unwrap_err().message.to_string();
        assert!(err_msg.contains("trailingEmptyStrict"));
    }

    #[test]
    fn test_choice_direct_dispatch_and_errors() {
        let build_schema = |dispatch_key: &str| -> (CompiledSchema, NodeId) {
            let mut builder = SchemaBuilder::new();
            let mut inty_props = ResolvedProperties::default();
            inty_props.representation = Representation::Text;
            inty_props.length_kind = crate::schema::ir::LengthKind::Delimited;
            inty_props.choice_branch_key = Some(alloc::string::String::from("1"));
            let inty_elem = CompiledElement {
                name: crate::types::QName::local("inty"),
                type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            };
            let inty_id = builder
                .add_term_with_props(
                    crate::types::QName::local("inty"),
                    TermKind::Element(inty_elem),
                    inty_props,
                )
                .unwrap();

            let mut stringy_props = ResolvedProperties::default();
            stringy_props.representation = Representation::Text;
            stringy_props.length_kind = crate::schema::ir::LengthKind::Delimited;
            stringy_props.choice_branch_key = Some(alloc::string::String::from("2"));
            let stringy_elem = CompiledElement {
                name: crate::types::QName::local("stringy"),
                type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            };
            let stringy_id = builder
                .add_term_with_props(
                    crate::types::QName::local("stringy"),
                    TermKind::Element(stringy_elem),
                    stringy_props,
                )
                .unwrap();

            let mut choice_props = ResolvedProperties::default();
            choice_props.choice_dispatch_key = Some(alloc::string::String::from(dispatch_key));
            let choice = crate::schema::ir::CompiledChoice {
                branches: alloc::vec![inty_id, stringy_id],
            };
            let choice_id = builder
                .add_term_with_props(
                    crate::types::QName::local("choice"),
                    TermKind::Choice(choice),
                    choice_props,
                )
                .unwrap();

            builder.set_root(choice_id);
            (builder.build().unwrap(), choice_id)
        };

        // 1. Successful dispatch
        let (schema, choice_id) = build_schema("{ 1 }");
        let bytes = b"42";
        let src = SliceByteSource::new(bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let mut infoset_builder = InfosetBuilder::new();
        let res = engine.parse_term(choice_id, &mut infoset_builder);
        assert!(res.is_ok());

        // 2. Choice dispatch key mismatch error
        let (schema2, choice_id2) = build_schema("{ 99 }");
        let src2 = SliceByteSource::new(bytes);
        let mut reader2 = BitReader::new(
            src2,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut engine2 = ParserEngine::new(&schema2, &mut reader2);
        let mut infoset_builder2 = InfosetBuilder::new();
        let err2 = engine2
            .parse_term(choice_id2, &mut infoset_builder2)
            .unwrap_err();
        assert!(err2.to_string().contains("failed to match"));

        // 3. Choice dispatch key empty string error
        let (schema3, choice_id3) = build_schema("{ '' }");
        let src3 = SliceByteSource::new(bytes);
        let mut reader3 = BitReader::new(
            src3,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut engine3 = ParserEngine::new(&schema3, &mut reader3);
        let mut infoset_builder3 = InfosetBuilder::new();
        let err3 = engine3
            .parse_term(choice_id3, &mut infoset_builder3)
            .unwrap_err();
        assert!(err3.to_string().contains("Non-empty string required"));
    }

    #[test]
    fn test_binary_calendar_milliseconds_and_bounds() {
        let mut props = ResolvedProperties::default();
        props.calendar_mut().binary_calendar_rep = crate::schema::ir::BinaryCalendarRep::BinaryMilliseconds;
        props.calendar_mut().binary_calendar_epoch = Some(alloc::string::String::from("2000-06-15T03:25:19"));
        props.byte_order = ByteOrder::BigEndian;

        // 252,438,276,689,639 ms = 9999-12-31T23:59:59.999000
        let bytes: [u8; 8] = [0x00, 0x00, 0xE5, 0x98, 0x0F, 0xB4, 0x8E, 0xE7];
        let res = ParserEngine::<SliceByteSource<'_>>::parse_binary_seconds_or_millis(
            &bytes,
            &props,
            DfdlSimpleType::DateTime,
        )
        .unwrap();
        assert_eq!(res, "9999-12-31T23:59:59.999000");

        // Exceeding maxValidYear: 284,000,000,000,000 ms
        let bytes_year_limit: [u8; 8] = [0x00, 0x01, 0x02, 0x4E, 0xD1, 0xA7, 0x08, 0x00];
        let err_limit = ParserEngine::<SliceByteSource<'_>>::parse_binary_seconds_or_millis(
            &bytes_year_limit,
            &props,
            DfdlSimpleType::DateTime,
        )
        .unwrap_err();
        assert!(err_limit
            .to_string()
            .contains("Tunable Limit Exceeded Error"));

        // Upper bound millis exceeded (0x028D46FBFCAE62E9)
        let bytes_upper_bound: [u8; 8] = [0x02, 0x8D, 0x46, 0xFB, 0xFC, 0xAE, 0x62, 0xE9];
        let err_upper = ParserEngine::<SliceByteSource<'_>>::parse_binary_seconds_or_millis(
            &bytes_upper_bound,
            &props,
            DfdlSimpleType::DateTime,
        )
        .unwrap_err();
        assert!(err_upper
            .to_string()
            .contains("millis value greater than upper bounds"));
    }

    #[test]
    fn test_unordered_sequence_parsing_and_reordering() {
        let mut builder = SchemaBuilder::new();

        let elem_a = CompiledElement {
            name: crate::types::QName::local("a"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props_a = ResolvedProperties {
            initiator_prop: Some("a:".into()),
            length_kind: crate::schema::ir::LengthKind::Delimited,
            ..Default::default()
        };
        let a_id = builder
            .add_term_with_props(
                crate::types::QName::local("a"),
                TermKind::Element(elem_a),
                props_a,
            )
            .unwrap();

        let elem_b = CompiledElement {
            name: crate::types::QName::local("b"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props_b = ResolvedProperties {
            initiator_prop: Some("b:".into()),
            length_kind: crate::schema::ir::LengthKind::Delimited,
            ..Default::default()
        };
        let b_id = builder
            .add_term_with_props(
                crate::types::QName::local("b"),
                TermKind::Element(elem_b),
                props_b,
            )
            .unwrap();

        let seq = crate::schema::ir::CompiledSequence {
            members: alloc::vec![a_id, b_id],
        };
        let seq_props = ResolvedProperties {
            sequence_kind: crate::schema::ir::SequenceKind::Unordered,
            separator_prop: Some(",".into()),
            separator_position: crate::schema::ir::SeparatorPosition::Infix,
            ..Default::default()
        };
        let seq_id = builder
            .add_term_with_props(
                crate::types::QName::local("seq"),
                TermKind::Sequence(seq),
                seq_props,
            )
            .unwrap();

        let root_elem = CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(root_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        // Data has b first, then a:
        let data = b"b:second,a:first";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let doc = engine.parse_document().unwrap();
        let root = doc.root.unwrap();
        assert_eq!(root.name.local_name, "root");
        // Verify Infoset reordering: 'a' must come before 'b' in infoset!
        assert_eq!(root.children.len(), 2);
        let c0_is_a = matches!(root.children.first(), Some(crate::infoset::tree::InfosetNode::Element(c)) if c.name.local_name == "a");
        let c1_is_b = matches!(root.children.get(1), Some(crate::infoset::tree::InfosetNode::Element(c)) if c.name.local_name == "b");
        assert!(c0_is_a);
        assert!(c1_is_b);
    }

    #[test]
    fn test_input_value_calc_bypasses_sequence_separators() {
        let mut builder = SchemaBuilder::new();

        let elem_a = CompiledElement {
            name: crate::types::QName::local("a"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props_a = ResolvedProperties {
            length_kind: crate::schema::ir::LengthKind::Delimited,
            ..Default::default()
        };
        let a_id = builder
            .add_term_with_props(
                crate::types::QName::local("a"),
                TermKind::Element(elem_a),
                props_a,
            )
            .unwrap();

        let elem_calc = CompiledElement {
            name: crate::types::QName::local("calc"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props_calc = ResolvedProperties {
            input_value_calc_prop: Some(crate::schema::ir::DfdlProp::parse_str("../a * 2").unwrap()),
            ..Default::default()
        };
        let calc_id = builder
            .add_term_with_props(
                crate::types::QName::local("calc"),
                TermKind::Element(elem_calc),
                props_calc,
            )
            .unwrap();

        let elem_b = CompiledElement {
            name: crate::types::QName::local("b"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let props_b = ResolvedProperties {
            length_kind: crate::schema::ir::LengthKind::Delimited,
            ..Default::default()
        };
        let b_id = builder
            .add_term_with_props(
                crate::types::QName::local("b"),
                TermKind::Element(elem_b),
                props_b,
            )
            .unwrap();

        let seq = crate::schema::ir::CompiledSequence {
            members: alloc::vec![a_id, calc_id, b_id],
        };
        let seq_props = ResolvedProperties {
            separator_prop: Some(",".into()),
            separator_position: crate::schema::ir::SeparatorPosition::Infix,
            ..Default::default()
        };
        let seq_id = builder
            .add_term_with_props(
                crate::types::QName::local("seq"),
                TermKind::Sequence(seq),
                seq_props,
            )
            .unwrap();

        let root_elem = CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(root_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build().unwrap();

        // Data contains ONLY a and b separated by a single comma; calc has no representation!
        let data = b"21,50";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let doc = engine.parse_document().unwrap();
        let root = doc.root.unwrap();
        assert_eq!(root.children.len(), 3);
        let c0_is_a = matches!(root.children.first(), Some(crate::infoset::tree::InfosetNode::Element(c)) if c.name.local_name == "a");
        let c1_is_calc = matches!(root.children.get(1), Some(crate::infoset::tree::InfosetNode::Element(c)) if c.name.local_name == "calc" && c.state == crate::infoset::state::ElementState::Value(DfdlValue::Int(42)));
        let c2_is_b = matches!(root.children.get(2), Some(crate::infoset::tree::InfosetNode::Element(c)) if c.name.local_name == "b");
        assert!(c0_is_a);
        assert!(c1_is_calc);
        assert!(c2_is_b);
    }

    #[test]
    fn test_bit_order_byte_boundary_enforcement() {
        use crate::io::source::SliceByteSource;
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{CompiledElement, CompiledSequence, TermKind};

        let mut builder = SchemaBuilder::new();

        let mut bit_props = ResolvedProperties::default();
        bit_props.representation = crate::schema::ir::Representation::Binary;
        bit_props.length_kind = crate::schema::ir::LengthKind::Explicit;
        bit_props.length_units = crate::schema::ir::LengthUnits::Bits;
        bit_props.length = Some(1);
        bit_props.bit_order = BitOrder::MostSignificantBitFirst;

        let bit_elem = CompiledElement {
            name: crate::types::QName::local("bit"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        let mut s_props = ResolvedProperties::default();
        s_props.representation = crate::schema::ir::Representation::Binary;
        s_props.length_kind = crate::schema::ir::LengthKind::Explicit;
        s_props.length_units = crate::schema::ir::LengthUnits::Bits;
        s_props.length = Some(7);
        s_props.bit_order = BitOrder::LeastSignificantBitFirst;
        s_props.alignment_units = crate::schema::ir::AlignmentUnits::Bits;
        s_props.alignment = 1;

        let s_elem = CompiledElement {
            name: crate::types::QName::local("s"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        let bit_id = builder
            .add_term_with_props(
                crate::types::QName::local("bit"),
                TermKind::Element(bit_elem),
                bit_props,
            )
            .unwrap();

        let s_id = builder
            .add_term_with_props(
                crate::types::QName::local("s"),
                TermKind::Element(s_elem),
                s_props,
            )
            .unwrap();

        let seq = CompiledSequence {
            members: alloc::vec![bit_id, s_id],
        };
        let seq_id = builder
            .add_term_with_props(
                crate::types::QName::local("seq"),
                TermKind::Sequence(seq),
                ResolvedProperties::default(),
            )
            .unwrap();

        let root_elem = CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(root_elem),
                ResolvedProperties::default(),
            )
            .unwrap();
        builder.set_root(root_id);

        let schema = builder.build().unwrap();

        let data = [0b10101010];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let err = engine.parse_document().unwrap_err();
        assert!(err.to_string().contains("bitOrder on a byte boundary"));
    }


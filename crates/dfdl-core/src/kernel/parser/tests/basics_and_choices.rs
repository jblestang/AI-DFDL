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
        let res_non_neg = coerce_and_validate_ivc_value(&DfdlValue::Long(-30), &DfdlSimpleType::NonNegativeInteger, &non_neg_props);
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
        let res_non_neg_int = coerce_and_validate_ivc_value(&DfdlValue::Int(-30), &DfdlSimpleType::NonNegativeInteger, &non_neg_props);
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
        assert!(coerce_and_validate_ivc_value(&DfdlValue::String("ODD".into()), &DfdlSimpleType::HexBinary, &def_props).is_err());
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

        let doc_id = builder
            .add_term(
                crate::types::QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: crate::types::QName::local("doc"),
                    type_ir: crate::schema::ir::CompiledType::Complex(root_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        builder.set_root(doc_id);
        let schema = builder.build_semantic().unwrap();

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
        let build_schema = |dispatch_key: &str| -> (crate::schema::semantic::SemanticSchema, NodeId) {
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

            let doc_id = builder
                .add_term(
                    crate::types::QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: crate::types::QName::local("doc"),
                        type_ir: crate::schema::ir::CompiledType::Complex(choice_id),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            builder.set_root(doc_id);
            (builder.build_semantic().unwrap(), choice_id)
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
        let res = ParserEngine::parse_binary_seconds_or_millis(
            &bytes,
            &props,
            DfdlSimpleType::DateTime,
            ByteOrder::BigEndian,
        )
        .unwrap();
        assert_eq!(res, "9999-12-31T23:59:59.999000");

        // Exceeding maxValidYear: 284,000,000,000,000 ms
        let bytes_year_limit: [u8; 8] = [0x00, 0x01, 0x02, 0x4E, 0xD1, 0xA7, 0x08, 0x00];
        let err_limit = ParserEngine::parse_binary_seconds_or_millis(
            &bytes_year_limit,
            &props,
            DfdlSimpleType::DateTime,
            ByteOrder::BigEndian,
        )
        .unwrap_err();
        assert!(err_limit
            .to_string()
            .contains("Tunable Limit Exceeded Error"));

        // Upper bound millis exceeded (0x028D46FBFCAE62E9)
        let bytes_upper_bound: [u8; 8] = [0x02, 0x8D, 0x46, 0xFB, 0xFC, 0xAE, 0x62, 0xE9];
        let err_upper = ParserEngine::parse_binary_seconds_or_millis(
            &bytes_upper_bound,
            &props,
            DfdlSimpleType::DateTime,
            ByteOrder::BigEndian,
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
        let schema = builder.build_semantic().unwrap();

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
        let schema = builder.build_semantic().unwrap();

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

        let schema = builder.build_semantic().unwrap();

        let data = [0b10101010];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let err = engine.parse_document().unwrap_err();
        assert!(err.to_string().contains("bitOrder on a byte boundary"));
    }

    #[test]
    fn test_discrim_before_assert_does_not_backtrack() {
        use crate::schema::ir::{FailureType, LengthKind, Representation, TestKind};

        let mut b = crate::schema::builder::SchemaBuilder::new();
        let mut br1_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            discriminator: Some(String::from("{ fn:true() }")),
            discriminator_ast: Some(alloc::boxed::Box::new(
                crate::expr::parse_expr("fn:true()").unwrap(),
            )),
            discriminator_test_kind: TestKind::Expression,
            ..Default::default()
        };
        br1_props.asserts.push(crate::schema::ir::CompiledAssert {
            test_expr: String::from("{ fn:false() }"),
            test_ast: Some(crate::expr::parse_expr("fn:false()").unwrap()),
            compiled_regex: None,
            message: Some(String::from("ASSERT_FAIL_BR1")),
            test_kind: TestKind::Expression,
            failure_type: FailureType::ProcessingError,
        });
        let br1_id = b
            .add_term_with_props(
                QName::local("br1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("br1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                br1_props,
            )
            .unwrap();
        let br2_id = b
            .add_term_with_props(
                QName::local("br2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("br2"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let ch_id = b
            .add_term(
                QName::local("choice"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![br1_id, br2_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(ch_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let src = SliceByteSource::new(b"a");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let err = engine.parse_document().unwrap_err();
        assert!(
            err.to_string().contains("ASSERT_FAIL_BR1"),
            "Discriminator before assert must lock choice branch 1, got: {err}"
        );
    }

    #[test]
    fn test_sequence_discriminator_runs_on_failed_body() {
        use crate::schema::ir::{LengthKind, Representation, TestKind};

        let mut b = crate::schema::builder::SchemaBuilder::new();
        let first_id = b
            .add_term_with_props(
                QName::local("first"),
                TermKind::Element(CompiledElement {
                    name: QName::local("first"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let second_id = b
            .add_term_with_props(
                QName::local("second"),
                TermKind::Element(CompiledElement {
                    name: QName::local("second"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let br1_seq_id = b
            .add_term_with_props(
                QName::local("br1_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![first_id, second_id],
                }),
                ResolvedProperties {
                    discriminator: Some(String::from("{ ./first eq 1 }")),
                    discriminator_ast: Some(alloc::boxed::Box::new(
                        crate::expr::parse_expr("./first eq 1").unwrap(),
                    )),
                    discriminator_test_kind: TestKind::Expression,
                    ..Default::default()
                },
            )
            .unwrap();
        let br2_str_id = b
            .add_term_with_props(
                QName::local("fallback"),
                TermKind::Element(CompiledElement {
                    name: QName::local("fallback"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        let ch_id = b
            .add_term(
                QName::local("choice"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![br1_seq_id, br2_str_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(ch_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let src = SliceByteSource::new(b"1X");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let err = engine.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }

    #[test]
    fn test_bitreader_checkpoint_restores_bit_order() {
        let bytes = [0xAB, 0xCD];
        let src = SliceByteSource::new(&bytes);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let cp = reader.checkpoint();
        reader.set_bit_order(BitOrder::LeastSignificantBitFirst);
        let _ = reader.read_bits(4).unwrap();
        reader.rollback(cp).unwrap();
        assert_eq!(reader.bit_order(), BitOrder::MostSignificantBitFirst);
        assert_eq!(reader.position().0, 0);
    }

    #[test]
    fn test_tentative_non_element_sequence_rollback_restores_variables() {
        use crate::schema::ir::{LengthKind, Representation};

        let mut b = crate::schema::builder::SchemaBuilder::new();
        b.define_variable(
            QName::local("flag"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(0)),
        );
        let fail_elem_id = b
            .add_term_with_props(
                QName::local("mustInt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("mustInt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut inner_seq_props = ResolvedProperties::default();
        inner_seq_props.set_variables_compiled.push((
            QName::local("flag"),
            Some(crate::expr::parse_expr("42").unwrap()),
            String::from("42"),
        ));
        let inner_seq_id = b
            .add_term_with_props(
                QName::local("optSeq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![fail_elem_id],
                }),
                inner_seq_props,
            )
            .unwrap();
        let branch1_seq_id = b
            .add_term(
                QName::local("br1Seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![inner_seq_id],
                }),
            )
            .unwrap();
        let consume_char_id = b
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ch"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let read_flag_id = b
            .add_term_with_props(
                QName::local("readFlag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("readFlag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(
                        crate::schema::ir::DfdlProp::parse_str("{ $flag }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let branch2_seq_id = b
            .add_term(
                QName::local("br2Seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![consume_char_id, read_flag_id],
                }),
            )
            .unwrap();
        let outer_choice_id = b
            .add_term(
                QName::local("choice"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![branch1_seq_id, branch2_seq_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(outer_choice_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        let src = SliceByteSource::new(b"Z");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let doc = engine.parse_document().unwrap();
        let root = doc.root.unwrap();
        assert_eq!(root.children.len(), 2);
        let InfosetNode::Element(e) = &root.children[1];
        assert_eq!(e.state, crate::infoset::ElementState::Value(DfdlValue::Int(0)));
    }

    #[test]
    fn test_decimal_div_in_occurs_count_and_length() {
        use crate::schema::ir::{DfdlProp, LengthKind, LengthUnits, OccursCountKind, Representation};

        // 1. Direct helper unit checks
        assert_eq!(crate::util::parse_non_neg_integral_decimal("4"), Some(4));
        assert_eq!(crate::util::parse_non_neg_integral_decimal("4.0"), Some(4));
        assert_eq!(crate::util::parse_non_neg_integral_decimal("+12.00"), Some(12));
        assert_eq!(crate::util::parse_non_neg_integral_decimal("0.0"), Some(0));
        assert_eq!(crate::util::parse_non_neg_integral_decimal("-1"), None);
        assert_eq!(crate::util::parse_non_neg_integral_decimal("4.5"), None);
        assert_eq!(crate::util::parse_non_neg_integral_decimal(""), None);
        assert_eq!(crate::util::parse_non_neg_integral_decimal("."), None);

        // 2. occursCount="{ ../len div 3 }" + length="{ ../len div 2 }" (XPath 2.0 integer div -> Decimal)
        let mut b = crate::schema::builder::SchemaBuilder::new();
        let len_id = b
            .add_term_with_props(
                QName::local("len"),
                TermKind::Element(CompiledElement {
                    name: QName::local("len"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let entry_id = b
            .add_term_with_props(
                QName::local("entry"),
                TermKind::Element(CompiledElement {
                    name: QName::local("entry"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    occurs_count_kind: OccursCountKind::Expression,
                    occurs_count_prop: Some(DfdlProp::expression(
                        "{ ../len div 3 }",
                        crate::expr::parse_expr("../len div 3").unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let tail_id = b
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length_prop: Some(DfdlProp::expression(
                        "{ ../len div 2 }",
                        crate::expr::parse_expr("../len div 2").unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_id = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![len_id, entry_id, tail_id],
                }),
            )
            .unwrap();
        let root_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(root_id);
        let schema = b.build_semantic().unwrap();

        // len=6 => occursCount = 6 div 3 = 2 entries (10, 20), tail length = 6 div 2 = 3 ("ABC")
        let data = [6u8, 10u8, 20u8, b'A', b'B', b'C'];
        let mut reader = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&schema, &mut reader).parse_document().unwrap();
        let root = doc.root.unwrap();
        assert_eq!(root.children.len(), 4);
        let InfosetNode::Element(ref tail_elem) = root.children[3];
        assert_eq!(
            tail_elem.state,
            crate::infoset::ElementState::Value(DfdlValue::String(String::from("ABC")))
        );
    }

    #[test]
    fn test_wave_pu13_pou_statements_and_backtracking() {
        use crate::infoset::ElementState;
        use crate::schema::ir::{
            CompiledAssert, FailureType, LengthKind, LengthUnits, Representation, TestKind,
        };
        use crate::schema::ir::{CompiledChoice, CompiledElement, CompiledSequence, CompiledType};

        // P0-2 & P0-3 & P1-9: runtime IVC conversion error, assert recoverableError eval error,
        // assert missing-path error, and runtime setVariable conversion error all backtrack cleanly.
        let mut b = SchemaBuilder::new();
        b.define_variable(QName::local("v"), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));

        // Branch 1: IVC { xs:boolean('bad') } -> runtime Parse error backtracks to Branch 2.
        let ivc_bad = b
            .add_term_with_props(
                QName::local("ivc_bad"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ivc_bad"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    input_value_calc_prop: Some(
                        crate::schema::ir::DfdlProp::parse_str("{ xs:boolean('bad') }").unwrap(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        let assert_rec_err = b
            .add_term_with_props(
                QName::local("assert_rec_err"),
                TermKind::Element(CompiledElement {
                    name: QName::local("assert_rec_err"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(1)),
                    length: Some(1),
                    length_units: LengthUnits::Bytes,
                    asserts: vec![CompiledAssert {
                        test_expr: "{ 1 idiv 0 eq 0 }".into(),
                        test_ast: Some(crate::expr::parse_expr("1 idiv 0 eq 0").unwrap()),
                        compiled_regex: None,
                        test_kind: TestKind::Expression,
                        message: None,
                        failure_type: FailureType::RecoverableError,
                    }],
                    ..Default::default()
                },
            )
            .unwrap();
        let setv_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length_prop: Some(crate::schema::ir::DfdlProp::Constant(3)),
            length: Some(3),
            length_units: LengthUnits::Bytes,
            set_variables_compiled: vec![(
                QName::local("v"),
                Some(crate::expr::parse_expr("xs:int(.)").unwrap()),
                "{ xs:int(.) }".into(),
            )],
            ..Default::default()
        };
        let setv_err = b
            .add_term_with_props(
                QName::local("setv_err"),
                TermKind::Element(CompiledElement {
                    name: QName::local("setv_err"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                setv_props,
            )
            .unwrap();
        let ok_b = b
            .add_term_with_props(
                QName::local("ok"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ok"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let ch = b
            .add_term(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: vec![ivc_bad, assert_rec_err, setv_err, ok_b],
                }),
            )
            .unwrap();
        let root_seq = b
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence { members: vec![ch] }),
            )
            .unwrap();
        let r = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(r);
        let sch = b.build_semantic().unwrap();
        let mut rd = BitReader::new(
            SliceByteSource::new(b"abc"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch, &mut rd).parse_document().unwrap();
        match &doc.root.as_ref().unwrap().children[0] {
            InfosetNode::Element(e) => {
                assert_eq!(e.name.local_name, "ok");
                assert_eq!(e.state, ElementState::Value(DfdlValue::String("abc".into())));
            }
        }

        // P0-3b: assert missing optional sibling path raises fatal SDE under ProcessingError
        // (assertSDENotPE1), while missing-node eval error propagates as backtrackable PE under RecoverableError.
        let build_bm_assert = |failure_type: FailureType| -> crate::schema::semantic::SemanticSchema {
            let mut bm = SchemaBuilder::new();
            let opt_s = bm
                .add_term_with_props(
                    QName::local("opt"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("opt"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 0,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Explicit,
                        length_prop: Some(crate::schema::ir::DfdlProp::Constant(1)),
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        initiator_prop: Some(crate::schema::ir::DfdlProp::Constant("X:".into())),
                        ..Default::default()
                    },
                )
                .unwrap();
            let b_assert = bm
                .add_term_with_props(
                    QName::local("b1"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b1"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        asserts: vec![CompiledAssert {
                            test_expr: "{ ../opt eq 1 }".into(),
                            test_ast: Some(crate::expr::parse_expr("../opt eq 1").unwrap()),
                            compiled_regex: None,
                            test_kind: TestKind::Expression,
                            message: None,
                            failure_type,
                        }],
                        ..Default::default()
                    },
                )
                .unwrap();
            let b_fallback = bm
                .add_term_with_props(
                    QName::local("b2"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b2"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        ..Default::default()
                    },
                )
                .unwrap();
            let ch_m = bm
                .add_term(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice {
                        branches: vec![b_assert, b_fallback],
                    }),
                )
                .unwrap();
            let seq_m = bm
                .add_term(
                    QName::local("s"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![opt_s, ch_m],
                    }),
                )
                .unwrap();
            let rm = bm
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq_m),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            bm.set_root(rm);
            bm.build_semantic().unwrap()
        };
        let schm = build_bm_assert(FailureType::ProcessingError);
        let mut rdm = BitReader::new(
            SliceByteSource::new(b"hi"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let sde_err = ParserEngine::new(&schm, &mut rdm).parse_document().unwrap_err();
        assert_eq!(sde_err.kind, DFDLErrorKind::SchemaDefinition);

        let schm_rec = build_bm_assert(FailureType::RecoverableError);
        let mut rdm2 = BitReader::new(
            SliceByteSource::new(b"hi"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let docm = ParserEngine::new(&schm_rec, &mut rdm2).parse_document().unwrap();
        match &docm.root.as_ref().unwrap().children[0] {
            InfosetNode::Element(e) => assert_eq!(e.name.local_name, "b2"),
        }

        // P0-6 & P2-3: setVariable runs before encoding="{ $enc }" on Sequence,
        // and failing NVI default expression restores outer delim_encoding.
        let mut b6 = SchemaBuilder::new();
        b6.define_variable(
            QName::local("enc"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("US-ASCII".into())),
        );
        let u16_leaf = b6
            .add_term_with_props(
                QName::local("u"),
                TermKind::Element(CompiledElement {
                    name: QName::local("u"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: crate::encoding::EncodingKind::Utf16Be,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(2)),
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq6_props = ResolvedProperties {
            encoding_prop: crate::schema::ir::DfdlProp::parse_with("{ $enc }", |s| {
                Ok(crate::encoding::EncodingKind::parse_name(s))
            })
            .unwrap(),
            set_variables_compiled: vec![(
                QName::local("enc"),
                Some(crate::expr::parse_expr("'UTF-16BE'").unwrap()),
                "UTF-16BE".into(),
            )],
            ..Default::default()
        };
        let seq6 = b6
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![u16_leaf],
                }),
                seq6_props,
            )
            .unwrap();
        let r6 = b6
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq6),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b6.set_root(r6);
        let sch6 = b6.build_semantic().unwrap();
        let mut rd6 = BitReader::new(
            SliceByteSource::new(&[0x00, b'A']),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc6 = ParserEngine::new(&sch6, &mut rd6).parse_document().unwrap();
        match &doc6.root.as_ref().unwrap().children[0] {
            InfosetNode::Element(e) => {
                assert_eq!(e.state, ElementState::Value(DfdlValue::String("A".into())))
            }
        }

        // P2-3: failing NVI on UTF-16BE optional element restores outer UTF-8 delim_encoding.
        let mut b23 = SchemaBuilder::new();
        b23.define_variable(QName::local("nv"), DfdlSimpleType::Int, Some(DfdlValue::Int(0)));
        let nvi_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: crate::encoding::EncodingKind::Utf16Be,
            length_kind: LengthKind::Delimited,
            new_variable_instances_compiled: vec![(
                QName::local("nv"),
                Some(crate::expr::parse_expr("1 idiv 0").unwrap()),
                Some("{ 1 idiv 0 }".into()),
            )],
            ..Default::default()
        };
        let nvi_el = b23
            .add_term_with_props(
                QName::local("bad"),
                TermKind::Element(CompiledElement {
                    name: QName::local("bad"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                nvi_props,
            )
            .unwrap();
        let after_el = b23
            .add_term_with_props(
                QName::local("after"),
                TermKind::Element(CompiledElement {
                    name: QName::local("after"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq23 = b23
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![nvi_el, after_el],
                }),
                ResolvedProperties {
                    separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let r23 = b23
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq23),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b23.set_root(r23);
        let sch23 = b23.build_semantic().unwrap();
        let mut rd23 = BitReader::new(
            SliceByteSource::new(b",ok"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut p23 = ParserEngine::new(&sch23, &mut rd23);
        // bad fails NVI at occurrence 0 -> in-scope failure cleanly rolls back; direct NVI check:
        let _ = p23.parse_document();
        assert_eq!(p23.delim_encoding, crate::encoding::EncodingKind::Utf8);

        // P1-9 compile-time constant folding still catches static setVariable conversion errors.
        let mut bs_const = SchemaBuilder::new();
        bs_const.define_variable(QName::local("c"), DfdlSimpleType::Int, None);
        let sc_props = ResolvedProperties {
            set_variables_compiled: vec![(
                QName::local("c"),
                Some(crate::expr::parse_expr("xs:int('BEEEP')").unwrap()),
                "{ xs:int('BEEEP') }".into(),
            )],
            ..Default::default()
        };
        let err_const = bs_const
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                sc_props,
            )
            .unwrap_err();
        assert_eq!(err_const.kind, DFDLErrorKind::SchemaDefinition);
    }

    #[test]
    fn test_differential_fast_path_vs_general_eval_choice_dispatch_and_occurs_count() {
        use crate::schema::ir::{
            CompiledChoice, DfdlProp, LengthKind, LengthUnits, OccursCountKind, Representation,
        };
        use crate::types::UnqualifiedPathStepPolicy;

        fn assert_diff_parity(schema: &crate::schema::semantic::SemanticSchema, data: &[u8]) -> Result<crate::infoset::InfosetDocument, DFDLError> {
            let mut r_fast = BitReader::new(
                SliceByteSource::new(data),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut eng_fast = ParserEngine::new(schema, &mut r_fast);
            eng_fast.set_force_general_expr_eval(false);
            let res_fast = eng_fast.parse_document();

            let mut r_gen = BitReader::new(
                SliceByteSource::new(data),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut eng_gen = ParserEngine::new(schema, &mut r_gen);
            eng_gen.set_force_general_expr_eval(true);
            let res_gen = eng_gen.parse_document();

            match (&res_fast, &res_gen) {
                (Ok(df), Ok(dg)) => assert_eq!(df, dg, "differential infoset mismatch"),
                (Err(ef), Err(eg)) => {
                    assert_eq!(ef.kind, eg.kind, "differential error kind mismatch: fast={ef:?} vs gen={eg:?}");
                    assert_eq!(ef.code, eg.code, "differential error code mismatch: fast={ef:?} vs gen={eg:?}");
                }
                _ => panic!("differential Ok/Err mismatch: fast={res_fast:?} vs gen={res_gen:?}"),
            }
            res_fast
        }

        let bin_byte = ResolvedProperties {
            representation: Representation::Binary,
            byte_order: ByteOrder::BigEndian,
            length_kind: LengthKind::Explicit,
            length: Some(1),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };

        // Case 1: occursCount="{ ../cnt }" + repeated choiceDispatchKey="{ xsd:string(../tag) }"
        // with xsd prefix namespace alias & array occurrences.
        let xsd_ns = vec![
            (String::from("xsd"), String::from(crate::expr::eval::functions::XSD_NS)),
        ];
        let mut b1 = crate::schema::builder::SchemaBuilder::new();
        let cnt_id = b1
            .add_term_with_props(
                QName::local("cnt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("cnt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Byte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_byte.clone(),
            )
            .unwrap();
        let tag_id = b1
            .add_term_with_props(
                QName::local("tag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_byte.clone(),
            )
            .unwrap();
        let br_a = b1
            .add_term_with_props(
                QName::local("optA"),
                TermKind::Element(CompiledElement {
                    name: QName::local("optA"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    choice_branch_key: Some(String::from("1")),
                    ..bin_byte.clone()
                },
            )
            .unwrap();
        let br_b = b1
            .add_term_with_props(
                QName::local("optB"),
                TermKind::Element(CompiledElement {
                    name: QName::local("optB"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    choice_branch_key: Some(String::from("2")),
                    ..bin_byte.clone()
                },
            )
            .unwrap();
        let ch_id = b1
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: vec![br_a, br_b],
                }),
                ResolvedProperties {
                    choice_dispatch_key: Some(String::from("{ xsd:string(../tag) }")),
                    choice_dispatch_key_ast: Some(Box::new(crate::expr::parse_expr("xsd:string(../tag)").unwrap())),
                    in_scope_namespaces: xsd_ns.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        let item_id = b1
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Complex(ch_id),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    occurs_count_kind: OccursCountKind::Expression,
                    occurs_count_prop: Some(DfdlProp::expression(
                        "{ ../cnt }",
                        crate::expr::parse_expr("../cnt").unwrap(),
                    )),
                    in_scope_namespaces: xsd_ns,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq1 = b1
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![cnt_id, tag_id, item_id],
                }),
            )
            .unwrap();
        let root1 = b1
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq1),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b1.set_root(root1);
        let sch1 = b1.build_semantic().unwrap();

        // Repeated occurrence (cnt = 2, tag = 2, items = [77, 88])
        assert_diff_parity(&sch1, &[2, 2, 77, 88]).unwrap();
        // Negative occursCount (cnt = -1 = 0xFF) -> identical Parse error on both routes
        let neg_err = assert_diff_parity(&sch1, &[0xFF, 1, 10]).unwrap_err();
        assert_eq!(neg_err.kind, DFDLErrorKind::Parse);

        // Case 2: Named axis errors, past-root navigation, rebound `xs:` prefix, and strict coercion.
        let build_choice_schema = |dispatch_expr: &str,
                                   ns: Vec<(String, String)>,
                                   disallow_coercion: bool,
                                   tag_type: DfdlSimpleType| {
            let mut b = crate::schema::builder::SchemaBuilder::new();
            b.unqualified_path_step_policy = UnqualifiedPathStepPolicy::NoNamespace;
            b.set_disallow_expression_result_coercion(disallow_coercion);
            let mut tag_props = bin_byte.clone();
            tag_props.boolean_mut().binary_boolean_true_rep = crate::schema::ir::BinaryBooleanRep::Value(1);
            tag_props.boolean_mut().binary_boolean_false_rep = crate::schema::ir::BinaryBooleanRep::Value(0);
            let t = b
                .add_term_with_props(
                    QName::local("tag"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("tag"),
                        type_ir: CompiledType::Simple(tag_type),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    tag_props,
                )
                .unwrap();
            let a = b
                .add_term_with_props(
                    QName::local("a"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("a"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        choice_branch_key: Some(String::from("1")),
                        ..bin_byte.clone()
                    },
                )
                .unwrap();
            let b_true = b
                .add_term_with_props(
                    QName::local("b_true"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("b_true"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        choice_branch_key: Some(String::from("true")),
                        ..bin_byte.clone()
                    },
                )
                .unwrap();
            let ch = b
                .add_term_with_props(
                    QName::local("ch"),
                    TermKind::Choice(CompiledChoice {
                        branches: vec![a, b_true],
                    }),
                    ResolvedProperties {
                        choice_dispatch_key: Some(alloc::format!("{{ {dispatch_expr} }}")),
                        choice_dispatch_key_ast: Some(Box::new(crate::expr::parse_expr(dispatch_expr).unwrap())),
                        in_scope_namespaces: ns,
                        ..Default::default()
                    },
                )
                .unwrap();
            let pkt = b
                .add_term(
                    QName::local("pkt"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("pkt"),
                        type_ir: CompiledType::Complex(ch),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            let seq = b
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![t, pkt],
                    }),
                )
                .unwrap();
            let root = b
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            b.set_root(root);
            b.build_semantic().unwrap()
        };

        // 2a. Valid parent::root/tag vs invalid parent::wrongRoot/tag
        let sch_ok_axis = build_choice_schema("parent::root/tag", vec![], false, DfdlSimpleType::UnsignedByte);
        assert_diff_parity(&sch_ok_axis, &[1, 9]).unwrap();

        let sch_bad_axis = build_choice_schema("parent::wrongRoot/tag", vec![], false, DfdlSimpleType::UnsignedByte);
        let e_axis = assert_diff_parity(&sch_bad_axis, &[1, 9]).unwrap_err();
        assert_eq!(e_axis.kind, DFDLErrorKind::SchemaDefinition);

        // 2b. Past-root navigation ../../tag
        let sch_past_root = build_choice_schema("../../tag", vec![], false, DfdlSimpleType::UnsignedByte);
        let e_past = assert_diff_parity(&sch_past_root, &[1, 9]).unwrap_err();
        assert_eq!(e_past.code, Some(crate::error::DFDLErrorCode::PastRootNavigation));

        // 2c. Boolean tag must format as "true" (never coerced to integer "1")
        let sch_bool = build_choice_schema("../tag", vec![], false, DfdlSimpleType::Boolean);
        let doc_bool = assert_diff_parity(&sch_bool, &[1, 55]).unwrap();
        let root_children = &doc_bool.root.unwrap().children;
        assert!(matches!(
            &root_children[1],
            InfosetNode::Element(pkt_el)
                if matches!(pkt_el.children.first(), Some(InfosetNode::Element(el)) if el.name.local_name == "b_true")
        ));

        // 2d. Strict coercion rejects bare integer { ../tag } while allowing { xs:string(../tag) }
        let sch_strict_bare = build_choice_schema("../tag", vec![], true, DfdlSimpleType::UnsignedByte);
        let e_strict = assert_diff_parity(&sch_strict_bare, &[1, 9]).unwrap_err();
        assert_eq!(e_strict.kind, DFDLErrorKind::SchemaDefinition);

        let sch_strict_cast = build_choice_schema("xs:string(../tag)", vec![], true, DfdlSimpleType::UnsignedByte);
        assert_diff_parity(&sch_strict_cast, &[1, 9]).unwrap();

        // 2e. Rebound xs: prefix fails consistently instead of falsely matching XMLSchema namespace
        let rebound_ns = vec![(String::from("xs"), String::from("urn:not-xsd"))];
        let sch_rebound = build_choice_schema("xs:string(../tag)", rebound_ns, false, DfdlSimpleType::UnsignedByte);
        let e_rebound = assert_diff_parity(&sch_rebound, &[1, 9]).unwrap_err();
        assert_eq!(e_rebound.kind, DFDLErrorKind::SchemaDefinition);

        // 2f. Named self::pkt/../tag succeeds while self::wrong/../tag and missing ../noSuchTag fail identically.
        let sch_self_ok = build_choice_schema("self::pkt/../tag", vec![], false, DfdlSimpleType::UnsignedByte);
        assert_diff_parity(&sch_self_ok, &[1, 9]).unwrap();

        let sch_self_bad = build_choice_schema("self::wrong/../tag", vec![], false, DfdlSimpleType::UnsignedByte);
        let e_self_bad = assert_diff_parity(&sch_self_bad, &[1, 9]).unwrap_err();
        assert_eq!(e_self_bad.kind, DFDLErrorKind::SchemaDefinition);

        let sch_missing = build_choice_schema("../noSuchTag", vec![], false, DfdlSimpleType::UnsignedByte);
        let e_missing = assert_diff_parity(&sch_missing, &[1, 9]).unwrap_err();
        assert_eq!(e_missing.kind, DFDLErrorKind::ExpressionError);
        assert_eq!(e_missing.code, Some(crate::error::DFDLErrorCode::MissingNode));

        // 2g. Prefixed namespace (`nsAlias:tag`) and Clark `{urn:test}tag` resolve namespaced element under NoNamespace policy.
        let clark_path = crate::types::InfosetPath::from_parts(
            vec![String::from(".."), String::from("{urn:test}tag")],
            false,
        );
        let mut b_ns = crate::schema::builder::SchemaBuilder::new();
        b_ns.unqualified_path_step_policy = UnqualifiedPathStepPolicy::NoNamespace;
        let t_ns = b_ns
            .add_term_with_props(
                QName::with_namespace("urn:test", "tag", Some("t")),
                TermKind::Element(CompiledElement {
                    name: QName::with_namespace("urn:test", "tag", Some("t")),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_byte.clone(),
            )
            .unwrap();
        let a_ns = b_ns
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    choice_branch_key: Some(String::from("1")),
                    ..bin_byte.clone()
                },
            )
            .unwrap();
        let ch_ns = b_ns
            .add_term_with_props(
                QName::local("ch"),
                TermKind::Choice(CompiledChoice {
                    branches: vec![a_ns],
                }),
                ResolvedProperties {
                    choice_dispatch_key: Some(String::from("{ ../{urn:test}tag }")),
                    choice_dispatch_key_ast: Some(Box::new(crate::expr::ExprAst::Path(clark_path))),
                    ..Default::default()
                },
            )
            .unwrap();
        let pkt_ns = b_ns
            .add_term(
                QName::local("pkt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("pkt"),
                    type_ir: CompiledType::Complex(ch_ns),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        let seq_ns = b_ns
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![t_ns, pkt_ns],
                }),
            )
            .unwrap();
        let root_ns = b_ns
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_ns),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_ns.set_root(root_ns);
        let sch_clark = b_ns.build_semantic().unwrap();
        assert_diff_parity(&sch_clark, &[1, 42]).unwrap();
    }


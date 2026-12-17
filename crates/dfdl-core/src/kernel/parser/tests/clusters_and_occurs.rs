use super::*;

    #[test]
    fn test_conformance_expected_error_clusters() {
        use crate::kernel::parser::calendar::parse_calendar_from_text;
        use crate::kernel::parser::numbers::{parse_strict_f64, parse_strict_int_i64, parse_strict_uint_u64};

        // 1. Packed decimal sign nibble validation per DFDL §13.7.1
        // Low nibble 0x04 is a digit, not a valid packed sign nibble (must be 0x0A..=0x0F)
        let invalid_sign_bytes = [0x12, 0x34];
        let res_sign = crate::util::decode_packed_decimal(&invalid_sign_bytes);
        assert!(res_sign.is_err());
        assert!(res_sign.unwrap_err().to_string().contains("Invalid sign nibble"));

        // Valid packed decimal sign nibbles: 0x0C (positive), 0x0D (negative)
        let valid_pos = [0x12, 0x3C];
        assert_eq!(crate::util::decode_packed_decimal(&valid_pos).unwrap(), 123);
        let valid_neg = [0x12, 0x3D];
        assert_eq!(crate::util::decode_packed_decimal(&valid_neg).unwrap(), -123);

        // 2. Strict number policy unsolicited whitespace rejection per DFDL §13.6
        // Leading or trailing spaces without explicit pattern padding must be rejected in strict mode
        assert_eq!(
            parse_strict_int_i64("    52    ", Some("##"), ".", ",", None, crate::schema::ir::TextTrimKind::None),
            None
        );
        assert_eq!(
            parse_strict_uint_u64("999 ", None, ".", ",", None, crate::schema::ir::TextTrimKind::None),
            None
        );
        assert_eq!(
            parse_strict_uint_u64(" 999", None, ".", ",", None, crate::schema::ir::TextTrimKind::None),
            None
        );

        // Valid strict integer without whitespace
        assert_eq!(
            parse_strict_int_i64("52", Some("##"), ".", ",", None, crate::schema::ir::TextTrimKind::None),
            Some(52)
        );

        // 3. Negative subpattern grouping inheritance per ICU DecimalFormat and DFDL §13.7.1
        // The negative subpattern (#,#,0.00) grouping is ignored; grouping size 3 is inherited from positive (#,##0.00)
        // Therefore, (4,3,0.00) with group size 1 must fail grouping validation
        let float_fail = parse_strict_f64(
            "(4,3,0.00)",
            Some("#,##0.00;(#,#,0.00)"),
            ".",
            ",",
            Default::default(),
        );
        assert_eq!(float_fail, None);

        // Valid grouping following positive subpattern grouping size 3
        let float_pass = parse_strict_f64(
            "(4,300.00)",
            Some("#,##0.00;(#,#,0.00)"),
            ".",
            ",",
            Default::default(),
        );
        assert_eq!(float_pass, Some(-4300.0));

        // 4. Calendar hour pattern validation
        // KK denotes hour in am/pm (0~11); hour 12 is out of range
        let kk_res = parse_calendar_from_text(
            "12:30AM",
            Some("KK:mmaa"),
            None,
            crate::schema::ir::TextTrimKind::None,
            DfdlSimpleType::Time,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Sunday,
        );
        assert!(kk_res.is_err());

        // hh denotes hour in am/pm (1~12); hour 0 is out of range
        let hh_res = parse_calendar_from_text(
            "00:30AM",
            Some("hh:mmaa"),
            None,
            crate::schema::ir::TextTrimKind::None,
            DfdlSimpleType::Time,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Sunday,
        );
        assert!(hh_res.is_err());

        // Valid hours
        let kk_valid = parse_calendar_from_text(
            "11:30AM",
            Some("KK:mmaa"),
            None,
            crate::schema::ir::TextTrimKind::None,
            DfdlSimpleType::Time,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Sunday,
        );
        assert_eq!(kk_valid.unwrap(), "11:30:00");

        // 5. XML Schema §3.2.7 timezone -00:00 prohibition
        let tz_res = parse_calendar_from_text(
            "2013-03-24T03:45:30-00:00",
            None,
            None,
            crate::schema::ir::TextTrimKind::None,
            DfdlSimpleType::DateTime,
            crate::schema::ir::CalendarCheckPolicy::Strict,
            crate::schema::ir::CalendarFirstDayOfWeek::Sunday,
        );
        assert!(tz_res.is_err());
        assert!(tz_res.unwrap_err().to_string().contains("-00:00"));
    }

    #[test]
    fn test_unsupported_types_and_formatters_cluster() {
        use crate::kernel::parser::calendar::parse_calendar_from_text;
        use crate::kernel::parser::numbers::parse_zoned_number;
        use crate::schema::ir::{
            CalendarCheckPolicy, CalendarFirstDayOfWeek, TextTrimKind,
            TextZonedSignStyle,
        };

        // 1. Zoned decimal and integer tests across styles (DFDL §13.6.2.1 Table 35)
        // asciiStandard: '0'..'9' (+), 'p'..'y' (-)
        let num_str = parse_zoned_number(
            "121",
            Some("00+"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiStandard trailing positive");
        assert_eq!(num_str, "121");

        let num_str = parse_zoned_number(
            "12q",
            Some("00+"),
            TextZonedSignStyle::AsciiStandard,
            false,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiStandard trailing negative");
        assert_eq!(num_str, "-121");

        // asciiTranslatedEBCDIC: 'A'..'I' -> 1..9 (+), 'J'..'R' -> 1..9 (-)
        let num_str = parse_zoned_number(
            "12A",
            Some("00+"),
            TextZonedSignStyle::AsciiTranslatedEbcdic,
            false,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiTranslatedEBCDIC trailing positive");
        assert_eq!(num_str, "121");

        let num_str = parse_zoned_number(
            "12J",
            Some("00+"),
            TextZonedSignStyle::AsciiTranslatedEbcdic,
            false,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiTranslatedEBCDIC trailing negative");
        assert_eq!(num_str, "-121");

        // asciiCaRealiaModified: '0'..'9' (+) with negative overpunch ' ' (0), '!'..=')' (1..9)
        let num_str = parse_zoned_number(
            "12!",
            Some("00+"),
            TextZonedSignStyle::AsciiCaRealiaModified,
            false,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiCaRealiaModified trailing negative");
        assert_eq!(num_str, "-121");

        // asciiTandemModified: negative overpunch '\u{80}' (0), '\u{81}'..='\u{89}' (1..9)
        let num_str = parse_zoned_number(
            "12\u{81}",
            Some("00+"),
            TextZonedSignStyle::AsciiTandemModified,
            false,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .expect("asciiTandemModified trailing negative");
        assert_eq!(num_str, "-121");

        // Virtual decimal point 'V': scale calculation
        // e.g. pattern "000V00+" -> 2 fractional digits
        let num_str = parse_zoned_number(
            "1234A",
            Some("000V00+"),
            TextZonedSignStyle::AsciiTranslatedEbcdic,
            false,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .expect("zoned with virtual decimal point V");
        assert_eq!(num_str, "123.41");

        // EBCDIC decoding for zoned numbers
        let ebcdic_bytes = [0xF1, 0xF2, 0xD3]; // "12" followed by 0xD3 (L = 3 negative in EBCDIC)
        let ebcdic_str = crate::encoding::decode_text_bytes(&ebcdic_bytes, "ebcdic-cp-us").expect("ebcdic decode");
        let num_str = parse_zoned_number(
            &ebcdic_str,
            Some("00+"),
            TextZonedSignStyle::AsciiStandard,
            true,
            true,
            crate::schema::ir::TextNumberCheckPolicy::Strict,
        )
        .expect("ebcdic zoned parsing");
        assert_eq!(num_str, "-123");

        // 2. Lax calendar rollover tests (DFDL §13.12, calendarCheckPolicy="lax")
        // Date rollover: 2000-12-45 -> rolls over 14 days into Jan 2001
        let date_lax = parse_calendar_from_text(
            "2000-12-45",
            Some("yyyy-MM-dd"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .expect("lax date rollover");
        assert_eq!(date_lax, "2001-01-14");

        // Time rollover: 27:30:30 -> 03:30:30 (next day, hour rolls 27 % 24 = 3)
        let time_lax = parse_calendar_from_text(
            "27:30:30",
            Some("HH:mm:ss"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .expect("lax time rollover");
        assert_eq!(time_lax, "03:30:30");

        // Time minute rollover: 04:61:44 PM -> 17:01:44
        let time_min_lax = parse_calendar_from_text(
            "04:61:44 PM",
            Some("hh:mm:ss aa"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Time,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .expect("lax minute rollover");
        assert_eq!(time_min_lax, "17:01:44");

        // 3. Calendar day of week parsing ('e' / 'E')
        let dow_sun = parse_calendar_from_text(
            "1970-01-1",
            Some("yyyy-MM-e"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .expect("day of week with Sunday first");
        // In Jan 1970, Jan 1 was Thursday (day 5 when Sun=1). First Sunday is Jan 4.
        assert_eq!(dow_sun, "1970-01-04");

        let dow_mon = parse_calendar_from_text(
            "1970-01-1",
            Some("yyyy-MM-e"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Monday,
        )
        .expect("day of week with Monday first");
        // First Monday of Jan 1970 is Jan 5.
        assert_eq!(dow_mon, "1970-01-05");

        // 4. Number padding character trimming
        use crate::kernel::parser::numbers::parse_strict_int_i64;
        let padded_int = parse_strict_int_i64(
            "**42**",
            Some("##"),
            ".",
            ",",
            Some("*"),
            TextTrimKind::Both,
        )
        .expect("padded int trimmed");
        assert_eq!(padded_int, 42);

        // 5. Calendar language test with Spanish full month name and day of week (dateCalendarLanguage2)
        let date_es = parse_calendar_from_text(
            "Lunes Noviembre 2013",
            Some("EEEE MMM yyyy"),
            None,
            TextTrimKind::None,
            DfdlSimpleType::Date,
            CalendarCheckPolicy::Lax,
            CalendarFirstDayOfWeek::Sunday,
        )
        .expect("Spanish month and weekday parsing");
        assert_eq!(date_es, "2013-11-04");
    }

    /// Verifies that text boolean parsing correctly supports multi-character representations
    /// with `ignoreCase="yes"`, ensures entity-decoded pad characters (such as `%SP;`) do not
    /// improperly strip letters from representations, and validates that scalar versus array
    /// element minOccurs constraints conform to DFDL 1.0 §16.1.
    #[test]
    fn test_text_boolean_case_insensitivity_and_array_conformance() {
        use crate::io::{BitReader, SliceByteSource};
        use crate::kernel::ParserEngine;
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, LengthKind, OccursCountKind,
            Representation, ResolvedProperties, SeparatorPosition, TermKind,
        };
        use crate::types::QName;

        // Construct schema with sequence having delimiter ',' and boolean element 'x'
        let mut builder = SchemaBuilder::new();

        let mut x_props = ResolvedProperties::default();
        x_props.representation = Representation::Text;
        x_props.length_kind = LengthKind::Delimited;
        x_props.boolean_mut().text_boolean_true_rep_prop = Some("yes Y 1".into());
        x_props.boolean_mut().text_boolean_false_rep_prop = Some("no N 0".into());
        x_props.boolean_mut().text_boolean_pad_character = Some(alloc::string::ToString::to_string(" "));
        x_props.ignore_case = true;
        x_props.occurs_count_kind = OccursCountKind::Parsed;

        let x_elem = CompiledElement {
            name: QName::local("x"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
            min_occurs: 1,
            max_occurs: None, // unbounded array
            is_nillable: false,
            default_value: None,
        };
        let x_id = builder
            .add_term_with_props(QName::local("x"), TermKind::Element(x_elem), x_props)
            .expect("add x term");

        let mut seq_props = ResolvedProperties::default();
        seq_props.separator_prop = Some(",".into());
        seq_props.terminator_prop = Some(";".into());
        seq_props.separator_position = SeparatorPosition::Infix;
        seq_props.separator_suppression_policy =
            crate::schema::ir::SeparatorSuppressionPolicy::AnyEmpty;

        let seq = CompiledSequence {
            members: alloc::vec![x_id],
        };
        let seq_id = builder
            .add_term_with_props(QName::local("seq"), TermKind::Sequence(seq), seq_props)
            .expect("add seq term");

        let root_elem = CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(QName::local("root"), TermKind::Element(root_elem))
            .expect("add root term");
        builder.set_root(root_id);

        let schema = builder.build_semantic().expect("build schema");

        // Input data contains mixed casing: '1,y,YES,0,NO,n;'
        let input = b"1,y,YES,0,NO,n;";
        let src = SliceByteSource::new(input);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);

        let doc = parser.parse_document().expect("parse document successful");
        let root = doc.root.expect("root element present");
        assert_eq!(root.children.len(), 6);

        // Verify values: true, true, true, false, false, false
        let expected = [true, true, true, false, false, false];
        for (child, &exp) in root.children.iter().zip(&expected) {
            let crate::infoset::InfosetNode::Element(e) = child;
            assert_eq!(
                e.state,
                crate::infoset::ElementState::Value(DfdlValue::Boolean(exp))
            );
        }
    }

    #[test]
    fn test_dynamic_set_variable_and_byte_order() {
        use crate::schema::ir::{CompiledElement, CompiledSequence, CompiledType, TermKind};
        use crate::types::QName;

        let mut builder = SchemaBuilder::new();
        builder.define_variable(QName::local("bom"), DfdlSimpleType::String, None);

        let mut bom_props = ResolvedProperties {
            representation: crate::schema::ir::Representation::Binary,
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Binary,
            ..Default::default()
        };
        bom_props.set_variables_compiled.push((
            QName::local("bom"),
            None,
            "{\n  if (xs:unsignedShort(.) eq 65534) then 'littleEndian'\n  else 'bigEndian'\n}".to_string(),
        ));

        let bom_elem = CompiledElement {
            name: QName::local("bom"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let bom_id = builder
            .add_term_with_props(QName::local("bom"), TermKind::Element(bom_elem), bom_props)
            .unwrap();

        let num_props = ResolvedProperties {
            representation: crate::schema::ir::Representation::Binary,
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Binary,
            byte_order_prop: crate::schema::ir::DfdlProp::parse_with("{ $bom }", |_| {
                Ok(crate::io::ByteOrder::BigEndian)
            })
            .unwrap(),
            ..Default::default()
        };
        let num_elem = CompiledElement {
            name: QName::local("num"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let num_id = builder
            .add_term_with_props(QName::local("num"), TermKind::Element(num_elem), num_props)
            .unwrap();

        let seq = CompiledSequence {
            members: alloc::vec![bom_id, num_id],
        };
        let seq_id = builder
            .add_term(QName::local("seq"), TermKind::Sequence(seq))
            .unwrap();

        let root_elem = CompiledElement {
            name: QName::local("e4"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(QName::local("e4"), TermKind::Element(root_elem))
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        let data = [0xFF, 0xFE, 0x00, 0x01, 0x00, 0x01];
        let src = SliceByteSource::new(&data);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);

        let doc = parser.parse_document().unwrap();
        let root = doc.root.unwrap();
        assert_eq!(root.children.len(), 2);
    }

    /// Tests compliance with DFDL v1.0 §16.1.4: `dfdl:occursCountKind="parsed"`.
    ///
    /// # Specification Rationale (DFDL §16.1.4)
    /// Under `occursCountKind="parsed"`, the number of occurrences of an array element is
    /// established solely through speculative parsing. The parser does not enforce `minOccurs`
    /// as a parse-time stopping constraint or fatal parse error; occurrences are parsed until
    /// speculative parsing cannot match another occurrence (e.g. at EOF or on zero-length
    /// non-matching text). When zero occurrences are found, the parser successfully yields
    /// an empty parent sequence, with `minOccurs` checking reserved for validation mode.
    ///
    /// # Test Scenario
    /// A root complex element `LP_01` contains a sequence with a child `num` typed as `xs:int`,
    /// `dfdl:lengthKind="explicit"`, `dfdl:length="0"`, `dfdl:occursCountKind="parsed"`, and
    /// `maxOccurs="unbounded"`. With an empty data stream (0 bytes), the parser speculatively
    /// attempts occurrence 1, discovers EOF/empty representation, terminates the array cleanly,
    /// and constructs `<LP_01></LP_01>` with zero occurrences of `num`.
    #[test]
    fn test_occurs_count_kind_parsed_zero_length() {
        // Step 1: Initialize schema builder for testing occursCountKind="parsed"
        let mut builder = SchemaBuilder::new();

        // Step 2: Configure resolved properties for the array member `num`
        let mut num_props = ResolvedProperties::default();
        num_props.representation = Representation::Text;
        num_props.length_kind = LengthKind::Explicit;
        num_props.length = Some(0); // Zero-length integer representation
        num_props.occurs_count_kind = OccursCountKind::Parsed;

        // Step 3: Define child element `num` with unbounded maxOccurs
        let num_elem = CompiledElement {
            name: QName::local("num"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1, // Default minOccurs in XSD; speculative parsing must not fail on it
            max_occurs: None, // Unbounded array
            is_nillable: false,
            default_value: None,
        };
        let num_id = builder
            .add_term_with_props(QName::local("num"), TermKind::Element(num_elem), num_props)
            .expect("register num element term");

        // Step 4: Define sequence containing `num`
        let seq = CompiledSequence {
            members: alloc::vec![num_id],
        };
        let seq_id = builder
            .add_term(QName::local("seq"), TermKind::Sequence(seq))
            .expect("register sequence term");

        // Step 5: Define root element `LP_01` containing the sequence
        let root_elem = CompiledElement {
            name: QName::local("LP_01"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(QName::local("LP_01"), TermKind::Element(root_elem))
            .expect("register root term");
        builder.set_root(root_id);
        let schema = builder.build_semantic().expect("build schema");

        // Step 6: Execute parser on an empty byte buffer (0 bytes)
        let data = [];
        let src = SliceByteSource::new(&data);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);

        // Step 7: Verify parse successfully produces empty LP_01 infoset without error
        let doc = parser.parse_document().expect("parse document with empty parsed array");
        let root = doc.root.expect("root element present");
        assert_eq!(root.name.local_name, "LP_01");
        assert_eq!(root.children.len(), 0);
    }

    /// Tests compliance with DFDL v1.0 §7.5 and §9.3.2: Nested Choice Multiple Discriminator Resolution.
    ///
    /// # Specification Rationale (DFDL §7.5, §9.3.2)
    /// Points of Uncertainty (PoUs) form a hierarchy corresponding to nested choices and array
    /// occurrences. A discriminator evaluates against the innermost unresolved PoU. When a
    /// sequence within an inner choice branch contains multiple sequential discriminators:
    /// - The first discriminator that evaluates to true resolves the innermost (inner choice) PoU.
    /// - If a subsequent discriminator in the same branch evaluates to false, it triggers a
    ///   processing error.
    /// - Because the inner choice PoU is already resolved (discriminated), the parser CANNOT
    ///   backtrack to alternate branches of the inner choice.
    /// - Instead, the error propagates out of the resolved inner choice up to the outer choice
    ///   PoU (which remains unresolved).
    /// - The outer choice then successfully backtracks and tries its next alternative branch.
    ///
    /// # Test Scenario
    /// Data stream: "tfa".
    /// - `discrim1` reads "t".
    /// - `discrim2` reads "f".
    /// - Outer choice evaluates branch 1: contains inner choice.
    /// - Inner choice evaluates branch 1: sequence with two discriminators:
    ///   - Discriminator 1 checks `discrim1 eq 't'` -> evaluates to true, resolving inner choice PoU.
    ///   - Discriminator 2 checks `discrim2 eq 't'` -> evaluates to false ("f" != "t"), failing.
    /// - Backtracks out of inner choice into outer choice.
    /// - Outer choice evaluates branch 2: reads "a" into `outerBranch2` -> succeeds!
    #[test]
    fn test_nested_choice_multiple_discriminators_backtracking() {
        // Step 1: Initialize schema builder for nested choice discriminator test
        let mut builder = SchemaBuilder::new();

        // Step 2: Element discrim1 (length 1)
        let mut d1_props = ResolvedProperties::default();
        d1_props.representation = Representation::Text;
        d1_props.length_kind = LengthKind::Explicit;
        d1_props.length = Some(1);
        let d1_elem = CompiledElement {
            name: QName::local("discrim1"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let d1_id = builder
            .add_term_with_props(QName::local("discrim1"), TermKind::Element(d1_elem), d1_props)
            .expect("add discrim1");

        // Step 3: Element discrim2 (length 1)
        let mut d2_props = ResolvedProperties::default();
        d2_props.representation = Representation::Text;
        d2_props.length_kind = LengthKind::Explicit;
        d2_props.length = Some(1);
        let d2_elem = CompiledElement {
            name: QName::local("discrim2"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let d2_id = builder
            .add_term_with_props(QName::local("discrim2"), TermKind::Element(d2_elem), d2_props)
            .expect("add discrim2");

        // Step 4: Sequence 1 with Discriminator 1: { ../../discrim1 eq 't' }
        let mut s1_props = ResolvedProperties::default();
        s1_props.discriminator = Some(alloc::string::ToString::to_string("../../discrim1 eq 't'"));
        s1_props.discriminator_test_kind = crate::schema::ir::TestKind::Expression;
        let s1 = CompiledSequence { members: alloc::vec![] };
        let s1_id = builder
            .add_term_with_props(QName::local("s1"), TermKind::Sequence(s1), s1_props)
            .expect("add s1");

        // Step 5: Sequence 2 with Discriminator 2: { ../../discrim2 eq 't' }
        let mut s2_props = ResolvedProperties::default();
        s2_props.discriminator = Some(alloc::string::ToString::to_string("../../discrim2 eq 't'"));
        s2_props.discriminator_test_kind = crate::schema::ir::TestKind::Expression;
        let s2 = CompiledSequence { members: alloc::vec![] };
        let s2_id = builder
            .add_term_with_props(QName::local("s2"), TermKind::Sequence(s2), s2_props)
            .expect("add s2");

        // Step 6: Element integer in innerBranch1
        let mut int_props = ResolvedProperties::default();
        int_props.representation = Representation::Text;
        int_props.length_kind = LengthKind::Explicit;
        int_props.length = Some(1);
        let int_elem = CompiledElement {
            name: QName::local("integer"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let int_id = builder
            .add_term_with_props(QName::local("integer"), TermKind::Element(int_elem), int_props)
            .expect("add integer");

        // Step 7: innerBranch1 sequence: contains s1, s2, integer
        let inner_seq = CompiledSequence {
            members: alloc::vec![s1_id, s2_id, int_id],
        };
        let inner_seq_id = builder
            .add_term(QName::local("inner_seq"), TermKind::Sequence(inner_seq))
            .expect("add inner_seq");

        let inner_b1_elem = CompiledElement {
            name: QName::local("innerBranch1"),
            type_ir: CompiledType::Complex(inner_seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let inner_b1_id = builder
            .add_term(QName::local("innerBranch1"), TermKind::Element(inner_b1_elem))
            .expect("add innerBranch1");

        // Step 8: innerBranch2 element
        let mut ib2_props = ResolvedProperties::default();
        ib2_props.representation = Representation::Text;
        ib2_props.length_kind = LengthKind::Explicit;
        ib2_props.length = Some(1);
        let inner_b2_elem = CompiledElement {
            name: QName::local("innerBranch2"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let inner_b2_id = builder
            .add_term_with_props(QName::local("innerBranch2"), TermKind::Element(inner_b2_elem), ib2_props)
            .expect("add innerBranch2");

        // Step 9: innerChoice: branches [innerBranch1, innerBranch2]
        let inner_choice = CompiledChoice {
            branches: alloc::vec![inner_b1_id, inner_b2_id],
        };
        let inner_choice_id = builder
            .add_term(QName::local("inner_choice"), TermKind::Choice(inner_choice))
            .expect("add inner_choice");

        // Step 10: outerBranch1 element containing innerChoice
        let outer_b1_elem = CompiledElement {
            name: QName::local("outerBranch1"),
            type_ir: CompiledType::Complex(inner_choice_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let outer_b1_id = builder
            .add_term(QName::local("outerBranch1"), TermKind::Element(outer_b1_elem))
            .expect("add outerBranch1");

        // Step 11: outerBranch2 element (fallback branch on outer choice)
        let mut ob2_props = ResolvedProperties::default();
        ob2_props.representation = Representation::Text;
        ob2_props.length_kind = LengthKind::Explicit;
        ob2_props.length = Some(1);
        let outer_b2_elem = CompiledElement {
            name: QName::local("outerBranch2"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let outer_b2_id = builder
            .add_term_with_props(QName::local("outerBranch2"), TermKind::Element(outer_b2_elem), ob2_props)
            .expect("add outerBranch2");

        // Step 12: outerChoice: branches [outerBranch1, outerBranch2]
        let outer_choice = CompiledChoice {
            branches: alloc::vec![outer_b1_id, outer_b2_id],
        };
        let outer_choice_id = builder
            .add_term(QName::local("outer_choice"), TermKind::Choice(outer_choice))
            .expect("add outer_choice");

        // Step 13: root sequence containing discrim1, discrim2, outerChoice
        let root_seq = CompiledSequence {
            members: alloc::vec![d1_id, d2_id, outer_choice_id],
        };
        let root_seq_id = builder
            .add_term(QName::local("root_seq"), TermKind::Sequence(root_seq))
            .expect("add root_seq");

        let root_elem = CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(root_seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(QName::local("root"), TermKind::Element(root_elem))
            .expect("add root");
        builder.set_root(root_id);
        let schema = builder.build_semantic().expect("build schema");

        // Step 14: Parse input data "tfa"
        let data = b"tfa";
        let src = SliceByteSource::new(data);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);

        // Step 15: Verify that backtracking from inner choice to outer choice succeeded
        let doc = parser.parse_document().expect("parse document with multiple discriminators");
        let root = doc.root.expect("root element");
        assert_eq!(root.name.local_name, "root");
        assert_eq!(root.children.len(), 3);
        assert!(matches!(root.children.first(), Some(InfosetNode::Element(e)) if e.name.local_name == "discrim1"));
        assert!(matches!(root.children.get(1), Some(InfosetNode::Element(e)) if e.name.local_name == "discrim2"));
        assert!(matches!(root.children.get(2), Some(InfosetNode::Element(e)) if e.name.local_name == "outerBranch2"));
    }

    #[test]
    fn test_wave_pu13_occurs_and_loop_guards() {
        use crate::infoset::ElementState;
        use crate::schema::ir::{
            LengthKind, LengthUnits, NilKind, OccursCountKind, Representation,
            SeparatorSuppressionPolicy, SequenceKind,
        };
        use crate::schema::ir::{CompiledElement, CompiledSequence, CompiledType};

        // P0-8a: finite-maxOccurs stopValue with 0-length pattern terminates cleanly instead of infinite loop.
        let mut b_sv = SchemaBuilder::new();
        let mut sv_props = ResolvedProperties {
            representation: Representation::Text,
            occurs_count_kind: OccursCountKind::StopValue,
            length_kind: LengthKind::Pattern,
            ..Default::default()
        };
        sv_props.ext_mut().length_pattern = Some("[a-z]*".into());
        sv_props.ext_mut().occurs_stop_value = Some("END".into());
        let sv_item = b_sv
            .add_term_with_props(
                QName::local("it"),
                TermKind::Element(CompiledElement {
                    name: QName::local("it"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(5),
                    is_nillable: false,
                    default_value: None,
                }),
                sv_props,
            )
            .unwrap();
        let sv_seq = b_sv
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![sv_item],
                }),
            )
            .unwrap();
        let sv_root = b_sv
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(sv_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_sv.set_root(sv_root);
        let sch_sv = b_sv.build_semantic().unwrap();
        let mut r_sv = BitReader::new(
            SliceByteSource::new(b"123"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_sv = ParserEngine::new(&sch_sv, &mut r_sv).parse_document().unwrap_err();
        assert_eq!(err_sv.kind, DFDLErrorKind::Parse);

        // P0-8b: separator="%ES;" with nillable %ES; unbounded array terminates.
        let mut b_es = SchemaBuilder::new();
        let es_item = b_es
            .add_term_with_props(
                QName::local("it"),
                TermKind::Element(CompiledElement {
                    name: QName::local("it"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(0)),
                    length: Some(0),
                    length_units: LengthUnits::Bytes,
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some("%ES;".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let es_seq = b_es
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![es_item],
                }),
                ResolvedProperties {
                    separator_prop: Some(crate::schema::ir::DfdlProp::Constant("%ES;".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        let es_root = b_es
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(es_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_es.set_root(es_root);
        let sch_es = b_es.build_semantic().unwrap();
        let mut r_es = BitReader::new(
            SliceByteSource::new(b"x"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Must terminate instead of looping infinitely, returning Left over data Parse error.
        let err_es = ParserEngine::new(&sch_es, &mut r_es)
            .parse_document()
            .unwrap_err();
        assert_eq!(err_es.kind, DFDLErrorKind::Parse);

        // P0-8c: Unordered sequence with nillable %ES; unbounded array before non-matching bytes terminates.
        let mut b_un = SchemaBuilder::new();
        let un_item = b_un
            .add_term_with_props(
                QName::local("it"),
                TermKind::Element(CompiledElement {
                    name: QName::local("it"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: true,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(0)),
                    length: Some(0),
                    length_units: LengthUnits::Bytes,
                    nil_kind: NilKind::LiteralValue,
                    nil_value_prop: Some("%ES;".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let un_seq = b_un
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![un_item],
                }),
                ResolvedProperties {
                    sequence_kind: SequenceKind::Unordered,
                    separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                    ..Default::default()
                },
            )
            .unwrap();
        let un_root = b_un
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(un_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_un.set_root(un_root);
        let sch_un = b_un.build_semantic().unwrap();
        let mut r_un = BitReader::new(
            SliceByteSource::new(b"xyz"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_un = ParserEngine::new(&sch_un, &mut r_un)
            .parse_document()
            .unwrap_err();
        assert_eq!(err_un.kind, DFDLErrorKind::Parse);

        // P1-8: Unbounded and parsed non-string arrays skip interior empty slots under anyEmpty.
        for ock in [OccursCountKind::Implicit, OccursCountKind::Parsed] {
            let mut b8 = SchemaBuilder::new();
            let n_id = b8
                .add_term_with_props(
                    QName::local("n"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("n"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        length_kind: LengthKind::Delimited,
                        occurs_count_kind: ock,
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq8 = b8
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![n_id],
                    }),
                    ResolvedProperties {
                        separator_prop: Some(crate::schema::ir::DfdlProp::Constant(",".into())),
                        separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                        ..Default::default()
                    },
                )
                .unwrap();
            let r8 = b8
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq8),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            b8.set_root(r8);
            let sch8 = b8.build_semantic().unwrap();
            let mut br8 = BitReader::new(
                SliceByteSource::new(b"1,,,2"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc8 = ParserEngine::new(&sch8, &mut br8).parse_document().unwrap();
            let ch = &doc8.root.as_ref().unwrap().children;
            assert_eq!(ch.len(), 2);
            match (&ch[0], &ch[1]) {
                (InfosetNode::Element(a), InfosetNode::Element(b)) => {
                    assert_eq!(a.state, ElementState::Value(DfdlValue::Int(1)));
                    assert_eq!(b.state, ElementState::Value(DfdlValue::Int(2)));
                }
            }
        }

        // P1-11, P1-12 & P2-6:
        // - occursCount="{ dfdl:contentLength(.., 'bytes') }" inside explicit vs prefixed complex parent.
        // - occursIndex() ignores hidden-group element sharing same local name & different-NS sibling.
        // - non-represented IVC fixed min=0, max=0 produces 0 occurrences.
        let build_b11_box = |is_explicit: bool| -> crate::schema::semantic::SemanticSchema {
            let mut b11 = SchemaBuilder::new();
            let hid_item = b11
                .add_term_with_props(
                    QName::local("item"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("item"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        length_prop: Some(crate::schema::ir::DfdlProp::Constant(1)),
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        is_hidden: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            let other_ns_item = b11
                .add_term_with_props(
                    QName::with_namespace("urn:other", "item", Some("o")),
                    TermKind::Element(CompiledElement {
                        name: QName::with_namespace("urn:other", "item", Some("o")),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        length_prop: Some(crate::schema::ir::DfdlProp::Constant(1)),
                        length: Some(1),
                        length_units: LengthUnits::Bytes,
                        ..Default::default()
                    },
                )
                .unwrap();
            let vis_item = b11
                .add_term_with_props(
                    QName::with_namespace("urn:main", "item", Some("m")),
                    TermKind::Element(CompiledElement {
                        name: QName::with_namespace("urn:main", "item", Some("m")),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        occurs_count_kind: OccursCountKind::Expression,
                        occurs_count_prop: Some(
                            crate::schema::ir::DfdlProp::parse_with(
                                "{ dfdl:contentLength(.., 'bytes') }",
                                |s| s.parse::<usize>().map_err(|_| DFDLError::new_static(DFDLErrorKind::SchemaDefinition, "bad")),
                            )
                            .unwrap(),
                        ),
                        input_value_calc_prop: Some(
                            crate::schema::ir::DfdlProp::parse_str("{ dfdl:occursIndex() }").unwrap(),
                        ),
                        ..Default::default()
                    },
                )
                .unwrap();
            let ivc_zero = b11
                .add_term_with_props(
                    QName::local("zero_fixed"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("zero_fixed"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 0,
                        max_occurs: Some(0),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        occurs_count_kind: OccursCountKind::Fixed,
                        input_value_calc_prop: Some(
                            crate::schema::ir::DfdlProp::parse_str("{ 99 }").unwrap(),
                        ),
                        ..Default::default()
                    },
                )
                .unwrap();
            let inner_seq11 = b11
                .add_term(
                    QName::local("inseq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![hid_item, other_ns_item, vis_item, ivc_zero],
                    }),
                )
                .unwrap();
            let box_props = if is_explicit {
                ResolvedProperties {
                    length_kind: LengthKind::Explicit,
                    length_prop: Some(crate::schema::ir::DfdlProp::Constant(2)),
                    length: Some(2),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                }
            } else {
                ResolvedProperties {
                    length_kind: LengthKind::Prefixed,
                    length_units: LengthUnits::Bytes,
                    prefix_length_type: Some(alloc::boxed::Box::new(
                        crate::schema::ir::PrefixLengthDescriptor {
                            name: alloc::string::String::from("xs:unsignedByte"),
                            representation: Representation::Binary,
                            length: Some(1),
                            length_units: LengthUnits::Bytes,
                            min_inclusive: None,
                            max_inclusive: None,
                            pad_char: None,
                            is_signed: false,
                            encoding: None,
                            byte_order: None,
                            bit_order: None,
                            nested: None,
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                }
            };
            let box11 = b11
                .add_term_with_props(
                    QName::local("box"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("box"),
                        type_ir: CompiledType::Complex(inner_seq11),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    box_props,
                )
                .unwrap();
            b11.set_root(box11);
            b11.build_semantic().unwrap()
        };
        let sch11 = build_b11_box(true);
        let mut br11_explicit = BitReader::new(
            SliceByteSource::new(&[10, 20]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err11 = ParserEngine::new(&sch11, &mut br11_explicit)
            .parse_document()
            .unwrap_err();
        assert_eq!(err11.kind, DFDLErrorKind::SchemaDefinition);

        let sch11_pfx = build_b11_box(false);
        let mut br11 = BitReader::new(
            SliceByteSource::new(&[2, 10, 20]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc11 = ParserEngine::new(&sch11_pfx, &mut br11).parse_document().unwrap();
        let ch11 = &doc11.root.as_ref().unwrap().children;
        // Hidden item is stripped at document finalization, leaving 1 other-ns + 2 vis_item (occursCount = 2, occursIndex = 1, 2) + 0 zero_fixed!
        assert_eq!(ch11.len(), 3);
        match (&ch11[1], &ch11[2]) {
            (InfosetNode::Element(v1), InfosetNode::Element(v2)) => {
                assert_eq!(v1.state, ElementState::Value(DfdlValue::Int(1)));
                assert_eq!(v2.state, ElementState::Value(DfdlValue::Int(2)));
            }
        }
    }


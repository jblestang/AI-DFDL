use super::*;

    /// Verifies virtual decimal formatting and binary parser operations (float, double, boolean, hexBinary, limits).
    #[test]
    fn test_binary_parser_comprehensive_coverage() {
        use crate::schema::ir::{BinaryBooleanRep, BinaryCalendarRep, BinaryNumberRep, LengthUnits};

        // 1. format_virtual_decimal
        assert_eq!(ParserEngine::<SliceByteSource>::format_virtual_decimal(12345, 0), "12345");
        assert_eq!(ParserEngine::<SliceByteSource>::format_virtual_decimal(12345, -2), "1234500");
        assert_eq!(ParserEngine::<SliceByteSource>::format_virtual_decimal(12345, 2), "123.45");
        assert_eq!(ParserEngine::<SliceByteSource>::format_virtual_decimal(12, 4), "0.0012");
        assert_eq!(ParserEngine::<SliceByteSource>::format_virtual_decimal(-12345, 2), "-123.45");
        assert_eq!(ParserEngine::<SliceByteSource>::format_virtual_decimal(-5, 3), "-0.005");

        let schema = dummy_schema();

        // 2. Binary Float & Double (BigEndian & LittleEndian)
        let float_bytes = [0x42, 0xF6, 0xE6, 0x66]; // 123.45f32 in BE
        let src = SliceByteSource::new(&float_bytes);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);

        let mut props_float = ResolvedProperties::default();
        props_float.byte_order = ByteOrder::BigEndian;
        props_float.representation = Representation::Binary;
        let val_float = engine.parse_binary_value(DfdlSimpleType::Float, &props_float, None).unwrap();
        if let DfdlValue::Float(f) = val_float {
            assert!((f - 123.45).abs() < 0.01);
        } else {
            panic!("Expected Float");
        }

        let double_bytes = [0x40, 0x5E, 0xDC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCD]; // 123.45f64 in BE
        let src_d = SliceByteSource::new(&double_bytes);
        let mut reader_d = BitReader::new(src_d, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine_d = ParserEngine::new(&schema, &mut reader_d);

        let mut props_double = ResolvedProperties::default();
        props_double.byte_order = ByteOrder::BigEndian;
        let val_double = engine_d.parse_binary_value(DfdlSimpleType::Double, &props_double, None).unwrap();
        if let DfdlValue::Double(d) = val_double {
            assert!((d - 123.45).abs() < 0.001);
        } else {
            panic!("Expected Double");
        }

        // 3. Binary Boolean custom representation match and mismatch error
        let bool_bytes = [0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02];
        let src_b = SliceByteSource::new(&bool_bytes);
        let mut reader_b = BitReader::new(src_b, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine_b = ParserEngine::new(&schema, &mut reader_b);

        let mut props_bool = ResolvedProperties::default();
        props_bool.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(1);
        props_bool.boolean_mut().binary_boolean_false_rep = BinaryBooleanRep::Value(0);
        let val_b_true = engine_b.parse_binary_value(DfdlSimpleType::Boolean, &props_bool, None).unwrap();
        assert_eq!(val_b_true, DfdlValue::Boolean(true));

        // Reading value 2 matches neither 1 nor 0 -> Parse Error
        assert!(engine_b.parse_binary_value(DfdlSimpleType::Boolean, &props_bool, None).is_err());

        // 4. Binary integer bit bounds validation (SDE)
        let dummy_bytes = [0xAA, 0xBB];
        let src_lim = SliceByteSource::new(&dummy_bytes);
        let mut reader_lim = BitReader::new(src_lim, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine_lim = ParserEngine::new(&schema, &mut reader_lim);

        let mut props_lim = ResolvedProperties::default();
        props_lim.length_units = LengthUnits::Bits;

        // Unsigned with 0 bits -> SDE
        assert!(engine_lim.parse_binary_value(DfdlSimpleType::UnsignedInt, &props_lim, Some(0)).is_err());

        // Signed with 0 bits -> SDE
        assert!(engine_lim.parse_binary_value(DfdlSimpleType::Int, &props_lim, Some(0)).is_err());

        // Byte with 10 bits (> 8) -> SDE
        assert!(engine_lim.parse_binary_value(DfdlSimpleType::Byte, &props_lim, Some(10)).is_err());

        // 5. HexBinary length in bits and max length limit
        let hex_data = [0xAB, 0xCD, 0xEF];
        let src_hex = SliceByteSource::new(&hex_data);
        let mut reader_hex = BitReader::new(src_hex, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine_hex = ParserEngine::new(&schema, &mut reader_hex);

        let mut props_hex = ResolvedProperties::default();
        props_hex.length_units = LengthUnits::Bits;
        let hex_val = engine_hex.parse_binary_value(DfdlSimpleType::HexBinary, &props_hex, Some(12)).unwrap();
        if let DfdlValue::HexBinary(b) = hex_val {
            assert_eq!(b.len(), 2);
        } else {
            panic!("Expected HexBinary");
        }

        // 6. Packed decimal negative rejection when decimalSigned='no'
        let neg_packed = [0x12, 0x3D]; // -123 in packed decimal
        let src_pack = SliceByteSource::new(&neg_packed);
        let mut reader_pack = BitReader::new(src_pack, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine_pack = ParserEngine::new(&schema, &mut reader_pack);

        let mut props_pack = ResolvedProperties::default();
        props_pack.binary_number_rep = BinaryNumberRep::Packed;
        props_pack.decimal_signed = false;
        assert!(engine_pack.parse_binary_value(DfdlSimpleType::Int, &props_pack, Some(2)).is_err());

        // 7. Packed decimal valid conversions across types
        let parse_bin = |bytes: &[u8], st: DfdlSimpleType, p: &ResolvedProperties, len: Option<usize>| {
            let src = SliceByteSource::new(bytes);
            let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng = ParserEngine::new(&schema, &mut reader);
            eng.parse_binary_value(st, p, len)
        };

        let pos_packed = [0x01, 0x2C]; // +12 in packed decimal (2 bytes)
        props_pack.decimal_signed = true;

        assert_eq!(parse_bin(&pos_packed, DfdlSimpleType::Short, &props_pack, Some(2)).unwrap(), DfdlValue::Short(12));
        assert_eq!(parse_bin(&pos_packed, DfdlSimpleType::Byte, &props_pack, Some(2)).unwrap(), DfdlValue::Byte(12));
        assert_eq!(parse_bin(&pos_packed, DfdlSimpleType::UnsignedLong, &props_pack, Some(2)).unwrap(), DfdlValue::UnsignedLong(12));
        assert_eq!(parse_bin(&pos_packed, DfdlSimpleType::UnsignedInt, &props_pack, Some(2)).unwrap(), DfdlValue::UnsignedInt(12));
        assert_eq!(parse_bin(&pos_packed, DfdlSimpleType::UnsignedShort, &props_pack, Some(2)).unwrap(), DfdlValue::UnsignedShort(12));
        assert_eq!(parse_bin(&pos_packed, DfdlSimpleType::UnsignedByte, &props_pack, Some(2)).unwrap(), DfdlValue::UnsignedByte(12));
        assert_eq!(parse_bin(&pos_packed, DfdlSimpleType::Decimal, &props_pack, Some(2)).unwrap(), DfdlValue::Decimal("12".into()));

        // Packed decimal out of range for Byte
        let big_packed = [0x12, 0x34, 0x5C]; // +12345
        assert!(parse_bin(&big_packed, DfdlSimpleType::Byte, &props_pack, Some(3)).is_err());
        assert!(parse_bin(&big_packed, DfdlSimpleType::Short, &props_pack, Some(3)).is_ok());

        // 8. BCD conversions across types and errors
        let bcd_data = [0x12, 0x34]; // 1234 in BCD
        let mut props_bcd = ResolvedProperties::default();
        props_bcd.binary_number_rep = BinaryNumberRep::Bcd;

        assert_eq!(parse_bin(&bcd_data, DfdlSimpleType::Int, &props_bcd, Some(2)).unwrap(), DfdlValue::Int(1234));
        assert_eq!(parse_bin(&bcd_data, DfdlSimpleType::Short, &props_bcd, Some(2)).unwrap(), DfdlValue::Short(1234));
        assert_eq!(parse_bin(&bcd_data, DfdlSimpleType::UnsignedLong, &props_bcd, Some(2)).unwrap(), DfdlValue::UnsignedLong(1234));
        assert_eq!(parse_bin(&bcd_data, DfdlSimpleType::UnsignedInt, &props_bcd, Some(2)).unwrap(), DfdlValue::UnsignedInt(1234));
        assert_eq!(parse_bin(&bcd_data, DfdlSimpleType::UnsignedShort, &props_bcd, Some(2)).unwrap(), DfdlValue::UnsignedShort(1234));
        assert!(parse_bin(&bcd_data, DfdlSimpleType::Byte, &props_bcd, Some(2)).is_err()); // 1234 > 127

        // BCD invalid nibble
        let bad_bcd = [0x1F];
        assert!(parse_bin(&bad_bcd, DfdlSimpleType::Int, &props_bcd, Some(1)).is_err());

        // 9. Sub-byte binary strings (X-DFDL-BITS, X-DFDL-HEX, X-DFDL-OCTAL, X-DFDL-6-BIT)
        let bits_data = [0xA5]; // 10100101
        let mut props_sub = ResolvedProperties::default();
        props_sub.representation = Representation::Binary;
        props_sub.encoding = "X-DFDL-BITS".into();
        let val_bits = parse_bin(&bits_data, DfdlSimpleType::String, &props_sub, Some(4)).unwrap();
        assert_eq!(val_bits, DfdlValue::String("1010".into()));

        props_sub.encoding = "X-DFDL-HEX".into();
        let val_hex_s = parse_bin(&bits_data, DfdlSimpleType::String, &props_sub, Some(2)).unwrap();
        assert_eq!(val_hex_s, DfdlValue::String("A5".into()));

        // 10. UTF-8 binary string by characters lengthUnits
        let utf8_chars_data = [0x41, 0xC3, 0xA9]; // "Aé" (2 characters, 3 bytes)
        let mut props_u8 = ResolvedProperties::default();
        props_u8.representation = Representation::Binary;
        props_u8.encoding = "UTF-8".into();
        props_u8.length_units = LengthUnits::Characters;
        let val_u8 = parse_bin(&utf8_chars_data, DfdlSimpleType::String, &props_u8, Some(2)).unwrap();
        assert_eq!(val_u8, DfdlValue::String("Aé".into()));

        // 11. HexBinary max length limit
        let mut schema_hex_lim = dummy_schema();
        schema_hex_lim.max_hex_binary_length_in_bytes = Some(2);
        let raw_hex = [0x11, 0x22, 0x33];
        let src_hl = SliceByteSource::new(&raw_hex);
        let mut reader_hl = BitReader::new(src_hl, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine_hl = ParserEngine::new(&schema_hex_lim, &mut reader_hl);
        let mut props_hl = ResolvedProperties::default();
        props_hl.representation = Representation::Binary;
        assert!(engine_hl.parse_binary_value(DfdlSimpleType::HexBinary, &props_hl, Some(3)).is_err());

        // 12. Binary Calendar (Packed positive & negative error, BCD valid & invalid nibble, IBM4690Packed)
        let mut props_cal = ResolvedProperties::default();
        props_cal.representation = Representation::Binary;
        props_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        props_cal.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
        let cal_bytes = [0x02, 0x02, 0x61, 0x00, 0x7C]; // 020261007 + C -> digits ends with 20261007
        let v_date = parse_bin(&cal_bytes, DfdlSimpleType::Date, &props_cal, Some(5));
        assert!(v_date.is_ok());

        let cal_neg_bytes = [0x02, 0x02, 0x61, 0x00, 0x7D]; // Negative D -> error
        assert!(parse_bin(&cal_neg_bytes, DfdlSimpleType::Date, &props_cal, Some(5)).is_err());

        props_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
        let cal_bcd = [0x20, 0x26, 0x10, 0x07];
        assert!(parse_bin(&cal_bcd, DfdlSimpleType::Date, &props_cal, Some(4)).is_ok());
        let cal_bad_bcd_high = [0xA0, 0x26, 0x10, 0x07];
        assert!(parse_bin(&cal_bad_bcd_high, DfdlSimpleType::Date, &props_cal, Some(4)).is_err());
        let cal_bad_bcd_low = [0x0F, 0x26, 0x10, 0x07];
        assert!(parse_bin(&cal_bad_bcd_low, DfdlSimpleType::Date, &props_cal, Some(4)).is_err());

        props_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Ibm4690Packed;
        assert!(parse_bin(&cal_bcd, DfdlSimpleType::Date, &props_cal, Some(4)).is_ok());

        // 13. Binary Decimal LittleEndian (16, 24, 32, 64-bit) with virtual point
        let mut props_dec = ResolvedProperties::default();
        props_dec.representation = Representation::Binary;
        props_dec.byte_order = ByteOrder::LittleEndian;
        props_dec.binary_decimal_virtual_point = 2;
        props_dec.decimal_signed = true;
        props_dec.length_units = LengthUnits::Bits;

        let d16 = [0xD2, 0x04]; // 1234 in LE
        assert_eq!(parse_bin(&d16, DfdlSimpleType::Decimal, &props_dec, Some(16)).unwrap(), DfdlValue::Decimal("12.34".into()));

        let d24 = [0x40, 0xE2, 0x01]; // 123456 in LE 24-bit
        assert_eq!(parse_bin(&d24, DfdlSimpleType::Decimal, &props_dec, Some(24)).unwrap(), DfdlValue::Decimal("1234.56".into()));

        let d32 = [0xD2, 0x04, 0x00, 0x00];
        assert_eq!(parse_bin(&d32, DfdlSimpleType::Decimal, &props_dec, Some(32)).unwrap(), DfdlValue::Decimal("12.34".into()));

        let d64 = [0xD2, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(parse_bin(&d64, DfdlSimpleType::Decimal, &props_dec, Some(64)).unwrap(), DfdlValue::Decimal("12.34".into()));

        // 13b. Arbitrary-precision Binary Decimal (>64 bits: 128-bit unsigned and 256-bit signed)
        let mut props_bigdec = ResolvedProperties::default();
        props_bigdec.representation = Representation::Binary;
        props_bigdec.byte_order = ByteOrder::BigEndian;
        props_bigdec.length_units = LengthUnits::Bytes;

        let d128 = [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x19, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99, 0x99];
        assert_eq!(
            parse_bin(&d128, DfdlSimpleType::Decimal, &props_bigdec, Some(16)).unwrap(),
            DfdlValue::Decimal("1844674407370955161".into())
        );

        let mut d256_neg = [0xFFu8; 32];
        for b in &mut d256_neg[24..32] {
            *b = 0x00;
        }
        props_bigdec.decimal_signed = true;
        assert_eq!(
            parse_bin(&d256_neg, DfdlSimpleType::Decimal, &props_bigdec, Some(32)).unwrap(),
            DfdlValue::Decimal("-18446744073709551616".into())
        );

        // 14. Binary Boolean LittleEndian (16, 64-bit)
        let mut props_bool2 = ResolvedProperties::default();
        props_bool2.representation = Representation::Binary;
        props_bool2.byte_order = ByteOrder::LittleEndian;
        props_bool2.length_units = LengthUnits::Bits;
        props_bool2.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(1);
        props_bool2.boolean_mut().binary_boolean_false_rep = BinaryBooleanRep::Value(0);

        assert_eq!(parse_bin(&[0x01, 0x00], DfdlSimpleType::Boolean, &props_bool2, Some(16)).unwrap(), DfdlValue::Boolean(true));
        assert_eq!(parse_bin(&[0x00, 0x00], DfdlSimpleType::Boolean, &props_bool2, Some(16)).unwrap(), DfdlValue::Boolean(false));
        assert_eq!(parse_bin(&[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], DfdlSimpleType::Boolean, &props_bool2, Some(64)).unwrap(), DfdlValue::Boolean(true));

        // 15. Binary Integers with LittleEndian
        let mut props_int = ResolvedProperties::default();
        props_int.representation = Representation::Binary;
        props_int.byte_order = ByteOrder::LittleEndian;

        assert_eq!(parse_bin(&[0x2A, 0x00], DfdlSimpleType::Short, &props_int, None).unwrap(), DfdlValue::Short(42));
        assert_eq!(parse_bin(&[0x2A, 0x00, 0x00, 0x00], DfdlSimpleType::Int, &props_int, None).unwrap(), DfdlValue::Int(42));
        assert_eq!(parse_bin(&[0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], DfdlSimpleType::Long, &props_int, None).unwrap(), DfdlValue::Long(42));
        assert_eq!(parse_bin(&[0x2A, 0x00], DfdlSimpleType::UnsignedShort, &props_int, None).unwrap(), DfdlValue::UnsignedShort(42));
        assert_eq!(parse_bin(&[0x2A, 0x00, 0x00, 0x00], DfdlSimpleType::UnsignedInt, &props_int, None).unwrap(), DfdlValue::UnsignedInt(42));
        assert_eq!(parse_bin(&[0x2A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], DfdlSimpleType::UnsignedLong, &props_int, None).unwrap(), DfdlValue::UnsignedLong(42));
        assert_eq!(parse_bin(&[0x2A], DfdlSimpleType::Byte, &props_int, None).unwrap(), DfdlValue::Byte(42));
        assert_eq!(parse_bin(&[0x2A], DfdlSimpleType::UnsignedByte, &props_int, None).unwrap(), DfdlValue::UnsignedByte(42));

        // 16. HexBinary with Bits lengthUnits and partial byte
        let mut props_hex = ResolvedProperties::default();
        props_hex.representation = Representation::Binary;
        props_hex.length_units = LengthUnits::Bits;
        props_hex.bit_order = BitOrder::MostSignificantBitFirst;
        assert_eq!(parse_bin(&[0xA0], DfdlSimpleType::HexBinary, &props_hex, Some(4)).unwrap(), DfdlValue::HexBinary(alloc::vec![0xA0]));

        // 17. IBM 4690 packed integer conversion
        let mut props_ibm = ResolvedProperties::default();
        props_ibm.binary_number_rep = BinaryNumberRep::Ibm4690Packed;
        props_ibm.decimal_signed = true;
        let ibm_data = [0x12];
        assert_eq!(parse_bin(&ibm_data, DfdlSimpleType::Short, &props_ibm, Some(1)).unwrap(), DfdlValue::Short(12));

        // 18. Sub-byte strings (BASE4 and OCTAL)
        let mut props_sub_types = ResolvedProperties::default();
        props_sub_types.representation = Representation::Binary;
        props_sub_types.encoding = "X-DFDL-BASE4".into();
        assert_eq!(parse_bin(&[0x1B], DfdlSimpleType::String, &props_sub_types, Some(4)).unwrap(), DfdlValue::String("0123".into()));
        props_sub_types.encoding = "X-DFDL-OCTAL".into();
        assert_eq!(parse_bin(&[0x2B], DfdlSimpleType::String, &props_sub_types, Some(2)).unwrap(), DfdlValue::String("12".into()));

        // 19. Sub-byte string without explicit length reading until EOF (lines 614-622)
        let sub_unbounded = parse_bin(&[0x1B], DfdlSimpleType::String, &props_sub_types, None).unwrap();
        assert!(matches!(sub_unbounded, DfdlValue::String(_)));

        // 20. Binary string with LengthUnits::Characters and UTF-8 multi-byte characters (lines 629-647)
        let mut props_utf8 = ResolvedProperties::default();
        props_utf8.representation = Representation::Binary;
        props_utf8.encoding = "UTF-8".into();
        props_utf8.length_units = LengthUnits::Characters;
        let utf8_data = [0xC3, 0xA9, 0xE2, 0x82, 0xAC];
        let utf8_res = parse_bin(&utf8_data, DfdlSimpleType::String, &props_utf8, Some(2)).unwrap();
        assert_eq!(utf8_res, DfdlValue::String("\u{00E9}\u{20AC}".into()));

        // 21. Binary string with LengthUnits::Bits and LengthUnits::Bytes (lines 648-668)
        let mut props_str_bits = ResolvedProperties::default();
        props_str_bits.representation = Representation::Binary;
        props_str_bits.encoding = "ASCII".into();
        props_str_bits.length_units = LengthUnits::Bits;
        props_str_bits.bit_order = BitOrder::MostSignificantBitFirst;
        let str_bits_res = parse_bin(b"AB", DfdlSimpleType::String, &props_str_bits, Some(16)).unwrap();
        assert_eq!(str_bits_res, DfdlValue::String("AB".into()));

        let mut props_str_bytes = ResolvedProperties::default();
        props_str_bytes.representation = Representation::Binary;
        props_str_bytes.encoding = "ASCII".into();
        props_str_bytes.length_units = LengthUnits::Bytes;
        let str_bytes_res = parse_bin(b"Test", DfdlSimpleType::String, &props_str_bytes, Some(4)).unwrap();
        assert_eq!(str_bytes_res, DfdlValue::String("Test".into()));

        // 22. Binary Decimal with virtual point (lines 396-402)
        let mut props_vdec = ResolvedProperties::default();
        props_vdec.representation = Representation::Binary;
        props_vdec.binary_number_rep = BinaryNumberRep::Bcd;
        props_vdec.binary_decimal_virtual_point = 2;
        let bcd_dec = parse_bin(&[0x12, 0x34], DfdlSimpleType::Decimal, &props_vdec, Some(2)).unwrap();
        assert_eq!(bcd_dec, DfdlValue::Decimal("12.34".into()));

        // 23. Binary Calendar Date and Time variants (lines 740-744, 809-812)
        let mut props_cal_date = ResolvedProperties::default();
        props_cal_date.representation = Representation::Binary;
        props_cal_date.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
        props_cal_date.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
        let date_bcd = parse_bin(&[0x20, 0x26, 0x10, 0x08], DfdlSimpleType::Date, &props_cal_date, Some(4)).unwrap();
        assert!(matches!(date_bcd, DfdlValue::Date(_)));

        let mut props_cal_time = ResolvedProperties::default();
        props_cal_time.representation = Representation::Binary;
        props_cal_time.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
        props_cal_time.calendar_mut().calendar_pattern_prop = Some("HHmmss".into());
        let time_bcd = parse_bin(&[0x14, 0x30, 0x00], DfdlSimpleType::Time, &props_cal_time, Some(3)).unwrap();
        assert!(matches!(time_bcd, DfdlValue::Time(_)));

        // Negative packed calendar error for Date and Time
        let mut props_neg_cal = ResolvedProperties::default();
        props_neg_cal.representation = Representation::Binary;
        props_neg_cal.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        props_neg_cal.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
        let neg_packed_data = [0x02, 0x02, 0x61, 0x00, 0x8D];
        assert!(parse_bin(&neg_packed_data, DfdlSimpleType::Date, &props_neg_cal, Some(5)).is_err());
        assert!(parse_bin(&neg_packed_data, DfdlSimpleType::Time, &props_neg_cal, Some(5)).is_err());

        // 24. Out of range error branches for packed/BCD numbers (lines 235-250, 340-392)
        let mut props_packed_err = ResolvedProperties::default();
        props_packed_err.binary_number_rep = BinaryNumberRep::Packed;
        let huge_packed = [0x99, 0x99, 0x99, 0x9C];
        assert!(parse_bin(&huge_packed, DfdlSimpleType::Short, &props_packed_err, Some(4)).is_err());
        assert!(parse_bin(&huge_packed, DfdlSimpleType::Byte, &props_packed_err, Some(4)).is_err());
        assert!(parse_bin(&huge_packed, DfdlSimpleType::UnsignedShort, &props_packed_err, Some(4)).is_err());
        assert!(parse_bin(&huge_packed, DfdlSimpleType::UnsignedByte, &props_packed_err, Some(4)).is_err());

        // 25. 128-bit integer with insufficient data / EOF (lines 54-65)
        let mut props_128 = ResolvedProperties::default();
        props_128.representation = Representation::Binary;
        props_128.length_units = LengthUnits::Bits;
        assert!(parse_bin(&[0x42], DfdlSimpleType::Long, &props_128, Some(128)).is_err());
        let bytes_64 = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        assert!(parse_bin(&bytes_64, DfdlSimpleType::Long, &props_128, Some(128)).is_err());

        // 26. Boolean representations and byte orders (lines 465, 470, 473, 482, 508)
        let mut props_bool_be16 = ResolvedProperties::default();
        props_bool_be16.representation = Representation::Binary;
        props_bool_be16.byte_order = ByteOrder::BigEndian;
        props_bool_be16.length_units = LengthUnits::Bits;
        props_bool_be16.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(1);
        assert_eq!(parse_bin(&[0x00, 0x01], DfdlSimpleType::Boolean, &props_bool_be16, Some(16)).unwrap(), DfdlValue::Boolean(true));

        let mut props_bool_le32 = ResolvedProperties::default();
        props_bool_le32.representation = Representation::Binary;
        props_bool_le32.byte_order = ByteOrder::LittleEndian;
        props_bool_le32.length_units = LengthUnits::Bits;
        props_bool_le32.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(1);
        assert_eq!(parse_bin(&[0x01, 0x00, 0x00, 0x00], DfdlSimpleType::Boolean, &props_bool_le32, Some(32)).unwrap(), DfdlValue::Boolean(true));

        let mut props_bool_be64 = ResolvedProperties::default();
        props_bool_be64.representation = Representation::Binary;
        props_bool_be64.byte_order = ByteOrder::BigEndian;
        props_bool_be64.length_units = LengthUnits::Bits;
        props_bool_be64.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(-1);
        assert_eq!(parse_bin(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF], DfdlSimpleType::Boolean, &props_bool_be64, Some(64)).unwrap(), DfdlValue::Boolean(true));

        let mut props_bool_def = ResolvedProperties::default();
        props_bool_def.representation = Representation::Binary;
        assert_eq!(parse_bin(&[0x00, 0x00, 0x00, 0x05], DfdlSimpleType::Boolean, &props_bool_def, None).unwrap(), DfdlValue::Boolean(true));

        // 27. Float LittleEndian (line 518)
        let mut props_float_le = ResolvedProperties::default();
        props_float_le.representation = Representation::Binary;
        props_float_le.byte_order = ByteOrder::LittleEndian;
        let float_le_bytes = [0x66, 0xE6, 0xF6, 0x42];
        let v_flt_le = parse_bin(&float_le_bytes, DfdlSimpleType::Float, &props_float_le, None).unwrap();
        if let DfdlValue::Float(f) = v_flt_le {
            assert!((f - 123.45).abs() < 0.01);
        }

        // 28. 4-byte UTF-8 character and sub-byte 6-BIT / partial bit string (lines 598, 605, 638, 656)
        let mut props_u8_4 = ResolvedProperties::default();
        props_u8_4.representation = Representation::Binary;
        props_u8_4.encoding = "UTF-8".into();
        props_u8_4.length_units = LengthUnits::Characters;
        let emoji_data = [0xF0, 0x9F, 0x98, 0x80];
        assert_eq!(parse_bin(&emoji_data, DfdlSimpleType::String, &props_u8_4, Some(1)).unwrap(), DfdlValue::String("😀".into()));

        let mut props_6bit = ResolvedProperties::default();
        props_6bit.representation = Representation::Binary;
        props_6bit.encoding = "X-DFDL-6-BIT-DFI-264.2".into();
        props_6bit.length_units = LengthUnits::Bits;
        let res_6bit = parse_bin(&[0x04], DfdlSimpleType::String, &props_6bit, Some(6)).unwrap();
        assert!(matches!(res_6bit, DfdlValue::String(_)));

        let mut props_partial = ResolvedProperties::default();
        props_partial.representation = Representation::Binary;
        props_partial.encoding = "ASCII".into();
        props_partial.length_units = LengthUnits::Bits;
        props_partial.bit_order = BitOrder::MostSignificantBitFirst;
        let res_part = parse_bin(&[0b01000001], DfdlSimpleType::String, &props_partial, Some(7)).unwrap();
        assert!(matches!(res_part, DfdlValue::String(_)));

        // 29. Binary integer with xs:unsignedLong out of range for negative value (lines 254-258)
        let mut props_ulong = ResolvedProperties::default();
        props_ulong.representation = Representation::Binary;
        props_ulong.binary_number_rep = BinaryNumberRep::Packed;
        props_ulong.decimal_signed = true;
        let neg_bytes = [0x12, 0x3D];
        let err_ulong = parse_bin(&neg_bytes, DfdlSimpleType::UnsignedLong, &props_ulong, Some(2)).unwrap_err();
        assert!(err_ulong.message.as_str().contains("out of range for type xs:unsignedLong"));

        // 30. BCD out of range checks for integer and unsigned types (lines 340-394)
        let mut props_bcd = ResolvedProperties::default();
        props_bcd.representation = Representation::Binary;
        props_bcd.binary_number_rep = BinaryNumberRep::Bcd;
        props_bcd.length_units = LengthUnits::Bytes;

        // BCD > i32::MAX for Int (2147483648)
        let bcd_int_overflow = [0x21, 0x47, 0x48, 0x36, 0x48];
        let err_bcd_int = parse_bin(&bcd_int_overflow, DfdlSimpleType::Int, &props_bcd, Some(5)).unwrap_err();
        assert!(err_bcd_int.message.as_str().contains("out of range for type xs:int"));

        // BCD > i16::MAX for Short (32768)
        let bcd_short_overflow = [0x03, 0x27, 0x68];
        let err_bcd_short = parse_bin(&bcd_short_overflow, DfdlSimpleType::Short, &props_bcd, Some(3)).unwrap_err();
        assert!(err_bcd_short.message.as_str().contains("out of range for type xs:short"));

        // BCD > i8::MAX for Byte (128)
        let bcd_byte_overflow = [0x01, 0x28];
        let err_bcd_byte = parse_bin(&bcd_byte_overflow, DfdlSimpleType::Byte, &props_bcd, Some(2)).unwrap_err();
        assert!(err_bcd_byte.message.as_str().contains("out of range for type xs:byte"));

        // BCD > u32::MAX for UnsignedInt (4294967296)
        let bcd_uint_overflow = [0x42, 0x94, 0x96, 0x72, 0x96];
        let err_bcd_uint = parse_bin(&bcd_uint_overflow, DfdlSimpleType::UnsignedInt, &props_bcd, Some(5)).unwrap_err();
        assert!(err_bcd_uint.message.as_str().contains("out of range for type xs:unsignedInt"));

        // BCD > u16::MAX for UnsignedShort (65536)
        let bcd_ushort_overflow = [0x06, 0x55, 0x36];
        let err_bcd_ushort = parse_bin(&bcd_ushort_overflow, DfdlSimpleType::UnsignedShort, &props_bcd, Some(3)).unwrap_err();
        assert!(err_bcd_ushort.message.as_str().contains("out of range for type xs:unsignedShort"));

        // BCD > u8::MAX for UnsignedByte (256)
        let bcd_ubyte_overflow = [0x02, 0x56];
        let err_bcd_ubyte = parse_bin(&bcd_ubyte_overflow, DfdlSimpleType::UnsignedByte, &props_bcd, Some(2)).unwrap_err();
        assert!(err_bcd_ubyte.message.as_str().contains("out of range for type xs:unsignedByte"));

        // BCD Decimal with virtual point (lines 396-402)
        let mut props_bcd_dec = props_bcd.clone();
        props_bcd_dec.binary_decimal_virtual_point = 2;
        let bcd_dec = parse_bin(&[0x12, 0x34], DfdlSimpleType::Decimal, &props_bcd_dec, Some(2)).unwrap();
        assert_eq!(bcd_dec, DfdlValue::Decimal("12.34".into()));

        // 31. Negative packed calendar for xs:date and xs:time (lines 742, 743)
        let mut props_packed_cal = ResolvedProperties::default();
        props_packed_cal.representation = Representation::Binary;
        props_packed_cal.calendar_mut().binary_calendar_rep = crate::schema::ir::BinaryCalendarRep::Packed;
        props_packed_cal.length_units = LengthUnits::Bytes;

        let neg_packed_date = [0x20, 0x26, 0x01, 0x0D]; // ends in 0x0D (negative)
        let err_p_date = parse_bin(&neg_packed_date, DfdlSimpleType::Date, &props_packed_cal, Some(4)).unwrap_err();
        assert!(err_p_date.message.as_str().contains("Unable to parse xs:date from negative packed number"));

        let neg_packed_time = [0x12, 0x30, 0x00, 0x0B]; // ends in 0x0B (negative)
        let err_p_time = parse_bin(&neg_packed_time, DfdlSimpleType::Time, &props_packed_cal, Some(4)).unwrap_err();
        assert!(err_p_time.message.as_str().contains("Unable to parse xs:time from negative packed number"));

        // 32. HexBinary exceeding maximum allowed length in bytes (lines 575-582)
        let mut builder_hex = SchemaBuilder::new();
        builder_hex.max_hex_binary_length_in_bytes = Some(2);
        let elem_hex = crate::schema::ir::CompiledElement {
            name: QName::local("hex_data"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::HexBinary),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let mut props_hex = ResolvedProperties::default();
        props_hex.representation = Representation::Binary;
        props_hex.length_kind = LengthKind::Delimited;
        let hex_id = builder_hex.add_term_with_props(QName::local("hex_data"), TermKind::Element(elem_hex), props_hex).unwrap();
        builder_hex.set_root(hex_id);
        let schema_hex = builder_hex.build().unwrap();
        let hex_bytes = [0xAA, 0xBB, 0xCC, 0xDD];
        let src_hex = SliceByteSource::new(&hex_bytes);
        let mut reader_hex = BitReader::new(src_hex, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut p_engine_hex = ParserEngine::new(&schema_hex, &mut reader_hex);
        let err_hex = p_engine_hex.parse_document().unwrap_err();
        assert!(err_hex.message.as_str().contains("exceeds maximum allowed length of 2 bytes"));

        // 33. BCD valid Byte, UnsignedByte, and Long variants (lines 364, 394, 403)
        let mut props_bcd_valid = ResolvedProperties::default();
        props_bcd_valid.representation = Representation::Binary;
        props_bcd_valid.binary_number_rep = BinaryNumberRep::Bcd;
        props_bcd_valid.length_units = LengthUnits::Bytes;

        let bcd_byte_val = parse_bin(&[0x00, 0x42], DfdlSimpleType::Byte, &props_bcd_valid, Some(2)).unwrap();
        assert_eq!(bcd_byte_val, DfdlValue::Byte(42));

        let bcd_ubyte_val = parse_bin(&[0x02, 0x00], DfdlSimpleType::UnsignedByte, &props_bcd_valid, Some(2)).unwrap();
        assert_eq!(bcd_ubyte_val, DfdlValue::UnsignedByte(200));

        let bcd_long_val = parse_bin(&[0x12, 0x34], DfdlSimpleType::Long, &props_bcd_valid, Some(2)).unwrap();
        assert_eq!(bcd_long_val, DfdlValue::Long(1234));

        // 34. Packed Decimal Long variant (line 296)
        let mut props_packed_long = ResolvedProperties::default();
        props_packed_long.representation = Representation::Binary;
        props_packed_long.binary_number_rep = BinaryNumberRep::Packed;
        props_packed_long.length_units = LengthUnits::Bytes;
        props_packed_long.decimal_signed = true;
        let packed_long_val = parse_bin(&[0x12, 0x3C], DfdlSimpleType::Long, &props_packed_long, Some(2)).unwrap();
        assert_eq!(packed_long_val, DfdlValue::Long(123));

        // 35. Binary Calendar BinarySeconds and BinaryMilliseconds (lines 803-806)
        let mut props_cal_sec = ResolvedProperties::default();
        props_cal_sec.representation = Representation::Binary;
        props_cal_sec.calendar_mut().binary_calendar_rep = crate::schema::ir::BinaryCalendarRep::BinarySeconds;
        props_cal_sec.length_units = LengthUnits::Bytes;
        // 0 seconds since epoch (1970-01-01T00:00:00)
        let cal_sec_val = parse_bin(&[0x00, 0x00, 0x00, 0x00], DfdlSimpleType::DateTime, &props_cal_sec, Some(4)).unwrap();
        assert!(matches!(cal_sec_val, DfdlValue::DateTime(_)));

        let mut props_cal_ms = ResolvedProperties::default();
        props_cal_ms.representation = Representation::Binary;
        props_cal_ms.calendar_mut().binary_calendar_rep = crate::schema::ir::BinaryCalendarRep::BinaryMilliseconds;
        props_cal_ms.length_units = LengthUnits::Bytes;
        let cal_ms_val = parse_bin(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], DfdlSimpleType::DateTime, &props_cal_ms, Some(8)).unwrap();
        assert!(matches!(cal_ms_val, DfdlValue::DateTime(_)));

        // 36. Negative packed calendar rejection for DateTime, Date, and Time (lines 688-700)
        let mut props_packed_cal = ResolvedProperties::default();
        props_packed_cal.representation = Representation::Binary;
        props_packed_cal.calendar_mut().binary_calendar_rep = crate::schema::ir::BinaryCalendarRep::Packed;
        props_packed_cal.length_units = LengthUnits::Bytes;
        let err_dt = parse_bin(&[0x12, 0x3D], DfdlSimpleType::DateTime, &props_packed_cal, Some(2)).unwrap_err();
        assert!(err_dt.message.as_str().contains("Unable to parse xs:dateTime from negative packed number"));

        let err_d = parse_bin(&[0x12, 0x3D], DfdlSimpleType::Date, &props_packed_cal, Some(2)).unwrap_err();
        assert!(err_d.message.as_str().contains("Unable to parse xs:date from negative packed number"));

        let err_t = parse_bin(&[0x12, 0x3D], DfdlSimpleType::Time, &props_packed_cal, Some(2)).unwrap_err();
        assert!(err_t.message.as_str().contains("Unable to parse xs:time from negative packed number"));

        // 37. BCD calendar invalid high and low nibbles (lines 731-741)
        let mut props_bcd_cal = ResolvedProperties::default();
        props_bcd_cal.representation = Representation::Binary;
        props_bcd_cal.calendar_mut().binary_calendar_rep = crate::schema::ir::BinaryCalendarRep::Bcd;
        props_bcd_cal.length_units = LengthUnits::Bytes;

        let err_high = parse_bin(&[0xA0], DfdlSimpleType::DateTime, &props_bcd_cal, Some(1)).unwrap_err();
        assert!(err_high.message.as_str().contains("Invalid high nibble"));

        let err_low = parse_bin(&[0x0A], DfdlSimpleType::DateTime, &props_bcd_cal, Some(1)).unwrap_err();
        assert!(err_low.message.as_str().contains("Invalid low nibble"));

        // 38. String with fallback X-DFDL encoding (line 553)
        let mut props_xdfdl_fallback = ResolvedProperties::default();
        props_xdfdl_fallback.representation = Representation::Binary;
        props_xdfdl_fallback.encoding = "X-DFDL-UNKNOWN".into();
        props_xdfdl_fallback.length_units = LengthUnits::Bytes;
        let xdfdl_res = parse_bin(b"AB", DfdlSimpleType::String, &props_xdfdl_fallback, Some(2)).unwrap();
        assert_eq!(xdfdl_res, DfdlValue::String("AB".into()));

        // 39. Decimal little-endian with 8 bits (line 637)
        let mut props_dec_le = ResolvedProperties::default();
        props_dec_le.representation = Representation::Binary;
        props_dec_le.byte_order = ByteOrder::LittleEndian;
        props_dec_le.length_units = LengthUnits::Bytes;
        let dec_le_res = parse_bin(&[0x2A], DfdlSimpleType::Decimal, &props_dec_le, Some(1)).unwrap();
        assert_eq!(dec_le_res, DfdlValue::Decimal("42".into()));

        // 40. Delimited binary integer/packed decimal and delimited binary calendar (lines 156-175, 660-679)
        let mut props_delim_pack = ResolvedProperties::default();
        props_delim_pack.representation = Representation::Binary;
        props_delim_pack.binary_number_rep = BinaryNumberRep::Packed;
        props_delim_pack.decimal_signed = true;
        props_delim_pack.terminator_prop = Some(";".into());
        let delim_pack_bytes = [0x12, 0x3C, b';'];
        let val_delim_pack = parse_bin(&delim_pack_bytes, DfdlSimpleType::Int, &props_delim_pack, None).unwrap();
        assert_eq!(val_delim_pack, DfdlValue::Int(123));

        let mut props_delim_cal = ResolvedProperties::default();
        props_delim_cal.representation = Representation::Binary;
        props_delim_cal.calendar_mut().binary_calendar_rep = crate::schema::ir::BinaryCalendarRep::Packed;
        props_delim_cal.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
        props_delim_cal.terminator_prop = Some(";".into());
        let delim_cal_bytes = [0x02, 0x02, 0x61, 0x00, 0x7C, b';'];
        let val_delim_cal = parse_bin(&delim_cal_bytes, DfdlSimpleType::Date, &props_delim_cal, None).unwrap();
        assert!(matches!(val_delim_cal, DfdlValue::Date(_)));

        // 41. Delimited HexBinary with length = None and dynamic_len = None (lines 509-516, 523-527)
        let mut props_hb_delim = ResolvedProperties::default();
        props_hb_delim.representation = Representation::Binary;
        props_hb_delim.length_kind = LengthKind::Delimited;
        let hb_delim_res = parse_bin(&[0xDE, 0xAD], DfdlSimpleType::HexBinary, &props_hb_delim, None).unwrap();
        assert_eq!(hb_delim_res, DfdlValue::HexBinary(alloc::vec![0xDE, 0xAD]));

        // 42. Delimited packed decimal reaching EOF without terminator (line 171)
        let delim_pack_eof = [0x12, 0x3C];
        let val_pack_eof = parse_bin(&delim_pack_eof, DfdlSimpleType::Int, &props_delim_pack, None).unwrap();
        assert_eq!(val_pack_eof, DfdlValue::Int(123));

        // 43. Delimited binary calendar reaching EOF and with terminator (lines 656-673)
        let delim_cal_eof = [0x02, 0x02, 0x61, 0x00, 0x7C];
        let val_cal_eof = parse_bin(&delim_cal_eof, DfdlSimpleType::Date, &props_delim_cal, None).unwrap();
        assert!(matches!(val_cal_eof, DfdlValue::Date(_)));

        let mut props_term_cal = props_delim_cal.clone();
        props_term_cal.terminator_prop = Some(";".into());
        let delim_cal_term = [0x02, 0x02, 0x61, 0x00, 0x7C, b';'];
        let val_cal_term = parse_bin(&delim_cal_term, DfdlSimpleType::Date, &props_term_cal, None).unwrap();
        assert!(matches!(val_cal_term, DfdlValue::Date(_)));

        // 44. Delimited binary packed integer with terminator and EOF (lines 156-174)
        let mut props_term_packed = ResolvedProperties::default();
        props_term_packed.representation = Representation::Binary;
        props_term_packed.length_kind = LengthKind::Delimited;
        props_term_packed.binary_number_rep = BinaryNumberRep::Packed;
        props_term_packed.terminator_prop = Some(";".into());
        let delim_packed_term = [0x12, 0x3C, b';'];
        let val_packed_term = parse_bin(&delim_packed_term, DfdlSimpleType::Long, &props_term_packed, None).unwrap();
        assert_eq!(val_packed_term, DfdlValue::Long(123));
        let val_packed_eof = parse_bin(&[0x12, 0x3C], DfdlSimpleType::Long, &props_term_packed, None).unwrap();
        assert_eq!(val_packed_eof, DfdlValue::Long(123));

        // 45. Binary packed calendar negative sign (lines 682-694)
        let neg_cal_bytes = [0x02, 0x02, 0x61, 0x00, 0x7D];
        let err_cal_neg = parse_bin(&neg_cal_bytes, DfdlSimpleType::Date, &props_delim_cal, Some(5)).unwrap_err();
        assert!(err_cal_neg.message.as_str().contains("Unable to parse xs:date from negative packed number"));

        // 45. HexBinary exceeding max allowed length in bytes via parse_binary_value (lines 523-531)
        let mut schema_hb_max = dummy_schema();
        schema_hb_max.max_hex_binary_length_in_bytes = Some(1);
        let src_hb_max = SliceByteSource::new(&[0x11, 0x22]);
        let mut r_hb_max = BitReader::new(src_hb_max, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_hb_max = ParserEngine::new(&schema_hb_max, &mut r_hb_max);
        let mut p_hb_max = ResolvedProperties::default();
        p_hb_max.representation = Representation::Binary;
        p_hb_max.length_kind = LengthKind::Delimited;
        let err_hb_max = eng_hb_max.parse_binary_value(DfdlSimpleType::HexBinary, &p_hb_max, None).unwrap_err();
        assert!(err_hb_max.message.as_str().contains("exceeds maximum allowed length"));

        // 46. Delimiter CR / CRLF matching across WSP, WSP*, WSP+, and NL
        let test_delim = |bytes: &[u8], pattern: &str| {
            let src = SliceByteSource::new(bytes);
            let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng = ParserEngine::new(&schema, &mut r);
            let res = eng.match_literal_delimiter(pattern);
            let mut rem = alloc::vec::Vec::new();
            while !eng.reader.is_eof() {
                if let Ok(byte) = eng.reader.read_bits(8) {
                    rem.push(byte as u8);
                } else {
                    break;
                }
            }
            (res, rem)
        };
        // WSP matches standalone CR leaving following byte
        let (res, rem) = test_delim(b"\rX", "%WSP;");
        assert!(res.is_ok());
        assert_eq!(rem, b"X");

        // WSP* matches CRLF and trailing CR before non-whitespace
        let (res, rem) = test_delim(b"\r\n\rX", "%WSP*;");
        assert!(res.is_ok());
        assert_eq!(rem, b"X");

        // WSP+ matches standalone CR followed by CRLF and CR before non-whitespace
        let (res, rem) = test_delim(b"\r \r\n\rX", "%WSP+;");
        assert!(res.is_ok());
        assert_eq!(rem, b"X");

        // NL matches standalone CR leaving following byte
        let (res, rem) = test_delim(b"\rX", "%NL;");
        assert!(res.is_ok());
        assert_eq!(rem, b"X");
    }

    /// Verifies text parsing edge cases including UTF-32 explicit length, escape schemes, and facet validations.
    #[test]
    fn test_text_parser_extended_coverage() {
        use crate::schema::ir::{CompiledEscapeScheme, EscapeKind, LengthUnits};

        let schema = dummy_schema();
        let parse_text = |bytes: &[u8], st: DfdlSimpleType, p: &ResolvedProperties, len: Option<usize>| {
            let src = SliceByteSource::new(bytes);
            let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng = ParserEngine::new(&schema, &mut reader);
            let builder = crate::infoset::tree::InfosetBuilder::new();
            eng.parse_text_value(st, p, len, &builder, None)
        };

        // 1. Incomplete multi-byte UTF-8 sequence error (lines 47-50 in text.rs)
        let mut props_u8 = ResolvedProperties::default();
        props_u8.encoding = "UTF-8".into();
        props_u8.length_units = LengthUnits::Characters;
        assert!(parse_text(&[0xC3], DfdlSimpleType::String, &props_u8, Some(1)).is_err());

        // 2. UTF-32 parsing with Characters lengthUnits and EOF branch (lines 197-208 in text.rs)
        let mut props_u32 = ResolvedProperties::default();
        props_u32.encoding = "UTF-32BE".into();
        props_u32.length_units = LengthUnits::Characters;
        let u32_bytes = [0x00, 0x00, 0x00, 0x41];
        let val_u32 = parse_text(&u32_bytes, DfdlSimpleType::String, &props_u32, Some(1)).unwrap();
        assert_eq!(val_u32, DfdlValue::String("A".into()));
        assert!(parse_text(&[0x00, 0x00], DfdlSimpleType::String, &props_u32, Some(1)).is_err());

        // 3. LengthUnits::Bits text parsing and EOF (lines 209-218 in text.rs)
        let mut props_bits = ResolvedProperties::default();
        props_bits.encoding = "ASCII".into();
        props_bits.length_units = LengthUnits::Bits;
        let val_bits = parse_text(b"Hello", DfdlSimpleType::String, &props_bits, Some(40)).unwrap();
        assert_eq!(val_bits, DfdlValue::String("Hello".into()));
        assert!(parse_text(b"Hi", DfdlSimpleType::String, &props_bits, Some(32)).is_err());

        // 4. EscapeCharacter doubling without escapeEscapeCharacter (lines 463-470 in text.rs)
        let mut props_esc_char = ResolvedProperties::default();
        props_esc_char.encoding = "ASCII".into();
        props_esc_char.terminator_prop = Some(",".into());
        let esc_scheme_char = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("/".into()),
            escape_escape_character: None,
            extra_escaped_characters: alloc::vec![],
            escape_block_start: None,
            escape_block_end: None,
            generate_escape_block: crate::schema::ir::GenerateEscapeBlock::WhenNeeded,
        };
        props_esc_char.escape_scheme = Some(alloc::boxed::Box::new(esc_scheme_char));
        let val_doubled = parse_text(b"foo//bar,", DfdlSimpleType::String, &props_esc_char, None).unwrap();
        assert_eq!(val_doubled, DfdlValue::String("foo/bar".into()));

        // 5. EscapeBlock with escaped block end character (lines 330-355 in text.rs)
        let mut props_esc_block = ResolvedProperties::default();
        props_esc_block.encoding = "ASCII".into();
        props_esc_block.terminator_prop = Some(",".into());
        let esc_scheme_block = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: Some("#".into()),
            extra_escaped_characters: alloc::vec![],
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            generate_escape_block: crate::schema::ir::GenerateEscapeBlock::WhenNeeded,
        };
        props_esc_block.escape_scheme = Some(alloc::boxed::Box::new(esc_scheme_block));
        let val_block = parse_text(b"[foo#]bar],", DfdlSimpleType::String, &props_esc_block, None).unwrap();
        assert_eq!(val_block, DfdlValue::String("foo]bar".into()));

        // 5b. escapeEscapeCharacter does NOT self-escape (DFDL §13.2.1 / Appendix A §31.2, §31.4)
        let mut props_eec_char = ResolvedProperties::default();
        props_eec_char.encoding = "ASCII".into();
        props_eec_char.terminator_prop = Some(",".into());
        props_eec_char.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("/".into()),
            escape_escape_character: Some("%".into()),
            extra_escaped_characters: alloc::vec![],
            escape_block_start: None,
            escape_block_end: None,
            generate_escape_block: crate::schema::ir::GenerateEscapeBlock::WhenNeeded,
        }));
        let val_eec_char = parse_text(b"a%%/b,", DfdlSimpleType::String, &props_eec_char, None).unwrap();
        assert_eq!(val_eec_char, DfdlValue::String("a%/b".into()));

        let mut props_eec_block = ResolvedProperties::default();
        props_eec_block.encoding = "ASCII".into();
        props_eec_block.terminator_prop = Some(",".into());
        props_eec_block.escape_scheme = Some(alloc::boxed::Box::new(CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: Some("%".into()),
            extra_escaped_characters: alloc::vec![],
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            generate_escape_block: crate::schema::ir::GenerateEscapeBlock::WhenNeeded,
        }));
        let val_eec_block = parse_text(b"[a%%]b],", DfdlSimpleType::String, &props_eec_block, None).unwrap();
        assert_eq!(val_eec_block, DfdlValue::String("a%]b".into()));

        // 6. Facet validations: fraction_digits = 0 and nonNegativeInteger out of range (lines 1371-1392)
        let mut props_facet = ResolvedProperties::default();
        props_facet.facets.fraction_digits = Some(0);
        assert!(parse_text(b"42.5", DfdlSimpleType::Decimal, &props_facet, Some(4)).is_err());

        props_facet.facets.min_inclusive = Some("0".into());
        assert!(parse_text(b"-5", DfdlSimpleType::Decimal, &props_facet, Some(2)).is_err());

        // 7. Dynamic decimal and grouping separators with invalid length (lines 582-588, 607-610)
        let mut props_bad_dec = ResolvedProperties::default();
        props_bad_dec.text_number_extras_mut().text_standard_decimal_separator_prop =
            crate::schema::ir::DfdlProp::parse_str("{ '..' }").unwrap();
        let err_bad_dec = parse_text(b"12.34", DfdlSimpleType::Double, &props_bad_dec, Some(5)).unwrap_err();
        assert!(err_bad_dec.message.as_str().contains("must be exactly 1 character for textStandardDecimalSeparator"));

        let mut props_bad_grp = ResolvedProperties::default();
        props_bad_grp.text_number_extras_mut().text_standard_grouping_separator_prop =
            crate::schema::ir::DfdlProp::parse_str("{ ',,' }").unwrap();
        let err_bad_grp = parse_text(b"12,34", DfdlSimpleType::Double, &props_bad_grp, Some(5)).unwrap_err();
        assert!(err_bad_grp.message.as_str().contains("must be exactly 1 character for textStandardGroupingSeparator"));

        // 8. Dynamic exponent rep evaluation (line 632)
        let mut props_dyn_exp = ResolvedProperties::default();
        props_dyn_exp.text_number_extras_mut().text_standard_exponent_rep_prop =
            Some(crate::schema::ir::DfdlProp::parse_str("{ 'E' }").unwrap());
        let res_dyn_exp = parse_text(b"1.2E3", DfdlSimpleType::Double, &props_dyn_exp, Some(5)).unwrap();
        assert_eq!(res_dyn_exp, DfdlValue::Double(1200.0));

        // 9. Non-base-10 with leading sign rejected (line 654)
        let mut props_hex_base = ResolvedProperties::default();
        props_hex_base.text_standard_base = 16;
        assert!(parse_text(b"+FF", DfdlSimpleType::Int, &props_hex_base, Some(3)).is_err());
        assert!(parse_text(b"-FF", DfdlSimpleType::Int, &props_hex_base, Some(3)).is_err());

        // 10. Parse uint with decimal part all zeros (lines 705-710)
        let props_uint_dec = ResolvedProperties::default();
        let res_uint_dec = parse_text(b"42.000", DfdlSimpleType::UnsignedInt, &props_uint_dec, Some(6)).unwrap();
        assert_eq!(res_uint_dec, DfdlValue::UnsignedInt(42));

        // 11. Sub-byte delimited text stopped by terminator (lines 151-155)
        let mut props_sub_delim = ResolvedProperties::default();
        props_sub_delim.encoding = "X-DFDL-BITS".into();
        props_sub_delim.terminator_prop = Some(",".into());
        let res_sub_bits = parse_text(b"101,", DfdlSimpleType::String, &props_sub_delim, None).unwrap();
        assert_eq!(res_sub_bits, DfdlValue::String("001100010011000000110001".into()));

        // 12. Parse signed int with decimal part all zeros (lines 671-676)
        let props_int_dec = ResolvedProperties::default();
        let res_int_dec = parse_text(b"42.000", DfdlSimpleType::Int, &props_int_dec, Some(6)).unwrap();
        assert_eq!(res_int_dec, DfdlValue::Int(42));
        let res_neg_int_dec = parse_text(b"-42.000", DfdlSimpleType::Int, &props_int_dec, Some(7)).unwrap();
        assert_eq!(res_neg_int_dec, DfdlValue::Int(-42));

        // 13. Sub-byte delimited text stopped by separator (lines 146-150)
        let mut props_sub_sep = ResolvedProperties::default();
        props_sub_sep.encoding = "X-DFDL-BITS".into();
        props_sub_sep.separator_prop = Some(";".into());
        let res_sub_sep = parse_text(b"1;", DfdlSimpleType::String, &props_sub_sep, None).unwrap();
        assert_eq!(res_sub_sep, DfdlValue::String("00110001".into()));

        // 14. TextTrimKind Tail and None (lines 562, 567)
        let mut props_trim_tail = ResolvedProperties::default();
        props_trim_tail.text_trim_kind = crate::schema::ir::TextTrimKind::Tail;
        props_trim_tail.text_pad_char = "#".into();
        let res_tail = parse_text(b"42##", DfdlSimpleType::Int, &props_trim_tail, Some(4)).unwrap();
        assert_eq!(res_tail, DfdlValue::Int(42));

        let mut props_trim_none = ResolvedProperties::default();
        props_trim_none.text_trim_kind = crate::schema::ir::TextTrimKind::None;
        let res_none = parse_text(b"42", DfdlSimpleType::Int, &props_trim_none, Some(2)).unwrap();
        assert_eq!(res_none, DfdlValue::Int(42));

        // 15. Sub-byte text parsing explicit length with EOF (lines 129-135)
        let mut props_sub_eof = ResolvedProperties::default();
        props_sub_eof.encoding = "X-DFDL-BITS".into();
        props_sub_eof.length_units = LengthUnits::Characters;
        assert!(parse_text(b"", DfdlSimpleType::String, &props_sub_eof, Some(2)).is_err());

        // 16. UTF-16 text parsing explicit length with EOF (lines 178-184)
        let mut props_u16_eof = ResolvedProperties::default();
        props_u16_eof.encoding = "UTF-16BE".into();
        props_u16_eof.length_units = LengthUnits::Characters;
        assert!(parse_text(&[0x00], DfdlSimpleType::String, &props_u16_eof, Some(1)).is_err());

        // 17. text_standard_zero_rep across numeric types (lines 828-842)
        let mut props_zr = ResolvedProperties::default();
        props_zr.text_number_extras_mut().text_standard_zero_rep = Some("ZERO".into());
        assert_eq!(parse_text(b"ZERO", DfdlSimpleType::Long, &props_zr, Some(4)).unwrap(), DfdlValue::Long(0));
        assert_eq!(parse_text(b"ZERO", DfdlSimpleType::Short, &props_zr, Some(4)).unwrap(), DfdlValue::Short(0));
        assert_eq!(parse_text(b"ZERO", DfdlSimpleType::Byte, &props_zr, Some(4)).unwrap(), DfdlValue::Byte(0));
        assert_eq!(parse_text(b"ZERO", DfdlSimpleType::UnsignedInt, &props_zr, Some(4)).unwrap(), DfdlValue::UnsignedInt(0));
        assert_eq!(parse_text(b"ZERO", DfdlSimpleType::UnsignedLong, &props_zr, Some(4)).unwrap(), DfdlValue::UnsignedLong(0));
        assert_eq!(parse_text(b"ZERO", DfdlSimpleType::UnsignedShort, &props_zr, Some(4)).unwrap(), DfdlValue::UnsignedShort(0));
        assert_eq!(parse_text(b"ZERO", DfdlSimpleType::UnsignedByte, &props_zr, Some(4)).unwrap(), DfdlValue::UnsignedByte(0));
        assert_eq!(parse_text(b"ZERO", DfdlSimpleType::Float, &props_zr, Some(4)).unwrap(), DfdlValue::Float(0.0));
        assert_eq!(parse_text(b"ZERO", DfdlSimpleType::Double, &props_zr, Some(4)).unwrap(), DfdlValue::Double(0.0));
        assert_eq!(parse_text(b"ZERO", DfdlSimpleType::Decimal, &props_zr, Some(4)).unwrap(), DfdlValue::Decimal("0".into()));

        // 18. textNumberRep="zoned" for Float and Double triggers SDE (lines 852-857)
        let mut props_zoned_flt = ResolvedProperties::default();
        props_zoned_flt.text_number_rep = crate::schema::ir::TextNumberRep::Zoned;
        let err_zflt = parse_text(b"123", DfdlSimpleType::Float, &props_zoned_flt, Some(3)).unwrap_err();
        assert!(err_zflt.message.as_str().contains("textNumberRep=\"zoned\" is not allowed for Float"));
        let err_zdbl = parse_text(b"123", DfdlSimpleType::Double, &props_zoned_flt, Some(3)).unwrap_err();
        assert!(err_zdbl.message.as_str().contains("textNumberRep=\"zoned\" is not allowed for Double"));
    }


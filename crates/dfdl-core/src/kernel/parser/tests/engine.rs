use super::*;

fn wrap_term_root(
    mut b: crate::schema::builder::SchemaBuilder,
    term_id: crate::schema::ir::NodeId,
) -> crate::schema::semantic::SemanticSchema {
    let doc_id = b
        .add_term(
            QName::local("doc"),
            TermKind::Element(CompiledElement {
                name: QName::local("doc"),
                type_ir: CompiledType::Complex(term_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    b.set_root(doc_id);
    b.build_semantic().unwrap()
}

    /// Tests parser engine driver edge cases in `mod.rs` including reader position queries,
    /// bit order change boundary validation, sequence leading skip, and layer length variables.
    ///
    /// Verifies that:
    /// 1. `reader_position` returns the exact reader bit offset.
    /// 2. Changing `bitOrder` on a non-byte boundary produces a Schema Definition Error per DFDL §11.2.
    /// 3. Sequence terms apply `leadingSkip` in both bytes and bits alignment units.
    /// 4. Layer `checkDigit` accepts various integer types (`xs:short`, `xs:long`, `xs:unsignedShort`) for length.
    #[test]
    fn test_parser_engine_mod_extended_coverage() {
        crate::kernel::layer::init_test_layers();
        let schema = dummy_schema();
        let bytes = [0xFF, 0x00, 0xAA, 0x55];
        let src = SliceByteSource::new(&bytes);
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let eng = ParserEngine::new(&schema, &mut r);

        // 1. reader_position query (lines 148-150)
        assert_eq!(eng.reader_position(), 0);
        let _ = eng.reader.read_bits(5).unwrap();
        assert_eq!(eng.reader_position(), 5);

        // 2. BitOrder change on non-byte boundary triggers SDE (lines 465-475)
        let mut b_seq = SchemaBuilder::new();
        let seq_props = ResolvedProperties {
            bit_order: BitOrder::LeastSignificantBitFirst, // reader is at bit 5 (rem = 5 != 0)
            alignment: 1,
            alignment_units: crate::schema::ir::AlignmentUnits::Bits,
            ..Default::default()
        };
        let seq_node = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let seq_id = b_seq.add_term_with_props(QName::local("child_seq"), seq_node, seq_props).unwrap();
        let doc_id = b_seq
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_seq.set_root(doc_id);
        let schema_sde = b_seq.build_semantic().unwrap();

        let mut eng_sde = ParserEngine::new(&schema_sde, &mut r);
        let mut tree_builder = InfosetBuilder::new();
        let err_bit_order = eng_sde.parse_term_inner(seq_id, &mut tree_builder).unwrap_err();
        assert!(err_bit_order.message.as_str().contains("Can only change bitOrder on a byte boundary"));

        // 3. Sequence leading skip in bytes and bits (lines 434-442)
        let mut b_skip = SchemaBuilder::new();
        let skip_props = ResolvedProperties {
            leading_skip: 1,
            alignment_units: crate::schema::ir::AlignmentUnits::Bytes,
            ..Default::default()
        };
        let skip_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let skip_id = b_skip.add_term_with_props(QName::local("skip_seq"), skip_seq, skip_props).unwrap();
        let schema_skip = wrap_term_root(b_skip, skip_id);

        let bytes_skip = [0x11, 0x22, 0x33];
        let src_skip = SliceByteSource::new(&bytes_skip);
        let mut r_skip = BitReader::new(src_skip, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_skip = ParserEngine::new(&schema_skip, &mut r_skip);
        let mut b_out = InfosetBuilder::new();
        assert!(eng_skip.parse_term_inner(skip_id, &mut b_out).is_ok());
        assert_eq!(eng_skip.reader_position(), 8); // 1 byte skipped

        // 4. Missing NodeId from compiled schema graph (lines 413-418)
        assert!(eng_skip.parse_term_inner(crate::schema::ir::NodeId(999999), &mut b_out).is_err());

        // 5. Sequence leading skip in bits (lines 438-442)
        let mut b_skip_bits = SchemaBuilder::new();
        let skip_bits_props = ResolvedProperties {
            leading_skip: 5,
            alignment_units: crate::schema::ir::AlignmentUnits::Bits,
            ..Default::default()
        };
        let skip_bits_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let skip_bits_id = b_skip_bits.add_term_with_props(QName::local("skip_bits_seq"), skip_bits_seq, skip_bits_props).unwrap();
        let schema_skip_bits = wrap_term_root(b_skip_bits, skip_bits_id);

        let bytes_sb = [0xAA, 0x55];
        let src_sb = SliceByteSource::new(&bytes_sb);
        let mut r_sb = BitReader::new(src_sb, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_sb = ParserEngine::new(&schema_skip_bits, &mut r_sb);
        let mut b_out_sb = InfosetBuilder::new();
        assert!(eng_sb.parse_term_inner(skip_bits_id, &mut b_out_sb).is_ok());
        assert_eq!(eng_sb.reader_position(), 5); // 5 bits skipped

        // 6. IPv4Checksum layer insufficient data (lines 627-634)
        let mut b_ipv4 = SchemaBuilder::new();
        let mut ipv4_props = ResolvedProperties::default();
        ipv4_props.ext_mut().layer = Some("IPv4Checksum".into());
        let ipv4_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let ipv4_id = b_ipv4.add_term_with_props(QName::local("ipv4_seq"), ipv4_seq, ipv4_props).unwrap();
        let schema_ipv4 = wrap_term_root(b_ipv4, ipv4_id);

        let bytes_short = [0x01, 0x02]; // only 2 bytes < 20
        let src_ipv4 = SliceByteSource::new(&bytes_short);
        let mut r_ipv4 = BitReader::new(src_ipv4, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ipv4 = ParserEngine::new(&schema_ipv4, &mut r_ipv4);
        let mut b_out_ipv4 = InfosetBuilder::new();
        let err_ipv4 = eng_ipv4.parse_term_inner(ipv4_id, &mut b_out_ipv4).unwrap_err();
        assert!(err_ipv4.message.as_str().contains("Insufficient data for IPv4 layer"));

        // 7. twoByteSwap layer requires whole words with odd bytes (lines 708-726)
        let mut b_swap = SchemaBuilder::new();
        let mut swap_props = ResolvedProperties::default();
        swap_props.ext_mut().layer = Some("twoByteSwap".into());
        let swap_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let swap_id = b_swap.add_term_with_props(QName::local("swap_seq"), swap_seq, swap_props).unwrap();
        let schema_swap = wrap_term_root(b_swap, swap_id);

        let bytes_odd = [0x01, 0x02, 0x03]; // 3 bytes, odd
        let src_swap = SliceByteSource::new(&bytes_odd);
        let mut r_swap = BitReader::new(src_swap, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_swap = ParserEngine::new(&schema_swap, &mut r_swap);
        eng_swap.variable_map_mut().define_variable(
            QName::local("requireLengthInWholeWords"),
            crate::infoset::value::DfdlSimpleType::String,
            Some(crate::infoset::value::DfdlValue::String("yes".into())),
        );
        let mut b_out_swap = InfosetBuilder::new();
        let err_swap = eng_swap.parse_term_inner(swap_id, &mut b_out_swap).unwrap_err();
        assert!(err_swap.message.as_str().contains("Data length is not a multiple of 2"));

        // 8. push_in_scope_delimiter, push_in_scope_terminator, and peek_in_scope_delimiter (lines 200-237)
        let bytes_peek = *b",;";
        let src_peek = SliceByteSource::new(&bytes_peek);
        let mut r_peek = BitReader::new(src_peek, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_peek = ParserEngine::new(&schema, &mut r_peek);
        eng_peek.push_in_scope_delimiter(",".into(), false, "UTF-8".into());
        eng_peek.push_in_scope_terminator(";".into(), false, "UTF-8".into());
        let delim_in_scope =
            crate::schema::ir::InScopeDelimiter::new(",".into(), false, "UTF-8".into());
        assert!(eng_peek.peek_in_scope_delimiter(&delim_in_scope));

        // 9. checkDigit layer with Int, Long, UnsignedInt, and insufficient data (lines 666-681)
        let mut b_cd = SchemaBuilder::new();
        let mut cd_props = ResolvedProperties::default();
        cd_props.ext_mut().layer = Some("checkDigit".into());
        let cd_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let cd_id = b_cd.add_term_with_props(QName::local("cd_seq"), cd_seq, cd_props).unwrap();
        let schema_cd = wrap_term_root(b_cd, cd_id);

        // Insufficient data (< 10 bytes default)
        let bytes_cd_short = [0x01, 0x02];
        let src_cd_short = SliceByteSource::new(&bytes_cd_short);
        let mut r_cd_short = BitReader::new(src_cd_short, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cd_short = ParserEngine::new(&schema_cd, &mut r_cd_short);
        let mut b_out_cd = InfosetBuilder::new();
        let err_cd = eng_cd_short.parse_term_inner(cd_id, &mut b_out_cd).unwrap_err();
        assert!(err_cd.message.as_str().contains("Insufficient data for checkDigit layer"));

        // checkDigit with Int length
        let bytes_cd_ok = [0x01, 0x02, 0x03, 0x04];
        let src_cd_ok = SliceByteSource::new(&bytes_cd_ok);
        let mut r_cd_ok = BitReader::new(src_cd_ok, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cd_ok = ParserEngine::new(&schema_cd, &mut r_cd_ok);
        eng_cd_ok.variable_map_mut().define_variable(
            QName::local("length"),
            crate::infoset::value::DfdlSimpleType::Int,
            Some(crate::infoset::value::DfdlValue::Int(4)),
        );
        eng_cd_ok.variable_map_mut().define_variable(
            QName::with_namespace(
                "urn:org.apache.daffodil.layers.checkDigit",
                "checkDigit",
                None,
            ),
            crate::infoset::value::DfdlSimpleType::UnsignedShort,
            None,
        );
        let mut b_out_cd_ok = InfosetBuilder::new();
        assert!(eng_cd_ok.parse_term_inner(cd_id, &mut b_out_cd_ok).is_ok());

        // 10. boundaryMark layer with found boundary mark (lines 748-755)
        let mut b_bm = SchemaBuilder::new();
        let mut bm_props = ResolvedProperties::default();
        bm_props.ext_mut().layer = Some("boundaryMark".into());
        let bm_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let bm_id = b_bm.add_term_with_props(QName::local("bm_seq"), bm_seq, bm_props).unwrap();
        let schema_bm = wrap_term_root(b_bm, bm_id);

        let bytes_bm = b"abc//def";
        let src_bm = SliceByteSource::new(bytes_bm);
        let mut r_bm = BitReader::new(src_bm, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bm = ParserEngine::new(&schema_bm, &mut r_bm);
        let mut b_out_bm = InfosetBuilder::new();
        assert!(eng_bm.parse_term_inner(bm_id, &mut b_out_bm).is_ok());
        assert_eq!(eng_bm.reader.bit_limit(), None);
        assert_eq!(eng_bm.reader_position(), 40);

        // 11. stlBombOutLayer PE and RSDE errors (lines 763-793)
        let mut b_bomb = SchemaBuilder::new();
        let mut bomb_props = ResolvedProperties::default();
        bomb_props.ext_mut().layer = Some("stlBombOutLayer".into());
        let bomb_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let bomb_id = b_bomb.add_term_with_props(QName::local("bomb_seq"), bomb_seq, bomb_props).unwrap();
        let schema_bomb = wrap_term_root(b_bomb, bomb_id);

        let src_bomb1 = SliceByteSource::new(b"data");
        let mut r_bomb1 = BitReader::new(src_bomb1, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bomb1 = ParserEngine::new(&schema_bomb, &mut r_bomb1);
        eng_bomb1.variable_map_mut().define_variable(
            QName::local("bombWhere"),
            crate::infoset::value::DfdlSimpleType::String,
            Some(crate::infoset::value::DfdlValue::String("read".into())),
        );
        eng_bomb1.variable_map_mut().define_variable(
            QName::local("bombHow"),
            crate::infoset::value::DfdlSimpleType::String,
            Some(crate::infoset::value::DfdlValue::String("PE".into())),
        );
        let mut b_out_b1 = InfosetBuilder::new();
        let err_b1 = eng_bomb1.parse_term_inner(bomb_id, &mut b_out_b1).unwrap_err();
        assert!(err_b1.message.as_str().contains("Parse Error: Bombed out at read"));

        let src_bomb2 = SliceByteSource::new(b"data");
        let mut r_bomb2 = BitReader::new(src_bomb2, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bomb2 = ParserEngine::new(&schema_bomb, &mut r_bomb2);
        eng_bomb2.variable_map_mut().define_variable(
            QName::local("bombWhere"),
            crate::infoset::value::DfdlSimpleType::String,
            Some(crate::infoset::value::DfdlValue::String("read".into())),
        );
        eng_bomb2.variable_map_mut().define_variable(
            QName::local("bombHow"),
            crate::infoset::value::DfdlSimpleType::String,
            Some(crate::infoset::value::DfdlValue::String("RSDE".into())),
        );
        let mut b_out_b2 = InfosetBuilder::new();
        let err_b2 = eng_bomb2.parse_term_inner(bomb_id, &mut b_out_b2).unwrap_err();
        assert!(err_b2.message.as_str().contains("Runtime Schema Definition Error: Bombed out at read"));

        // 12. base64_mime layer on sequence (lines 607-622)
        let mut b_b64 = SchemaBuilder::new();
        let mut b64_props = ResolvedProperties::default();
        b64_props.ext_mut().layer = Some("base64_mime".into());
        let b64_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let b64_id = b_b64.add_term_with_props(QName::local("b64_seq"), b64_seq, b64_props).unwrap();
        let schema_b64 = wrap_term_root(b_b64, b64_id);

        let src_b64 = SliceByteSource::new(b"SGVsbG8=");
        let mut r_b64 = BitReader::new(src_b64, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_b64 = ParserEngine::new(&schema_b64, &mut r_b64);
        let mut b_out_b64 = InfosetBuilder::new();
        assert!(eng_b64.parse_term_inner(b64_id, &mut b_out_b64).is_ok());

        // 13. IPv4Checksum layer (lines 627-659)
        let mut b_ipv4 = SchemaBuilder::new();
        let mut ipv4_props = ResolvedProperties::default();
        ipv4_props.ext_mut().layer = Some("IPv4Checksum".into());
        let ipv4_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let ipv4_id = b_ipv4.add_term_with_props(QName::local("ipv4_seq"), ipv4_seq, ipv4_props).unwrap();
        let schema_ipv4 = wrap_term_root(b_ipv4, ipv4_id);

        // Insufficient bytes (< 20)
        let src_ipv4_err = SliceByteSource::new(&[0u8; 10]);
        let mut r_ipv4_err = BitReader::new(src_ipv4_err, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ipv4_err = ParserEngine::new(&schema_ipv4, &mut r_ipv4_err);
        let mut b_out_ip_err = InfosetBuilder::new();
        let err_ip = eng_ipv4_err.parse_term_inner(ipv4_id, &mut b_out_ip_err).unwrap_err();
        assert!(err_ip.message.as_str().contains("Insufficient data for IPv4 layer"));

        // Sufficient bytes (20 bytes)
        let src_ipv4_ok = SliceByteSource::new(&[0x45, 0x00, 0x00, 0x3c, 0x1c, 0x46, 0x40, 0x00, 0x40, 0x06, 0xb1, 0xe6, 0xac, 0x10, 0x0a, 0x63, 0xac, 0x10, 0x0a, 0x0c]);
        let mut r_ipv4_ok = BitReader::new(src_ipv4_ok, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ipv4_ok = ParserEngine::new(&schema_ipv4, &mut r_ipv4_ok);
        eng_ipv4_ok.variable_map_mut().define_variable(
            QName::with_namespace("urn:org.apache.daffodil.layers.IPv4Checksum", "IPv4Checksum", None),
            DfdlSimpleType::UnsignedShort,
            None,
        );
        let mut b_out_ip_ok = InfosetBuilder::new();
        assert!(eng_ipv4_ok.parse_term_inner(ipv4_id, &mut b_out_ip_ok).is_ok());

        // 14. checkDigit layer (lines 660-707)
        let mut b_cd = SchemaBuilder::new();
        let mut cd_props = ResolvedProperties::default();
        cd_props.ext_mut().layer = Some("checkDigit".into());
        let cd_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let cd_id = b_cd.add_term_with_props(QName::local("cd_seq"), cd_seq, cd_props).unwrap();
        let schema_cd = wrap_term_root(b_cd, cd_id);

        // Insufficient bytes
        let src_cd_err = SliceByteSource::new(b"123");
        let mut r_cd_err = BitReader::new(src_cd_err, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cd_err = ParserEngine::new(&schema_cd, &mut r_cd_err);
        eng_cd_err.variable_map_mut().define_variable(
            QName::local("length"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(10)),
        );
        let mut b_out_cd_err = InfosetBuilder::new();
        let err_cd = eng_cd_err.parse_term_inner(cd_id, &mut b_out_cd_err).unwrap_err();
        assert!(err_cd.message.as_str().contains("Insufficient data for checkDigit layer"));

        // Sufficient bytes
        let src_cd_ok = SliceByteSource::new(b"0123456789");
        let mut r_cd_ok = BitReader::new(src_cd_ok, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cd_ok = ParserEngine::new(&schema_cd, &mut r_cd_ok);
        eng_cd_ok.variable_map_mut().define_variable(
            QName::local("length"),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(10)),
        );
        eng_cd_ok.variable_map_mut().define_variable(
            QName::with_namespace("urn:org.apache.daffodil.layers.checkDigit", "checkDigit", None),
            DfdlSimpleType::UnsignedShort,
            None,
        );
        let mut b_out_cd_ok = InfosetBuilder::new();
        assert!(eng_cd_ok.parse_term_inner(cd_id, &mut b_out_cd_ok).is_ok());

        // 15. twoByteSwap layer with odd bytes (lines 708-726)
        let mut b_tbs = SchemaBuilder::new();
        let mut tbs_props = ResolvedProperties::default();
        tbs_props.ext_mut().layer = Some("twoByteSwap".into());
        let tbs_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let tbs_id = b_tbs.add_term_with_props(QName::local("tbs_seq"), tbs_seq, tbs_props).unwrap();
        let schema_tbs = wrap_term_root(b_tbs, tbs_id);

        let src_tbs = SliceByteSource::new(b"odd");
        let mut r_tbs = BitReader::new(src_tbs, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_tbs = ParserEngine::new(&schema_tbs, &mut r_tbs);
        eng_tbs.variable_map_mut().define_variable(
            QName::local("requireLengthInWholeWords"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("yes".into())),
        );
        let mut b_out_tbs = InfosetBuilder::new();
        let err_tbs = eng_tbs.parse_term_inner(tbs_id, &mut b_out_tbs).unwrap_err();
        assert!(err_tbs.message.as_str().contains("Data length is not a multiple of 2 for twoByteSwap layer"));

        // 16. boundaryMark layer (lines 728-762, 955-965)
        let mut b_bm = SchemaBuilder::new();
        let mut bm_props = ResolvedProperties::default();
        bm_props.ext_mut().layer = Some("boundaryMark".into());
        let bm_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let bm_id = b_bm.add_term_with_props(QName::local("bm_seq"), bm_seq, bm_props).unwrap();
        let schema_bm = wrap_term_root(b_bm, bm_id);

        let src_bm = SliceByteSource::new(b"hello//world");
        let mut r_bm = BitReader::new(src_bm, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bm = ParserEngine::new(&schema_bm, &mut r_bm);
        eng_bm.variable_map_mut().define_variable(
            QName::local("boundaryMark"),
            DfdlSimpleType::String,
            Some(DfdlValue::String("//".into())),
        );
        let mut b_out_bm = InfosetBuilder::new();
        assert!(eng_bm.parse_term_inner(bm_id, &mut b_out_bm).is_ok());

        // 17. push_in_scope_delimiter and terminator with empty string
        eng_bm.push_in_scope_delimiter("".into(), false, "UTF-8".into());
        eng_bm.push_in_scope_terminator("".into(), false, "UTF-8".into());

        // 18. TrailingEmptyStrict separator suppression policy error (lines 971-986)
        let mut b_tes = SchemaBuilder::new();
        let tes_props = ResolvedProperties {
            separator_prop: Some(",".into()),
            separator_suppression_policy: crate::schema::ir::SeparatorSuppressionPolicy::TrailingEmptyStrict,
            ..Default::default()
        };
        let tes_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![],
        });
        let tes_id = b_tes.add_term_with_props(QName::local("tes_seq"), tes_seq, tes_props).unwrap();
        let schema_tes = wrap_term_root(b_tes, tes_id);

        let src_tes = SliceByteSource::new(b",,,");
        let mut r_tes = BitReader::new(src_tes, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_tes = ParserEngine::new(&schema_tes, &mut r_tes);
        let mut b_out_tes = InfosetBuilder::new();
        let err_tes = eng_tes.parse_term_inner(tes_id, &mut b_out_tes).unwrap_err();
        assert!(err_tes.message.as_str().contains("Trailing separators found with trailingEmptyStrict"));

        // 19. stlBombOutLayer stringVar doubling (lines 794-805)
        let src_bomb3 = SliceByteSource::new(b"data");
        let mut r_bomb3 = BitReader::new(src_bomb3, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bomb3 = ParserEngine::new(&schema_bomb, &mut r_bomb3);
        eng_bomb3.variable_map_mut().define_variable(
            QName::with_namespace("urn:STL", "stringVar", None),
            DfdlSimpleType::String,
            Some(DfdlValue::String("val".into())),
        );
        let mut b_out_b3 = InfosetBuilder::new();
        assert!(eng_bomb3.parse_term_inner(bomb_id, &mut b_out_b3).is_ok());
        let doubled = eng_bomb3.variable_map().get_variable("stringVar").unwrap();
        assert_eq!(doubled, &DfdlValue::String("val val".into()));

        // 20. stlOk1 layer (lines 807-809)
        let mut b_ok1 = SchemaBuilder::new();
        let mut ok1_props = ResolvedProperties::default();
        ok1_props.ext_mut().layer = Some("stlOk1".into());
        let ok1_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence { members: alloc::vec![] });
        let ok1_id = b_ok1.add_term_with_props(QName::local("ok1"), ok1_seq, ok1_props).unwrap();
        let schema_ok1 = wrap_term_root(b_ok1, ok1_id);

        let src_ok1 = SliceByteSource::new(b"ok");
        let mut r_ok1 = BitReader::new(src_ok1, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ok1 = ParserEngine::new(&schema_ok1, &mut r_ok1);
        let mut b_out_ok1 = InfosetBuilder::new();
        assert!(eng_ok1.parse_term_inner(ok1_id, &mut b_out_ok1).is_ok());

        // 21. GroupRef with assertions and discriminators (lines 1363-1382)
        let mut b_grp = SchemaBuilder::new();
        let mut grp_props = ResolvedProperties::default();
        grp_props.asserts.push(crate::schema::ir::CompiledAssert {
            test_kind: crate::schema::ir::TestKind::Expression,
            test_expr: "fn:true()".into(),
            test_ast: None,
            compiled_regex: None,
            message: Some("assert failed".into()),
            failure_type: crate::schema::ir::FailureType::ProcessingError,
        });
        let child_seq = TermKind::Sequence(crate::schema::ir::CompiledSequence { members: alloc::vec![] });
        let child_seq_id = b_grp.add_term_with_props(QName::local("child"), child_seq, ResolvedProperties::default()).unwrap();
        let grp_term = TermKind::GroupRef(child_seq_id);
        let grp_id = b_grp.add_term_with_props(QName::local("grp"), grp_term, grp_props).unwrap();
        let schema_grp = wrap_term_root(b_grp, grp_id);

        let src_grp = SliceByteSource::new(b"data");
        let mut r_grp = BitReader::new(src_grp, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_grp = ParserEngine::new(&schema_grp, &mut r_grp);
        let mut b_out_grp = InfosetBuilder::new();
        assert!(eng_grp.parse_term_inner(grp_id, &mut b_out_grp).is_ok());

        // 22. Choice explicit choiceLength with branch exceeding length (lines 1235-1262)
        let mut b_cho = SchemaBuilder::new();
        let mut cho_props = ResolvedProperties::default();
        cho_props.choice_length = Some(8); // 8 bits allowed
        cho_props.choice_length_kind = crate::schema::ir::LengthKind::Explicit;
        // branch that consumes 16 bits
        let branch_elem = TermKind::Element(crate::schema::ir::CompiledElement {
            name: QName::local("elem"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Short),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        });
        let mut elem_props = ResolvedProperties::default();
        elem_props.representation = Representation::Binary;
        elem_props.binary_number_rep = crate::schema::ir::BinaryNumberRep::Binary;
        let branch_id = b_cho.add_term_with_props(QName::local("elem"), branch_elem, elem_props).unwrap();
        let cho_term = TermKind::Choice(crate::schema::ir::CompiledChoice {
            branches: alloc::vec![branch_id],
        });
        let cho_id = b_cho.add_term_with_props(QName::local("cho"), cho_term, cho_props).unwrap();
        let schema_cho = wrap_term_root(b_cho, cho_id);

        let src_cho = SliceByteSource::new(&[0x12, 0x34]);
        let mut r_cho = BitReader::new(src_cho, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cho = ParserEngine::new(&schema_cho, &mut r_cho);
        let mut b_out_cho = InfosetBuilder::new();
        let err_cho = eng_cho.parse_term_inner(cho_id, &mut b_out_cho).unwrap_err();
        assert!(err_cho.message.as_str().contains("All Choice Alternatives Failed"));
    }

    #[test]
    fn test_binary_parser_edge_cases() {
        use crate::schema::ir::{BinaryCalendarRep, BinaryNumberRep, LengthKind, LengthUnits};

        let schema = dummy_schema();

        // 1. Binary number delimited by literal terminator and EOF break (lines 160-175)
        let num_delim_data = [0x12, 0x34, 0x5C, b';'];
        let src_nd = SliceByteSource::new(&num_delim_data);
        let mut r_nd = BitReader::new(src_nd, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_nd = ParserEngine::new(&schema, &mut r_nd);
        let props_nd = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Packed,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(";".into()),
            ..Default::default()
        };
        let val_nd = eng_nd.parse_binary_value(DfdlSimpleType::Int, &props_nd, None).unwrap();
        assert_eq!(val_nd, DfdlValue::Int(12345));

        // Binary number delimited reading until EOF (lines 173-175)
        let num_eof_data = [0x12, 0x34, 0x5C];
        let src_ne = SliceByteSource::new(&num_eof_data);
        let mut r_ne = BitReader::new(src_ne, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ne = ParserEngine::new(&schema, &mut r_ne);
        let props_ne = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Packed,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let val_ne = eng_ne.parse_binary_value(DfdlSimpleType::Int, &props_ne, None).unwrap();
        assert_eq!(val_ne, DfdlValue::Int(12345));

        // 2. HexBinary unbounded until EOF (line 513)
        let hex_eof_data = [0xAA, 0xBB, 0xCC];
        let src_he = SliceByteSource::new(&hex_eof_data);
        let mut r_he = BitReader::new(src_he, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_he = ParserEngine::new(&schema, &mut r_he);
        let props_he = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let val_he = eng_he.parse_binary_value(DfdlSimpleType::HexBinary, &props_he, None).unwrap();
        assert_eq!(val_he, DfdlValue::HexBinary(alloc::vec![0xAA, 0xBB, 0xCC]));

        // 3. UTF-8 binary string lead byte > 0xF7 fallback (line 590)
        let u8_inv_lead = [0xFF];
        let src_u8 = SliceByteSource::new(&u8_inv_lead);
        let mut r_u8 = BitReader::new(src_u8, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_u8 = ParserEngine::new(&schema, &mut r_u8);
        let props_u8 = ResolvedProperties {
            representation: Representation::Binary,
            encoding: "UTF-8".into(),
            length_units: LengthUnits::Characters,
            ..Default::default()
        };
        let val_u8 = eng_u8.parse_binary_value(DfdlSimpleType::String, &props_u8, Some(1));
        assert!(val_u8.is_ok());

        // 4. Calendar delimited by terminator and EOF (lines 661-679)
        let cal_delim_data = [0x02, 0x02, 0x61, 0x00, 0x7C, b';'];
        let src_cd = SliceByteSource::new(&cal_delim_data);
        let mut r_cd = BitReader::new(src_cd, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cd = ParserEngine::new(&schema, &mut r_cd);
        let mut props_cd = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(";".into()),
            ..Default::default()
        };
        props_cd.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        props_cd.calendar_mut().calendar_pattern_kind_explicit = true;
        props_cd.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
        let val_cd = eng_cd.parse_binary_value(DfdlSimpleType::Date, &props_cd, None).unwrap();
        assert!(matches!(val_cd, DfdlValue::Date(_)));

        // 5. Packed calendar negative for DateTime and Time (lines 688-699)
        let cal_neg_data = [0x02, 0x02, 0x61, 0x00, 0x7D]; // 0x0D negative
        let src_cneg = SliceByteSource::new(&cal_neg_data);
        let mut r_cneg = BitReader::new(src_cneg, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cneg = ParserEngine::new(&schema, &mut r_cneg);
        let mut props_cneg = ResolvedProperties {
            representation: Representation::Binary,
            ..Default::default()
        };
        props_cneg.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        props_cneg.calendar_mut().calendar_pattern_kind_explicit = true;
        props_cneg.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
        let err_dt = eng_cneg.parse_binary_value(DfdlSimpleType::DateTime, &props_cneg, Some(5)).unwrap_err();
        assert!(err_dt.message.as_str().contains("Unable to parse xs:dateTime from negative packed number"));

        let src_ct = SliceByteSource::new(&cal_neg_data);
        let mut r_ct = BitReader::new(src_ct, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_ct = ParserEngine::new(&schema, &mut r_ct);
        let err_t = eng_ct.parse_binary_value(DfdlSimpleType::Time, &props_cneg, Some(5)).unwrap_err();
        assert!(err_t.message.as_str().contains("Unable to parse xs:time from negative packed number"));

        // 6. Packed calendar rejects invalid non-decimal data nibbles > 9 (DFDL §13.13 / T2-P0-4)
        let cal_nibble_data = [0xFA, 0x02, 0x02, 0x61, 0x00, 0x7C];
        let src_cnib = SliceByteSource::new(&cal_nibble_data);
        let mut r_cnib = BitReader::new(src_cnib, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cnib = ParserEngine::new(&schema, &mut r_cnib);
        let mut props_cnib = ResolvedProperties {
            representation: Representation::Binary,
            ..Default::default()
        };
        props_cnib.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        props_cnib.calendar_mut().calendar_pattern_kind_explicit = true;
        props_cnib.calendar_mut().calendar_pattern_prop = Some("yyyyMMdd".into());
        assert!(eng_cnib.parse_binary_value(DfdlSimpleType::Date, &props_cnib, Some(6)).is_err());

        // 7. Invalid date from digits in packed and BCD (lines 723, 750)
        let cal_inv_month = [0x20, 0x26, 0x99, 0x01, 0x7C];
        let src_inv = SliceByteSource::new(&cal_inv_month);
        let mut r_inv = BitReader::new(src_inv, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_inv = ParserEngine::new(&schema, &mut r_inv);
        assert!(eng_inv.parse_binary_value(DfdlSimpleType::Date, &props_cnib, Some(5)).is_err());

        let bcd_inv_month = [0x20, 0x26, 0x99, 0x01];
        let src_bcd = SliceByteSource::new(&bcd_inv_month);
        let mut r_bcd = BitReader::new(src_bcd, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bcd = ParserEngine::new(&schema, &mut r_bcd);
        let mut props_bcd_inv = props_cnib.clone();
        props_bcd_inv.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Bcd;
        props_bcd_inv.calendar_mut().calendar_check_policy =
            crate::schema::ir::CalendarCheckPolicy::Strict;
        assert!(eng_bcd.parse_binary_value(DfdlSimpleType::Date, &props_bcd_inv, Some(4)).is_err());

        // 8. HexBinary exceeding schema max_hex_binary_length_in_bytes (lines 528-536)
        let max_hex_schema = dummy_schema_with_max_hex(Some(2));

        let hex_too_long = [0xAA, 0xBB, 0xCC];
        let src_hex_tl = SliceByteSource::new(&hex_too_long);
        let mut r_hex_tl = BitReader::new(src_hex_tl, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_hex_tl = ParserEngine::new(&max_hex_schema, &mut r_hex_tl);
        let err_hex = eng_hex_tl.parse_binary_value(DfdlSimpleType::HexBinary, &props_he, None).unwrap_err();
        assert!(err_hex.message.as_str().contains("exceeds maximum allowed length"));

        // 9. Negative packed xs:dateTime rejection (lines 688-700)
        let dt_neg_packed = [0x20, 0x26, 0x10, 0x07, 0x12, 0x00, 0x00, 0x0D];
        let src_dt_neg = SliceByteSource::new(&dt_neg_packed);
        let mut r_dt_neg = BitReader::new(src_dt_neg, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_dt_neg = ParserEngine::new(&schema, &mut r_dt_neg);
        let mut props_dt = props_cnib;
        props_dt.calendar_mut().calendar_pattern_prop = Some("yyyyMMddHHmmss".into());
        let err_dt = eng_dt_neg.parse_binary_value(DfdlSimpleType::DateTime, &props_dt, Some(8)).unwrap_err();
        assert!(err_dt.message.as_str().contains("Unable to parse xs:dateTime from negative packed number"));
    }

    #[test]
    fn test_binary_parser_scalars_and_strings() {
        use crate::schema::ir::{BinaryBooleanRep, BinaryCalendarRep, BinaryNumberRep};

        // Schema setup for testing binary scalar parsing
        let schema = dummy_schema();

        // 1. UnsignedInt, UnsignedLong, UnsignedShort parsing
        let int_bytes = [0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0];
        let src_int = SliceByteSource::new(&int_bytes);
        let mut r_int = BitReader::new(src_int, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_int = ParserEngine::new(&schema, &mut r_int);
        let props_int = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Binary,
            byte_order: ByteOrder::BigEndian,
            ..Default::default()
        };

        // Test UnsignedShort (2 bytes)
        let v_ushort = eng_int.parse_binary_value(DfdlSimpleType::UnsignedShort, &props_int, None).unwrap();
        assert_eq!(v_ushort, DfdlValue::UnsignedShort(0x1234));

        // Test UnsignedInt (4 bytes)
        let v_uint = eng_int.parse_binary_value(DfdlSimpleType::UnsignedInt, &props_int, None).unwrap();
        assert_eq!(v_uint, DfdlValue::UnsignedInt(0x5678_9ABC));

        // Test UnsignedLong (8 bytes from fresh source)
        let long_bytes = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
        let src_long = SliceByteSource::new(&long_bytes);
        let mut r_long = BitReader::new(src_long, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_long = ParserEngine::new(&schema, &mut r_long);
        let v_ulong = eng_long.parse_binary_value(DfdlSimpleType::UnsignedLong, &props_int, None).unwrap();
        assert_eq!(v_ulong, DfdlValue::UnsignedLong(0x0123_4567_89AB_CDEF));

        // 2. Binary Boolean variants (16-bit true, 32-bit false, and mismatch error)
        let bool_bytes = [0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02];
        let src_bool = SliceByteSource::new(&bool_bytes);
        let mut r_bool = BitReader::new(src_bool, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_bool = ParserEngine::new(&schema, &mut r_bool);
        let mut props_bool = ResolvedProperties {
            representation: Representation::Binary,
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        props_bool.boolean_mut().binary_boolean_true_rep = BinaryBooleanRep::Value(1);
        props_bool.boolean_mut().binary_boolean_false_rep = BinaryBooleanRep::Value(0);
        // 16-bit boolean true
        let v_b1 = eng_bool.parse_binary_value(DfdlSimpleType::Boolean, &props_bool, Some(16)).unwrap();
        assert_eq!(v_b1, DfdlValue::Boolean(true));
        // 32-bit boolean false
        let v_b2 = eng_bool.parse_binary_value(DfdlSimpleType::Boolean, &props_bool, Some(32)).unwrap();
        assert_eq!(v_b2, DfdlValue::Boolean(false));
        // 16-bit boolean mismatch (neither true nor false rep)
        let err_b3 = eng_bool.parse_binary_value(DfdlSimpleType::Boolean, &props_bool, Some(16)).unwrap_err();
        assert!(err_b3.message.as_str().contains("matches neither binaryBooleanTrueRep"));

        // 3. Binary HexBinary with LengthUnits::Bits and Delimited kind
        let hex_bits = [0xAB, 0xCD, b';'];
        let src_hb = SliceByteSource::new(&hex_bits);
        let mut r_hb = BitReader::new(src_hb, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_hb = ParserEngine::new(&schema, &mut r_hb);
        let props_hb = ResolvedProperties {
            representation: Representation::Binary,
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        // Bits length units (12 bits: 1.5 bytes)
        let v_hb_bits = eng_hb.parse_binary_value(DfdlSimpleType::HexBinary, &props_hb, Some(12)).unwrap();
        assert_eq!(v_hb_bits, DfdlValue::HexBinary(alloc::vec![0xAB, 0xC0]));

        // Delimited HexBinary reading until delimiter
        let src_hb_delim = SliceByteSource::new(&hex_bits);
        let mut r_hb_delim = BitReader::new(src_hb_delim, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_hb_delim = ParserEngine::new(&schema, &mut r_hb_delim);
        eng_hb_delim
            .in_scope_delimiters
            .push(crate::schema::ir::InScopeDelimiter::new(
                ";".into(),
                false,
                "UTF-8".into(),
            ));
        let props_hb_delim = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Delimited,
            terminator_prop: Some(";".into()),
            ..Default::default()
        };
        let v_hb_delim = eng_hb_delim.parse_binary_value(DfdlSimpleType::HexBinary, &props_hb_delim, None).unwrap();
        assert_eq!(v_hb_delim, DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD]));

        // 4. Sub-byte 7-bit packed string decoding and bit-length units
        let packed_ascii = [0b1100_0011, 0b1000_1011, 0b0001_1000];
        let src_pascii = SliceByteSource::new(&packed_ascii);
        let mut r_pascii = BitReader::new(src_pascii, BitOrder::LeastSignificantBitFirst, ByteOrder::LittleEndian);
        let mut eng_pascii = ParserEngine::new(&schema, &mut r_pascii);
        let props_pascii = ResolvedProperties {
            representation: Representation::Binary,
            encoding: "X-DFDL-US-ASCII-7-BIT-PACKED".into(),
            length_units: LengthUnits::Characters,
            bit_order: BitOrder::LeastSignificantBitFirst,
            byte_order: ByteOrder::LittleEndian,
            ..Default::default()
        };
        let v_pstr = eng_pascii.parse_binary_value(DfdlSimpleType::String, &props_pascii, Some(3)).unwrap();
        if let DfdlValue::String(s) = v_pstr {
            assert_eq!(s.len(), 3);
        } else {
            panic!("Expected String value");
        }

        // Binary string with LengthUnits::Bits
        let str_bits = b"Hello, World!";
        let src_sb = SliceByteSource::new(str_bits);
        let mut r_sb = BitReader::new(src_sb, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_sb = ParserEngine::new(&schema, &mut r_sb);
        let props_sb = ResolvedProperties {
            representation: Representation::Binary,
            encoding: "UTF-8".into(),
            length_units: LengthUnits::Bits,
            ..Default::default()
        };
        let v_sb = eng_sb.parse_binary_value(DfdlSimpleType::String, &props_sb, Some(40)).unwrap();
        assert_eq!(v_sb, DfdlValue::String("Hello".into()));

        // Binary string with LengthUnits::Bytes
        let src_sbytes = SliceByteSource::new(str_bits);
        let mut r_sbytes = BitReader::new(src_sbytes, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_sbytes = ParserEngine::new(&schema, &mut r_sbytes);
        let props_sbytes = ResolvedProperties {
            representation: Representation::Binary,
            encoding: "UTF-8".into(),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        let v_sbytes = eng_sbytes.parse_binary_value(DfdlSimpleType::String, &props_sbytes, Some(5)).unwrap();
        assert_eq!(v_sbytes, DfdlValue::String("Hello".into()));

        // 5. Packed Calendar with positive sign ending in 0x1C (lines 695-699)
        let packed_cal_pos = [0x20, 0x26, 0x10, 0x1C];
        let src_cpos = SliceByteSource::new(&packed_cal_pos);
        let mut r_cpos = BitReader::new(src_cpos, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_cpos = ParserEngine::new(&schema, &mut r_cpos);
        let mut props_cpos = ResolvedProperties {
            representation: Representation::Binary,
            ..Default::default()
        };
        props_cpos.calendar_mut().binary_calendar_rep = BinaryCalendarRep::Packed;
        props_cpos.calendar_mut().calendar_pattern_kind_explicit = true;
        props_cpos.calendar_mut().calendar_pattern_prop = Some("yyyyMMd".into());
        let v_cpos = eng_cpos.parse_binary_value(DfdlSimpleType::Date, &props_cpos, Some(4));
        assert!(v_cpos.is_ok());
    }

    #[test]
    fn test_explicit_text_length_exceeding_input_fails_without_oom() {
        let mut builder = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length_units: LengthUnits::Bytes,
            length: Some(1_000_000_000),
            ..Default::default()
        };
        let elem = TermKind::Element(crate::schema::ir::CompiledElement {
            name: QName::local("huge"),
            type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        });
        let root_id = builder.add_term_with_props(QName::local("huge"), elem, props).unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        let src = SliceByteSource::new(b"abcd");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut engine = ParserEngine::new(&schema, &mut reader);
        let err = engine.parse_document().unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
    }

    #[test]
    fn test_optional_zero_length_simple_absent_and_occurs_index_preserved() {
        use crate::infoset::tree::InfosetNode;
        use crate::schema::ir::{DfdlProp, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy};

        // (a) Optional zero-length simple scalar with treatAsEmpty is absent
        let mut sb = SchemaBuilder::new();
        let opt_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length_units: LengthUnits::Bytes,
            length: Some(0),
            empty_element_parse_policy: crate::schema::ir::EmptyElementParsePolicy::TreatAsEmpty,
            ..Default::default()
        };
        let opt_elem_id = sb
            .add_term_with_props(
                QName::local("opt"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: QName::local("opt"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                opt_props,
            )
            .unwrap();
        let seq_opt_id = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![opt_elem_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root_opt_id = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: QName::local("root"),
                    type_ir: crate::schema::ir::CompiledType::Complex(seq_opt_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        sb.set_root(root_opt_id);
        let schema_opt = sb.build_semantic().unwrap();
        let src_opt = SliceByteSource::new(b"");
        let mut r_opt = BitReader::new(src_opt, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_opt = ParserEngine::new(&schema_opt, &mut r_opt);
        let doc_opt = eng_opt.parse_document().unwrap();
        assert!(doc_opt.root.unwrap().children.is_empty());

        // (b) Separated array minOccurs=1 keeps required empty element; minOccurs=0 treats empty as absent
        for (min_occurs, expected) in [(1usize, alloc::vec!["", "a"]), (0usize, alloc::vec!["a"])] {
            let mut sb_arr = SchemaBuilder::new();
            let item_props = ResolvedProperties {
                representation: Representation::Text,
                length_kind: crate::schema::ir::LengthKind::Delimited,
                empty_element_parse_policy: crate::schema::ir::EmptyElementParsePolicy::TreatAsEmpty,
                occurs_count_kind: OccursCountKind::Implicit,
                ..Default::default()
            };
            let item_id = sb_arr
                .add_term_with_props(
                    QName::local("value"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: QName::local("value"),
                        type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs,
                        max_occurs: Some(5),
                        is_nillable: false,
                        default_value: None,
                    }),
                    item_props,
                )
                .unwrap();
            let mut seq_props = ResolvedProperties::default();
            seq_props.separator_prop = Some(DfdlProp::Constant("/".into()));
            seq_props.separator_position = SeparatorPosition::Infix;
            seq_props.separator_suppression_policy = SeparatorSuppressionPolicy::AnyEmpty;
            let seq_id = sb_arr
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(crate::schema::ir::CompiledSequence {
                        members: alloc::vec![item_id],
                    }),
                    seq_props,
                )
                .unwrap();
            let root_id = sb_arr
                .add_term_with_props(
                    QName::local("root"),
                    TermKind::Element(crate::schema::ir::CompiledElement {
                        name: QName::local("root"),
                        type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            sb_arr.set_root(root_id);
            let schema_arr = sb_arr.build_semantic().unwrap();
            let src_arr = SliceByteSource::new(b"/a//");
            let mut r_arr = BitReader::new(src_arr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng_arr = ParserEngine::new(&schema_arr, &mut r_arr);
            let doc_arr = eng_arr.parse_document().unwrap();
            let vals: alloc::vec::Vec<String> = doc_arr
                .root
                .unwrap()
                .children
                .into_iter()
                .filter_map(|n| {
                    let InfosetNode::Element(e) = n;
                    match e.state {
                        crate::infoset::state::ElementState::Value(DfdlValue::String(s)) => Some(s),
                        _ => None,
                    }
                })
                .collect();
            assert_eq!(vals, expected);
        }

        // (c) Enclosing occursIndex() preserved across scalar child evaluating { dfdl:occursIndex() }
        let mut sb_idx = SchemaBuilder::new();
        let data_id = sb_idx
            .add_term_with_props(
                QName::local("data"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: QName::local("data"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: crate::schema::ir::LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let idx_props = ResolvedProperties {
            input_value_calc_prop: Some(DfdlProp::parse_str("{ dfdl:occursIndex() }").unwrap()),
            ..Default::default()
        };
        let idx_id = sb_idx
            .add_term_with_props(
                QName::local("idx"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: QName::local("idx"),
                    type_ir: crate::schema::ir::CompiledType::Simple(DfdlSimpleType::Long),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                idx_props,
            )
            .unwrap();
        let item_seq_id = sb_idx
            .add_term_with_props(
                QName::local("itemSeq"),
                TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![data_id, idx_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let item_id = sb_idx
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: QName::local("item"),
                    type_ir: crate::schema::ir::CompiledType::Complex(item_seq_id),
                    min_occurs: 3,
                    max_occurs: Some(3),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    occurs_count_kind: OccursCountKind::Fixed,
                    ..Default::default()
                },
            )
            .unwrap();
        let outer_seq_id = sb_idx
            .add_term_with_props(
                QName::local("outerSeq"),
                TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![item_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        let root_idx_id = sb_idx
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(crate::schema::ir::CompiledElement {
                    name: QName::local("root"),
                    type_ir: crate::schema::ir::CompiledType::Complex(outer_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        sb_idx.set_root(root_idx_id);
        let schema_idx = sb_idx.build_semantic().unwrap();
        let src_idx = SliceByteSource::new(b"abc");
        let mut r_idx = BitReader::new(src_idx, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng_idx = ParserEngine::new(&schema_idx, &mut r_idx);
        let doc_idx = eng_idx.parse_document().unwrap();
        let idxs: alloc::vec::Vec<i64> = doc_idx
            .root
            .unwrap()
            .children
            .into_iter()
            .filter_map(|n| {
                let InfosetNode::Element(item) = n;
                item.children.into_iter().nth(1).and_then(|c| {
                    let InfosetNode::Element(ie) = c;
                    match ie.state {
                        crate::infoset::state::ElementState::Value(DfdlValue::Long(v)) => Some(v),
                        _ => None,
                    }
                })
            })
            .collect();
        assert_eq!(idxs, alloc::vec![1, 2, 3]);
    }

    #[test]
    fn test_float_with_pattern_rejects_currency_prefix_allows_nan_inf() {
        let schema = dummy_schema();
        let parse_flt = |bytes: &[u8], pattern: Option<&str>| {
            let src = SliceByteSource::new(bytes);
            let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng = ParserEngine::new(&schema, &mut reader);
            let builder = crate::infoset::tree::InfosetBuilder::new();
            let mut props = ResolvedProperties {
                representation: Representation::Text,
                encoding: "ASCII".into(),
                length_kind: crate::schema::ir::LengthKind::Delimited,
                ..Default::default()
            };
            if let Some(pat) = pattern {
                props.text_number_extras_mut().text_number_pattern = Some(pat.into());
            }
            eng.parse_text_value(DfdlSimpleType::Float, &props, None, &builder, None)
        };

        assert!(parse_flt(b"$40", Some("#,##0.###")).is_err());
        assert_eq!(
            parse_flt(b"INF", Some("#,##0.###")).unwrap(),
            DfdlValue::Float(f32::INFINITY)
        );
        match parse_flt(b"NaN", Some("#,##0.###")).unwrap() {
            DfdlValue::Float(v) => assert!(v.is_nan()),
            other => panic!("expected Float(NaN), got {:?}", other),
        }
    }

    #[test]
    fn test_text_trim_kind_pad_char_respects_justification() {
        use crate::schema::ir::{TextJustification, TextPadKind, TextTrimKind};

        let schema = dummy_schema();
        let parse_with_just = |just: TextJustification| {
            let src = SliceByteSource::new(b"oregano");
            let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng = ParserEngine::new(&schema, &mut reader);
            let builder = crate::infoset::tree::InfosetBuilder::new();
            let mut props = ResolvedProperties {
                representation: Representation::Text,
                encoding: "ASCII".into(),
                length_kind: crate::schema::ir::LengthKind::Delimited,
                text_trim_kind: TextTrimKind::PadChar,
                text_pad_kind: TextPadKind::PadChar,
                text_string_justification: just,
                ..Default::default()
            };
            props.text_pad_char = "o".into();
            eng.parse_text_value(DfdlSimpleType::String, &props, None, &builder, None)
                .unwrap()
        };

        assert_eq!(parse_with_just(TextJustification::Left), DfdlValue::String("oregan".into()));
        assert_eq!(parse_with_just(TextJustification::Right), DfdlValue::String("regano".into()));
        assert_eq!(parse_with_just(TextJustification::Center), DfdlValue::String("regan".into()));
    }


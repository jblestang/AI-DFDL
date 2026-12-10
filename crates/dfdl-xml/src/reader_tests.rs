use super::*;
use crate::limits::XmlReaderLimits;

#[test]
fn test_xml_reader_start_end_element() {
    let xml = "<root xmlns=\"http://example.com\"><item id=\"1\">Hello</item></root>";
    let mut reader = XmlReader::new(xml);

    let ev1 = reader.next_event().unwrap().unwrap();
    assert!(matches!(
        ev1,
        XmlEvent::StartElement { ref name, ref attributes, .. }
            if name.local_name == "root" && name.namespace.as_deref() == Some("http://example.com") && attributes.is_empty()
    ));

    let ev2 = reader.next_event().unwrap().unwrap();
    assert!(matches!(
        ev2,
        XmlEvent::StartElement { ref name, ref attributes, .. }
            if name.local_name == "item" && attributes.len() == 1 && attributes[0].name.local_name == "id" && attributes[0].value == "1"
    ));

    let ev3 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev3, XmlEvent::Text { ref content, .. } if content == "Hello"));
}

#[test]
fn test_prohibit_dtd_declarations() {
    let xml = "<!DOCTYPE root [<!ENTITY xxe SYSTEM \"http://attacker.com\">]><root/>";
    let mut reader = XmlReader::new(xml);
    let err_dtd = reader.next_event().unwrap_err();
    assert_eq!(err_dtd.kind, XmlErrorKind::DisallowedDtd);
}

#[test]
fn test_xml_reader_self_closing_tag_symmetry() {
    let xml = "<root><empty id=\"1\"/><item>value</item></root>";
    let mut reader = XmlReader::new(xml);

    let ev1 = reader.next_event().unwrap().unwrap();
    assert!(
        matches!(ev1, XmlEvent::StartElement { ref name, .. } if name.local_name == "root")
    );

    let ev2 = reader.next_event().unwrap().unwrap();
    assert!(
        matches!(ev2, XmlEvent::StartElement { ref name, .. } if name.local_name == "empty")
    );

    let ev3 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev3, XmlEvent::EndElement { ref name, .. } if name.local_name == "empty"));

    let ev4 = reader.next_event().unwrap().unwrap();
    assert!(
        matches!(ev4, XmlEvent::StartElement { ref name, .. } if name.local_name == "item")
    );

    let ev5 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev5, XmlEvent::Text { ref content, .. } if content == "value"));

    let ev6 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev6, XmlEvent::EndElement { ref name, .. } if name.local_name == "item"));

    let ev7 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev7, XmlEvent::EndElement { ref name, .. } if name.local_name == "root"));

    assert_eq!(reader.next_event().unwrap(), None);
}

#[test]
fn test_xml_reader_in_scope_namespace_bindings() {
    let xml = "<root xmlns=\"http://default.com\" xmlns:ns1=\"http://ns1.com\"><child xmlns:ns2=\"http://ns2.com\">value</child></root>";
    let mut reader = XmlReader::new(xml);
    assert_eq!(reader.resolve_default_ns(), None);

    // Read <root>
    let ev1 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev1, XmlEvent::StartElement { .. }));
    assert_eq!(reader.resolve_default_ns(), Some("http://default.com"));

    let bindings = reader.in_scope_namespace_bindings();
    assert!(bindings.iter().any(|(p, u)| p == "ns1" && u == "http://ns1.com"));

    // Read <child>
    let ev2 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev2, XmlEvent::StartElement { .. }));
    let child_bindings = reader.in_scope_namespace_bindings();
    assert!(child_bindings.iter().any(|(p, u)| p == "ns1" && u == "http://ns1.com"));
    assert!(child_bindings.iter().any(|(p, u)| p == "ns2" && u == "http://ns2.com"));
}

#[test]
fn test_xml_reader_current_element_namespace_bindings() {
    let xml = "<root xmlns=\"http://default.com\" xmlns:ns1=\"http://ns1.com\"><child xmlns:ns2=\"http://ns2.com\"><grandchild>val</grandchild></child></root>";
    let mut reader = XmlReader::new(xml);

    // Read <root>
    let ev1 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev1, XmlEvent::StartElement { .. }));
    let root_local = reader.current_element_namespace_bindings();
    assert!(root_local.iter().any(|(p, u)| p.is_empty() && u == "http://default.com"));
    assert!(root_local.iter().any(|(p, u)| p == "ns1" && u == "http://ns1.com"));
    assert!(!root_local.iter().any(|(p, _)| p == "ns2"));

    // Read <child>
    let ev2 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev2, XmlEvent::StartElement { .. }));
    let child_local = reader.current_element_namespace_bindings();
    assert!(child_local.iter().any(|(p, u)| p == "ns2" && u == "http://ns2.com"));
    // Parent ns1 is in scope but NOT declared on child
    assert!(!child_local.iter().any(|(p, _)| p == "ns1"));

    // Read <grandchild>
    let ev3 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev3, XmlEvent::StartElement { .. }));
    let grandchild_local = reader.current_element_namespace_bindings();
    assert!(grandchild_local.is_empty());
    // All ancestors are still in scope
    let grandchild_in_scope = reader.in_scope_namespace_bindings();
    assert!(grandchild_in_scope.iter().any(|(p, u)| p == "ns1" && u == "http://ns1.com"));
    assert!(grandchild_in_scope.iter().any(|(p, u)| p == "ns2" && u == "http://ns2.com"));
}

/// Verifies CDATA, comments, processing instructions, entity decoding, limits, and SDE namespace errors.
#[test]
fn test_xml_reader_comprehensive_coverage() {
    // CDATA, Comment, Processing Instruction
    let xml_special = "<?target content?><!-- my comment --><root><![CDATA[raw & unescaped <data>]]></root>";
    let mut r = XmlReader::new(xml_special);
    let pi = r.next_event().unwrap().unwrap();
    assert!(matches!(pi, XmlEvent::ProcessingInstruction { target: "target", content: Some("content"), .. }));
    let comment = r.next_event().unwrap().unwrap();
    assert!(matches!(comment, XmlEvent::Comment { content: " my comment ", .. }));
    let start = r.next_event().unwrap().unwrap();
    assert!(matches!(start, XmlEvent::StartElement { .. }));
    let cdata = r.next_event().unwrap().unwrap();
    assert!(matches!(cdata, XmlEvent::CData { content, .. } if content == "raw & unescaped <data>"));
    let end = r.next_event().unwrap().unwrap();
    assert!(matches!(end, XmlEvent::EndElement { .. }));

    // Entity decoding: standard, hex, decimal
    let xml_entities = "<root val=\"&quot;&apos;&lt;&gt;&amp;&#65;&#x42;\">&lt;text&gt;</root>";
    let mut r_ent = XmlReader::new(xml_entities);
    let ev = r_ent.next_event().unwrap().unwrap();
    assert!(matches!(ev, XmlEvent::StartElement { attributes, .. } if attributes[0].value == "\"'<>&AB"));
    let txt = r_ent.next_event().unwrap().unwrap();
    assert!(matches!(txt, XmlEvent::Text { content, .. } if content == "<text>"));

    // Unknown entity returns error
    let mut r_bad_ent = XmlReader::new("<root>&unknown;</root>");
    let _ = r_bad_ent.next_event();
    assert!(r_bad_ent.next_event().is_err());

    // Invalid hex entity
    let mut r_bad_num = XmlReader::new("<root>&#xZZ;</root>");
    let _ = r_bad_num.next_event();
    assert!(r_bad_num.next_event().is_err());

    // Mismatched end tag
    let mut r_mismatch = XmlReader::new("<root><item></mismatch></root>");
    let _ = r_mismatch.next_event();
    let _ = r_mismatch.next_event();
    assert!(r_mismatch.next_event().is_err());

    // Unexpected end tag
    let mut r_orphan = XmlReader::new("</orphan>");
    assert!(r_orphan.next_event().is_err());

    // Duplicate attribute
    let mut r_dup = XmlReader::new("<root attr=\"1\" attr=\"2\"/>");
    assert!(r_dup.next_event().is_err());

    // Undeclared prefix on element
    let mut r_undef = XmlReader::new("<undef:root/>");
    assert!(r_undef.next_event().is_err());

    // Undeclared prefix on attribute
    let mut r_undef_attr = XmlReader::new("<root undef:attr=\"1\"/>");
    assert!(r_undef_attr.next_event().is_err());

    // Forbidden xmlns bindings emit NamespaceViolation
    let mut r_xmlns1 = XmlReader::new("<root xmlns:xmlns=\"http://example.com\"/>");
    assert_eq!(r_xmlns1.next_event().unwrap_err().kind, XmlErrorKind::NamespaceViolation);
    let mut r_xmlns2 = XmlReader::new("<root xmlns:p=\"http://www.w3.org/2000/xmlns/\"/>");
    assert_eq!(r_xmlns2.next_event().unwrap_err().kind, XmlErrorKind::NamespaceViolation);

    // Depth limit exceeded emits LimitExceeded
    let limits_depth = XmlReaderLimits { max_depth: 1, ..Default::default() };
    let mut r_depth = XmlReader::with_limits("<root><child><grandchild/></child></root>", limits_depth);
    let _ = r_depth.next_event();
    assert_eq!(r_depth.next_event().unwrap_err().kind, XmlErrorKind::LimitExceeded);

    // Attribute limit exceeded emits LimitExceeded
    let limits_attr = XmlReaderLimits { max_attributes: 1, ..Default::default() };
    let mut r_attrs = XmlReader::with_limits("<root a1=\"1\" a2=\"2\"/>", limits_attr);
    assert_eq!(r_attrs.next_event().unwrap_err().kind, XmlErrorKind::LimitExceeded);

    // Token length limit exceeded (triggers format_num_commas)
    let limits_tok = XmlReaderLimits { max_token_length: 4, ..Default::default() };
    let mut r_tok_elem = XmlReader::with_limits("<toolong/>", limits_tok);
    assert!(r_tok_elem.next_event().is_err());
    let mut r_tok_attr = XmlReader::with_limits("<root toolongattr=\"1\"/>", limits_tok);
    assert!(r_tok_attr.next_event().is_err());

    // UTF-8 BOM stripping
    let mut r_bom = XmlReader::new("\u{FEFF}<root/>");
    assert!(r_bom.next_event().unwrap().is_some());

    // add_namespace_binding, set_permissive_namespaces, push_back
    let mut r_custom = XmlReader::new("<root><item/></root>");
    r_custom.add_namespace_binding("pfx", "http://example.com");
    r_custom.set_permissive_namespaces(true);
    assert_eq!(r_custom.resolve_prefix("pfx"), Some("http://example.com"));
    assert_eq!(r_custom.resolve_prefix("xml"), Some("http://www.w3.org/XML/1998/namespace"));
    assert_eq!(r_custom.resolve_prefix("xmlns"), Some("http://www.w3.org/2000/xmlns/"));
    assert_eq!(r_custom.find_prefixes_for_uri("http://example.com"), &["pfx"]);

    let ev1 = r_custom.next_event().unwrap().unwrap();
    r_custom.push_back(ev1);
    let ev1_again = r_custom.next_event().unwrap().unwrap();
    assert!(matches!(ev1_again, XmlEvent::StartElement { .. }));

    // resolve_default_ns with empty xmlns
    let mut r_empty_ns = XmlReader::new("<root xmlns=\"http://default.com\"><child xmlns=\"\"><sub/></child></root>");
    let _ = r_empty_ns.next_event(); // <root>
    assert_eq!(r_empty_ns.resolve_default_ns(), Some("http://default.com"));
    let _ = r_empty_ns.next_event(); // <child>
    assert_eq!(r_empty_ns.resolve_default_ns(), None);

    // Invalid Unicode scalar entity (surrogate)
    let mut r_surrogate = XmlReader::new("<root>&#xD800;</root>");
    let _ = r_surrogate.next_event();
    assert!(r_surrogate.next_event().is_err());

    // Invalid decimal entity
    let mut r_bad_dec = XmlReader::new("<root>&#abc;</root>");
    let _ = r_bad_dec.next_event();
    assert!(r_bad_dec.next_event().is_err());

    // Unterminated entity reference
    let mut r_unterm = XmlReader::new("<root>&unterm</root>");
    let _ = r_unterm.next_event();
    assert!(r_unterm.next_event().is_err());

    // Entity declaration prohibited (Token::EntityDeclaration)
    let mut r_ent_decl = XmlReader::new("<!ENTITY foo \"bar\"><root/>");
    assert!(r_ent_decl.next_event().is_err());

    // Capital hex entity &#X41; is invalid per XML 1.0 §4.1 (must be lowercase &#x)
    let mut r_cap_hex = XmlReader::new("<root>&#X41;</root>");
    let _ = r_cap_hex.next_event();
    assert!(r_cap_hex.next_event().is_err());

    // in_scope_namespace_bindings with initial bindings
    let mut r_init = XmlReader::new("<root><item/></root>");
    r_init.add_namespace_binding("init_pfx", "http://init.example.com");
    let _ = r_init.next_event(); // <root>
    let in_scope = r_init.in_scope_namespace_bindings();
    assert!(in_scope.iter().any(|(p, u)| p == "init_pfx" && u == "http://init.example.com"));

    // current_element_namespace_bindings without default_ns
    let mut r_nodef = XmlReader::new("<root xmlns:p=\"http://p.com\"/>");
    let _ = r_nodef.next_event();
    let cur_bindings = r_nodef.current_element_namespace_bindings();
    assert!(cur_bindings.iter().any(|(p, u)| p == "p" && u == "http://p.com"));

    // Unclosed tags error branch (lines 431-434)
    let mut r_unclosed = XmlReader::new("<root><item>");
    let _ = r_unclosed.next_event(); // <root>
    let _ = r_unclosed.next_event(); // <item>
    assert!(r_unclosed.next_event().is_err());

    // resolve_prefix with initial_bindings (line 133)
    let mut r_ib = XmlReader::new("<root/>");
    r_ib.add_namespace_binding("pfx_init", "http://init.example.org");
    assert_eq!(r_ib.resolve_prefix("pfx_init"), Some("http://init.example.org"));
    assert_eq!(r_ib.resolve_prefix("nonexistent"), None);

    // finalize_start_element when pending_start is None (lines 338-339)
    let mut r_no_pending = XmlReader::new("<root/>");
    assert!(r_no_pending.finalize_start_element(false).is_err());

    // Invalid numeric entity with empty digits &#; (lines 260-261)
    let mut r_empty_num = XmlReader::new("<root>&#;</root>");
    let _ = r_empty_num.next_event();
    assert!(r_empty_num.next_event().is_err());

    // Invalid Unicode scalar value entity (lines 274-278)
    let mut r_bad_scalar = XmlReader::new("<root>&#1114112;</root>");
    let _ = r_bad_scalar.next_event();
    assert!(r_bad_scalar.next_event().is_err());

    // Declaration with empty encoding attribute (line 445)
    let mut r_empty_enc = XmlReader::new("<?xml version=\"1.0\" encoding=\"\"?><root/>");
    let ev_doc = r_empty_enc.next_event().unwrap().unwrap();
    assert!(matches!(ev_doc, XmlEvent::StartDocument { encoding, .. } if encoding == "UTF-8"));

    // xmlns bound to xmlns namespace prohibited (lines 522-527)
    let mut r_xmlns_ns = XmlReader::new("<root xmlns=\"http://www.w3.org/2000/xmlns/\"/>");
    assert!(r_xmlns_ns.next_event().is_err());

    // Unexpected end tag when stack is empty (lines 566-569)
    let mut r_extra_end = XmlReader::new("</orphan>");
    assert!(r_extra_end.next_event().is_err());

    // Mismatched end tag (lines 571-576)
    let mut r_mismatch = XmlReader::new("<open></close>");
    let _ = r_mismatch.next_event();
    assert!(r_mismatch.next_event().is_err());

    // CData event parsing (lines 598-601)
    let mut r_cdata = XmlReader::new("<root><![CDATA[cdata payload]]></root>");
    let _ = r_cdata.next_event();
    assert!(matches!(r_cdata.next_event().unwrap().unwrap(), XmlEvent::CData { content, .. } if content == "cdata payload"));

    // Comment event parsing (lines 606-608)
    let mut r_comment = XmlReader::new("<!-- test comment --><root/>");
    assert!(matches!(r_comment.next_event().unwrap().unwrap(), XmlEvent::Comment { content, .. } if content == " test comment "));

    // ProcessingInstruction event parsing (lines 616-620)
    let mut r_pi = XmlReader::new("<?my-target some instructions?><root/>");
    assert!(matches!(r_pi.next_event().unwrap().unwrap(), XmlEvent::ProcessingInstruction { target, content: Some(c), .. } if target == "my-target" && c == "some instructions"));
}

#[test]
fn test_xml_reader_extended_edge_cases() {
    // 1. max_token_length exceeded in attribute value (lines 500-506)
    let limits = XmlReaderLimits { max_token_length: 5, ..Default::default() };
    let mut r_tok_len = XmlReader::with_limits("<root verylongattributename=\"val\"/>", limits);
    assert!(r_tok_len.next_event().is_err());

    // 2. Unterminated entity reference (line 237)
    let mut r_unterminated = XmlReader::new("<root attr=\"&unterminated\"/>");
    assert!(r_unterminated.next_event().is_err());

    // 3. Invalid hex entity code (line 265)
    let mut r_bad_hex = XmlReader::new("<root>&#xZZ;</root>");
    let _ = r_bad_hex.next_event();
    assert!(r_bad_hex.next_event().is_err());

    // 4. Uppercase hex entity &#X41; must be rejected per XML 1.0 §4.1
    let mut r_hex_cap = XmlReader::new("<root>&#X41;</root>");
    let _ = r_hex_cap.next_event();
    assert!(r_hex_cap.next_event().is_err());

    // 5. xmlns:xmlns attribute binding prohibited (line 521)
    let mut r_xmlns_xmlns = XmlReader::new("<root xmlns:xmlns=\"http://example.com\"/>");
    assert!(r_xmlns_xmlns.next_event().is_err());

    // 6. XML declaration standalone attribute (line 450)
    let mut r_standalone = XmlReader::new("<?xml version=\"1.0\" standalone=\"yes\"?><root/>");
    assert!(r_standalone.next_event().unwrap().is_some());

    // 7. Prohibited custom DTD entity reference (lines 282-285)
    let mut r_prohibited_ent = XmlReader::new("<root>&custom;</root>");
    let _ = r_prohibited_ent.next_event();
    assert!(r_prohibited_ent.next_event().is_err());

    // 8. Standard predefined XML entities (lines 253-257)
    let mut r_std_ents = XmlReader::new("<root attr=\"&amp;&lt;&gt;&quot;&apos;\"></root>");
    let ev = r_std_ents.next_event().unwrap().unwrap();
    assert!(matches!(ev, XmlEvent::StartElement { attributes, .. } if attributes[0].value == "&<>\"'"));

    // 9. Invalid decimal entity code (line 268)
    let mut r_bad_dec = XmlReader::new("<root>&#invalid;</root>");
    let _ = r_bad_dec.next_event();
    assert!(r_bad_dec.next_event().is_err());

    // 10. Numeric entity code pointing to invalid Unicode scalar (surrogate 0xD800, line 273)
    let mut r_surrogate = XmlReader::new("<root>&#xD800;</root>");
    let _ = r_surrogate.next_event();
    assert!(r_surrogate.next_event().is_err());

    // 11. Unexpected end element tag when stack is empty after closing root (lines 552-554)
    let mut r_unexpected_end = XmlReader::new("<root></root></extra>");
    let _ = r_unexpected_end.next_event();
    let _ = r_unexpected_end.next_event();
    assert!(r_unexpected_end.next_event().is_err());

    // 12. XML Comments and Processing Instructions (lines 604-620)
    let xml_nodes = "<root><!-- commentary --><?proc_inst data?></root>";
    let mut r_nodes = XmlReader::new(xml_nodes);
    let _ = r_nodes.next_event(); // Start root
    let ev_comment = r_nodes.next_event().unwrap().unwrap();
    assert!(matches!(ev_comment, XmlEvent::Comment { content, .. } if content == " commentary "));
    let ev_pi = r_nodes.next_event().unwrap().unwrap();
    assert!(matches!(ev_pi, XmlEvent::ProcessingInstruction { target, content: Some(c), .. } if target == "proc_inst" && c == "data"));

    // 13. W3C XML 1.0 §3.3.3 Attribute Value Normalization
    let xml_attr_norm = "<root raw=\"line1\tline2\nline3\rline4\" char_ref=\"val&#x9;part&#xA;end\"/>";
    let mut r_attr_norm = XmlReader::new(xml_attr_norm);
    let ev_norm = r_attr_norm.next_event().unwrap().unwrap();
    if let XmlEvent::StartElement { attributes, .. } = ev_norm {
        assert_eq!(attributes.len(), 2);
        assert_eq!(attributes[0].value, "line1 line2 line3 line4");
        assert_eq!(attributes[1].value, "val\tpart\nend");
    } else {
        panic!("Expected StartElement");
    }

    // 14. In-place format_num_commas verification (RUST-XML-03)
    assert_eq!(format_num_commas(0), "0");
    assert_eq!(format_num_commas(5), "5");
    assert_eq!(format_num_commas(42), "42");
    assert_eq!(format_num_commas(999), "999");
    assert_eq!(format_num_commas(1000), "1,000");
    assert_eq!(format_num_commas(1234567), "1,234,567");

    // 15. Zero-allocation in_scope_namespace_bindings_ref
    let xml_ref = "<root xmlns=\"http://default.com\" xmlns:p=\"http://p.com\"/>";
    let mut r_ref = XmlReader::new(xml_ref);
    let _ = r_ref.next_event();
    let refs = r_ref.in_scope_namespace_bindings_ref();
    assert!(refs.iter().any(|&(p, u)| p == "p" && u == "http://p.com"));

    // 16. Multi-byte UTF-8 mixed with XML entity references
    let xml_utf8_ent = "<root><Text>Luotu NeXTstation väriä &quot;pnmtopng&quot;.</Text><Text>免責事項 &amp; フリーウェア</Text></root>";
    let mut r_utf8 = XmlReader::new(xml_utf8_ent);
    let mut decoded_texts = alloc::vec::Vec::new();
    while let Some(ev) = r_utf8.next_event().unwrap() {
        if let XmlEvent::Text { content, .. } = ev {
            decoded_texts.push(content.into_owned());
        }
    }
    assert_eq!(
        decoded_texts,
        alloc::vec![
            "Luotu NeXTstation väriä \"pnmtopng\".",
            "免責事項 & フリーウェア"
        ]
    );

    // 17. XML 1.0 §2.2/§4.1 illegal CharRef & uppercase &#X rejection + §2.11/§3.3.3 EOL normalization
    for bad in [
        "<root>&#0;</root>",
        "<root>&#x1F;</root>",
        "<root>&#xFFFE;</root>",
        "<root>&#xFFFF;</root>",
        "<root>&#X41;</root>",
        "<root a=\"&#0;\"/>",
        "<root a=\"&#X41;\"/>",
    ] {
        let mut r_bad = XmlReader::new(bad);
        let mut saw_err = false;
        loop {
            match r_bad.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    saw_err = true;
                    break;
                }
            }
        }
        assert!(saw_err, "expected XML 1.0 CharRef error for {bad}");
    }

    let mut r_eol = XmlReader::new("<root a=\"x\r\ny&#xD;z\">line1\r\nline2\rline3&#xD;</root>");
    let start_eol = r_eol.next_event().unwrap().unwrap();
    if let XmlEvent::StartElement { attributes, .. } = start_eol {
        assert_eq!(attributes[0].value, "x y\rz");
    } else {
        panic!("Expected StartElement");
    }
    let txt_eol = r_eol.next_event().unwrap().unwrap();
    assert!(matches!(txt_eol, XmlEvent::Text { ref content, .. } if content == "line1\nline2\nline3\r"));

    let mut r_cd_eol = XmlReader::new("<root><![CDATA[a\r\nb\rc]]></root>");
    let _ = r_cd_eol.next_event().unwrap();
    let cd_eol = r_cd_eol.next_event().unwrap().unwrap();
    assert!(matches!(cd_eol, XmlEvent::CData { ref content, .. } if content == "a\nb\nc"));

    // 18. Entity-decoded xmlns URIs preserved & duplicate expanded-name attributes rejected (Namespaces in XML 1.0 §6.3).
    let mut r_ns_ent = XmlReader::new("<e xmlns=\"http://example.com/a&amp;b\" xmlns:p=\"http://example.com/x&#x3D;y\"><p:c/></e>");
    let _ = r_ns_ent.next_event().unwrap();
    assert_eq!(r_ns_ent.resolve_default_ns(), Some("http://example.com/a&b"));
    assert_eq!(r_ns_ent.resolve_prefix("p"), Some("http://example.com/x=y"));
    let ev_child = r_ns_ent.next_event().unwrap().unwrap();
    assert!(matches!(
        ev_child,
        XmlEvent::StartElement { ref name, .. } if name.namespace.as_deref() == Some("http://example.com/x=y")
    ));

    let mut r_dup_attr = XmlReader::new("<e xmlns:p1=\"urn:same\" xmlns:p2=\"urn:same\" p1:a=\"1\" p2:a=\"2\"/>");
    let dup_res = r_dup_attr.next_event();
    assert!(dup_res.is_err(), "expected duplicate attribute across aliases p1/p2 to fail");
}

#[test]
fn test_permissive_attribute_namespaces_and_ns_stack_rollback_and_error_offset() {
    // 1. Permissive namespaces mode allows undeclared attribute prefixes cleanly.
    let mut r_perm = XmlReader::new("<root unk:attr=\"val\"/>");
    r_perm.set_permissive_namespaces(true);
    let ev = r_perm.next_event().unwrap().unwrap();
    assert!(matches!(
        ev,
        XmlEvent::StartElement { attributes, .. }
            if attributes.len() == 1
                && attributes[0].name.prefix == Some("unk")
                && attributes[0].name.namespace.as_deref() == Some("unk")
    ));

    // 2. Attribute validation error rolls back ns_stack frame instead of leaking bindings.
    let mut r_err = XmlReader::new("<root xmlns:leaked=\"urn:leaked\" undef:bad=\"1\"/>");
    assert_eq!(r_err.ns_stack.len(), 0);
    assert!(r_err.next_event().is_err());
    assert_eq!(r_err.ns_stack.len(), 0);
    assert_eq!(r_err.resolve_prefix("leaked"), None);

    // 3. Tokenizer error preserves non-zero byte offset from line/col.
    let mut r_off = XmlReader::new("<a>\n  <b attr=\"bad<val\"/>\n</a>");
    let _ = r_off.next_event().unwrap(); // StartElement("a")
    let _ = r_off.next_event().unwrap(); // Text("\n  ")
    let tok_err = r_off.next_event().unwrap_err();
    assert!(tok_err.location.unwrap().byte_offset >= 6);
}

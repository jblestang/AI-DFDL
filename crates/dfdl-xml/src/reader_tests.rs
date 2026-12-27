//! Unit and integration tests for `XmlReader`, namespace resolution, entity decoding, and safety limits.
//!
//! Verifies streaming XML event emission, Namespaces in XML 1.0 scoping, XML 1.0 character
//! and attribute-value normalization, DTD/XXE prohibition, and resource-limit enforcement
//! for the `dfdl-xml` parser that backs DFDL infoset ingestion and validation.
//!
//! # Architecture Role
//! `reader_tests` exercises `XmlReader` through both public streaming APIs (`next_event`,
//! `push_back`, `resolve_prefix`, `in_scope_namespace_bindings`) and crate-internal state
//! (`ns_stack`, `finalize_start_element`, `format_num_commas`) to verify invariants across
//! valid documents and adversarial inputs.
//!
//! # Key Invariants Tested
//! - **Tag symmetry**: Self-closing elements (`<elem/>`) emit paired `StartElement` and `EndElement` events.
//! - **Frame rollback**: Attribute or namespace errors pop any pushed `NamespaceFrame` without leaking bindings.
//! - **Security & limits**: DTD/entity declarations are rejected; depth, attribute count, and token length caps hold.
//! - **UTF-8 & EOL safety**: UTF-8 BOMs are stripped and multi-byte sequences never split during entity decoding.
//!
//! # Normative References
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Infoset)
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) (Security Considerations)

use super::*;
use crate::limits::XmlReaderLimits;

/// Verifies basic `StartElement`, default-namespace binding, attribute parsing, and `Text` events.
///
/// Ensures `XmlReader::new` correctly resolves the default `xmlns` URI onto the root
/// element's `XmlQName`, preserves unprefixed attributes on child elements, and streams
/// enclosed character data as `XmlEvent::Text`.
///
/// # Expected Event Sequence
/// 1. `StartElement("root")` with `namespace == Some("http://example.com")` and no attributes (`xmlns` is consumed as a binding).
/// 2. `StartElement("item")` with `id="1"` attribute.
/// 3. `Text("Hello")` child content.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (§3.1 Start-Tags, End-Tags, and Empty-Element Tags)
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
#[test]
fn test_xml_reader_start_end_element() {
    // Arrange: XML document with a default namespace on `<root>` and an attributed `<item>` child.
    let xml = "<root xmlns=\"http://example.com\"><item id=\"1\">Hello</item></root>";
    let mut reader = XmlReader::new(xml);

    // Act & Assert (1): `<root>` carries the default namespace and has no non-xmlns attributes.
    let ev1 = reader.next_event().unwrap().unwrap();
    assert!(matches!(
        ev1,
        XmlEvent::StartElement { ref name, ref attributes, .. }
            if name.local_name == "root" && name.namespace.as_deref() == Some("http://example.com") && attributes.is_empty()
    ));

    // Act & Assert (2): `<item id="1">` exposes its `id` attribute cleanly.
    let ev2 = reader.next_event().unwrap().unwrap();
    assert!(matches!(
        ev2,
        XmlEvent::StartElement { ref name, ref attributes, .. }
            if name.local_name == "item" && attributes.len() == 1 && attributes[0].name.local_name == "id" && attributes[0].value == "1"
    ));

    // Act & Assert (3): Character content between `<item>` and `</item>` yields `Text`.
    let ev3 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev3, XmlEvent::Text { ref content, .. } if content == "Hello"));
}

/// Verifies that `<!DOCTYPE>` and nested `<!ENTITY>` declarations are unconditionally rejected.
///
/// Prevents XML External Entity (XXE) injection and Billion Laughs expansion attacks by
/// failing fast with `XmlErrorKind::DisallowedDtd` before any element events are emitted.
/// Rejecting DTD subsets in the streaming layer guarantees external network or file URIs
/// are never dereferenced during DFDL schema or infoset parsing.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (§2.8 Prolog and Document Type Declaration)
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234)
#[test]
fn test_prohibit_dtd_declarations() {
    // Arrange: malicious payload attempting external entity declaration inside DOCTYPE.
    let xml = "<!DOCTYPE root [<!ENTITY xxe SYSTEM \"http://attacker.com\">]><root/>";
    let mut reader = XmlReader::new(xml);
    // Act & Assert: first event pull must fail with `DisallowedDtd`.
    let err_dtd = reader.next_event().unwrap_err();
    assert_eq!(err_dtd.kind, XmlErrorKind::DisallowedDtd);
}

/// Verifies that self-closing XML elements emit symmetric `StartElement` and `EndElement` events.
///
/// Downstream DFDL infoset consumers rely on balanced start/end pairs regardless of whether
/// the source XML used `<empty .../>` shorthand or explicit `<empty ...></empty>` tags, and
/// expect `Ok(None)` at clean end-of-stream.
///
/// # State Transitions
/// When `<empty id="1"/>` closes via `ElementEnd::Empty`, `XmlReader` pops its temporary
/// `NamespaceFrame` immediately and buffers the synthetic `EndElement` in `pending_events`
/// so the subsequent `next_event()` call drains it before reading `<item>`.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (§3.1 Empty-Element Tags)
#[test]
fn test_xml_reader_self_closing_tag_symmetry() {
    // Arrange: mix a self-closing `<empty/>` sibling with a normal `<item>` element.
    let xml = "<root><empty id=\"1\"/><item>value</item></root>";
    let mut reader = XmlReader::new(xml);

    // 1. Opening `<root>` element.
    let ev1 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev1, XmlEvent::StartElement { ref name, .. } if name.local_name == "root"));

    // 2. Self-closing `<empty/>` starts here...
    let ev2 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev2, XmlEvent::StartElement { ref name, .. } if name.local_name == "empty"));

    // 3. ...and immediately emits a synthetic `EndElement` queued in `pending_events`.
    let ev3 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev3, XmlEvent::EndElement { ref name, .. } if name.local_name == "empty"));

    // 4. Next sibling `<item>` opens cleanly without corrupting stack depth.
    let ev4 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev4, XmlEvent::StartElement { ref name, .. } if name.local_name == "item"));

    // 5. Text node inside `<item>`.
    let ev5 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev5, XmlEvent::Text { ref content, .. } if content == "value"));

    // 6. Explicit closing `</item>`.
    let ev6 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev6, XmlEvent::EndElement { ref name, .. } if name.local_name == "item"));

    // 7. Explicit closing `</root>`.
    let ev7 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev7, XmlEvent::EndElement { ref name, .. } if name.local_name == "root"));

    // 8. End of stream reached with balanced tag stack yields `Ok(None)`.
    assert_eq!(reader.next_event().unwrap(), None);
}

/// Verifies cumulative in-scope namespace queries across nested element frames.
///
/// Confirms `XmlReader::resolve_default_ns` and `XmlReader::in_scope_namespace_bindings`
/// return `None` before the root element, expose root bindings inside `<root>`, and retain
/// inherited ancestor prefixes alongside newly declared bindings inside `<child>`.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
#[test]
fn test_xml_reader_in_scope_namespace_bindings() {
    // Arrange: nested elements declaring default, `ns1`, and `ns2` namespaces.
    let xml = "<root xmlns=\"http://default.com\" xmlns:ns1=\"http://ns1.com\"><child xmlns:ns2=\"http://ns2.com\">value</child></root>";
    let mut reader = XmlReader::new(xml);
    // Before reading any element, no default namespace is active.
    assert_eq!(reader.resolve_default_ns(), None);

    // Act & Assert (1): read `<root>` and verify default URI is active.
    let ev1 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev1, XmlEvent::StartElement { .. }));
    assert_eq!(reader.resolve_default_ns(), Some("http://default.com"));

    // Confirm `ns1` appears in the reader's active in-scope binding list.
    let bindings = reader.in_scope_namespace_bindings();
    assert!(bindings
        .iter()
        .any(|(p, u)| p == "ns1" && u == "http://ns1.com"));

    // Act & Assert (2): read `<child>` and verify both inherited `ns1` and local `ns2` are in scope.
    let ev2 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev2, XmlEvent::StartElement { .. }));
    let child_bindings = reader.in_scope_namespace_bindings();
    assert!(child_bindings
        .iter()
        .any(|(p, u)| p == "ns1" && u == "http://ns1.com"));
    assert!(child_bindings
        .iter()
        .any(|(p, u)| p == "ns2" && u == "http://ns2.com"));
}

/// Distinguishes frame-local namespace declarations from inherited in-scope bindings.
///
/// Ensures `XmlReader::current_element_namespace_bindings` reports only bindings declared
/// directly on the top `ns_stack` frame (empty on `<grandchild>`), while
/// `XmlReader::in_scope_namespace_bindings` continues to expose all ancestor bindings.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
#[test]
fn test_xml_reader_current_element_namespace_bindings() {
    // Arrange: three-level tree where `<root>` and `<child>` declare namespaces, `<grandchild>` declares none.
    let xml = "<root xmlns=\"http://default.com\" xmlns:ns1=\"http://ns1.com\"><child xmlns:ns2=\"http://ns2.com\"><grandchild>val</grandchild></child></root>";
    let mut reader = XmlReader::new(xml);

    // Read `<root>`: default ("") and `ns1` are local to `<root>`, whereas `ns2` is not yet seen.
    let ev1 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev1, XmlEvent::StartElement { .. }));
    // Verify frame-local bindings on `<root>` include both default and `ns1`, excluding `ns2`.
    let root_local = reader.current_element_namespace_bindings();
    assert!(root_local
        .iter()
        .any(|(p, u)| p.is_empty() && u == "http://default.com"));
    assert!(root_local
        .iter()
        .any(|(p, u)| p == "ns1" && u == "http://ns1.com"));
    assert!(!root_local.iter().any(|(p, _)| p == "ns2"));

    // Read `<child>`: only `ns2` is declared on `<child>`.
    let ev2 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev2, XmlEvent::StartElement { .. }));
    let child_local = reader.current_element_namespace_bindings();
    assert!(child_local
        .iter()
        .any(|(p, u)| p == "ns2" && u == "http://ns2.com"));
    // Parent `ns1` is in scope but NOT declared on `<child>`, so it is absent from local bindings.
    assert!(!child_local.iter().any(|(p, _)| p == "ns1"));

    // Read `<grandchild>`: local declarations slice is empty.
    let ev3 = reader.next_event().unwrap().unwrap();
    assert!(matches!(ev3, XmlEvent::StartElement { .. }));
    let grandchild_local = reader.current_element_namespace_bindings();
    assert!(grandchild_local.is_empty());
    // All ancestor bindings (`ns1` and `ns2`) remain accessible via `in_scope_namespace_bindings`.
    let grandchild_in_scope = reader.in_scope_namespace_bindings();
    assert!(grandchild_in_scope
        .iter()
        .any(|(p, u)| p == "ns1" && u == "http://ns1.com"));
    assert!(grandchild_in_scope
        .iter()
        .any(|(p, u)| p == "ns2" && u == "http://ns2.com"));
}

/// Exercises CDATA, comments, processing instructions, entity decoding, resource limits, and namespace violations.
///
/// Covers core parser branches in `XmlReader`:
/// - Misc XML nodes (`ProcessingInstruction`, `Comment`, `CData`) preserving unescaped CDATA payloads
/// - Standard, decimal, and hex entity decoding along with malformed/unterminated/surrogate rejection
/// - Well-formedness checks (mismatched/orphan end tags, unclosed elements at EOF, duplicate attributes)
/// - Namespace constraints (`xml`/`xmlns` reservations, `xmlns=""` unbinding, ambient `initial_bindings`, `push_back`)
/// - Resource caps via `XmlReaderLimits` (`max_depth`, `max_attributes`, `max_token_length`) and UTF-8 BOM stripping
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (§2.5 Comments, §2.6 Processing Instructions, §2.7 CDATA Sections, §4.1 Character and Entity References)
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234)
#[test]
fn test_xml_reader_comprehensive_coverage() {
    // Verify ProcessingInstruction, Comment, and verbatim CDATA section emission in document order.
    let xml_special =
        "<?target content?><!-- my comment --><root><![CDATA[raw & unescaped <data>]]></root>";
    let mut r = XmlReader::new(xml_special);
    // 1. Processing instruction before root element.
    let pi = r.next_event().unwrap().unwrap();
    assert!(
        matches!(pi, XmlEvent::ProcessingInstruction { target: "target", content: Some(ref c), .. } if c == "content")
    );
    // 2. Comment preserving leading and trailing spaces.
    let comment = r.next_event().unwrap().unwrap();
    assert!(matches!(comment, XmlEvent::Comment { ref content, .. } if content == " my comment "));
    // 3. Opening `<root>` element.
    let start = r.next_event().unwrap().unwrap();
    assert!(matches!(start, XmlEvent::StartElement { .. }));
    // 4. CDATA content must not interpret `&` or `<` as markup or entity references.
    let cdata = r.next_event().unwrap().unwrap();
    assert!(
        matches!(cdata, XmlEvent::CData { content, .. } if content == "raw & unescaped <data>")
    );
    // 5. Closing `</root>` element.
    let end = r.next_event().unwrap().unwrap();
    assert!(matches!(end, XmlEvent::EndElement { .. }));

    // Entity decoding in both attribute values and text: standard named, decimal (`&#65;`), and hex (`&#x42;`).
    let xml_entities = "<root val=\"&quot;&apos;&lt;&gt;&amp;&#65;&#x42;\">&lt;text&gt;</root>";
    let mut r_ent = XmlReader::new(xml_entities);
    // Attribute `val` decodes all 5 predefined entities plus `A` (65) and `B` (0x42).
    let ev = r_ent.next_event().unwrap().unwrap();
    assert!(
        matches!(ev, XmlEvent::StartElement { attributes, .. } if attributes[0].value == "\"'<>&AB")
    );
    // Text node decodes `&lt;` and `&gt;` to literal angle brackets.
    let txt = r_ent.next_event().unwrap().unwrap();
    assert!(matches!(txt, XmlEvent::Text { content, .. } if content == "<text>"));

    // Unknown custom entity in text must fail rather than passing through unexpanded.
    let mut r_bad_ent = XmlReader::new("<root>&unknown;</root>");
    // Consume `<root>` first so the next pull hits the `&unknown;` text node.
    let _ = r_bad_ent.next_event();
    assert!(r_bad_ent.next_event().is_err());

    // Invalid hexadecimal character reference (`&#xZZ;`) fails radix-16 parsing.
    let mut r_bad_num = XmlReader::new("<root>&#xZZ;</root>");
    // Consume `<root>` before pulling the malformed `&#xZZ;` text node.
    let _ = r_bad_num.next_event();
    assert!(r_bad_num.next_event().is_err());

    // Mismatched end tag (`<item></mismatch>`) fails tag-stack match check.
    let mut r_mismatch = XmlReader::new("<root><item></mismatch></root>");
    // Push `<root>` and `<item>` onto `tag_stack`, then verify `</mismatch>` errors.
    let _ = r_mismatch.next_event();
    let _ = r_mismatch.next_event();
    assert!(r_mismatch.next_event().is_err());

    // Unexpected end tag with empty tag stack fails immediately.
    let mut r_orphan = XmlReader::new("</orphan>");
    assert!(r_orphan.next_event().is_err());

    // Duplicate local attribute on the same start tag is ill-formed per XML 1.0 §3.1.
    let mut r_dup = XmlReader::new("<root attr=\"1\" attr=\"2\"/>");
    assert!(r_dup.next_event().is_err());

    // Undeclared namespace prefix on an element fails in strict namespace mode.
    let mut r_undef = XmlReader::new("<undef:root/>");
    assert!(r_undef.next_event().is_err());

    // Undeclared namespace prefix on an attribute fails in strict namespace mode.
    let mut r_undef_attr = XmlReader::new("<root undef:attr=\"1\"/>");
    assert!(r_undef_attr.next_event().is_err());

    // Forbidden `xmlns` prefix/URI bindings per Namespaces in XML 1.0 §3 emit `NamespaceViolation`.
    // Case A: redeclaring the `xmlns` prefix itself is illegal.
    let mut r_xmlns1 = XmlReader::new("<root xmlns:xmlns=\"http://example.com\"/>");
    assert_eq!(
        r_xmlns1.next_event().unwrap_err().kind,
        XmlErrorKind::NamespaceViolation
    );
    // Case B: binding any other prefix to the reserved `2000/xmlns/` URI is illegal.
    let mut r_xmlns2 = XmlReader::new("<root xmlns:p=\"http://www.w3.org/2000/xmlns/\"/>");
    assert_eq!(
        r_xmlns2.next_event().unwrap_err().kind,
        XmlErrorKind::NamespaceViolation
    );

    // Nesting depth limit (`max_depth = 1`) permits `<root>` (depth 1) and rejects `<child>` (depth 2).
    let limits_depth = XmlReaderLimits {
        max_depth: 1,
        ..Default::default()
    };
    let mut r_depth =
        XmlReader::with_limits("<root><child><grandchild/></child></root>", limits_depth);
    // `<root>` succeeds at depth 1; `<child>` exceeds `max_depth = 1`.
    let _ = r_depth.next_event();
    assert_eq!(
        r_depth.next_event().unwrap_err().kind,
        XmlErrorKind::LimitExceeded
    );

    // Attribute count limit (`max_attributes = 1`) rejects a 2-attribute element with `LimitExceeded`.
    let limits_attr = XmlReaderLimits {
        max_attributes: 1,
        ..Default::default()
    };
    let mut r_attrs = XmlReader::with_limits("<root a1=\"1\" a2=\"2\"/>", limits_attr);
    assert_eq!(
        r_attrs.next_event().unwrap_err().kind,
        XmlErrorKind::LimitExceeded
    );

    // Token length limit (`max_token_length = 4`) guards both element names and attribute names
    // and exercises `format_num_commas` when constructing the limit error message.
    let limits_tok = XmlReaderLimits {
        max_token_length: 4,
        ..Default::default()
    };
    // Element local name `toolong` (7 bytes > 4) fails.
    let mut r_tok_elem = XmlReader::with_limits("<toolong/>", limits_tok);
    assert!(r_tok_elem.next_event().is_err());
    // Attribute local name `toolongattr` (11 bytes > 4) fails.
    let mut r_tok_attr = XmlReader::with_limits("<root toolongattr=\"1\"/>", limits_tok);
    assert!(r_tok_attr.next_event().is_err());

    // UTF-8 Byte Order Mark (`0xEF 0xBB 0xBF`) at offset 0 is stripped transparently.
    let mut r_bom = XmlReader::new("\u{FEFF}<root/>");
    assert!(r_bom.next_event().unwrap().is_some());

    // Ambient bindings, permissive namespace mode, built-in `xml`/`xmlns` prefixes, and event `push_back`.
    let mut r_custom = XmlReader::new("<root><item/></root>");
    r_custom.add_namespace_binding("pfx", "http://example.com");
    r_custom.set_permissive_namespaces(true);
    // Verify custom ambient prefix, immutable built-in `xml`/`xmlns` URIs, and reverse URI lookup.
    assert_eq!(r_custom.resolve_prefix("pfx"), Some("http://example.com"));
    assert_eq!(
        r_custom.resolve_prefix("xml"),
        Some("http://www.w3.org/XML/1998/namespace")
    );
    assert_eq!(
        r_custom.resolve_prefix("xmlns"),
        Some("http://www.w3.org/2000/xmlns/")
    );
    assert_eq!(
        r_custom.find_prefixes_for_uri("http://example.com"),
        &["pfx"]
    );

    // Verify `push_back` replays the exact event on the subsequent `next_event()` call.
    let ev1 = r_custom.next_event().unwrap().unwrap();
    r_custom.push_back(ev1);
    let ev1_again = r_custom.next_event().unwrap().unwrap();
    assert!(matches!(ev1_again, XmlEvent::StartElement { .. }));

    // Empty `xmlns=""` unbinds an inherited default namespace to `None`.
    let mut r_empty_ns = XmlReader::new(
        "<root xmlns=\"http://default.com\"><child xmlns=\"\"><sub/></child></root>",
    );
    let _ = r_empty_ns.next_event(); // `<root>` activates default namespace
    assert_eq!(r_empty_ns.resolve_default_ns(), Some("http://default.com"));
    let _ = r_empty_ns.next_event(); // `<child xmlns="">` shadows default namespace with empty string
    assert_eq!(r_empty_ns.resolve_default_ns(), None);

    // UTF-16 surrogate code point (`0xD800`) is not a valid Unicode scalar value (`char::from_u32` returns `None`).
    let mut r_surrogate = XmlReader::new("<root>&#xD800;</root>");
    // Open `<root>` so the next `next_event()` parses the `&#xD800;` text payload.
    let _ = r_surrogate.next_event();
    assert!(r_surrogate.next_event().is_err());

    // Non-numeric decimal character reference fails base-10 parsing.
    let mut r_bad_dec = XmlReader::new("<root>&#abc;</root>");
    // Open `<root>` before triggering character reference decoding.
    let _ = r_bad_dec.next_event();
    assert!(r_bad_dec.next_event().is_err());

    // Missing terminating `;` on entity reference triggers `Unterminated entity reference`.
    let mut r_unterm = XmlReader::new("<root>&unterm</root>");
    // Open `<root>` before decoding text containing unterminated `&unterm`.
    let _ = r_unterm.next_event();
    assert!(r_unterm.next_event().is_err());

    // Standalone `<!ENTITY ...>` declaration outside DOCTYPE is also prohibited.
    let mut r_ent_decl = XmlReader::new("<!ENTITY foo \"bar\"><root/>");
    assert!(r_ent_decl.next_event().is_err());

    // Capital hex entity `&#X41;` is invalid per XML 1.0 §4.1 (must be lowercase `&#x`).
    let mut r_cap_hex = XmlReader::new("<root>&#X41;</root>");
    // Open `<root>` so the parser attempts `&#X41;` decoding and rejects uppercase `X`.
    let _ = r_cap_hex.next_event();
    assert!(r_cap_hex.next_event().is_err());

    // `in_scope_namespace_bindings()` merges ambient `initial_bindings` alongside stack frames.
    let mut r_init = XmlReader::new("<root><item/></root>");
    r_init.add_namespace_binding("init_pfx", "http://init.example.com");
    let _ = r_init.next_event(); // `<root>`
    let in_scope = r_init.in_scope_namespace_bindings();
    assert!(in_scope
        .iter()
        .any(|(p, u)| p == "init_pfx" && u == "http://init.example.com"));

    // `current_element_namespace_bindings()` omits default ns when none is declared on the element.
    let mut r_nodef = XmlReader::new("<root xmlns:p=\"http://p.com\"/>");
    let _ = r_nodef.next_event();
    let cur_bindings = r_nodef.current_element_namespace_bindings();
    assert!(cur_bindings
        .iter()
        .any(|(p, u)| p == "p" && u == "http://p.com"));

    // Reaching EOF with unclosed tags on `tag_stack` returns a parse error rather than `Ok(None)`.
    let mut r_unclosed = XmlReader::new("<root><item>");
    // Open `<root>` and `<item>`, then hit EOF without closing tags.
    let _ = r_unclosed.next_event(); // `<root>`
    let _ = r_unclosed.next_event(); // `<item>`
    assert!(r_unclosed.next_event().is_err());

    // `resolve_prefix` falls back to `initial_bindings` and returns `None` for unknown prefixes.
    let mut r_ib = XmlReader::new("<root/>");
    r_ib.add_namespace_binding("pfx_init", "http://init.example.org");
    // Verify bound ambient prefix resolves while an unbound name yields `None`.
    assert_eq!(
        r_ib.resolve_prefix("pfx_init"),
        Some("http://init.example.org")
    );
    assert_eq!(r_ib.resolve_prefix("nonexistent"), None);

    // Calling `finalize_start_element` when `pending_start` is `None` reports `InternalInvariant`.
    let mut r_no_pending = XmlReader::new("<root/>");
    assert!(r_no_pending.finalize_start_element(false).is_err());

    // Empty numeric entity (`&#;`) fails digit validation.
    let mut r_empty_num = XmlReader::new("<root>&#;</root>");
    // Open `<root>` then verify `&#;` fails numeric parsing.
    let _ = r_empty_num.next_event();
    assert!(r_empty_num.next_event().is_err());

    // Code point above `U+10FFFF` (`1114112`) fails scalar conversion.
    let mut r_bad_scalar = XmlReader::new("<root>&#1114112;</root>");
    // Open `<root>` then verify out-of-range Unicode scalar fails.
    let _ = r_bad_scalar.next_event();
    assert!(r_bad_scalar.next_event().is_err());

    // Empty `encoding=""` attribute in XML declaration violates XML 1.0 §4.3.3 `EncName`.
    let mut r_empty_enc = XmlReader::new("<?xml version=\"1.0\" encoding=\"\"?><root/>");
    assert!(r_empty_enc.next_event().is_err());

    // Binding the default `xmlns` attribute to the reserved xmlns namespace URI is prohibited.
    let mut r_xmlns_ns = XmlReader::new("<root xmlns=\"http://www.w3.org/2000/xmlns/\"/>");
    assert!(r_xmlns_ns.next_event().is_err());

    // Unexpected closing tag when `tag_stack` is empty triggers an error.
    let mut r_extra_end = XmlReader::new("</orphan>");
    assert!(r_extra_end.next_event().is_err());

    // Mismatched open/close tag names (`<open></close>`) trigger an error.
    let mut r_mismatch = XmlReader::new("<open></close>");
    // Push `<open>` onto `tag_stack` so `</close>` triggers mismatch validation.
    let _ = r_mismatch.next_event();
    assert!(r_mismatch.next_event().is_err());

    // Standalone CDATA event parsing inside `<root>`.
    let mut r_cdata = XmlReader::new("<root><![CDATA[cdata payload]]></root>");
    // Advance past `<root>` before asserting the CDATA payload.
    let _ = r_cdata.next_event();
    assert!(
        matches!(r_cdata.next_event().unwrap().unwrap(), XmlEvent::CData { content, .. } if content == "cdata payload")
    );

    // Leading XML comment before `<root/>` emits `XmlEvent::Comment` with exact inner whitespace.
    let mut r_comment = XmlReader::new("<!-- test comment --><root/>");
    assert!(
        matches!(r_comment.next_event().unwrap().unwrap(), XmlEvent::Comment { content, .. } if content == " test comment ")
    );

    // Leading processing instruction emits `XmlEvent::ProcessingInstruction` with target and data.
    let mut r_pi = XmlReader::new("<?my-target some instructions?><root/>");
    assert!(
        matches!(r_pi.next_event().unwrap().unwrap(), XmlEvent::ProcessingInstruction { target, content: Some(c), .. } if target == "my-target" && c == "some instructions")
    );
}

/// Verifies 18 targeted XML 1.0, Namespaces in XML 1.0, UTF-8, and helper edge cases.
///
/// Exercises:
/// - Resource caps (`max_token_length`) on long attribute names and unterminated attribute entities
/// - Character reference validation (§2.2/§4.1): uppercase `&#X`, surrogates, `NUL`, `0x1F`, noncharacters `U+FFFE`/`U+FFFF`
/// - Attribute-value normalization (§3.3.3) vs. preserved character references (`&#x9;`, `&#xA;`, `&#xD;`)
/// - End-of-line normalization (§2.11) in text nodes and CDATA sections (`\r\n` and `\r` -> `\n`)
/// - Multi-byte UTF-8 entity slicing, zero-allocation `in_scope_namespace_bindings_ref`, and `format_num_commas`
/// - Entity-decoded `xmlns` URIs and expanded-name attribute collision detection across prefix aliases
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (§2.2 Characters, §2.11 End-of-Line Handling, §3.3.3 Attribute-Value Normalization, §4.1 Character and Entity References)
/// - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234)
#[test]
fn test_xml_reader_extended_edge_cases() {
    // 1. `max_token_length` exceeded on an attribute name triggers `LimitExceeded`.
    let limits = XmlReaderLimits {
        max_token_length: 5,
        ..Default::default()
    };
    let mut r_tok_len = XmlReader::with_limits("<root verylongattributename=\"val\"/>", limits);
    assert!(r_tok_len.next_event().is_err());

    // 2. Unterminated entity reference inside an attribute value fails cleanly.
    let mut r_unterminated = XmlReader::new("<root attr=\"&unterminated\"/>");
    assert!(r_unterminated.next_event().is_err());

    // 3. Invalid hexadecimal entity code in text returns a parse error.
    let mut r_bad_hex = XmlReader::new("<root>&#xZZ;</root>");
    // Advance past `<root>` to decode the text node.
    let _ = r_bad_hex.next_event();
    assert!(r_bad_hex.next_event().is_err());

    // 4. Uppercase hex entity `&#X41;` must be rejected per XML 1.0 §4.1.
    let mut r_hex_cap = XmlReader::new("<root>&#X41;</root>");
    // Advance past `<root>` to decode the text node.
    let _ = r_hex_cap.next_event();
    assert!(r_hex_cap.next_event().is_err());

    // 5. Declaring `xmlns:xmlns` is forbidden by Namespaces in XML 1.0.
    let mut r_xmlns_xmlns = XmlReader::new("<root xmlns:xmlns=\"http://example.com\"/>");
    assert!(r_xmlns_xmlns.next_event().is_err());

    // 6. XML declaration `standalone="yes"` attribute is parsed without error.
    let mut r_standalone = XmlReader::new("<?xml version=\"1.0\" standalone=\"yes\"?><root/>");
    assert!(r_standalone.next_event().unwrap().is_some());

    // 7. Custom DTD entity reference `&custom;` is prohibited (no DTD entity expansion).
    let mut r_prohibited_ent = XmlReader::new("<root>&custom;</root>");
    // Open `<root>` then confirm unknown entity in text returns an error.
    let _ = r_prohibited_ent.next_event();
    assert!(r_prohibited_ent.next_event().is_err());

    // 8. All five standard predefined XML 1.0 entities decode in attribute values.
    let mut r_std_ents = XmlReader::new("<root attr=\"&amp;&lt;&gt;&quot;&apos;\"></root>");
    // Verify decoded sequence matches `&<>"'` in exact order.
    let ev = r_std_ents.next_event().unwrap().unwrap();
    assert!(
        matches!(ev, XmlEvent::StartElement { attributes, .. } if attributes[0].value == "&<>\"'")
    );

    // 9. Non-digit decimal character reference fails base-10 parsing.
    let mut r_bad_dec = XmlReader::new("<root>&#invalid;</root>");
    // Open `<root>` before parsing `&#invalid;`.
    let _ = r_bad_dec.next_event();
    assert!(r_bad_dec.next_event().is_err());

    // 10. Numeric entity pointing to UTF-16 surrogate `0xD800` fails scalar check.
    let mut r_surrogate = XmlReader::new("<root>&#xD800;</root>");
    // Open `<root>` before parsing surrogate reference `&#xD800;`.
    let _ = r_surrogate.next_event();
    assert!(r_surrogate.next_event().is_err());

    // 11. Trailing closing tag `</extra>` after root element closes fails with empty `tag_stack`.
    let mut r_unexpected_end = XmlReader::new("<root></root></extra>");
    // Consume `<root>` and `</root>`, leaving `tag_stack` empty.
    let _ = r_unexpected_end.next_event();
    let _ = r_unexpected_end.next_event();
    assert!(r_unexpected_end.next_event().is_err());

    // 12. Comments and processing instructions nested inside an element stream in order.
    let xml_nodes = "<root><!-- commentary --><?proc_inst data?></root>";
    let mut r_nodes = XmlReader::new(xml_nodes);
    let _ = r_nodes.next_event(); // Start `<root>`
                                  // Assert comment arrives first with surrounding spaces preserved.
    let ev_comment = r_nodes.next_event().unwrap().unwrap();
    assert!(matches!(ev_comment, XmlEvent::Comment { content, .. } if content == " commentary "));
    // Assert processing instruction follows with target `proc_inst` and content `data`.
    let ev_pi = r_nodes.next_event().unwrap().unwrap();
    assert!(
        matches!(ev_pi, XmlEvent::ProcessingInstruction { target, content: Some(c), .. } if target == "proc_inst" && c == "data")
    );

    // 13. W3C XML 1.0 §3.3.3 Attribute-Value Normalization:
    // literal `\t`, `\n`, `\r` normalize to ASCII space `' '`, while `&#x9;` / `&#xA;` stay intact.
    let xml_attr_norm =
        "<root raw=\"line1\tline2\nline3\rline4\" char_ref=\"val&#x9;part&#xA;end\"/>";
    let mut r_attr_norm = XmlReader::new(xml_attr_norm);
    let ev_norm = r_attr_norm.next_event().unwrap().unwrap();
    if let XmlEvent::StartElement { attributes, .. } = ev_norm {
        assert_eq!(attributes.len(), 2);
        // Literal whitespace normalized to spaces:
        assert_eq!(attributes[0].value, "line1 line2 line3 line4");
        // Character references preserved un-normalized:
        assert_eq!(attributes[1].value, "val\tpart\nend");
    } else {
        panic!("Expected StartElement");
    }

    // 14. In-place `format_num_commas` verification across 0, single/triple digits, and multi-comma boundaries.
    // Zero and sub-1000 values omit commas; 1,000+ values insert grouping commas every 3 digits.
    assert_eq!(format_num_commas(0), "0");
    assert_eq!(format_num_commas(5), "5");
    assert_eq!(format_num_commas(42), "42");
    assert_eq!(format_num_commas(999), "999");
    assert_eq!(format_num_commas(1000), "1,000");
    assert_eq!(format_num_commas(1234567), "1,234,567");

    // 15. Zero-allocation `in_scope_namespace_bindings_ref` returns borrowed `(&str, &str)` pairs.
    let xml_ref = "<root xmlns=\"http://default.com\" xmlns:p=\"http://p.com\"/>";
    let mut r_ref = XmlReader::new(xml_ref);
    let _ = r_ref.next_event();
    let refs = r_ref.in_scope_namespace_bindings_ref();
    assert!(refs.iter().any(|&(p, u)| p == "p" && u == "http://p.com"));

    // 16. Multi-byte UTF-8 text interleaved with XML entities must preserve char boundaries across slices.
    let xml_utf8_ent = "<root><Text>Luotu NeXTstation väriä &quot;pnmtopng&quot;.</Text><Text>免責事項 &amp; フリーウェア</Text></root>";
    let mut r_utf8 = XmlReader::new(xml_utf8_ent);
    // Collect all decoded `Text` events across the Finnish and Japanese `<Text>` elements.
    let mut decoded_texts = alloc::vec::Vec::new();
    while let Some(ev) = r_utf8.next_event().unwrap() {
        if let XmlEvent::Text { content, .. } = ev {
            decoded_texts.push(content.into_owned());
        }
    }
    // Verify multi-byte characters (`ä`, CJK/Katakana) and decoded `&quot;`/`&amp;` match verbatim.
    assert_eq!(
        decoded_texts,
        alloc::vec![
            "Luotu NeXTstation väriä \"pnmtopng\".",
            "免責事項 & フリーウェア"
        ]
    );

    // 17. XML 1.0 §2.2/§4.1 illegal `CharRef` (`NUL`, `U+001F`, `U+FFFE`, `U+FFFF`, uppercase `&#X`) rejection
    // across both element text content and attribute values.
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
        // Drain events until an error is observed (or unexpectedly reaches EOF).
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

    // Verify §2.11 / §3.3.3 EOL normalization: CRLF/CR become space in attributes and LF in text,
    // while explicit `&#xD;` character references remain `\r` in both contexts.
    let mut r_eol = XmlReader::new("<root a=\"x\r\ny&#xD;z\">line1\r\nline2\rline3&#xD;</root>");
    // Check attribute normalization first (`\r\n` -> `' '`, `&#xD;` -> `'\r'`).
    let start_eol = r_eol.next_event().unwrap().unwrap();
    if let XmlEvent::StartElement { attributes, .. } = start_eol {
        assert_eq!(attributes[0].value, "x y\rz");
    } else {
        panic!("Expected StartElement");
    }
    // Check text normalization next (`\r\n` and `\r` -> `'\n'`, `&#xD;` -> `'\r'`).
    let txt_eol = r_eol.next_event().unwrap().unwrap();
    assert!(
        matches!(txt_eol, XmlEvent::Text { ref content, .. } if content == "line1\nline2\nline3\r")
    );

    // Verify §2.11 EOL normalization (`\r\n` and `\r` -> `\n`) inside CDATA sections.
    let mut r_cd_eol = XmlReader::new("<root><![CDATA[a\r\nb\rc]]></root>");
    let _ = r_cd_eol.next_event().unwrap();
    let cd_eol = r_cd_eol.next_event().unwrap().unwrap();
    assert!(matches!(cd_eol, XmlEvent::CData { ref content, .. } if content == "a\nb\nc"));

    // 18. Entity-decoded `xmlns` URIs are retained as `Cow::Owned` and resolve on child elements.
    let mut r_ns_ent = XmlReader::new("<e xmlns=\"http://example.com/a&amp;b\" xmlns:p=\"http://example.com/x&#x3D;y\"><p:c/></e>");
    let _ = r_ns_ent.next_event().unwrap();
    // Both default namespace (`a&b`) and prefixed namespace (`x=y`) preserve entity-decoded values.
    assert_eq!(
        r_ns_ent.resolve_default_ns(),
        Some("http://example.com/a&b")
    );
    assert_eq!(r_ns_ent.resolve_prefix("p"), Some("http://example.com/x=y"));
    // Child `<p:c/>` resolves `p` to the decoded `Cow::Owned` URI without lifetime truncation.
    let ev_child = r_ns_ent.next_event().unwrap().unwrap();
    assert!(matches!(
        ev_child,
        XmlEvent::StartElement { ref name, .. } if name.namespace.as_deref() == Some("http://example.com/x=y")
    ));

    // Distinct prefixes bound to the same namespace URI (`urn:same`) collide on expanded attribute name `(ns, local_name)`.
    // Per Namespaces in XML 1.0 §6.3, `p1:a` and `p2:a` are duplicate attributes.
    let mut r_dup_attr =
        XmlReader::new("<e xmlns:p1=\"urn:same\" xmlns:p2=\"urn:same\" p1:a=\"1\" p2:a=\"2\"/>");
    let dup_res = r_dup_attr.next_event();
    assert!(
        dup_res.is_err(),
        "expected duplicate attribute across aliases p1/p2 to fail"
    );
}

/// Verifies XML 1.0 (5e) and Namespaces in XML 1.0 (3e) conformance fixes:
/// `EmptyDtd` anti-XXE rejection, `xmlns:p=""`, reserved `xml` URI/prefix, duplicate `xmlns`,
/// lexical end-tag prefix match, reserved/colon/whitespace PIs, leading-colon QNames,
/// EOL normalization in comments/PIs, root element requirement, XMLDecl validation, and signed CharRefs.
#[test]
fn test_xml10_and_namespaces10_conformance_fixes() {
    // 1. Empty/external DTD declarations (`Token::EmptyDtd`) must be rejected for anti-XXE.
    for dtd in [
        "<!DOCTYPE root><root/>",
        "<!DOCTYPE root SYSTEM \"http://example.com/evil.dtd\"><root/>",
    ] {
        let mut r = XmlReader::new(dtd);
        assert_eq!(
            r.next_event().unwrap_err().kind,
            XmlErrorKind::DisallowedDtd
        );
    }

    // 2. Namespaces 1.0 forbidden bindings & declarations.
    for bad_ns in [
        "<root xmlns:p=\"\"><p:a/></root>",
        "<root xmlns:xml=\"http://example.com\"/>",
        "<root xmlns:p=\"http://www.w3.org/XML/1998/namespace\"/>",
        "<root xmlns=\"http://www.w3.org/XML/1998/namespace\"/>",
        "<xmlns:root/>",
        "<root xmlns:a=\"urn:1\" xmlns:a=\"urn:2\"/>",
        "<root xmlns=\"urn:1\" xmlns=\"urn:2\"/>",
        "<:root/>",
        "<root :a=\"1\"/>",
    ] {
        let mut r = XmlReader::new(bad_ns);
        assert!(r.next_event().is_err(), "expected error for {bad_ns}");
    }

    // 3. End-tag lexical prefix mismatch (`<p1:a></p2:a>`).
    let mut r_pref = XmlReader::new("<p1:root xmlns:p1=\"urn:x\" xmlns:p2=\"urn:x\"></p2:root>");
    let _ = r_pref.next_event().unwrap();
    assert!(r_pref.next_event().is_err());

    // 4. Reserved/invalid processing instructions.
    for bad_pi in [
        "<?XML foo?><root/>",
        "<?xml?><root/>",
        "<?a:b x?><root/>",
        "<?target!content?><root/>",
    ] {
        let mut r = XmlReader::new(bad_pi);
        assert!(r.next_event().is_err(), "expected PI error for {bad_pi}");
    }

    // 5. EOL normalization in comments and PIs.
    let mut r_eol = XmlReader::new("<!-- a\r\nb\rc --><?t x\r\ny\rz?><root/>");
    assert!(matches!(
        r_eol.next_event().unwrap().unwrap(),
        XmlEvent::Comment { ref content, .. } if content == " a\nb\nc "
    ));
    assert!(matches!(
        r_eol.next_event().unwrap().unwrap(),
        XmlEvent::ProcessingInstruction { target: "t", content: Some(ref c), .. } if c == "x\ny\nz"
    ));

    // 6. Document without root element must fail.
    for rootless in ["", "   ", "<?xml version=\"1.0\"?><!-- c -->"] {
        let mut r = XmlReader::new(rootless);
        let mut got_err = false;
        while let Ok(Some(_)) = r.next_event() {}
        if r.next_event().is_err() {
            got_err = true;
        }
        assert!(got_err, "expected missing-root error for {rootless:?}");
    }

    // 7. Invalid XMLDecl version/encoding and signed CharRefs.
    for bad_decl in [
        "<?xml version=\"1.\"?><root/>",
        "<?xml version=\"2.0\"?><root/>",
        "<?xml version=\"1.0\" encoding=\"8bit\"?><root/>",
    ] {
        let mut r = XmlReader::new(bad_decl);
        assert!(
            r.next_event().is_err(),
            "expected XMLDecl error for {bad_decl}"
        );
    }
    for bad_ref in ["<root>&#+65;</root>", "<root>&#x+41;</root>"] {
        let mut r = XmlReader::new(bad_ref);
        let _ = r.next_event().unwrap();
        assert!(
            r.next_event().is_err(),
            "expected CharRef error for {bad_ref}"
        );
    }
}

/// Verifies permissive attribute namespace fallback, `ns_stack` rollback on error, and error byte offsets.
///
/// Ensures:
/// 1. `XmlReader::set_permissive_namespaces` allows undeclared attribute prefixes by falling back to the prefix string as the URI.
/// 2. Any attribute-resolution failure inside `XmlReader::finalize_start_element` pops the tentative `NamespaceFrame` so bindings never leak.
/// 3. Tokenizer errors report accurate UTF-8 `byte_offset` coordinates derived from 1-based `(line, column)`.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
#[test]
fn test_permissive_attribute_namespaces_and_ns_stack_rollback_and_error_offset() {
    // 1. Permissive namespaces mode falls back to `"unk"` when attribute prefix `unk` is undeclared.
    let mut r_perm = XmlReader::new("<root unk:attr=\"val\"/>");
    r_perm.set_permissive_namespaces(true);
    // Assert emitted `Attribute` retains prefix `"unk"` and uses `"unk"` as synthetic namespace URI.
    let ev = r_perm.next_event().unwrap().unwrap();
    assert!(matches!(
        ev,
        XmlEvent::StartElement { attributes, .. }
            if attributes.len() == 1
                && attributes[0].name.prefix == Some("unk")
                && attributes[0].name.namespace.as_deref() == Some("unk")
    ));

    // 2. Attribute validation error rolls back the `ns_stack` frame instead of leaking `xmlns:leaked`.
    let mut r_err = XmlReader::new("<root xmlns:leaked=\"urn:leaked\" undef:bad=\"1\"/>");
    // Precondition: `ns_stack` starts empty before parsing `<root>`.
    assert_eq!(r_err.ns_stack.len(), 0);
    // Parsing fails on `undef:bad` after `xmlns:leaked` was already collected into the frame.
    assert!(r_err.next_event().is_err());
    // Postcondition: stack depth returns to 0 and `leaked` cannot be resolved after the failed element.
    assert_eq!(r_err.ns_stack.len(), 0);
    assert_eq!(r_err.resolve_prefix("leaked"), None);

    // 3. Tokenizer error (`<` inside attribute value) preserves a non-zero `byte_offset` computed from `(row, col)`.
    let mut r_off = XmlReader::new("<a>\n  <b attr=\"bad<val\"/>\n</a>");
    // Advance past `<a>` and indentation text before triggering the `<b attr="bad<val"/>` syntax error.
    let _ = r_off.next_event().unwrap(); // `StartElement("a")`
    let _ = r_off.next_event().unwrap(); // `Text("\n  ")`
    let tok_err = r_off.next_event().unwrap_err();
    // Line 2 offset starts at byte 4 (`"<a>\n"`), plus indentation and `<b attr="bad`, so offset >= 6.
    assert!(tok_err.location.unwrap().byte_offset >= 6);
}

/// Regression tests for Phase 1 `AUD-003` fixes: reserved namespace URI scoping,
/// `XmlReaderLimits` enforcement (`LimitExceeded`), XML 1.0 well-formedness, and
/// shadowed prefix filtering in `find_prefixes_for_uri`.
#[test]
fn test_aud003_xml_ns_uri_limits_and_wellformedness() {
    // 1. Regular attribute holding `XML_NS_URI` (e.g., `<xs:import namespace="..."/>`) must succeed.
    let mut r_import = XmlReader::new(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:import namespace="http://www.w3.org/XML/1998/namespace"/></xs:schema>"#,
    );
    while let Some(ev) = r_import.next_event().unwrap() {
        let _ = ev;
    }

    // 2. Binding another prefix to `XML_NS_URI` or `xmlns` URI must still fail with `NamespaceViolation`.
    for bad_ns in [
        r#"<r xmlns:foo="http://www.w3.org/XML/1998/namespace"/>"#,
        r#"<r xmlns:foo="http://www.w3.org/2000/xmlns/"/>"#,
    ] {
        let mut r = XmlReader::new(bad_ns);
        assert_eq!(
            r.next_event().unwrap_err().kind,
            XmlErrorKind::NamespaceViolation
        );
    }

    // 3. Oversized element name, attribute name, and attribute value must return `LimitExceeded`.
    let limits = XmlReaderLimits {
        max_token_length: 8,
        max_entity_expansion_bytes: 16,
        ..XmlReaderLimits::default()
    };
    let mut r_elem_lim = XmlReader::with_limits("<toolongname/>", limits);
    assert_eq!(
        r_elem_lim.next_event().unwrap_err().kind,
        XmlErrorKind::LimitExceeded
    );

    let mut r_aname_lim = XmlReader::with_limits("<r toolongattr=\"1\"/>", limits);
    assert_eq!(
        r_aname_lim.next_event().unwrap_err().kind,
        XmlErrorKind::LimitExceeded
    );

    let mut r_aval_lim = XmlReader::with_limits("<r a=\"123456789\"/>", limits);
    assert_eq!(
        r_aval_lim.next_event().unwrap_err().kind,
        XmlErrorKind::LimitExceeded
    );

    // 4. Entity expansion exceeding `max_entity_expansion_bytes` must return `LimitExceeded`.
    let mut r_exp_lim = XmlReader::with_limits("<r>&amp;&amp;&amp;&amp;&amp;&amp;&amp;&amp;&amp;&amp;&amp;&amp;&amp;&amp;&amp;&amp;&amp;</r>", limits);
    let _ = r_exp_lim.next_event().unwrap();
    assert_eq!(
        r_exp_lim.next_event().unwrap_err().kind,
        XmlErrorKind::LimitExceeded
    );

    // 5. Multiple root elements, text/CDATA outside root, and raw invalid XML 1.0 chars.
    for bad_xml in [
        "<a/><b/>",
        "text<a/>",
        "<a/>text",
        "<![CDATA[x]]><a/>",
        "<a>\0</a>",
        "<a>\u{FFFE}</a>",
    ] {
        let mut r = XmlReader::new(bad_xml);
        let mut res = Ok(());
        loop {
            match r.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(e) => {
                    res = Err(e);
                    break;
                }
            }
        }
        assert_eq!(
            res.unwrap_err().kind,
            XmlErrorKind::Parse,
            "wrong error kind for {bad_xml:?}"
        );
    }
    // Literal `]]>` in character content must fail with `Parse`.
    let mut r_cdend = XmlReader::new("<a>hello]]>world</a>");
    let _ = r_cdend.next_event().unwrap();
    assert_eq!(r_cdend.next_event().unwrap_err().kind, XmlErrorKind::Parse);

    // 6. `find_prefixes_for_uri` must not return a prefix shadowed by an inner frame.
    let mut r_shadow = XmlReader::new(r#"<a xmlns:p="urn:one"><b xmlns:p="urn:two"/></a>"#);
    let _ = r_shadow.next_event().unwrap(); // <a>
    assert_eq!(r_shadow.find_prefixes_for_uri("urn:one"), alloc::vec!["p"]);
    let _ = r_shadow.next_event().unwrap(); // <b>
    assert!(r_shadow.find_prefixes_for_uri("urn:one").is_empty());
    assert_eq!(r_shadow.find_prefixes_for_uri("urn:two"), alloc::vec!["p"]);

    // 7. Named prefixes must appear before the empty default namespace `""`.
    let mut r_order = XmlReader::new(r#"<a xmlns="urn:ex" xmlns:ex="urn:ex"/>"#);
    let _ = r_order.next_event().unwrap();
    assert_eq!(
        r_order.find_prefixes_for_uri("urn:ex"),
        alloc::vec!["ex", ""]
    );
}

/// Verifies `AUD-03`: `xmlns` and `xmlns:*` namespace declarations count against
/// `max_attributes` before duplicate-prefix scanning runs.
#[test]
fn test_aud03_max_attributes_counts_xmlns_bindings() {
    let limits = XmlReaderLimits {
        max_attributes: 3,
        ..Default::default()
    };

    // 3 declarations fit exactly within `max_attributes = 3`.
    let ok_xml = r#"<a xmlns="urn:0" xmlns:p1="urn:1" xmlns:p2="urn:2"/>"#;
    let mut ok_reader = XmlReader::with_limits(ok_xml, limits);
    assert!(matches!(
        ok_reader.next_event().unwrap(),
        Some(XmlEvent::StartElement { .. })
    ));

    // 4 declarations (3 `xmlns:*` + 1 default `xmlns`) must fail with `LimitExceeded`.
    let bad_ns_xml = r#"<a xmlns="urn:0" xmlns:p1="urn:1" xmlns:p2="urn:2" xmlns:p3="urn:3"/>"#;
    let mut bad_ns_reader = XmlReader::with_limits(bad_ns_xml, limits);
    assert_eq!(
        bad_ns_reader.next_event().unwrap_err().kind,
        XmlErrorKind::LimitExceeded
    );

    // Mix of 2 `xmlns:*` + 2 regular attributes (= 4 total) must also fail with `LimitExceeded`.
    let bad_mix_xml = r#"<a xmlns:p1="urn:1" xmlns:p2="urn:2" x="1" y="2"/>"#;
    let mut bad_mix_reader = XmlReader::with_limits(bad_mix_xml, limits);
    assert_eq!(
        bad_mix_reader.next_event().unwrap_err().kind,
        XmlErrorKind::LimitExceeded
    );
}

/// Verifies `XmlReader` enforces offset-0 single XML declaration (XML 1.0 §2.8) and
/// resolves ambient default namespace bindings consistently (`AUD-15`).
#[test]
fn test_aud15_xml_declaration_and_ambient_default_ns() {
    // Leading whitespace before `<?xml ...?>` must fail with `Parse`.
    let mut non_zero = XmlReader::new(" <?xml version=\"1.0\"?><a/>");
    assert_eq!(non_zero.next_event().unwrap_err().kind, XmlErrorKind::Parse);

    // Duplicate XML declaration after root start must fail with `Parse`.
    let mut dup = XmlReader::new("<?xml version=\"1.0\"?><a><?xml version=\"1.0\"?></a>");
    assert!(matches!(
        dup.next_event().unwrap(),
        Some(XmlEvent::StartDocument { .. })
    ));
    assert!(matches!(
        dup.next_event().unwrap(),
        Some(XmlEvent::StartElement { .. })
    ));
    assert_eq!(dup.next_event().unwrap_err().kind, XmlErrorKind::Parse);

    // Ambient `initial_bindings` default namespace (`""`) must be visible via `resolve_default_ns()`.
    let mut r = XmlReader::new("<a/>");
    r.add_namespace_binding("", "urn:ambient-default");
    assert_eq!(r.resolve_default_ns(), Some("urn:ambient-default"));
}

/// Verifies `validate_well_formed_xml_document` enforces single root, no text/CDATA outside root,
/// DTD rejection, duplicate attribute detection, end-tag prefix matching, and `max_depth`.
#[test]
fn test_validate_well_formed_xml_document() {
    let default_limits = XmlReaderLimits::default();
    for valid in [
        "<root/>",
        "<?xml version=\"1.0\"?><!-- c --><root attr=\"1\"><child>hello &amp; world</child></root>",
        "<p:root xmlns:p=\"urn:test\"><p:child/></p:root>",
    ] {
        assert!(
            validate_well_formed_xml_document(valid, default_limits).is_ok(),
            "expected valid XML for {valid:?}"
        );
    }

    for invalid in [
        "",
        "   ",
        "text<root/>",
        "<root/>text",
        "<a/><b/>",
        "<![CDATA[x]]><root/>",
        "<!DOCTYPE root><root/>",
        "<root a=\"1\" a=\"2\"/>",
        "<p1:root xmlns:p1=\"urn:same\" xmlns:p2=\"urn:same\"></p2:root>",
        "<root>&unknown;</root>",
        "<root><a></root>",
    ] {
        assert!(
            validate_well_formed_xml_document(invalid, default_limits).is_err(),
            "expected error for {invalid:?}"
        );
    }

    let shallow = XmlReaderLimits {
        max_depth: 1,
        ..Default::default()
    };
    assert!(validate_well_formed_xml_document("<root/>", shallow).is_ok());
    assert_eq!(
        validate_well_formed_xml_document("<root><child/></root>", shallow)
            .unwrap_err()
            .kind,
        XmlErrorKind::LimitExceeded
    );
}

//! TDML XML suite parser and external schema/data file resolution helpers.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dfdl_core::error::DFDLResult;
use dfdl_xml::{XmlEvent, XmlReader};

use super::{TdmlDocumentPart, TdmlMatchMode, TdmlTestCase, TdmlTestCaseKind, TdmlTestSuite};

/// Appends XML-escaped character data so `<`, `>`, `&`, and raw `\r` inside TDML infoset Text/CDATA
/// survive Pass-2 XML parsing as literal characters (preserving `\r` via `&#xD;` across XML 1.0 EOL normalization).
fn push_xml_escaped_text(buf: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => buf.push_str("&amp;"),
            '<' => buf.push_str("&lt;"),
            '>' => buf.push_str("&gt;"),
            '\r' => buf.push_str("&#xD;"),
            _ => buf.push(ch),
        }
    }
}

/// Appends XML-escaped attribute value text suitable for double-quoted XML attributes.
fn push_xml_escaped_attr(buf: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => buf.push_str("&amp;"),
            '<' => buf.push_str("&lt;"),
            '>' => buf.push_str("&gt;"),
            '"' => buf.push_str("&quot;"),
            '\r' => buf.push_str("&#xD;"),
            '\n' => buf.push_str("&#xA;"),
            '\t' => buf.push_str("&#x9;"),
            _ => buf.push(ch),
        }
    }
}

/// Returns `true` if `ns` is a recognized TDML namespace or an unprefixed default in suite scope.
#[inline]
fn is_tdml_ns(ns: Option<&str>) -> bool {
    matches!(
        ns,
        Some("http://www.ibm.com/xmlns/dfdl/testData" | "http://daffodil.apache.org/tdml") | None
    )
}

/// Decodes Pass-1 XML whitespace numeric character references (`&#x09;`, `&#x0A;`, `&#x0D;`)
/// inside `<tdml:defineSchema>` element attribute values so Pass-2 XML parsing normalizes them
/// identically to an extracted external schema (W3C XML 1.0 §3.3.3).
fn decode_pass1_attr_ws_char_refs(slice: &str) -> String {
    if !slice.contains("&#") {
        return String::from(slice);
    }
    let bytes = slice.as_bytes();
    let mut out = String::with_capacity(slice.len());
    let mut i = 0usize;
    let mut in_tag = false;
    let mut attr_quote: Option<u8> = None;
    while i < bytes.len() {
        let rest = slice.get(i..).unwrap_or_default();
        if !in_tag {
            if rest.starts_with("<!--") {
                if let Some(end) = rest.find("-->") {
                    let next = i.saturating_add(end).saturating_add(3);
                    out.push_str(slice.get(i..next).unwrap_or_default());
                    i = next;
                    continue;
                }
            } else if rest.starts_with("<![CDATA[") {
                if let Some(end) = rest.find("]]>") {
                    let next = i.saturating_add(end).saturating_add(3);
                    out.push_str(slice.get(i..next).unwrap_or_default());
                    i = next;
                    continue;
                }
            } else if rest.starts_with("<?") {
                if let Some(end) = rest.find("?>") {
                    let next = i.saturating_add(end).saturating_add(2);
                    out.push_str(slice.get(i..next).unwrap_or_default());
                    i = next;
                    continue;
                }
            } else if bytes.get(i) == Some(&b'<') {
                in_tag = true;
                out.push('<');
                i = i.saturating_add(1);
                continue;
            }
        } else if let Some(q) = attr_quote {
            if bytes.get(i) == Some(&q) {
                attr_quote = None;
                out.push(q as char);
                i = i.saturating_add(1);
                continue;
            } else if rest.starts_with("&#") {
                if let Some(semi) = rest.get(2..).and_then(|s| s.find(';')) {
                    let ref_body = rest.get(2..2usize.saturating_add(semi)).unwrap_or_default();
                    let code = if let Some(hex) = ref_body.strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        ref_body.parse::<u32>().ok()
                    };
                    if let Some(ch) = match code {
                        Some(0x09) => Some('\t'),
                        Some(0x0A) => Some('\n'),
                        Some(0x0D) => Some('\r'),
                        _ => None,
                    } {
                        out.push(ch);
                        i = i.saturating_add(3).saturating_add(semi);
                        continue;
                    }
                }
            }
        } else {
            let b = bytes.get(i).copied().unwrap_or(0);
            if b == b'>' {
                in_tag = false;
            } else if b == b'"' || b == b'\'' {
                attr_quote = Some(b);
            }
        }
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i = i.saturating_add(ch.len_utf8());
        } else {
            break;
        }
    }
    out
}

/// Reads an XML file from the filesystem, automatically detecting encoding per XML 1.0 Appendix F.
///
/// Handles UTF-8 (with or without BOM), UTF-16 BE (with or without BOM), and UTF-16 LE
/// (with or without BOM) before returning a decoded UTF-8 `String`.
#[allow(clippy::chunks_exact_to_as_chunks)]
pub(super) fn decode_xml_bytes_to_string(bytes: &[u8]) -> std::io::Result<String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        // UTF-8 with BOM: strip 3-byte signature
        let payload = bytes.get(3..).unwrap_or(&[]);
        String::from_utf8(payload.to_vec())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        // UTF-16 Big Endian with BOM: strip 2-byte BOM
        let payload = bytes.get(2..).unwrap_or(&[]);
        let u16s: Vec<u16> = payload
            .chunks_exact(2)
            .filter_map(|chunk| match chunk {
                &[b0, b1] => Some(u16::from_be_bytes([b0, b1])),
                _ => None,
            })
            .collect();
        String::from_utf16(&u16s)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        // UTF-16 Little Endian with BOM: strip 2-byte BOM
        let payload = bytes.get(2..).unwrap_or(&[]);
        let u16s: Vec<u16> = payload
            .chunks_exact(2)
            .filter_map(|chunk| match chunk {
                &[b0, b1] => Some(u16::from_le_bytes([b0, b1])),
                _ => None,
            })
            .collect();
        String::from_utf16(&u16s)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    } else if bytes.starts_with(&[0x00, 0x3C, 0x00, 0x3F]) || bytes.starts_with(&[0x00, 0x3C]) {
        // UTF-16 Big Endian without BOM (e.g. `<?` or `<xs:...`)
        let u16s: Vec<u16> = bytes
            .chunks_exact(2)
            .filter_map(|chunk| match chunk {
                &[b0, b1] => Some(u16::from_be_bytes([b0, b1])),
                _ => None,
            })
            .collect();
        String::from_utf16(&u16s)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    } else if bytes.starts_with(&[0x3C, 0x00, 0x3F, 0x00]) || bytes.starts_with(&[0x3C, 0x00]) {
        // UTF-16 Little Endian without BOM (e.g. `<?` or `<xs:...`)
        let u16s: Vec<u16> = bytes
            .chunks_exact(2)
            .filter_map(|chunk| match chunk {
                &[b0, b1] => Some(u16::from_le_bytes([b0, b1])),
                _ => None,
            })
            .collect();
        String::from_utf16(&u16s)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    } else {
        // UTF-8 or ASCII fallback
        match String::from_utf8(bytes.to_vec()) {
            Ok(s) => Ok(s),
            Err(_) => Ok(String::from_utf8_lossy(bytes).into_owned()),
        }
    }
}

pub(super) fn read_xml_file_to_string(path: &std::path::Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    decode_xml_bytes_to_string(&bytes)
}

impl TdmlTestSuite {
    /// Parses a TDML XML document string into a [`TdmlTestSuite`].
    pub fn parse_xml(xml: &str) -> DFDLResult<Self> {
        let mut suite = TdmlTestSuite {
            default_ignore_unexpected_warnings: true,
            default_ignore_case: true,
            ..TdmlTestSuite::default()
        };
        let mut reader = XmlReader::new(xml);

        let mut current_schema_name: Option<String> = None;
        let mut define_schema_inner_start: Option<usize> = None;
        let mut explicit_schema_start: Option<usize> = None;
        let mut explicit_schema_extracted = false;

        let mut default_implementations: Option<String> = None;
        let mut default_round_trip: Option<String> = None;
        let mut default_validation: Option<String> = None;
        let mut default_ignore_unexpected_warnings = true;
        let mut default_ignore_case = true;
        let mut current_test_case: Option<TdmlTestCase> = None;
        let mut current_part_type: Option<String> = None;
        let mut current_part_buf: Option<String> = None;
        let mut current_infoset_buf: Option<String> = None;
        let mut current_error_buf: Option<String> = None;
        let mut current_warning_buf: Option<String> = None;
        let mut current_part_bit_order: Option<String> = None;
        let mut current_part_byte_order: Option<String> = None;
        let mut current_part_encoding: Option<String> = None;
        let mut current_doc_encoding: Option<String> = None;
        let mut current_doc_bit_order: Option<String> = None;
        let mut current_part_replace_entities = false;
        type InfosetNsFrame = (Option<String>, Vec<(String, String)>);
        let mut in_infoset = false;
        let mut infoset_elem_depth: usize = 0;
        let mut infoset_ns_stack: Vec<InfosetNsFrame> = Vec::new();
        let mut in_validation_errors = false;
        let mut in_warnings = false;
        let mut current_config_name: Option<String> = None;
        let mut current_tunable: Option<String> = None;
        let mut current_bind: Option<String> = None;
        let mut current_schema_element_form_default: Option<String> = None;
        let mut current_schema_target_namespace: Option<String> = None;
        let mut current_schema_use_default_namespace: bool = true;
        let mut current_schema_namespaces: Vec<(String, String)> = Vec::new();

        while let Some(event) = reader.next_event()? {
            match event {
                XmlEvent::StartElement {
                    name,
                    attributes,
                    location,
                } => {
                    let local = name.local_name.as_str();
                    let tdml_ns = is_tdml_ns(name.namespace.as_deref());

                    if in_infoset {
                        if infoset_elem_depth == 0 && local == "dfdlInfoset" && tdml_ns {
                            if attributes
                                .iter()
                                .any(|a| a.name.local_name == "type" && a.value == "file")
                            {
                                if let Some(ref mut tc) = current_test_case {
                                    tc.infoset_is_file = true;
                                }
                            }
                            if current_infoset_buf.is_none() {
                                current_infoset_buf = Some(String::new());
                            }
                        } else {
                            infoset_elem_depth = infoset_elem_depth.saturating_add(1);
                            let curr_default_ns = reader
                                .resolve_default_ns()
                                .filter(|ns| !is_tdml_ns(Some(*ns)))
                                .map(String::from);
                            let curr_bindings = reader.in_scope_namespace_bindings();
                            if let Some(ref mut info_buf) = current_infoset_buf {
                                let is_first_elem = !info_buf.contains('<');
                                if let Some(ref p) = name.prefix {
                                    info_buf.push_str(&format!("<{}:{}", p, local));
                                } else {
                                    info_buf.push_str(&format!("<{}", local));
                                }
                                let mut has_default_ns = false;
                                for attr in &attributes {
                                    if attr.name.prefix.is_none() && attr.name.local_name == "xmlns"
                                    {
                                        has_default_ns = true;
                                    }
                                    if let Some(ref ap) = attr.name.prefix {
                                        info_buf.push_str(&format!(" {}:{}", ap, attr.name.local_name));
                                    } else {
                                        info_buf.push_str(&format!(" {}", attr.name.local_name));
                                    }
                                    info_buf.push_str("=\"");
                                    push_xml_escaped_attr(info_buf, &attr.value);
                                    info_buf.push('"');
                                }
                                if is_first_elem {
                                    if !has_default_ns {
                                        if let Some(ref default_ns) = curr_default_ns {
                                            info_buf.push_str(" xmlns=\"");
                                            push_xml_escaped_attr(info_buf, default_ns);
                                            info_buf.push('"');
                                        }
                                    }
                                    for (pref, uri) in &curr_bindings {
                                        if !pref.is_empty()
                                            && !attributes.iter().any(|a| {
                                                a.name.prefix == Some("xmlns")
                                                    && a.name.local_name == *pref
                                            })
                                        {
                                            info_buf.push_str(&format!(" xmlns:{}=\"", pref));
                                            push_xml_escaped_attr(info_buf, uri);
                                            info_buf.push('"');
                                        }
                                    }
                                } else if let Some((parent_default_ns, parent_bindings)) =
                                    infoset_ns_stack.last()
                                {
                                    if !has_default_ns && curr_default_ns != *parent_default_ns {
                                        match curr_default_ns {
                                            Some(ref default_ns) => {
                                                info_buf.push_str(" xmlns=\"");
                                                push_xml_escaped_attr(info_buf, default_ns);
                                                info_buf.push('"');
                                            }
                                            None => {
                                                info_buf.push_str(" xmlns=\"\"");
                                            }
                                        }
                                    }
                                    for (pref, uri) in &curr_bindings {
                                        let unchanged = parent_bindings
                                            .iter()
                                            .find(|(p, _)| p == pref)
                                            .is_some_and(|(_, u)| u == uri);
                                        if !pref.is_empty()
                                            && !unchanged
                                            && !attributes.iter().any(|a| {
                                                a.name.prefix == Some("xmlns")
                                                    && a.name.local_name == *pref
                                            })
                                        {
                                            info_buf.push_str(&format!(" xmlns:{}=\"", pref));
                                            push_xml_escaped_attr(info_buf, uri);
                                            info_buf.push('"');
                                        }
                                    }
                                }
                                info_buf.push('>');
                            }
                            infoset_ns_stack.push((curr_default_ns, curr_bindings));
                        }
                        continue;
                    }

                    if current_schema_name.is_some() {
                        if local == "schema" && explicit_schema_start.is_none() {
                            explicit_schema_start = Some(location.byte_offset);
                        }
                        continue;
                    }

                    if !tdml_ns && current_config_name.is_some() {
                        if local == "bind" {
                            current_bind = attributes
                                .iter()
                                .find(|a| a.name.local_name == "name")
                                .map(|a| a.value.to_string());
                        } else if local != "externalVariableBindings" && local != "tunables" {
                            current_tunable = Some(local.to_string());
                        }
                        continue;
                    }

                    if !tdml_ns {
                        continue;
                    }

                    match local {
                        "testSuite" => {
                            for attr in &attributes {
                                if attr.name.local_name == "suiteName" {
                                    suite.suite_name = attr.value.to_string();
                                } else if attr.name.local_name == "defaultImplementations" {
                                    default_implementations = Some(attr.value.to_string());
                                } else if attr.name.local_name == "defaultConfig" {
                                    suite.default_config = Some(attr.value.to_string());
                                } else if attr.name.local_name == "defaultRoundTrip" {
                                    let val = attr.value.to_string();
                                    default_round_trip = Some(val.clone());
                                    suite.default_round_trip = Some(val);
                                } else if attr.name.local_name == "defaultValidation" {
                                    let val = attr.value.to_string();
                                    default_validation = Some(val.clone());
                                    suite.default_validation = Some(val);
                                } else if attr.name.local_name == "defaultIgnoreUnexpectedWarnings" {
                                    let val = attr.value == "true";
                                    default_ignore_unexpected_warnings = val;
                                    suite.default_ignore_unexpected_warnings = val;
                                } else if attr.name.local_name == "defaultIgnoreCase" {
                                    let val = matches!(attr.value.as_ref(), "true" | "1");
                                    default_ignore_case = val;
                                    suite.default_ignore_case = val;
                                }
                            }
                            suite.test_suite_namespaces = reader.in_scope_namespace_bindings();
                        }
                        "defineSchema" => {
                            let name_attr = attributes
                                .iter()
                                .find(|a| a.name.local_name == "name")
                                .map(|a| a.value.to_string());
                            let form_default_attr = attributes
                                .iter()
                                .find(|a| a.name.local_name == "elementFormDefault")
                                .map_or("qualified", |a| &a.value[..])
                                .to_string();
                            current_schema_target_namespace = attributes
                                .iter()
                                .find(|a| a.name.local_name == "targetNamespace")
                                .map(|a| a.value.to_string());
                            current_schema_use_default_namespace = attributes
                                .iter()
                                .find(|a| a.name.local_name == "useDefaultNamespace")
                                .map(|a| a.value != "false")
                                .unwrap_or(true);
                            current_schema_element_form_default = Some(form_default_attr);
                            current_schema_name = name_attr;
                            current_schema_namespaces = reader.in_scope_namespace_bindings();
                            explicit_schema_start = None;
                            explicit_schema_extracted = false;
                            if let Some(gt) = xml[location.byte_offset..].find('>') {
                                define_schema_inner_start =
                                    Some(location.byte_offset.saturating_add(gt).saturating_add(1));
                            }
                        }
                        "schema" => {
                            if current_schema_name.is_some() && explicit_schema_start.is_none() {
                                explicit_schema_start = Some(location.byte_offset);
                            }
                        }
                        "defineConfig" => {
                            current_config_name = attributes
                                .iter()
                                .find(|a| a.name.local_name == "name")
                                .map(|a| a.value.to_string());
                            if let Some(ref n) = current_config_name {
                                suite.configs.push((n.clone(), Vec::new()));
                            }
                        }
                        "tunables" => {}
                        "parserTestCase" | "unparserTestCase" => {
                            let implementations = attributes
                                .iter()
                                .find(|a| a.name.local_name == "implementations")
                                .map(|a| a.value.to_string())
                                .or_else(|| default_implementations.clone());
                            if let Some(ref impl_str) = implementations {
                                if !impl_str
                                    .split_whitespace()
                                    .any(|s| s.eq_ignore_ascii_case("daffodil"))
                                {
                                    current_test_case = None;
                                    continue;
                                }
                            }

                            let kind = if local == "parserTestCase" {
                                TdmlTestCaseKind::Parser
                            } else {
                                TdmlTestCaseKind::Unparser
                            };
                            let tc_name = attributes
                                .iter()
                                .find(|a| a.name.local_name == "name")
                                .map_or("unnamed", |a| &a.value[..])
                                .to_string();
                            let root = attributes
                                .iter()
                                .find(|a| a.name.local_name == "root")
                                .map(|a| a.value.to_string());
                            let root_ns = attributes
                                .iter()
                                .find(|a| a.name.local_name == "rootNS")
                                .map(|a| a.value.to_string());
                            let model = attributes
                                .iter()
                                .find(|a| a.name.local_name == "model")
                                .map(|a| a.value.to_string());
                            let validation = attributes
                                .iter()
                                .find(|a| a.name.local_name == "validation")
                                .map(|a| a.value.to_string())
                                .or_else(|| default_validation.clone());
                            let ignore_unexpected_warnings = attributes
                                .iter()
                                .find(|a| a.name.local_name == "ignoreUnexpectedWarnings")
                                .map(|a| a.value == "true")
                                .unwrap_or(default_ignore_unexpected_warnings);
                            let ignore_case = attributes
                                .iter()
                                .find(|a| a.name.local_name == "ignoreCase")
                                .map(|a| matches!(a.value.as_ref(), "true" | "1"))
                                .unwrap_or(default_ignore_case);
                            let round_trip = attributes
                                .iter()
                                .find(|a| a.name.local_name == "roundTrip")
                                .map(|a| a.value.to_string())
                                .or_else(|| default_round_trip.clone());

                            current_test_case = Some(TdmlTestCase {
                                name: tc_name,
                                kind,
                                root,
                                root_ns,
                                model,
                                document_parts: Vec::new(),
                                infoset_text: None,
                                infoset_is_file: false,
                                expected_errors: Vec::new(),
                                errors_match: TdmlMatchMode::All,
                                expected_validation_errors: Vec::new(),
                                validation_errors_match: TdmlMatchMode::All,
                                expected_warnings: Vec::new(),
                                warnings_match: TdmlMatchMode::All,
                                ignore_case,
                                ignore_unexpected_warnings,
                                validation,
                                config: attributes
                                    .iter()
                                    .find(|a| a.name.local_name == "config")
                                    .map(|a| a.value.to_string()),
                                document_bit_order: None,
                                round_trip,
                            });
                        }
                        "document" | "documentPart" => {
                            if local == "document" {
                                current_doc_encoding = attributes
                                    .iter()
                                    .find(|a| a.name.local_name == "encoding")
                                    .map(|a| a.value.to_string());
                                current_doc_bit_order = attributes
                                    .iter()
                                    .find(|a| a.name.local_name == "bitOrder")
                                    .map(|a| a.value.to_string());
                                if let Some(ref mut tc) = current_test_case {
                                    tc.document_bit_order = current_doc_bit_order.clone();
                                }
                            } else if local == "documentPart" {
                                if let (Some(p_type), Some(p_buf)) =
                                    (current_part_type.take(), current_part_buf.take())
                                {
                                    let b_ord = current_part_bit_order
                                        .take()
                                        .or_else(|| current_doc_bit_order.clone());
                                    let by_ord = current_part_byte_order.take();
                                    let enc = current_part_encoding.take();
                                    let r_ent = current_part_replace_entities;
                                    if !p_buf.trim().is_empty() {
                                        if let Some(ref mut tc) = current_test_case {
                                            tc.document_parts.push(TdmlDocumentPart {
                                                part_type: p_type,
                                                content: p_buf,
                                                bit_order: b_ord,
                                                byte_order: by_ord,
                                                encoding: enc,
                                                replace_dfdl_entities: r_ent,
                                            });
                                        }
                                    }
                                }
                            }
                            let type_attr = attributes
                                .iter()
                                .find(|a| a.name.local_name == "type")
                                .map_or("text", |a| &a.value[..])
                                .to_string();
                            current_part_bit_order = attributes
                                .iter()
                                .find(|a| a.name.local_name == "bitOrder")
                                .map(|a| a.value.to_string())
                                .or_else(|| current_doc_bit_order.clone());
                            current_part_byte_order = attributes
                                .iter()
                                .find(|a| a.name.local_name == "byteOrder")
                                .map(|a| a.value.to_string());
                            current_part_encoding = attributes
                                .iter()
                                .find(|a| a.name.local_name == "encoding")
                                .map(|a| a.value.to_string())
                                .or_else(|| current_doc_encoding.clone());
                            current_part_replace_entities = attributes
                                .iter()
                                .find(|a| a.name.local_name == "replaceDFDLEntities")
                                .is_some_and(|a| a.value == "true");
                            current_part_type = Some(type_attr);
                            current_part_buf = Some(String::new());
                        }
                        "infoset" | "dfdlInfoset" => {
                            in_infoset = true;
                            infoset_elem_depth = 0;
                            infoset_ns_stack.clear();
                            if attributes
                                .iter()
                                .any(|a| a.name.local_name == "type" && a.value == "file")
                            {
                                if let Some(ref mut tc) = current_test_case {
                                    tc.infoset_is_file = true;
                                }
                            }
                            if current_infoset_buf.is_none() {
                                current_infoset_buf = Some(String::new());
                            }
                        }
                        "errors" => {
                            if let Some(ref mut tc) = current_test_case {
                                let mode = if attributes
                                    .iter()
                                    .find(|a| a.name.local_name == "match")
                                    .is_some_and(|a| a.value.eq_ignore_ascii_case("any"))
                                {
                                    TdmlMatchMode::Any
                                } else {
                                    TdmlMatchMode::All
                                };
                                tc.errors_match = mode;
                            }
                        }
                        "validationErrors" => {
                            in_validation_errors = true;
                            if let Some(ref mut tc) = current_test_case {
                                let mode = if attributes
                                    .iter()
                                    .find(|a| a.name.local_name == "match")
                                    .is_some_and(|a| a.value.eq_ignore_ascii_case("any"))
                                {
                                    TdmlMatchMode::Any
                                } else {
                                    TdmlMatchMode::All
                                };
                                tc.validation_errors_match = mode;
                            }
                        }
                        "warnings" => {
                            in_warnings = true;
                            if let Some(ref mut tc) = current_test_case {
                                let mode = if attributes
                                    .iter()
                                    .find(|a| a.name.local_name == "match")
                                    .is_some_and(|a| a.value.eq_ignore_ascii_case("any"))
                                {
                                    TdmlMatchMode::Any
                                } else {
                                    TdmlMatchMode::All
                                };
                                tc.warnings_match = mode;
                            }
                        }
                        "error" => {
                            current_error_buf = Some(String::new());
                        }
                        "warning" => {
                            let _ = in_warnings;
                            current_warning_buf = Some(String::new());
                        }
                        _ => {
                            if current_config_name.is_some() {
                                if local == "bind" {
                                    current_bind = attributes
                                        .iter()
                                        .find(|a| a.name.local_name == "name")
                                        .map(|a| a.value.to_string());
                                } else if local != "externalVariableBindings" && local != "tunables"
                                {
                                    current_tunable = Some(local.to_string());
                                }
                            }
                        }
                    }
                }
                XmlEvent::Text { ref content, .. } => {
                    if let Some(ref bind_name) = current_bind {
                        if let Some(ref cfg_name) = current_config_name {
                            if let Some(cfg) = suite
                                .external_variable_bindings
                                .iter_mut()
                                .find(|(n, _)| n == cfg_name)
                            {
                                cfg.1.push((bind_name.clone(), content.trim().to_string()));
                            } else {
                                suite.external_variable_bindings.push((
                                    cfg_name.clone(),
                                    vec![(bind_name.clone(), content.trim().to_string())],
                                ));
                            }
                        }
                    } else if let Some(ref tunable) = current_tunable {
                        if let Some(cfg) = suite.configs.last_mut() {
                            cfg.1.push((tunable.clone(), content.trim().to_string()));
                        }
                    } else if let Some(ref mut part_buf) = current_part_buf {
                        part_buf.push_str(content);
                    } else if in_infoset {
                        if let Some(ref mut info_buf) = current_infoset_buf {
                            push_xml_escaped_text(info_buf, content);
                        }
                    } else if let Some(ref mut err_buf) = current_error_buf {
                        err_buf.push_str(content);
                    } else if let Some(ref mut warn_buf) = current_warning_buf {
                        warn_buf.push_str(content);
                    }
                }
                XmlEvent::CData { content, .. } => {
                    if let Some(ref bind_name) = current_bind {
                        if let Some(ref cfg_name) = current_config_name {
                            if let Some(cfg) = suite
                                .external_variable_bindings
                                .iter_mut()
                                .find(|(n, _)| n == cfg_name)
                            {
                                cfg.1.push((bind_name.clone(), content.trim().to_string()));
                            } else {
                                suite.external_variable_bindings.push((
                                    cfg_name.clone(),
                                    vec![(bind_name.clone(), content.trim().to_string())],
                                ));
                            }
                        }
                    } else if let Some(ref mut part_buf) = current_part_buf {
                        part_buf.push_str(content);
                    } else if in_infoset {
                        if let Some(ref mut info_buf) = current_infoset_buf {
                            if infoset_elem_depth > 0 {
                                push_xml_escaped_text(info_buf, content);
                            } else {
                                // Top-level CDATA directly inside <tdml:infoset> holds raw XML markup.
                                info_buf.push_str(content);
                            }
                        }
                    } else if let Some(ref mut err_buf) = current_error_buf {
                        err_buf.push_str(content);
                    } else if let Some(ref mut warn_buf) = current_warning_buf {
                        warn_buf.push_str(content);
                    }
                }
                XmlEvent::EndElement { name, location } => {
                    let local = name.local_name.as_str();
                    let tdml_ns = is_tdml_ns(name.namespace.as_deref());

                    if in_infoset {
                        if infoset_elem_depth > 0 {
                            infoset_elem_depth = infoset_elem_depth.saturating_sub(1);
                            infoset_ns_stack.pop();
                            if let Some(ref mut info_buf) = current_infoset_buf {
                                if let Some(ref p) = name.prefix {
                                    info_buf.push_str(&format!("</{}:{}>", p, local));
                                } else {
                                    info_buf.push_str(&format!("</{}>", local));
                                }
                            }
                        } else if matches!(local, "infoset" | "dfdlInfoset") && tdml_ns {
                            in_infoset = false;
                            infoset_ns_stack.clear();
                            if let Some(info_text) = current_infoset_buf.take() {
                                if let Some(ref mut tc) = current_test_case {
                                    tc.infoset_text = Some(info_text);
                                }
                            }
                        }
                        continue;
                    }

                    if current_schema_name.is_some() {
                        match local {
                            "schema" => {
                                if let Some(s_start) = explicit_schema_start.take() {
                                    if let Some(gt) = xml[location.byte_offset..].find('>') {
                                        let s_end = location
                                            .byte_offset
                                            .saturating_add(gt)
                                            .saturating_add(1);
                                        if let (Some(ref s_name), Some(full_schema)) =
                                            (&current_schema_name, xml.get(s_start..s_end))
                                        {
                                            suite
                                                .embedded_schemas
                                                .push((s_name.clone(), full_schema.to_string()));
                                            explicit_schema_extracted = true;
                                        }
                                    }
                                }
                            }
                            "defineSchema" if tdml_ns => {
                                let custom_tns = current_schema_target_namespace.take();
                                if !explicit_schema_extracted {
                                    if let (Some(s_name), Some(inner_start)) =
                                        (current_schema_name.take(), define_schema_inner_start.take())
                                    {
                                        let inner_end = location.byte_offset;
                                        if let Some(inner_slice) = xml.get(inner_start..inner_end) {
                                            let form_default = current_schema_element_form_default
                                                .as_deref()
                                                .unwrap_or("qualified");
                                            let has_custom_tns = custom_tns.is_some();
                                            let target_ns = custom_tns
                                                .unwrap_or_else(|| String::from("http://example.com"));
                                            let mut esc_target_ns = String::new();
                                            push_xml_escaped_attr(&mut esc_target_ns, &target_ns);
                                            let mut extra_ns = String::new();
                                            for (prefix, uri) in current_schema_namespaces
                                                .iter()
                                                .chain(suite.test_suite_namespaces.iter())
                                            {
                                                if !prefix.is_empty()
                                                    && !matches!(
                                                        prefix.as_str(),
                                                        "xs" | "xsd"
                                                            | "dfdl"
                                                            | "ex"
                                                            | "tns"
                                                            | "tdml"
                                                            | "dfdlx"
                                                            | "daf"
                                                            | "xml"
                                                            | "xmlns"
                                                    )
                                                    && !extra_ns
                                                        .contains(&format!(" xmlns:{}=", prefix))
                                                {
                                                    extra_ns.push_str(&format!(
                                                        " xmlns:{}=\"",
                                                        prefix
                                                    ));
                                                    push_xml_escaped_attr(&mut extra_ns, uri);
                                                    extra_ns.push('"');
                                                }
                                            }
                                            current_schema_namespaces.clear();
                                            let suite_default_ns = suite
                                                .test_suite_namespaces
                                                .iter()
                                                .find(|(p, uri)| {
                                                    p.is_empty()
                                                        && !uri.is_empty()
                                                        && uri
                                                            != "http://www.ibm.com/xmlns/dfdl/testData"
                                                })
                                                .map(|(_, uri)| uri.as_str());
                                            let default_ns = if !current_schema_use_default_namespace
                                            {
                                                String::new()
                                            } else if has_custom_tns {
                                                format!(" xmlns=\"{}\"", esc_target_ns)
                                            } else if let Some(uri) = suite_default_ns {
                                                let mut buf = String::from(" xmlns=\"");
                                                push_xml_escaped_attr(&mut buf, uri);
                                                buf.push('"');
                                                buf
                                            } else {
                                                String::from(" xmlns=\"http://example.com\"")
                                            };
                                            let tns_decl = if has_custom_tns {
                                                esc_target_ns.as_str()
                                            } else {
                                                "http://example.com"
                                            };
                                            let decoded_inner =
                                                decode_pass1_attr_ws_char_refs(inner_slice);
                                            let wrapped = format!(
                                                "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:dfdl=\"http://www.ogf.org/dfdl/dfdl-1.0/\" xmlns:ex=\"http://example.com\" xmlns:tns=\"{}\" xmlns:tdml=\"http://www.ibm.com/xmlns/dfdl/testData\" xmlns:dfdlx=\"urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext\" xmlns:daf=\"urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext\"{}{} targetNamespace=\"{}\" elementFormDefault=\"{}\">{}</xs:schema>",
                                                tns_decl,
                                                default_ns,
                                                extra_ns,
                                                esc_target_ns,
                                                form_default,
                                                decoded_inner
                                            );
                                            suite.embedded_schemas.push((s_name, wrapped));
                                        }
                                    }
                                } else {
                                    current_schema_name = None;
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }

                    if !tdml_ns && current_config_name.is_some() {
                        if local == "bind" {
                            current_bind = None;
                        } else {
                            current_tunable = None;
                        }
                        continue;
                    }

                    if !tdml_ns {
                        continue;
                    }

                    match local {
                        "parserTestCase" | "unparserTestCase" => {
                            if let Some(tc) = current_test_case.take() {
                                suite.test_cases.push(tc);
                            }
                        }
                        "document" | "documentPart" => {
                            if let (Some(p_type), Some(p_buf)) =
                                (current_part_type.take(), current_part_buf.take())
                            {
                                let b_ord = current_part_bit_order
                                    .take()
                                    .or_else(|| current_doc_bit_order.clone());
                                let by_ord = current_part_byte_order.take();
                                let enc = current_part_encoding.take();
                                let r_ent = current_part_replace_entities;
                                current_part_replace_entities = false;
                                if !p_buf.is_empty() || local == "documentPart" {
                                    if let Some(ref mut tc) = current_test_case {
                                        tc.document_parts.push(TdmlDocumentPart {
                                            part_type: p_type,
                                            content: p_buf,
                                            bit_order: b_ord,
                                            byte_order: by_ord,
                                            encoding: enc,
                                            replace_dfdl_entities: r_ent,
                                        });
                                    }
                                }
                            }
                        }
                        "infoset" | "dfdlInfoset" => {
                            in_infoset = false;
                            if let Some(info_text) = current_infoset_buf.take() {
                                if let Some(ref mut tc) = current_test_case {
                                    tc.infoset_text = Some(info_text);
                                }
                            }
                        }
                        "validationErrors" => {
                            in_validation_errors = false;
                        }
                        "warnings" => {
                            in_warnings = false;
                        }
                        "warning" => {
                            if let Some(warn_text) = current_warning_buf.take() {
                                if let Some(ref mut tc) = current_test_case {
                                    tc.expected_warnings.push(warn_text.trim().to_string());
                                }
                            }
                        }
                        "error" | "errors" => {
                            if let Some(err_text) = current_error_buf.take() {
                                if let Some(ref mut tc) = current_test_case {
                                    if in_validation_errors {
                                        tc.expected_validation_errors
                                            .push(err_text.trim().to_string());
                                    } else {
                                        tc.expected_errors.push(err_text.trim().to_string());
                                    }
                                }
                            }
                        }
                        "bind" => {
                            current_bind = None;
                        }
                        "defineConfig" => {
                            current_config_name = None;
                        }
                        _ => {
                            current_tunable = None;
                        }
                    }
                }
                _ => {}
            }
        }

        Ok(suite)
    }
}

pub(super) fn resolve_external_file_data(rel: &str, base_dir: Option<&std::path::Path>) -> Option<Vec<u8>> {
    let p = std::path::Path::new(rel);
    if p.is_absolute() && p.exists() {
        return std::fs::read(p).ok();
    }
    let trimmed = rel.trim_start_matches('/');
    let stripped_daffodil = trimmed
        .strip_prefix("org/apache/daffodil/")
        .unwrap_or(trimmed);
    let filename = trimmed.rsplit('/').next().unwrap_or(trimmed);

    let mut search_dirs = Vec::new();
    if let Some(dir) = base_dir {
        let mut curr = Some(dir);
        while let Some(d) = curr {
            search_dirs.push(d.to_path_buf());
            search_dirs.push(d.join("src/test/resources"));
            search_dirs.push(d.join("src/main/resources"));
            search_dirs.push(d.join("src"));
            search_dirs.push(d.join("resources"));
            if let Some(parent) = d.parent() {
                if parent.file_name().and_then(|n| n.to_str()) == Some("dfdl_schemas") {
                    break;
                }
            }
            if d.file_name().and_then(|n| n.to_str()) == Some("daffodil") {
                break;
            }
            curr = d.parent();
        }
    }
    search_dirs.push(std::path::PathBuf::from("tests/daffodil"));
    search_dirs.push(std::path::PathBuf::from("crates/dfdl-tests/tests/daffodil"));

    for d in &search_dirs {
        let cands = [
            d.join(trimmed),
            d.join(stripped_daffodil),
            d.join(filename),
            d.join("data").join(filename),
            d.join("infosets").join(filename),
        ];
        for cand in &cands {
            if cand.exists() {
                if let Ok(bytes) = std::fs::read(cand) {
                    return Some(bytes);
                }
            }
        }
    }
    if let Ok(bytes) = std::fs::read(trimmed) {
        return Some(bytes);
    }
    std::fs::read(stripped_daffodil).ok()
}

pub(super) fn resolve_external_file_string(rel: &str, base_dir: Option<&std::path::Path>) -> Option<String> {
    if let Some(bytes) = resolve_external_file_data(rel, base_dir) {
        if let Ok(s) = decode_xml_bytes_to_string(&bytes) {
            return Some(s);
        }
    }
    read_xml_file_to_string(std::path::Path::new(rel)).ok()
}


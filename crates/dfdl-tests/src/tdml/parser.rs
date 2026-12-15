//! TDML XML suite parser and external schema/data file resolution helpers.
//!
//! Normative reference: [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [Apache Daffodil TDML](https://daffodil.apache.org/tdml/), [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/).

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dfdl_core::error::DFDLResult;
use dfdl_xml::{Attribute, XmlEvent, XmlQName, XmlReader};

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

type InfosetNsFrame = (Option<String>, Vec<(String, String)>);

struct TdmlParserState<'a> {
    xml: &'a str,
    suite: TdmlTestSuite,
    current_schema_name: Option<String>,
    define_schema_inner_start: Option<usize>,
    explicit_schema_start: Option<usize>,
    explicit_schema_extracted: bool,
    default_implementations: Option<String>,
    default_round_trip: Option<String>,
    default_validation: Option<String>,
    default_ignore_unexpected_warnings: bool,
    default_ignore_case: bool,
    current_test_case: Option<TdmlTestCase>,
    current_part_type: Option<String>,
    current_part_buf: Option<String>,
    current_infoset_buf: Option<String>,
    current_error_buf: Option<String>,
    current_warning_buf: Option<String>,
    current_part_bit_order: Option<String>,
    current_part_byte_order: Option<String>,
    current_part_encoding: Option<String>,
    current_doc_encoding: Option<String>,
    current_doc_bit_order: Option<String>,
    current_part_replace_entities: bool,
    in_infoset: bool,
    infoset_elem_depth: usize,
    infoset_ns_stack: Vec<InfosetNsFrame>,
    in_validation_errors: bool,
    in_warnings: bool,
    current_config_name: Option<String>,
    current_tunable: Option<String>,
    current_bind: Option<String>,
    current_schema_element_form_default: Option<String>,
    current_schema_target_namespace: Option<String>,
    current_schema_use_default_namespace: bool,
    current_schema_namespaces: Vec<(String, String)>,
}

impl<'a> TdmlParserState<'a> {
    fn new(xml: &'a str) -> Self {
        Self {
            xml,
            suite: TdmlTestSuite {
                default_ignore_unexpected_warnings: true,
                default_ignore_case: true,
                ..TdmlTestSuite::default()
            },
            current_schema_name: None,
            define_schema_inner_start: None,
            explicit_schema_start: None,
            explicit_schema_extracted: false,
            default_implementations: None,
            default_round_trip: None,
            default_validation: None,
            default_ignore_unexpected_warnings: true,
            default_ignore_case: true,
            current_test_case: None,
            current_part_type: None,
            current_part_buf: None,
            current_infoset_buf: None,
            current_error_buf: None,
            current_warning_buf: None,
            current_part_bit_order: None,
            current_part_byte_order: None,
            current_part_encoding: None,
            current_doc_encoding: None,
            current_doc_bit_order: None,
            current_part_replace_entities: false,
            in_infoset: false,
            infoset_elem_depth: 0,
            infoset_ns_stack: Vec::new(),
            in_validation_errors: false,
            in_warnings: false,
            current_config_name: None,
            current_tunable: None,
            current_bind: None,
            current_schema_element_form_default: None,
            current_schema_target_namespace: None,
            current_schema_use_default_namespace: true,
            current_schema_namespaces: Vec::new(),
        }
    }

    fn attr_val<'b>(attributes: &'b [Attribute<'_>], key: &str) -> Option<&'b str> {
        attributes
            .iter()
            .find(|a| a.name.local_name == key)
            .map(|a| a.value.as_ref())
    }

    fn parse_match_mode(attributes: &[Attribute<'_>]) -> TdmlMatchMode {
        if Self::attr_val(attributes, "match").is_some_and(|v| v.eq_ignore_ascii_case("any")) {
            TdmlMatchMode::Any
        } else {
            TdmlMatchMode::All
        }
    }

    fn handle_start_element(
        &mut self,
        reader: &XmlReader<'_>,
        name: &XmlQName,
        attributes: &[Attribute<'_>],
        byte_offset: usize,
    ) {
        let local = name.local_name.as_str();
        let tdml_ns = is_tdml_ns(name.namespace.as_deref());

        if self.in_infoset {
            self.handle_infoset_start(reader, name, attributes, tdml_ns);
            return;
        }
        if self.current_schema_name.is_some() {
            if local == "schema" && self.explicit_schema_start.is_none() {
                self.explicit_schema_start = Some(byte_offset);
            }
            return;
        }
        if !tdml_ns && self.current_config_name.is_some() {
            if local == "bind" {
                self.current_bind = Self::attr_val(attributes, "name").map(String::from);
            } else if local != "externalVariableBindings" && local != "tunables" {
                self.current_tunable = Some(local.to_string());
            }
            return;
        }
        if !tdml_ns {
            return;
        }

        match local {
            "testSuite" => self.start_test_suite(reader, attributes),
            "defineSchema" => self.start_define_schema(reader, attributes, byte_offset),
            "schema" => {
                if self.current_schema_name.is_some() && self.explicit_schema_start.is_none() {
                    self.explicit_schema_start = Some(byte_offset);
                }
            }
            "defineConfig" => {
                self.current_config_name = Self::attr_val(attributes, "name").map(String::from);
                if let Some(ref n) = self.current_config_name {
                    self.suite.configs.push((n.clone(), Vec::new()));
                }
            }
            "tunables" => {}
            "parserTestCase" | "unparserTestCase" => self.start_test_case(local, attributes),
            "document" | "documentPart" => self.start_document_or_part(local, attributes),
            "infoset" | "dfdlInfoset" => {
                self.in_infoset = true;
                self.infoset_elem_depth = 0;
                self.infoset_ns_stack.clear();
                if attributes
                    .iter()
                    .any(|a| a.name.local_name == "type" && a.value == "file")
                {
                    if let Some(ref mut tc) = self.current_test_case {
                        tc.infoset_is_file = true;
                    }
                }
                if self.current_infoset_buf.is_none() {
                    self.current_infoset_buf = Some(String::new());
                }
            }
            "errors" => {
                if let Some(ref mut tc) = self.current_test_case {
                    tc.errors_match = Self::parse_match_mode(attributes);
                }
            }
            "validationErrors" => {
                self.in_validation_errors = true;
                if let Some(ref mut tc) = self.current_test_case {
                    tc.validation_errors_match = Self::parse_match_mode(attributes);
                }
            }
            "warnings" => {
                self.in_warnings = true;
                if let Some(ref mut tc) = self.current_test_case {
                    tc.warnings_match = Self::parse_match_mode(attributes);
                }
            }
            "error" => {
                self.current_error_buf = Some(String::new());
            }
            "warning" => {
                let _ = self.in_warnings;
                self.current_warning_buf = Some(String::new());
            }
            _ => {
                if self.current_config_name.is_some() {
                    if local == "bind" {
                        self.current_bind = Self::attr_val(attributes, "name").map(String::from);
                    } else if local != "externalVariableBindings" && local != "tunables" {
                        self.current_tunable = Some(local.to_string());
                    }
                }
            }
        }
    }

    fn handle_infoset_start(
        &mut self,
        reader: &XmlReader<'_>,
        name: &XmlQName,
        attributes: &[Attribute<'_>],
        tdml_ns: bool,
    ) {
        let local = name.local_name.as_str();
        if self.infoset_elem_depth == 0 && local == "dfdlInfoset" && tdml_ns {
            if attributes
                .iter()
                .any(|a| a.name.local_name == "type" && a.value == "file")
            {
                if let Some(ref mut tc) = self.current_test_case {
                    tc.infoset_is_file = true;
                }
            }
            if self.current_infoset_buf.is_none() {
                self.current_infoset_buf = Some(String::new());
            }
            return;
        }
        self.infoset_elem_depth = self.infoset_elem_depth.saturating_add(1);
        let curr_default_ns = reader
            .resolve_default_ns()
            .filter(|ns| !is_tdml_ns(Some(*ns)))
            .map(String::from);
        let curr_bindings = reader.in_scope_namespace_bindings();
        if let Some(ref mut info_buf) = self.current_infoset_buf {
            let is_first_elem = !info_buf.contains('<');
            if let Some(ref p) = name.prefix {
                info_buf.push_str(&format!("<{}:{}", p, local));
            } else {
                info_buf.push_str(&format!("<{}", local));
            }
            let mut has_default_ns = false;
            for attr in attributes {
                if attr.name.prefix.is_none() && attr.name.local_name == "xmlns" {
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
                        && !attributes
                            .iter()
                            .any(|a| a.name.prefix == Some("xmlns") && a.name.local_name == *pref)
                    {
                        info_buf.push_str(&format!(" xmlns:{}=\"", pref));
                        push_xml_escaped_attr(info_buf, uri);
                        info_buf.push('"');
                    }
                }
            } else if let Some((parent_default_ns, parent_bindings)) = self.infoset_ns_stack.last() {
                if !has_default_ns && curr_default_ns != *parent_default_ns {
                    match curr_default_ns {
                        Some(ref default_ns) => {
                            info_buf.push_str(" xmlns=\"");
                            push_xml_escaped_attr(info_buf, default_ns);
                            info_buf.push('"');
                        }
                        None => info_buf.push_str(" xmlns=\"\""),
                    }
                }
                for (pref, uri) in &curr_bindings {
                    let unchanged = parent_bindings
                        .iter()
                        .find(|(p, _)| p == pref)
                        .is_some_and(|(_, u)| u == uri);
                    if !pref.is_empty()
                        && !unchanged
                        && !attributes
                            .iter()
                            .any(|a| a.name.prefix == Some("xmlns") && a.name.local_name == *pref)
                    {
                        info_buf.push_str(&format!(" xmlns:{}=\"", pref));
                        push_xml_escaped_attr(info_buf, uri);
                        info_buf.push('"');
                    }
                }
            }
            info_buf.push('>');
        }
        self.infoset_ns_stack.push((curr_default_ns, curr_bindings));
    }

    fn start_test_suite(&mut self, reader: &XmlReader<'_>, attributes: &[Attribute<'_>]) {
        for attr in attributes {
            match attr.name.local_name {
                "suiteName" => self.suite.suite_name = attr.value.to_string(),
                "defaultImplementations" => {
                    self.default_implementations = Some(attr.value.to_string());
                }
                "defaultConfig" => self.suite.default_config = Some(attr.value.to_string()),
                "defaultRoundTrip" => {
                    let val = attr.value.to_string();
                    self.default_round_trip = Some(val.clone());
                    self.suite.default_round_trip = Some(val);
                }
                "defaultValidation" => {
                    let val = attr.value.to_string();
                    self.default_validation = Some(val.clone());
                    self.suite.default_validation = Some(val);
                }
                "defaultIgnoreUnexpectedWarnings" => {
                    let val = attr.value == "true";
                    self.default_ignore_unexpected_warnings = val;
                    self.suite.default_ignore_unexpected_warnings = val;
                }
                "defaultIgnoreCase" => {
                    let val = matches!(attr.value.as_ref(), "true" | "1");
                    self.default_ignore_case = val;
                    self.suite.default_ignore_case = val;
                }
                _ => {}
            }
        }
        self.suite.test_suite_namespaces = reader.in_scope_namespace_bindings();
    }

    fn start_define_schema(
        &mut self,
        reader: &XmlReader<'_>,
        attributes: &[Attribute<'_>],
        byte_offset: usize,
    ) {
        self.current_schema_target_namespace =
            Self::attr_val(attributes, "targetNamespace").map(String::from);
        self.current_schema_use_default_namespace =
            Self::attr_val(attributes, "useDefaultNamespace").is_none_or(|v| v != "false");
        self.current_schema_element_form_default = Some(
            Self::attr_val(attributes, "elementFormDefault")
                .unwrap_or("qualified")
                .to_string(),
        );
        self.current_schema_name = Self::attr_val(attributes, "name").map(String::from);
        self.current_schema_namespaces = reader.in_scope_namespace_bindings();
        self.explicit_schema_start = None;
        self.explicit_schema_extracted = false;
        if let Some(gt) = self.xml[byte_offset..].find('>') {
            self.define_schema_inner_start =
                Some(byte_offset.saturating_add(gt).saturating_add(1));
        }
    }

    fn start_test_case(&mut self, local: &str, attributes: &[Attribute<'_>]) {
        let implementations = Self::attr_val(attributes, "implementations")
            .map(String::from)
            .or_else(|| self.default_implementations.clone());
        if let Some(ref impl_str) = implementations {
            if !impl_str
                .split_whitespace()
                .any(|s| s.eq_ignore_ascii_case("daffodil"))
            {
                self.current_test_case = None;
                return;
            }
        }

        let kind = if local == "parserTestCase" {
            TdmlTestCaseKind::Parser
        } else {
            TdmlTestCaseKind::Unparser
        };
        let ignore_unexpected_warnings = Self::attr_val(attributes, "ignoreUnexpectedWarnings")
            .map_or(self.default_ignore_unexpected_warnings, |v| v == "true");
        let ignore_case = Self::attr_val(attributes, "ignoreCase")
            .map_or(self.default_ignore_case, |v| matches!(v, "true" | "1"));

        self.current_test_case = Some(TdmlTestCase {
            name: Self::attr_val(attributes, "name")
                .unwrap_or("unnamed")
                .to_string(),
            kind,
            root: Self::attr_val(attributes, "root").map(String::from),
            root_ns: Self::attr_val(attributes, "rootNS").map(String::from),
            model: Self::attr_val(attributes, "model").map(String::from),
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
            validation: Self::attr_val(attributes, "validation")
                .map(String::from)
                .or_else(|| self.default_validation.clone()),
            config: Self::attr_val(attributes, "config").map(String::from),
            document_bit_order: None,
            round_trip: Self::attr_val(attributes, "roundTrip")
                .map(String::from)
                .or_else(|| self.default_round_trip.clone()),
        });
    }

    fn flush_document_part(
        &mut self,
        require_trimmed_non_empty: bool,
        reset_entities: bool,
        force_if_empty: bool,
    ) {
        let Some((p_type, p_buf)) = self.current_part_type.take().zip(self.current_part_buf.take())
        else {
            return;
        };
        let b_ord = self
            .current_part_bit_order
            .take()
            .or_else(|| self.current_doc_bit_order.clone());
        let by_ord = self.current_part_byte_order.take();
        let enc = self.current_part_encoding.take();
        let r_ent = self.current_part_replace_entities;
        if reset_entities {
            self.current_part_replace_entities = false;
        }
        let should_push = if require_trimmed_non_empty {
            !p_buf.trim().is_empty()
        } else {
            !p_buf.is_empty() || force_if_empty
        };
        if should_push {
            if let Some(ref mut tc) = self.current_test_case {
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

    fn start_document_or_part(&mut self, local: &str, attributes: &[Attribute<'_>]) {
        if local == "document" {
            self.current_doc_encoding = Self::attr_val(attributes, "encoding").map(String::from);
            self.current_doc_bit_order = Self::attr_val(attributes, "bitOrder").map(String::from);
            if let Some(ref mut tc) = self.current_test_case {
                tc.document_bit_order = self.current_doc_bit_order.clone();
            }
        } else if local == "documentPart" {
            self.flush_document_part(true, false, false);
        }
        let type_attr = Self::attr_val(attributes, "type")
            .unwrap_or("text")
            .to_string();
        self.current_part_bit_order = Self::attr_val(attributes, "bitOrder")
            .map(String::from)
            .or_else(|| self.current_doc_bit_order.clone());
        self.current_part_byte_order = Self::attr_val(attributes, "byteOrder").map(String::from);
        self.current_part_encoding = Self::attr_val(attributes, "encoding")
            .map(String::from)
            .or_else(|| self.current_doc_encoding.clone());
        self.current_part_replace_entities =
            Self::attr_val(attributes, "replaceDFDLEntities").is_some_and(|v| v == "true");
        self.current_part_type = Some(type_attr);
        self.current_part_buf = Some(String::new());
    }

    fn handle_text(&mut self, content: &str, is_cdata: bool) {
        if let Some(ref bind_name) = self.current_bind {
            if let Some(ref cfg_name) = self.current_config_name {
                if let Some(cfg) = self
                    .suite
                    .external_variable_bindings
                    .iter_mut()
                    .find(|(n, _)| n == cfg_name)
                {
                    cfg.1.push((bind_name.clone(), content.trim().to_string()));
                } else {
                    self.suite.external_variable_bindings.push((
                        cfg_name.clone(),
                        vec![(bind_name.clone(), content.trim().to_string())],
                    ));
                }
            }
        } else if let Some(ref tunable) = self.current_tunable {
            if let Some(cfg) = self.suite.configs.last_mut() {
                cfg.1.push((tunable.clone(), content.trim().to_string()));
            }
        } else if let Some(ref mut part_buf) = self.current_part_buf {
            part_buf.push_str(content);
        } else if self.in_infoset {
            if let Some(ref mut info_buf) = self.current_infoset_buf {
                if is_cdata && self.infoset_elem_depth == 0 {
                    // Top-level CDATA directly inside <tdml:infoset> holds raw XML markup.
                    info_buf.push_str(content);
                } else {
                    push_xml_escaped_text(info_buf, content);
                }
            }
        } else if let Some(ref mut err_buf) = self.current_error_buf {
            err_buf.push_str(content);
        } else if let Some(ref mut warn_buf) = self.current_warning_buf {
            warn_buf.push_str(content);
        }
    }

    fn handle_end_element(&mut self, name: &XmlQName, byte_offset: usize) {
        let local = name.local_name.as_str();
        let tdml_ns = is_tdml_ns(name.namespace.as_deref());

        if self.in_infoset {
            if self.infoset_elem_depth > 0 {
                self.infoset_elem_depth = self.infoset_elem_depth.saturating_sub(1);
                self.infoset_ns_stack.pop();
                if let Some(ref mut info_buf) = self.current_infoset_buf {
                    if let Some(ref p) = name.prefix {
                        info_buf.push_str(&format!("</{}:{}>", p, local));
                    } else {
                        info_buf.push_str(&format!("</{}>", local));
                    }
                }
            } else if matches!(local, "infoset" | "dfdlInfoset") && tdml_ns {
                self.in_infoset = false;
                self.infoset_ns_stack.clear();
                if let Some(info_text) = self.current_infoset_buf.take() {
                    if let Some(ref mut tc) = self.current_test_case {
                        tc.infoset_text = Some(info_text);
                    }
                }
            }
            return;
        }
        if self.current_schema_name.is_some() {
            match local {
                "schema" => {
                    if let Some(s_start) = self.explicit_schema_start.take() {
                        if let Some(gt) = self.xml[byte_offset..].find('>') {
                            let s_end = byte_offset.saturating_add(gt).saturating_add(1);
                            if let (Some(ref s_name), Some(full_schema)) =
                                (&self.current_schema_name, self.xml.get(s_start..s_end))
                            {
                                self.suite
                                    .embedded_schemas
                                    .push((s_name.clone(), full_schema.to_string()));
                                self.explicit_schema_extracted = true;
                            }
                        }
                    }
                }
                "defineSchema" if tdml_ns => self.finish_define_schema(byte_offset),
                _ => {}
            }
            return;
        }
        if !tdml_ns && self.current_config_name.is_some() {
            if local == "bind" {
                self.current_bind = None;
            } else {
                self.current_tunable = None;
            }
            return;
        }
        if !tdml_ns {
            return;
        }

        match local {
            "parserTestCase" | "unparserTestCase" => {
                if let Some(tc) = self.current_test_case.take() {
                    self.suite.test_cases.push(tc);
                }
            }
            "document" | "documentPart" => {
                self.flush_document_part(false, true, local == "documentPart");
            }
            "infoset" | "dfdlInfoset" => {
                self.in_infoset = false;
                if let Some(info_text) = self.current_infoset_buf.take() {
                    if let Some(ref mut tc) = self.current_test_case {
                        tc.infoset_text = Some(info_text);
                    }
                }
            }
            "validationErrors" => self.in_validation_errors = false,
            "warnings" => self.in_warnings = false,
            "warning" => {
                if let Some(warn_text) = self.current_warning_buf.take() {
                    if let Some(ref mut tc) = self.current_test_case {
                        tc.expected_warnings.push(warn_text.trim().to_string());
                    }
                }
            }
            "error" | "errors" => {
                if let Some(err_text) = self.current_error_buf.take() {
                    if let Some(ref mut tc) = self.current_test_case {
                        if self.in_validation_errors {
                            tc.expected_validation_errors
                                .push(err_text.trim().to_string());
                        } else {
                            tc.expected_errors.push(err_text.trim().to_string());
                        }
                    }
                }
            }
            "bind" => self.current_bind = None,
            "defineConfig" => self.current_config_name = None,
            _ => self.current_tunable = None,
        }
    }

    fn finish_define_schema(&mut self, inner_end: usize) {
        let custom_tns = self.current_schema_target_namespace.take();
        if self.explicit_schema_extracted {
            self.current_schema_name = None;
            return;
        }
        let Some((s_name, inner_start)) = self
            .current_schema_name
            .take()
            .zip(self.define_schema_inner_start.take())
        else {
            return;
        };
        let Some(inner_slice) = self.xml.get(inner_start..inner_end) else {
            return;
        };
        let form_default = self
            .current_schema_element_form_default
            .as_deref()
            .unwrap_or("qualified");
        let has_custom_tns = custom_tns.is_some();
        let target_ns = custom_tns.unwrap_or_else(|| String::from("http://example.com"));
        let mut esc_target_ns = String::new();
        push_xml_escaped_attr(&mut esc_target_ns, &target_ns);
        let mut extra_ns = String::new();
        for (prefix, uri) in self
            .current_schema_namespaces
            .iter()
            .chain(self.suite.test_suite_namespaces.iter())
        {
            if !prefix.is_empty()
                && !matches!(
                    prefix.as_str(),
                    "xs" | "xsd" | "dfdl" | "ex" | "tns" | "tdml" | "dfdlx" | "daf" | "xml"
                        | "xmlns"
                )
                && !extra_ns.contains(&format!(" xmlns:{}=", prefix))
            {
                extra_ns.push_str(&format!(" xmlns:{}=\"", prefix));
                push_xml_escaped_attr(&mut extra_ns, uri);
                extra_ns.push('"');
            }
        }
        let schema_explicit_default_ns = self
            .current_schema_namespaces
            .iter()
            .find(|(p, uri)| p.is_empty() && !uri.is_empty())
            .map(|(_, uri)| uri.clone());
        self.current_schema_namespaces.clear();
        let suite_default_ns = self
            .suite
            .test_suite_namespaces
            .iter()
            .find(|(p, uri)| {
                p.is_empty()
                    && !uri.is_empty()
                    && uri != "http://www.ibm.com/xmlns/dfdl/testData"
            })
            .map(|(_, uri)| uri.as_str());
        let default_ns = if let Some(ref uri) = schema_explicit_default_ns {
            let mut buf = String::from(" xmlns=\"");
            push_xml_escaped_attr(&mut buf, uri);
            buf.push('"');
            buf
        } else if !self.current_schema_use_default_namespace {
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
        let decoded_inner = decode_pass1_attr_ws_char_refs(inner_slice);
        let wrapped = format!(
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:dfdl=\"http://www.ogf.org/dfdl/dfdl-1.0/\" xmlns:ex=\"http://example.com\" xmlns:tns=\"{}\" xmlns:tdml=\"http://www.ibm.com/xmlns/dfdl/testData\" xmlns:dfdlx=\"urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext\" xmlns:daf=\"urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext\"{}{} targetNamespace=\"{}\" elementFormDefault=\"{}\">{}</xs:schema>",
            tns_decl, default_ns, extra_ns, esc_target_ns, form_default, decoded_inner
        );
        self.suite.embedded_schemas.push((s_name, wrapped));
    }
}

impl TdmlTestSuite {
    /// Parses a TDML XML document string into a [`TdmlTestSuite`].
    pub fn parse_xml(xml: &str) -> DFDLResult<Self> {
        let mut state = TdmlParserState::new(xml);
        let mut reader = XmlReader::new(xml);

        while let Some(event) = reader.next_event()? {
            match event {
                XmlEvent::StartElement {
                    name,
                    attributes,
                    location,
                } => state.handle_start_element(&reader, &name, &attributes, location.byte_offset),
                XmlEvent::Text { ref content, .. } => state.handle_text(content, false),
                XmlEvent::CData { content, .. } => state.handle_text(content.as_ref(), true),
                XmlEvent::EndElement { name, location } => {
                    state.handle_end_element(&name, location.byte_offset);
                }
                _ => {}
            }
        }

        Ok(state.suite)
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


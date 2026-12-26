//! TDML XML suite parser, encoding autodetector, and external file resolution helpers.
//!
//! # Architecture
//!
//! Implements `TdmlTestSuite::parse_xml`, which drives a streaming `XmlReader` over a `.tdml`
//! suite document using `TdmlParserState`. Extracted artifacts feed directly into sibling
//! `tdml` submodules:
//! - Embedded `<tdml:defineSchema>` blocks are unwrapped or synthesized into standalone
//!   `<xs:schema>` documents for `schema_resolver` and `dfdl_schema`.
//! - `<tdml:defineConfig>` blocks populate compiler tunables and external DFDL variable bindings.
//! - `<tdml:parserTestCase>` and `<tdml:unparserTestCase>` cases capture document parts,
//!   reconstructed infoset XML, and expected error/validation/warning match patterns.
//! - External schema, data, and infoset paths are resolved against ancestor resource trees via
//!   `resolve_external_file_data` and `resolve_external_file_string`.
//!
//! # Key Invariants
//!
//! - **Two-pass XML fidelity**: Pass 1 (`XmlReader` over the `.tdml` file) reconstructs
//!   `<tdml:infoset>` XML and `<tdml:defineSchema>` bodies so that Pass 2 re-parsing
//!   (`tdml::infoset` or `dfdl_schema`) observes identical character data, whitespace
//!   character references (`&#x09;`, `&#x0A;`, `&#x0D;`), and in-scope namespace bindings
//!   as standalone XML files.
//! - **Namespace tolerance**: Both the legacy IBM TDML namespace
//!   (`http://www.ibm.com/xmlns/dfdl/testData`) and the Apache Daffodil TDML namespace
//!   (`http://daffodil.apache.org/tdml`), as well as unprefixed elements in suite scope, are
//!   accepted as TDML control tags via `is_tdml_ns`.
//! - **Encoding autodetection**: External XML files support UTF-8 (with or without BOM),
//!   UTF-16 BE/LE (with or without BOM), and a lossy UTF-8 fallback per XML 1.0 Appendix F.
//!
//! # Embedded Schema & Infoset Synthesis
//!
//! ```text
//! .tdml XML stream (XmlReader)
//!   ├── <tdml:defineSchema>
//!   │     ├── contains explicit <xs:schema> -> slice verbatim by byte offset
//!   │     └── implicit schema body          -> decode_pass1_attr_ws_char_refs() + wrap <xs:schema>
//!   ├── <tdml:defineConfig>               -> configs & external_variable_bindings
//!   └── <tdml:parserTestCase> / <tdml:unparserTestCase>
//!         ├── <tdml:document> / <tdml:documentPart> -> sequential TdmlDocumentPart list
//!         ├── <tdml:infoset>                        -> standalone XML w/ differential xmlns
//!         └── <tdml:errors> / <validationErrors> / <warnings> -> match mode + fragments
//! ```
//!
//! # External Resource Resolution
//!
//! `resolve_external_file_data` and `resolve_external_file_string` bridge Daffodil classpath-style
//! references (such as `/org/apache/daffodil/section00/...`) to local workspace layouts by
//! stripping leading `/` and `org/apache/daffodil/` prefixes, climbing ancestors from `base_dir`
//! up to `dfdl_schemas/` or `daffodil/` boundaries, and probing Maven/SBT resource roots
//! (`src/test/resources`, `src/main/resources`, `src`, `resources`) plus `data/` and `infosets/`
//! subdirectories.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dfdl_core::error::DFDLResult;
use dfdl_xml::{Attribute, XmlEvent, XmlQName, XmlReader};

use super::{TdmlDocumentPart, TdmlMatchMode, TdmlTestCase, TdmlTestCaseKind, TdmlTestSuite};

/// Appends XML-escaped character data to `buf` for Pass-2 infoset re-parsing.
///
/// Escapes `&`, `<`, `>`, and raw `\r` (`&#xD;`). Escaping `\r` is required because
/// XML 1.0 §2.11 end-of-line normalization collapses raw `\r` and `\r\n` into `\n` during
/// Pass-2 parsing; emitting `&#xD;` preserves literal carriage returns decoded from Pass-1
/// character references or CDATA blocks inside `<tdml:infoset>` elements. Literal `\n`
/// and `\t` are preserved verbatim by XML 1.0 in element character data and need no escaping.
///
/// # Arguments
///
/// * `buf` - Destination XML string buffer appended in place.
/// * `text` - Decoded character data slice from Pass-1 `XmlEvent::Text` or nested CDATA.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 2.4 Character Data and Markup, Section 2.11 End-of-Line Handling)
fn push_xml_escaped_text(buf: &mut String, text: &str) {
    for ch in text.chars() {
        // Escape XML markup delimiters and preserve literal CR across XML 1.0 EOL normalization.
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
///
/// In addition to `&`, `<`, `>`, and `"`, this encodes `\r`, `\n`, and `\t` as numeric
/// character references (`&#xD;`, `&#xA;`, `&#x9;`). Under XML 1.0 §3.3.3 attribute-value
/// normalization, literal whitespace characters are converted to spaces (`0x20`) unless
/// escaped as character references, so escaping ensures exact round-trip preservation
/// through Pass-2 parsing. Single quotes (`'`) need not be escaped because serialized
/// attributes are always delimited by double quotes (`"`).
///
/// # Arguments
///
/// * `buf` - Destination XML buffer positioned inside `"..."`.
/// * `text` - Decoded attribute value text to escape.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 3.3.3 Attribute-Value Normalization)
fn push_xml_escaped_attr(buf: &mut String, text: &str) {
    for ch in text.chars() {
        // Encode delimiter and whitespace characters so Pass-2 attribute normalization retains exact values.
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
///
/// Accepts the IBM DFDL TDML namespace (`http://www.ibm.com/xmlns/dfdl/testData`),
/// the Apache Daffodil TDML namespace (`http://daffodil.apache.org/tdml`), or `None`
/// for unprefixed elements without a default namespace binding.
///
/// # Arguments
///
/// * `ns` - Optional resolved XML namespace URI for an element or default namespace.
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[inline]
fn is_tdml_ns(ns: Option<&str>) -> bool {
    matches!(
        ns,
        Some("http://www.ibm.com/xmlns/dfdl/testData" | "http://daffodil.apache.org/tdml") | None
    )
}

/// Decodes Pass-1 XML whitespace numeric character references (`&#x09;`, `&#x0A;`, `&#x0D;`,
/// and decimal equivalents) inside `<tdml:defineSchema>` element attribute values.
///
/// When `<tdml:defineSchema>` is extracted as a raw XML substring from the `.tdml` source,
/// Pass-1 XML attribute-value normalization has not been applied to the slice. Daffodil's
/// DOM-based extractor parses the `.tdml` file first (which converts `&#x0A;` in attributes
/// into literal `\n`) and then re-parses the schema (where Pass-2 XML parsing normalizes
/// literal `\t`/`\n`/`\r` in attributes to space `0x20`). Decoding only `0x09`, `0x0A`, and
/// `0x0D` numeric character references inside quoted tag attributes reproduces that exact
/// two-pass normalization behavior while leaving comments, CDATA sections, processing
/// instructions, element text, and non-whitespace character references untouched.
///
/// # Arguments
///
/// * `slice` - Raw inner XML slice extracted from inside `<tdml:defineSchema>...</tdml:defineSchema>`.
///
/// # Returns
///
/// A `String` with whitespace numeric character references inside attribute values converted
/// to literal `\t`, `\n`, or `\r` characters.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Section 3.3.3 Attribute-Value Normalization)
fn decode_pass1_attr_ws_char_refs(slice: &str) -> String {
    // Fast path: avoid scanning or allocating a modified copy when no character references exist.
    if !slice.contains("&#") {
        return String::from(slice);
    }
    let bytes = slice.as_bytes();
    let mut out = String::with_capacity(slice.len());
    // Byte cursor into `slice`, guaranteed to sit on UTF-8 char boundaries.
    let mut i = 0usize;
    // Tracks whether the scanner is currently inside an XML `<...>` start/empty tag.
    let mut in_tag = false;
    // Active attribute quote delimiter (`b'"'` or `b'\''`) when inside an attribute value.
    let mut attr_quote: Option<u8> = None;
    while i < bytes.len() {
        let rest = slice.get(i..).unwrap_or_default();
        if !in_tag {
            // Outside tags: skip comments, CDATA sections, and processing instructions verbatim.
            if rest.starts_with("<!--") {
                // Copy XML comments verbatim up to `-->` so `&#...;` inside comments is untouched.
                if let Some(end) = rest.find("-->") {
                    let next = i.saturating_add(end).saturating_add(3);
                    out.push_str(slice.get(i..next).unwrap_or_default());
                    i = next;
                    continue;
                }
            } else if rest.starts_with("<![CDATA[") {
                // Copy CDATA sections verbatim up to `]]>` so literal references inside CDATA remain raw.
                if let Some(end) = rest.find("]]>") {
                    let next = i.saturating_add(end).saturating_add(3);
                    out.push_str(slice.get(i..next).unwrap_or_default());
                    i = next;
                    continue;
                }
            } else if rest.starts_with("<?") {
                // Copy processing instructions verbatim up to `?>`.
                if let Some(end) = rest.find("?>") {
                    let next = i.saturating_add(end).saturating_add(2);
                    out.push_str(slice.get(i..next).unwrap_or_default());
                    i = next;
                    continue;
                }
            } else if bytes.get(i) == Some(&b'<') {
                // Enter tag context to inspect attribute values.
                in_tag = true;
                out.push('<');
                i = i.saturating_add(1);
                continue;
            }
        } else if let Some(q) = attr_quote {
            // Inside a quoted attribute value: check for closing quote or `&#...;` whitespace reference.
            if bytes.get(i) == Some(&q) {
                // Matching closing quote ends the attribute value literal.
                attr_quote = None;
                out.push(q as char);
                i = i.saturating_add(1);
                continue;
            } else if rest.starts_with("&#") {
                // Scan until `;` to isolate the numeric character reference body.
                if let Some(semi) = rest.get(2..).and_then(|s| s.find(';')) {
                    // `semi` is relative to `rest[2..]`, so `2 + semi` points at the `;`.
                    let ref_body = rest.get(2..2usize.saturating_add(semi)).unwrap_or_default();
                    // Parse hexadecimal (`&#x...;` / `&#X...;`) or decimal (`&#...;`) code point.
                    let code = if let Some(hex) = ref_body.strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        ref_body.parse::<u32>().ok()
                    };
                    // Decode only XML whitespace code points (TAB, LF, CR); preserve all others.
                    if let Some(ch) = match code {
                        Some(0x09) => Some('\t'),
                        Some(0x0A) => Some('\n'),
                        Some(0x0D) => Some('\r'),
                        _ => None,
                    } {
                        // Emit decoded whitespace byte and skip past `"&#" + ref_body + ";"`.
                        out.push(ch);
                        i = i.saturating_add(3).saturating_add(semi);
                        continue;
                    }
                }
            }
        } else {
            // Inside a tag outside quotes: track closing `>` or opening attribute quotes.
            let b = bytes.get(i).copied().unwrap_or(0);
            if b == b'>' {
                // Exit tag context; subsequent text nodes are element character data.
                in_tag = false;
            } else if b == b'"' || b == b'\'' {
                // Record whichever quote character opened this attribute value.
                attr_quote = Some(b);
            }
        }
        // Advance by one full UTF-8 scalar value so multi-byte characters remain valid.
        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i = i.saturating_add(ch.len_utf8());
        } else {
            break;
        }
    }
    out
}

/// Decodes raw XML file bytes into a UTF-8 `String`, autodetecting encoding per XML 1.0 Appendix F.
///
/// Checks byte signatures in precedence order:
/// 1. UTF-8 with BOM (`EF BB BF`) — strips the 3-byte BOM and validates UTF-8.
/// 2. UTF-16 Big Endian with BOM (`FE FF`) — strips the 2-byte BOM and decodes BE code units.
/// 3. UTF-16 Little Endian with BOM (`FF FE`) — strips the 2-byte BOM and decodes LE code units.
/// 4. UTF-16 Big Endian without BOM (`00 3C 00 3F` or `00 3C`) — decodes BE code units.
/// 5. UTF-16 Little Endian without BOM (`3C 00 3F 00` or `3C 00`) — decodes LE code units.
/// 6. Fallback — decodes as UTF-8, falling back to `String::from_utf8_lossy` for legacy
///    single-byte encodings (e.g., ISO-8859-1) when non-UTF-8 bytes appear.
///
/// Any trailing odd byte in a UTF-16 stream is ignored by `chunks_exact(2)`.
///
/// # Arguments
///
/// * `bytes` - Raw XML document bytes read from disk or external TDML reference.
///
/// # Errors
///
/// Returns `std::io::ErrorKind::InvalidData` if a BOM-marked UTF-8 stream or any detected
/// UTF-16 stream contains invalid code unit sequences (e.g., unpaired surrogates).
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Appendix F: Autodetection of Character Encodings)
#[allow(clippy::chunks_exact_to_as_chunks)]
pub(super) fn decode_xml_bytes_to_string(bytes: &[u8]) -> std::io::Result<String> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        // UTF-8 with BOM: strip 3-byte signature and enforce strict UTF-8 validation.
        let payload = bytes.get(3..).unwrap_or(&[]);
        String::from_utf8(payload.to_vec())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        // UTF-16 Big Endian with BOM: strip 2-byte BOM and assemble big-endian 16-bit code units.
        let payload = bytes.get(2..).unwrap_or(&[]);
        let u16s: Vec<u16> = payload
            .chunks_exact(2)
            .filter_map(|chunk| match chunk {
                &[b0, b1] => Some(u16::from_be_bytes([b0, b1])),
                _ => None,
            })
            .collect();
        // Reject unpaired UTF-16 surrogates as `InvalidData`.
        String::from_utf16(&u16s)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        // UTF-16 Little Endian with BOM: strip 2-byte BOM and assemble little-endian 16-bit code units.
        let payload = bytes.get(2..).unwrap_or(&[]);
        let u16s: Vec<u16> = payload
            .chunks_exact(2)
            .filter_map(|chunk| match chunk {
                &[b0, b1] => Some(u16::from_le_bytes([b0, b1])),
                _ => None,
            })
            .collect();
        // Reject unpaired UTF-16 surrogates as `InvalidData`.
        String::from_utf16(&u16s)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    } else if bytes.starts_with(&[0x00, 0x3C, 0x00, 0x3F]) || bytes.starts_with(&[0x00, 0x3C]) {
        // UTF-16 Big Endian without BOM (detected via `<?` or `<` prefix): pair BE code units from offset 0.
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
        // UTF-16 Little Endian without BOM (detected via `<?` or `<` prefix): pair LE code units from offset 0.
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
        // UTF-8 or ASCII fallback; tolerate non-UTF-8 bytes via lossy replacement for legacy files.
        match String::from_utf8(bytes.to_vec()) {
            Ok(s) => Ok(s),
            Err(_) => Ok(String::from_utf8_lossy(bytes).into_owned()),
        }
    }
}

/// Reads an XML file from `path` and decodes its contents using `decode_xml_bytes_to_string`.
///
/// # Arguments
///
/// * `path` - Filesystem path to an external `.tdml`, `.dfdl.xsd`, or infoset `.xml` file.
///
/// # Errors
///
/// Propagates filesystem read errors from `std::fs::read` and encoding errors from
/// `decode_xml_bytes_to_string`.
pub(super) fn read_xml_file_to_string(path: &std::path::Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    decode_xml_bytes_to_string(&bytes)
}

/// Namespace stack entry pushed per nested infoset element: `(default_ns_uri, prefix_bindings)`.
///
/// Tracks the active non-TDML default namespace URI and in-scope `(prefix, uri)` bindings
/// so `handle_infoset_start` can emit minimal differential `xmlns` / `xmlns:prefix`
/// declarations on child elements when reconstructing standalone infoset XML.
type InfosetNsFrame = (Option<String>, Vec<(String, String)>);

/// Streaming parser state machine driving `TdmlTestSuite::parse_xml`.
///
/// Accumulates suite metadata, `<tdml:defineSchema>` definitions, `<tdml:defineConfig>`
/// tunables and external variable bindings, and `<tdml:parserTestCase>` /
/// `<tdml:unparserTestCase>` cases across `XmlEvent` callbacks from `XmlReader`.
///
/// Retains a borrow `'a` to the raw `.tdml` XML source so embedded `<tdml:defineSchema>`
/// and `<xs:schema>` blocks can be sliced directly by byte offset without re-serializing
/// unrelated schema markup.
struct TdmlParserState<'a> {
    /// Original `.tdml` XML source text used for zero-copy slicing of embedded schemas.
    xml: &'a str,
    /// Partially populated `TdmlTestSuite` returned once parsing reaches EOF.
    suite: TdmlTestSuite,
    /// Name of the active `<tdml:defineSchema name="...">` block, or `None` outside schema scope.
    current_schema_name: Option<String>,
    /// Byte offset in `xml` immediately following the opening `<tdml:defineSchema ...>` tag's `>`.
    define_schema_inner_start: Option<usize>,
    /// Byte offset in `xml` at the `<` of an explicit nested `<xs:schema>` inside `<defineSchema>`.
    explicit_schema_start: Option<usize>,
    /// Set to `true` if an explicit `<xs:schema>` was extracted, suppressing implicit schema wrapping.
    explicit_schema_extracted: bool,
    /// Suite-level `defaultImplementations` attribute filtering eligible test cases (e.g., `"daffodil"`).
    default_implementations: Option<String>,
    /// Suite-level `defaultRoundTrip` inherited by test cases omitting `roundTrip`.
    default_round_trip: Option<String>,
    /// Suite-level `defaultValidation` inherited by test cases omitting `validation`.
    default_validation: Option<String>,
    /// Suite-level `defaultIgnoreUnexpectedWarnings` flag (defaults to `true`).
    default_ignore_unexpected_warnings: bool,
    /// Suite-level `defaultIgnoreCase` flag for diagnostic matching (defaults to `true`).
    default_ignore_case: bool,
    /// Active test case being populated, or `None` outside a test case or when filtered out by `implementations`.
    current_test_case: Option<TdmlTestCase>,
    /// Active `<tdml:documentPart type="...">` kind (`"text"`, `"byte"`, `"hex"`, `"bits"`, `"file"`).
    current_part_type: Option<String>,
    /// Accumulated raw text payload for the active `<tdml:document>` or `<tdml:documentPart>`.
    current_part_buf: Option<String>,
    /// Reconstructed XML buffer for the active `<tdml:infoset>` / `<tdml:dfdlInfoset>`.
    current_infoset_buf: Option<String>,
    /// Accumulated diagnostic text for the active `<tdml:error>` element.
    current_error_buf: Option<String>,
    /// Accumulated diagnostic text for the active `<tdml:warning>` element.
    current_warning_buf: Option<String>,
    /// Bit order (`bitOrder`) active for the current document part, falling back to `current_doc_bit_order`.
    current_part_bit_order: Option<String>,
    /// Byte order (`byteOrder`) active for the current `<tdml:documentPart>`.
    current_part_byte_order: Option<String>,
    /// Character encoding (`encoding`) active for the current document part, falling back to `current_doc_encoding`.
    current_part_encoding: Option<String>,
    /// Document-level `encoding` attribute declared on `<tdml:document>`.
    current_doc_encoding: Option<String>,
    /// Document-level `bitOrder` attribute declared on `<tdml:document>`.
    current_doc_bit_order: Option<String>,
    /// Whether `replaceDFDLEntities="true"` is enabled on the current `<tdml:documentPart>`.
    current_part_replace_entities: bool,
    /// `true` while inside `<tdml:infoset>` or `<tdml:dfdlInfoset>` awaiting its matching end tag.
    in_infoset: bool,
    /// Current element nesting depth inside the infoset root (`0` directly under `<infoset>`/`<dfdlInfoset>`).
    infoset_elem_depth: usize,
    /// Stack of `(default_ns, prefix_bindings)` frames matching open elements inside `in_infoset`.
    infoset_ns_stack: Vec<InfosetNsFrame>,
    /// `true` while inside `<tdml:validationErrors>`, routing `<tdml:error>` items to `expected_validation_errors`.
    in_validation_errors: bool,
    /// `true` while inside `<tdml:warnings>`, tracking warning expectation scope.
    in_warnings: bool,
    /// Name of the active `<tdml:defineConfig name="...">` block, or `None` outside config scope.
    current_config_name: Option<String>,
    /// Local element name of the active tunable child inside `<tdml:defineConfig>`/`<tunables>`.
    current_tunable: Option<String>,
    /// Variable `name` attribute of the active `<bind name="...">` inside `<externalVariableBindings>`.
    current_bind: Option<String>,
    /// `elementFormDefault` declared on `<tdml:defineSchema>` (defaults to `"qualified"`).
    current_schema_element_form_default: Option<String>,
    /// Optional `targetNamespace` declared on `<tdml:defineSchema>`.
    current_schema_target_namespace: Option<String>,
    /// Whether an implicit `<tdml:defineSchema>` emits a default `xmlns="..."` (defaults to `true` unless `useDefaultNamespace="false"`).
    current_schema_use_default_namespace: bool,
    /// In-scope namespace `(prefix, uri)` bindings captured on `<tdml:defineSchema>`.
    current_schema_namespaces: Vec<(String, String)>,
}

impl<'a> TdmlParserState<'a> {
    /// Creates an initialized `TdmlParserState` borrowing `xml` with TDML suite defaults enabled.
    ///
    /// Defaults `default_ignore_unexpected_warnings` and `default_ignore_case` to `true`, and
    /// `current_schema_use_default_namespace` to `true`.
    ///
    /// # Arguments
    ///
    /// * `xml` - Full `.tdml` XML source text.
    fn new(xml: &'a str) -> Self {
        Self {
            xml,
            suite: TdmlTestSuite {
                // Per Apache Daffodil TDML defaults, unexpected warnings and ASCII case are ignored unless overridden.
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
            // Mirror suite defaults on `TdmlParserState` for per-test-case inheritance.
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
            // Implicit `<defineSchema>` inherits/synthesizes a default namespace unless disabled.
            current_schema_use_default_namespace: true,
            current_schema_namespaces: Vec::new(),
        }
    }

    /// Looks up an attribute value slice by `local_name`, ignoring namespace prefixes.
    ///
    /// # Arguments
    ///
    /// * `attributes` - Slice of attributes on the current XML start element.
    /// * `key` - Attribute local name to match.
    ///
    /// # Returns
    ///
    /// `Some(&str)` for the first matching attribute value, or `None` if absent.
    fn attr_val<'b>(attributes: &'b [Attribute<'_>], key: &str) -> Option<&'b str> {
        // Linear scan is sufficient because XML element attribute lists in TDML are small.
        attributes
            .iter()
            .find(|a| a.name.local_name == key)
            .map(|a| a.value.as_ref())
    }

    /// Parses the `match` attribute on `<tdml:errors>`, `<tdml:validationErrors>`, or `<tdml:warnings>`.
    ///
    /// Returns `TdmlMatchMode::Any` when `match="any"` (ASCII case-insensitive), and
    /// `TdmlMatchMode::All` otherwise (including when the attribute is omitted).
    ///
    /// # Arguments
    ///
    /// * `attributes` - Attributes on the diagnostic container start element.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn parse_match_mode(attributes: &[Attribute<'_>]) -> TdmlMatchMode {
        // Only `"any"` relaxes the default requirement that all expected diagnostics must match.
        if Self::attr_val(attributes, "match").is_some_and(|v| v.eq_ignore_ascii_case("any")) {
            TdmlMatchMode::Any
        } else {
            TdmlMatchMode::All
        }
    }

    /// Dispatches an `XmlEvent::StartElement` according to the active parser context.
    ///
    /// Priority order:
    /// 1. Inside `<tdml:infoset>`/`<tdml:dfdlInfoset>`: delegates every element to `handle_infoset_start`.
    /// 2. Inside `<tdml:defineSchema>`: ignores nested schema markup except recording the first
    ///    explicit `<xs:schema>` start byte offset.
    /// 3. Non-TDML child inside `<tdml:defineConfig>`: records `<bind name="...">` or tunable key.
    /// 4. TDML control elements (`testSuite`, `defineSchema`, `defineConfig`, test cases,
    ///    `document`/`documentPart`, `infoset`/`dfdlInfoset`, and diagnostic containers).
    ///
    /// # Arguments
    ///
    /// * `reader` - Streaming `XmlReader` used to query in-scope namespace bindings.
    /// * `name` - Qualified element name of the opening tag.
    /// * `attributes` - Attributes declared on the opening tag.
    /// * `byte_offset` - 0-based byte offset of `<` in `self.xml`.
    fn handle_start_element(
        &mut self,
        reader: &XmlReader<'_>,
        name: &XmlQName,
        attributes: &[Attribute<'_>],
        byte_offset: usize,
    ) {
        let local = name.local_name.as_str();
        let tdml_ns = is_tdml_ns(name.namespace.as_deref());

        // Inside infoset capture, all nested tags belong to the reconstructed XML infoset.
        if self.in_infoset {
            self.handle_infoset_start(reader, name, attributes, tdml_ns);
            return;
        }
        // Inside `<defineSchema>`, preserve raw XML except noting an explicit `<xs:schema>` start.
        if self.current_schema_name.is_some() {
            if local == "schema" && self.explicit_schema_start.is_none() {
                self.explicit_schema_start = Some(byte_offset);
            }
            return;
        }
        // Non-TDML children inside `<defineConfig>` represent Daffodil tunables or variable bindings.
        if !tdml_ns && self.current_config_name.is_some() {
            if local == "bind" {
                // `<daf:bind name="varName">value</daf:bind>` inside `<externalVariableBindings>`.
                self.current_bind = Self::attr_val(attributes, "name").map(String::from);
            } else if local != "externalVariableBindings" && local != "tunables" {
                // Leaf tunable element (e.g., `<daf:parseUnparsePolicy>`); container wrappers are skipped.
                self.current_tunable = Some(local.to_string());
            }
            return;
        }
        // Ignore unrecognized non-TDML metadata tags (e.g., documentation or annotations).
        if !tdml_ns {
            return;
        }

        match local {
            // Capture suite-level defaults and namespace bindings from `<tdml:testSuite>`.
            "testSuite" => self.start_test_suite(reader, attributes),
            // Record `<tdml:defineSchema>` attributes and inner byte offset for verbatim/wrapped extraction.
            "defineSchema" => self.start_define_schema(reader, attributes, byte_offset),
            "schema" => {
                // Defensive fallback if a TDML-scoped `schema` tag ever appears while `current_schema_name` is active.
                if self.current_schema_name.is_some() && self.explicit_schema_start.is_none() {
                    self.explicit_schema_start = Some(byte_offset);
                }
            }
            "defineConfig" => {
                // Register a named configuration block so child tunables append to its entry.
                self.current_config_name = Self::attr_val(attributes, "name").map(String::from);
                if let Some(ref n) = self.current_config_name {
                    self.suite.configs.push((n.clone(), Vec::new()));
                }
            }
            // Container wrapper inside `<defineConfig>`; leaf children supply individual tunable entries.
            "tunables" => {}
            // Begin a parser or unparser test case unless excluded by `implementations`.
            "parserTestCase" | "unparserTestCase" => self.start_test_case(local, attributes),
            // Begin a `<tdml:document>` container or `<tdml:documentPart>` payload segment.
            "document" | "documentPart" => self.start_document_or_part(local, attributes),
            "infoset" | "dfdlInfoset" => {
                // Enter infoset capture mode and reset element/namespace tracking stacks.
                self.in_infoset = true;
                self.infoset_elem_depth = 0;
                self.infoset_ns_stack.clear();
                // Honor `type="file"` when the infoset payload is stored in an external XML file.
                if attributes
                    .iter()
                    .any(|a| a.name.local_name == "type" && a.value == "file")
                {
                    if let Some(ref mut tc) = self.current_test_case {
                        tc.infoset_is_file = true;
                    }
                }
                // Lazily allocate the infoset buffer so empty `<infoset/>` tags produce `Some("")`.
                if self.current_infoset_buf.is_none() {
                    self.current_infoset_buf = Some(String::new());
                }
            }
            "errors" => {
                // Configure match semantics (`All` vs `Any`) for parse/unparse error expectations.
                if let Some(ref mut tc) = self.current_test_case {
                    tc.errors_match = Self::parse_match_mode(attributes);
                }
            }
            "validationErrors" => {
                // Route nested `<error>` elements to `expected_validation_errors` until `</validationErrors>`.
                self.in_validation_errors = true;
                if let Some(ref mut tc) = self.current_test_case {
                    tc.validation_errors_match = Self::parse_match_mode(attributes);
                }
            }
            "warnings" => {
                // Track `<warnings>` container and configure its match mode (`All` vs `Any`).
                self.in_warnings = true;
                if let Some(ref mut tc) = self.current_test_case {
                    tc.warnings_match = Self::parse_match_mode(attributes);
                }
            }
            "error" => {
                // Begin buffering an individual `<tdml:error>` expectation string.
                self.current_error_buf = Some(String::new());
            }
            "warning" => {
                // Acknowledge `in_warnings` state and begin buffering an expected `<tdml:warning>` string.
                let _ = self.in_warnings;
                self.current_warning_buf = Some(String::new());
            }
            _ => {
                // Unprefixed `<bind>` or tunable elements inside `<defineConfig>` fall into TDML default namespace.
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

    /// Reconstructs an opening element tag inside `<tdml:infoset>` / `<tdml:dfdlInfoset>`.
    ///
    /// Handles optional `<tdml:dfdlInfoset>` wrapper nesting at `infoset_elem_depth == 0`
    /// without emitting a wrapper element. For actual infoset elements:
    /// - Emits the prefixed or unprefixed tag name and XML-escaped attributes.
    /// - On the root infoset element (first `<` written to `current_infoset_buf`), synthesizes
    ///   inherited non-TDML default `xmlns` and all in-scope `xmlns:prefix` bindings not
    ///   already declared on the element.
    /// - On descendant elements, emits only differential `xmlns` (including `xmlns=""` undeclaration)
    ///   and `xmlns:prefix` bindings that changed relative to the parent frame on `infoset_ns_stack`.
    ///
    /// # Arguments
    ///
    /// * `reader` - Streaming `XmlReader` providing `resolve_default_ns` and `in_scope_namespace_bindings`.
    /// * `name` - Qualified name of the infoset element.
    /// * `attributes` - Attributes on the infoset element.
    /// * `tdml_ns` - Whether the element resolved to a TDML namespace.
    fn handle_infoset_start(
        &mut self,
        reader: &XmlReader<'_>,
        name: &XmlQName,
        attributes: &[Attribute<'_>],
        tdml_ns: bool,
    ) {
        let local = name.local_name.as_str();
        // Skip the nested `<tdml:dfdlInfoset>` wrapper inside `<tdml:infoset>` while honoring `type="file"`.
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
        // Suppress TDML suite namespaces from being treated as the infoset's default namespace.
        let curr_default_ns = reader
            .resolve_default_ns()
            .filter(|ns| !is_tdml_ns(Some(*ns)))
            .map(String::from);
        let curr_bindings = reader.in_scope_namespace_bindings();
        if let Some(ref mut info_buf) = self.current_infoset_buf {
            // Detect the infoset root element by checking whether any `<` tag has been emitted yet.
            let is_first_elem = !info_buf.contains('<');
            // Preserve the element's original prefix if present.
            if let Some(ref p) = name.prefix {
                info_buf.push_str(&format!("<{}:{}", p, local));
            } else {
                info_buf.push_str(&format!("<{}", local));
            }
            // Serialize explicit attributes first and note whether `xmlns="..."` is already present.
            let mut has_default_ns = false;
            for attr in attributes {
                if attr.name.prefix.is_none() && attr.name.local_name == "xmlns" {
                    // Explicit default namespace declaration already appears in `attributes`; skip synthesizing a duplicate.
                    has_default_ns = true;
                }
                if let Some(ref ap) = attr.name.prefix {
                    info_buf.push_str(&format!(" {}:{}", ap, attr.name.local_name));
                } else {
                    info_buf.push_str(&format!(" {}", attr.name.local_name));
                }
                // Quote and escape attribute values so whitespace/quotes survive Pass-2 XML parsing.
                info_buf.push_str("=\"");
                push_xml_escaped_attr(info_buf, &attr.value);
                info_buf.push('"');
            }
            if is_first_elem {
                // Root infoset element inherits suite/document namespace bindings for standalone Pass-2 parsing.
                if !has_default_ns {
                    if let Some(ref default_ns) = curr_default_ns {
                        info_buf.push_str(" xmlns=\"");
                        push_xml_escaped_attr(info_buf, default_ns);
                        info_buf.push('"');
                    }
                }
                // Materialize every in-scope `xmlns:prefix` binding not already written in `attributes`.
                for (pref, uri) in &curr_bindings {
                    // Skip empty prefix (handled above via `curr_default_ns`) and already-declared prefixes.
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
            } else if let Some((parent_default_ns, parent_bindings)) = self.infoset_ns_stack.last()
            {
                // Descendant elements emit only differential default-NS changes (including undeclaration) and new prefix bindings.
                if !has_default_ns && curr_default_ns != *parent_default_ns {
                    match curr_default_ns {
                        Some(ref default_ns) => {
                            info_buf.push_str(" xmlns=\"");
                            push_xml_escaped_attr(info_buf, default_ns);
                            info_buf.push('"');
                        }
                        // Explicitly undeclare inherited default namespace when entering an unnamespaced scope.
                        None => info_buf.push_str(" xmlns=\"\""),
                    }
                }
                // Emit prefix bindings that were added or rebound to a different URI compared to the parent frame.
                for (pref, uri) in &curr_bindings {
                    // Compare against the parent stack frame to avoid redundant `xmlns:prefix` clutter.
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
        // Push the current element's resolved namespace frame for child comparison.
        self.infoset_ns_stack.push((curr_default_ns, curr_bindings));
    }

    /// Populates suite-level metadata and defaults from `<tdml:testSuite>` attributes.
    ///
    /// Captures `suiteName`, `defaultImplementations`, `defaultConfig`, `defaultRoundTrip`,
    /// `defaultValidation`, `defaultIgnoreUnexpectedWarnings` (`"true"`), `defaultIgnoreCase`
    /// (`"true"` or `"1"`), and all in-scope namespace bindings declared on `<tdml:testSuite>`.
    ///
    /// # Arguments
    ///
    /// * `reader` - Streaming `XmlReader` for capturing suite-level namespace bindings.
    /// * `attributes` - Attributes declared on `<tdml:testSuite>`.
    fn start_test_suite(&mut self, reader: &XmlReader<'_>, attributes: &[Attribute<'_>]) {
        for attr in attributes {
            match attr.name.local_name {
                "suiteName" => self.suite.suite_name = attr.value.to_string(),
                "defaultImplementations" => {
                    // Record suite-wide implementation allowlist (e.g., `"daffodil ibm"`).
                    self.default_implementations = Some(attr.value.to_string());
                }
                "defaultConfig" => self.suite.default_config = Some(attr.value.to_string()),
                "defaultRoundTrip" => {
                    // Store both on parser state (for per-case fallback) and on `TdmlTestSuite`.
                    let val = attr.value.to_string();
                    self.default_round_trip = Some(val.clone());
                    self.suite.default_round_trip = Some(val);
                }
                "defaultValidation" => {
                    // Store both on parser state (for per-case fallback) and on `TdmlTestSuite`.
                    let val = attr.value.to_string();
                    self.default_validation = Some(val.clone());
                    self.suite.default_validation = Some(val);
                }
                "defaultIgnoreUnexpectedWarnings" => {
                    // Only exact `"true"` enables warning suppression per TDML XML schema convention.
                    let val = attr.value == "true";
                    self.default_ignore_unexpected_warnings = val;
                    self.suite.default_ignore_unexpected_warnings = val;
                }
                "defaultIgnoreCase" => {
                    // Accept both XML Schema `xs:boolean` lexical forms (`"true"` and `"1"`).
                    let val = matches!(attr.value.as_ref(), "true" | "1");
                    self.default_ignore_case = val;
                    self.suite.default_ignore_case = val;
                }
                _ => {}
            }
        }
        // Snapshot suite-level namespace bindings for fallback schema synthesis in `finish_define_schema`.
        self.suite.test_suite_namespaces = reader.in_scope_namespace_bindings();
    }

    /// Initializes state for an embedded `<tdml:defineSchema>` block.
    ///
    /// Extracts `targetNamespace`, `useDefaultNamespace` (defaults to `true` unless `"false"`),
    /// `elementFormDefault` (defaults to `"qualified"`), `name`, and in-scope namespace
    /// bindings, and records `define_schema_inner_start` right after the opening tag's `>` in
    /// `self.xml`.
    ///
    /// # Arguments
    ///
    /// * `reader` - Streaming `XmlReader` providing in-scope namespaces at `<tdml:defineSchema>`.
    /// * `attributes` - Attributes declared on `<tdml:defineSchema>`.
    /// * `byte_offset` - 0-based byte offset of `<` of `<tdml:defineSchema>` in `self.xml`.
    fn start_define_schema(
        &mut self,
        reader: &XmlReader<'_>,
        attributes: &[Attribute<'_>],
        byte_offset: usize,
    ) {
        // Capture optional schema metadata attributes declared on `<tdml:defineSchema>`.
        self.current_schema_target_namespace =
            Self::attr_val(attributes, "targetNamespace").map(String::from);
        // TDML defaults `useDefaultNamespace` to `true` unless explicitly set to `"false"`.
        self.current_schema_use_default_namespace =
            Self::attr_val(attributes, "useDefaultNamespace").is_none_or(|v| v != "false");
        // TDML schemas default `elementFormDefault` to `"qualified"` if omitted.
        self.current_schema_element_form_default = Some(
            Self::attr_val(attributes, "elementFormDefault")
                .unwrap_or("qualified")
                .to_string(),
        );
        self.current_schema_name = Self::attr_val(attributes, "name").map(String::from);
        // Snapshot in-scope namespaces at `<defineSchema>` so `finish_define_schema` can forward them.
        self.current_schema_namespaces = reader.in_scope_namespace_bindings();
        // Reset explicit `<xs:schema>` tracking for this schema definition block.
        self.explicit_schema_start = None;
        self.explicit_schema_extracted = false;
        // Locate the closing `>` of `<tdml:defineSchema ...>` to bound the raw inner schema body.
        if let Some(gt) = self.xml[byte_offset..].find('>') {
            self.define_schema_inner_start = Some(byte_offset.saturating_add(gt).saturating_add(1));
        }
    }

    /// Initializes `current_test_case` for a `<tdml:parserTestCase>` or `<tdml:unparserTestCase>`.
    ///
    /// Checks `implementations` (falling back to `default_implementations`): if present and
    /// `"daffodil"` is not among the whitespace-separated tokens (ASCII case-insensitive),
    /// `current_test_case` is set to `None` so the test case is skipped. Otherwise applies
    /// suite-level defaults for `ignoreUnexpectedWarnings`, `ignoreCase`, `validation`, and
    /// `roundTrip`.
    ///
    /// # Arguments
    ///
    /// * `local` - Element local name (`"parserTestCase"` or `"unparserTestCase"`).
    /// * `attributes` - Attributes declared on the test case element.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn start_test_case(&mut self, local: &str, attributes: &[Attribute<'_>]) {
        // Filter out test cases restricted solely to non-Daffodil implementations (e.g., `implementations="ibm"`).
        let implementations = Self::attr_val(attributes, "implementations")
            .map(String::from)
            .or_else(|| self.default_implementations.clone());
        if let Some(ref impl_str) = implementations {
            if !impl_str
                .split_whitespace()
                .any(|s| s.eq_ignore_ascii_case("daffodil"))
            {
                // Leave `current_test_case` as `None` so subsequent child events are ignored until the next case.
                self.current_test_case = None;
                return;
            }
        }

        // Distinguish `<tdml:parserTestCase>` from `<tdml:unparserTestCase>`.
        let kind = if local == "parserTestCase" {
            TdmlTestCaseKind::Parser
        } else {
            TdmlTestCaseKind::Unparser
        };
        // Resolve per-case warning and case-sensitivity flags, inheriting suite-level defaults when omitted.
        let ignore_unexpected_warnings = Self::attr_val(attributes, "ignoreUnexpectedWarnings")
            .map_or(self.default_ignore_unexpected_warnings, |v| v == "true");
        let ignore_case = Self::attr_val(attributes, "ignoreCase")
            .map_or(self.default_ignore_case, |v| matches!(v, "true" | "1"));

        // Initialize the active test case with default `All` match modes and inherited suite settings.
        self.current_test_case = Some(TdmlTestCase {
            // Fall back to `"unnamed"` if the test case element omits `name`.
            name: Self::attr_val(attributes, "name")
                .unwrap_or("unnamed")
                .to_string(),
            kind,
            // Optional root element local name, namespace URI, and schema reference (`model`).
            root: Self::attr_val(attributes, "root").map(String::from),
            root_ns: Self::attr_val(attributes, "rootNS").map(String::from),
            model: Self::attr_val(attributes, "model").map(String::from),
            document_parts: Vec::new(),
            infoset_text: None,
            infoset_is_file: false,
            // Diagnostic expectation lists default to `All` match mode until overridden on container tags.
            expected_errors: Vec::new(),
            errors_match: TdmlMatchMode::All,
            expected_validation_errors: Vec::new(),
            validation_errors_match: TdmlMatchMode::All,
            expected_warnings: Vec::new(),
            warnings_match: TdmlMatchMode::All,
            ignore_case,
            ignore_unexpected_warnings,
            // Inherit suite-level `defaultValidation` when `validation` is absent on the test case.
            validation: Self::attr_val(attributes, "validation")
                .map(String::from)
                .or_else(|| self.default_validation.clone()),
            config: Self::attr_val(attributes, "config").map(String::from),
            // Populated later if `<tdml:document bitOrder="...">` is encountered inside the test case.
            document_bit_order: None,
            // Inherit suite-level `defaultRoundTrip` when `roundTrip` is absent on the test case.
            round_trip: Self::attr_val(attributes, "roundTrip")
                .map(String::from)
                .or_else(|| self.default_round_trip.clone()),
        });
    }

    /// Flushes any buffered document or document-part content into `current_test_case.document_parts`.
    ///
    /// Consumes `current_part_type`, `current_part_buf`, `current_part_bit_order`,
    /// `current_part_byte_order`, and `current_part_encoding`. If `current_part_bit_order`
    /// is `None`, inherits `current_doc_bit_order`.
    ///
    /// # Arguments
    ///
    /// * `require_trimmed_non_empty` - When `true` (used when transitioning from `<tdml:document>`
    ///   indentation text into a child `<tdml:documentPart>`), drops whitespace-only buffers.
    /// * `reset_entities` - When `true` (on `</tdml:document>` or `</tdml:documentPart>` end tags),
    ///   resets `current_part_replace_entities` back to `false`.
    /// * `force_if_empty` - When `true` (specifically on `</tdml:documentPart>`), pushes an empty
    ///   `TdmlDocumentPart` so explicit empty `<tdml:documentPart type="text"/>` elements are preserved.
    fn flush_document_part(
        &mut self,
        require_trimmed_non_empty: bool,
        reset_entities: bool,
        force_if_empty: bool,
    ) {
        let Some((p_type, p_buf)) = self
            .current_part_type
            .take()
            .zip(self.current_part_buf.take())
        else {
            // Nothing buffered (e.g., `</document>` after all child `<documentPart>`s already flushed).
            return;
        };
        // Inherit enclosing `<tdml:document bitOrder="...">` if the part omitted `bitOrder`.
        let b_ord = self
            .current_part_bit_order
            .take()
            .or_else(|| self.current_doc_bit_order.clone());
        // Consume per-part byte order, encoding, and entity-replacement flags.
        let by_ord = self.current_part_byte_order.take();
        let enc = self.current_part_encoding.take();
        let r_ent = self.current_part_replace_entities;
        // Clear `replaceDFDLEntities` only when closing a part/document, not on child-start pre-flush.
        if reset_entities {
            self.current_part_replace_entities = false;
        }
        // Apply whitespace/emptiness filter depending on whether this flush comes from a child transition or end tag.
        let should_push = if require_trimmed_non_empty {
            // Discard indentation whitespace between `<document>` and its first `<documentPart>`.
            !p_buf.trim().is_empty()
        } else {
            // On end tag, keep non-empty content (even whitespace) or explicit empty `<documentPart/>`.
            !p_buf.is_empty() || force_if_empty
        };
        if should_push {
            // Append the finalized part to the active test case (no-op if test case was filtered out).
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

    /// Initializes buffering for `<tdml:document>` or `<tdml:documentPart>`.
    ///
    /// For `<tdml:document>`, stores document-level `encoding` and `bitOrder` defaults on both
    /// `self` and `current_test_case.document_bit_order`, and prepares an implicit `"text"` buffer
    /// in case character data appears directly inside `<tdml:document>`. For `<tdml:documentPart>`,
    /// flushes any preceding non-whitespace buffer first (`require_trimmed_non_empty = true`) so
    /// indentation between `<documentPart>` siblings is discarded.
    ///
    /// # Arguments
    ///
    /// * `local` - Element local name (`"document"` or `"documentPart"`).
    /// * `attributes` - Attributes declared on the element (`type`, `bitOrder`, `byteOrder`,
    ///   `encoding`, `replaceDFDLEntities`).
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn start_document_or_part(&mut self, local: &str, attributes: &[Attribute<'_>]) {
        if local == "document" {
            // Capture document-level encoding and bitOrder defaults inherited by child `<documentPart>` elements.
            self.current_doc_encoding = Self::attr_val(attributes, "encoding").map(String::from);
            self.current_doc_bit_order = Self::attr_val(attributes, "bitOrder").map(String::from);
            if let Some(ref mut tc) = self.current_test_case {
                tc.document_bit_order = self.current_doc_bit_order.clone();
            }
        } else if local == "documentPart" {
            // Flush any direct `<document>` text before starting a child `<documentPart>`, ignoring whitespace formatting.
            self.flush_document_part(true, false, false);
        }
        // Default `type` is `"text"` per TDML specification when omitted on `<document>` or `<documentPart>`.
        let type_attr = Self::attr_val(attributes, "type")
            .unwrap_or("text")
            .to_string();
        // Part-level `bitOrder` and `encoding` override document-level defaults when specified.
        self.current_part_bit_order = Self::attr_val(attributes, "bitOrder")
            .map(String::from)
            .or_else(|| self.current_doc_bit_order.clone());
        self.current_part_byte_order = Self::attr_val(attributes, "byteOrder").map(String::from);
        self.current_part_encoding = Self::attr_val(attributes, "encoding")
            .map(String::from)
            .or_else(|| self.current_doc_encoding.clone());
        // Only exact `"true"` enables `%NL;`/`%SP;`/`%#rXX;` DFDL entity expansion on text parts.
        self.current_part_replace_entities =
            Self::attr_val(attributes, "replaceDFDLEntities").is_some_and(|v| v == "true");
        // Open the raw content buffer for subsequent Text/CData events.
        self.current_part_type = Some(type_attr);
        self.current_part_buf = Some(String::new());
    }

    /// Routes `XmlEvent::Text` and `XmlEvent::CData` content into the active parser buffer.
    ///
    /// Dispatch priority:
    /// 1. `current_bind` inside `<defineConfig>`: records trimmed `(var_name, value)` under
    ///    `suite.external_variable_bindings` for `current_config_name`.
    /// 2. `current_tunable` inside `<defineConfig>`: records trimmed `(tunable_name, value)`
    ///    on the active `suite.configs` entry.
    /// 3. `current_part_buf`: appends raw document payload verbatim (preserving significant spaces/EOLs).
    /// 4. `in_infoset`: appends top-level CDATA (`infoset_elem_depth == 0`) verbatim as raw XML,
    ///    and escapes element character data / nested CDATA via `push_xml_escaped_text`.
    /// 5. `current_error_buf` / `current_warning_buf`: appends expected diagnostic fragments.
    ///
    /// # Arguments
    ///
    /// * `content` - Decoded text or CDATA slice from `XmlReader`.
    /// * `is_cdata` - `true` for `XmlEvent::CData`, `false` for `XmlEvent::Text`.
    fn handle_text(&mut self, content: &str, is_cdata: bool) {
        if let Some(ref bind_name) = self.current_bind {
            if let Some(ref cfg_name) = self.current_config_name {
                // Append variable binding to an existing config entry or create a new one.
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
            // Append trimmed tunable value to the most recently opened `<defineConfig>` entry.
            if let Some(cfg) = self.suite.configs.last_mut() {
                cfg.1.push((tunable.clone(), content.trim().to_string()));
            }
        } else if let Some(ref mut part_buf) = self.current_part_buf {
            // Preserve document part text verbatim (leading/trailing spaces and newlines may be significant data).
            part_buf.push_str(content);
        } else if self.in_infoset {
            if let Some(ref mut info_buf) = self.current_infoset_buf {
                if is_cdata && self.infoset_elem_depth == 0 {
                    // Top-level CDATA directly inside <tdml:infoset> holds raw XML markup.
                    info_buf.push_str(content);
                } else {
                    // Escape element character data (and nested element CDATA) so Pass-2 XML parsing is lossless.
                    push_xml_escaped_text(info_buf, content);
                }
            }
        } else if let Some(ref mut err_buf) = self.current_error_buf {
            // Buffer expected error text chunks across mixed text/entity events until `</error>`.
            err_buf.push_str(content);
        } else if let Some(ref mut warn_buf) = self.current_warning_buf {
            // Buffer expected warning text chunks until `</warning>`.
            warn_buf.push_str(content);
        }
    }

    /// Dispatches an `XmlEvent::EndElement` to close active infoset, schema, config, or test case scopes.
    ///
    /// Priority order mirrors `handle_start_element`:
    /// 1. Inside `in_infoset`: decrements `infoset_elem_depth` and pops `infoset_ns_stack` for
    ///    child infoset elements, or finalizes `tc.infoset_text` on `</infoset>` / `</dfdlInfoset>`.
    /// 2. Inside `current_schema_name`: slices explicit `<xs:schema>...</xs:schema>` verbatim
    ///    when closed, or calls `finish_define_schema` on `</tdml:defineSchema>`.
    /// 3. Non-TDML child inside `current_config_name`: clears `current_bind` or `current_tunable`.
    /// 4. TDML elements: commits completed test cases, flushes document parts, records trimmed
    ///    expected errors/validationErrors/warnings, and closes `defineConfig`.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name of the closing element.
    /// * `byte_offset` - 0-based byte offset of `</` (or `<` for self-closing tags) in `self.xml`.
    fn handle_end_element(&mut self, name: &XmlQName, byte_offset: usize) {
        let local = name.local_name.as_str();
        let tdml_ns = is_tdml_ns(name.namespace.as_deref());

        if self.in_infoset {
            if self.infoset_elem_depth > 0 {
                // Close an infoset element and pop its namespace frame.
                self.infoset_elem_depth = self.infoset_elem_depth.saturating_sub(1);
                self.infoset_ns_stack.pop();
                if let Some(ref mut info_buf) = self.current_infoset_buf {
                    // Emit matching prefixed or unprefixed XML closing tag.
                    if let Some(ref p) = name.prefix {
                        info_buf.push_str(&format!("</{}:{}>", p, local));
                    } else {
                        info_buf.push_str(&format!("</{}>", local));
                    }
                }
            } else if matches!(local, "infoset" | "dfdlInfoset") && tdml_ns {
                // Exit infoset capture and store the reconstructed XML string on the current test case.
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
                    // Extract explicit `<xs:schema>...</xs:schema>` verbatim up through its closing `>`.
                    if let Some(s_start) = self.explicit_schema_start.take() {
                        if let Some(gt) = self.xml[byte_offset..].find('>') {
                            let s_end = byte_offset.saturating_add(gt).saturating_add(1);
                            if let (Some(ref s_name), Some(full_schema)) =
                                (&self.current_schema_name, self.xml.get(s_start..s_end))
                            {
                                // Record explicit schema and mark `explicit_schema_extracted` so `</defineSchema>` skips wrapping.
                                self.suite
                                    .embedded_schemas
                                    .push((s_name.clone(), full_schema.to_string()));
                                self.explicit_schema_extracted = true;
                            }
                        }
                    }
                }
                // Synthesize an `<xs:schema>` wrapper if no explicit `<xs:schema>` was extracted.
                "defineSchema" if tdml_ns => self.finish_define_schema(byte_offset),
                _ => {}
            }
            return;
        }
        if !tdml_ns && self.current_config_name.is_some() {
            // Clear active binding/tunable name on closing `<daf:bind>` or tunable tag.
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
                // Commit the completed test case (skipped if `current_test_case` was `None`).
                if let Some(tc) = self.current_test_case.take() {
                    self.suite.test_cases.push(tc);
                }
            }
            "document" | "documentPart" => {
                // Preserve empty `<documentPart/>` elements (`force_if_empty = true`), but omit empty `<document>` wrapper text.
                self.flush_document_part(false, true, local == "documentPart");
            }
            "infoset" | "dfdlInfoset" => {
                // Defensive cleanup if an infoset end tag is reached after `in_infoset` was already cleared.
                self.in_infoset = false;
                if let Some(info_text) = self.current_infoset_buf.take() {
                    if let Some(ref mut tc) = self.current_test_case {
                        tc.infoset_text = Some(info_text);
                    }
                }
            }
            // Leave validation-error routing mode so subsequent `<error>` tags target `expected_errors`.
            "validationErrors" => self.in_validation_errors = false,
            // Leave warnings container scope.
            "warnings" => self.in_warnings = false,
            "warning" => {
                // Commit trimmed warning substring to `expected_warnings`.
                if let Some(warn_text) = self.current_warning_buf.take() {
                    if let Some(ref mut tc) = self.current_test_case {
                        tc.expected_warnings.push(warn_text.trim().to_string());
                    }
                }
            }
            "error" | "errors" => {
                // Route `<tdml:error>` (or shorthand `<tdml:errors>`) into `expected_validation_errors` when inside `<tdml:validationErrors>`.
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
            // Clear unprefixed `<bind>` state inside `<defineConfig>`.
            "bind" => self.current_bind = None,
            // Close the active `<tdml:defineConfig>` block.
            "defineConfig" => self.current_config_name = None,
            // Clear any unprefixed tunable element tracked inside `<defineConfig>`.
            _ => self.current_tunable = None,
        }
    }

    /// Finalizes an embedded `<tdml:defineSchema>` block when `</tdml:defineSchema>` closes.
    ///
    /// If an explicit `<xs:schema>` element was already extracted during the block, clears
    /// `current_schema_name` and returns without wrapping. Otherwise slices
    /// `self.xml[define_schema_inner_start..inner_end]`, normalizes Pass-1 attribute whitespace
    /// character references via `decode_pass1_attr_ws_char_refs`, and wraps the body in a
    /// synthetic `<xs:schema>` element carrying:
    /// - Standard XML Schema, DFDL (`dfdl`, `ex`, `tns`), TDML, and Daffodil (`dfdlx`, `daf`)
    ///   namespace declarations.
    /// - Any extra non-standard prefix bindings inherited from `<tdml:defineSchema>` or `<tdml:testSuite>`.
    /// - `targetNamespace` (defaulting to `"http://example.com"`), `elementFormDefault`
    ///   (defaulting to `"qualified"`), and default `xmlns` resolution respecting
    ///   `useDefaultNamespace="false"` and explicit schema/suite default namespaces.
    ///
    /// # Arguments
    ///
    /// * `inner_end` - 0-based byte offset of `</tdml:defineSchema>` in `self.xml`.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    fn finish_define_schema(&mut self, inner_end: usize) {
        let custom_tns = self.current_schema_target_namespace.take();
        // Skip synthetic `<xs:schema>` wrapping when the author provided an explicit `<xs:schema>` child.
        if self.explicit_schema_extracted {
            self.current_schema_name = None;
            return;
        }
        // Take both schema name and inner start offset; bail if either is missing (e.g., self-closing `<defineSchema/>`).
        let Some((s_name, inner_start)) = self
            .current_schema_name
            .take()
            .zip(self.define_schema_inner_start.take())
        else {
            return;
        };
        // Guard against inverted or out-of-bounds byte slices on malformed XML.
        let Some(inner_slice) = self.xml.get(inner_start..inner_end) else {
            return;
        };
        let form_default = self
            .current_schema_element_form_default
            .as_deref()
            .unwrap_or("qualified");
        let has_custom_tns = custom_tns.is_some();
        // TDML defaults `targetNamespace` to `http://example.com` when omitted on `<defineSchema>`.
        let target_ns = custom_tns.unwrap_or_else(|| String::from("http://example.com"));
        let mut esc_target_ns = String::new();
        push_xml_escaped_attr(&mut esc_target_ns, &target_ns);
        // Forward non-standard prefix bindings from `<defineSchema>` and `<testSuite>` into the wrapped schema.
        let mut extra_ns = String::new();
        for (prefix, uri) in self
            .current_schema_namespaces
            .iter()
            .chain(self.suite.test_suite_namespaces.iter())
        {
            // Skip standard prefixes already hard-coded on the synthetic `<xs:schema>` wrapper and deduplicate.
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
                && !extra_ns.contains(&format!(" xmlns:{}=", prefix))
            {
                extra_ns.push_str(&format!(" xmlns:{}=\"", prefix));
                push_xml_escaped_attr(&mut extra_ns, uri);
                extra_ns.push('"');
            }
        }
        // Check if `<tdml:defineSchema>` itself declared a non-empty default `xmlns="..."`.
        let schema_explicit_default_ns = self
            .current_schema_namespaces
            .iter()
            .find(|(p, uri)| p.is_empty() && !uri.is_empty())
            .map(|(_, uri)| uri.clone());
        self.current_schema_namespaces.clear();
        // Ignore the IBM TDML default namespace when looking for a suite-level default namespace to inherit.
        let suite_default_ns = self
            .suite
            .test_suite_namespaces
            .iter()
            .find(|(p, uri)| {
                p.is_empty() && !uri.is_empty() && uri != "http://www.ibm.com/xmlns/dfdl/testData"
            })
            .map(|(_, uri)| uri.as_str());
        // Precedence for default `xmlns`: explicit on `<defineSchema>` > suppressed if `useDefaultNamespace="false"` > custom `targetNamespace` > suite default > `http://example.com`.
        let default_ns = if let Some(ref uri) = schema_explicit_default_ns {
            // Preserve explicit `xmlns="..."` declared directly on `<tdml:defineSchema>`.
            let mut buf = String::from(" xmlns=\"");
            push_xml_escaped_attr(&mut buf, uri);
            buf.push('"');
            buf
        } else if !self.current_schema_use_default_namespace {
            // `useDefaultNamespace="false"` omits any default `xmlns` so unprefixed QNames stay unqualified.
            String::new()
        } else if has_custom_tns {
            // Bind default namespace to the schema's custom `targetNamespace`.
            format!(" xmlns=\"{}\"", esc_target_ns)
        } else if let Some(uri) = suite_default_ns {
            // Fall back to a non-TDML default namespace inherited from `<tdml:testSuite>`.
            let mut buf = String::from(" xmlns=\"");
            push_xml_escaped_attr(&mut buf, uri);
            buf.push('"');
            buf
        } else {
            // Final fallback matches TDML's default `http://example.com` namespace.
            String::from(" xmlns=\"http://example.com\"")
        };
        // Bind `tns` to the custom `targetNamespace` when present, or `http://example.com` by default.
        let tns_decl = if has_custom_tns {
            esc_target_ns.as_str()
        } else {
            "http://example.com"
        };
        // Normalize Pass-1 whitespace char refs in attributes so Pass-2 parsing matches standalone schemas.
        let decoded_inner =
            wrap_bare_top_level_dfdl_annotations(&decode_pass1_attr_ws_char_refs(inner_slice));
        // Assemble the self-contained `<xs:schema>` document with standard DFDL/XSD/Daffodil namespaces
        // (`xs`, `xsd`, `dfdl`, `ex`, `tns`, `tdml`, `dfdlx`, `daf`), resolved `xmlns`, and `extra_ns`.
        let wrapped = format!(
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" xmlns:dfdl=\"http://www.ogf.org/dfdl/dfdl-1.0/\" xmlns:ex=\"http://example.com\" xmlns:tns=\"{}\" xmlns:tdml=\"http://www.ibm.com/xmlns/dfdl/testData\" xmlns:dfdlx=\"urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext\" xmlns:daf=\"urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext\"{}{} targetNamespace=\"{}\" elementFormDefault=\"{}\">{}</xs:schema>",
            tns_decl, default_ns, extra_ns, esc_target_ns, form_default, decoded_inner
        );
        self.suite.embedded_schemas.push((s_name, wrapped));
    }
}

impl TdmlTestSuite {
    /// Parses a TDML XML document string into a [`TdmlTestSuite`].
    ///
    /// Streams XML events via `XmlReader` and drives `TdmlParserState` to extract suite
    /// defaults, `<tdml:defineSchema>` schemas, `<tdml:defineConfig>` tunables/bindings,
    /// and eligible `<tdml:parserTestCase>` / `<tdml:unparserTestCase>` definitions.
    ///
    /// # Arguments
    ///
    /// * `xml` - Complete UTF-8 TDML XML suite document text.
    ///
    /// # Returns
    ///
    /// A populated `TdmlTestSuite` ready for execution by `TdmlRunner`.
    ///
    /// # Errors
    ///
    /// Propagates XML well-formedness or tokenization errors returned by `XmlReader::next_event`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub fn parse_xml(xml: &str) -> DFDLResult<Self> {
        let mut state = TdmlParserState::new(xml);
        let mut reader = XmlReader::new(xml);

        // Stream XML events until EOF, ignoring comments and processing instructions outside schemas.
        while let Some(event) = reader
            .next_event()
            .map_err(dfdl_schema::xml_error_to_dfdl)?
        {
            match event {
                // Forward opening element along with its byte offset for `<defineSchema>` slicing.
                XmlEvent::StartElement {
                    name,
                    attributes,
                    location,
                } => state.handle_start_element(&reader, &name, &attributes, location.byte_offset),
                // Route decoded text content (`is_cdata = false`).
                XmlEvent::Text { ref content, .. } => state.handle_text(content, false),
                // Route CDATA section payload (`is_cdata = true`, significant for top-level infoset XML).
                XmlEvent::CData { content, .. } => state.handle_text(content.as_ref(), true),
                // Forward closing tag byte offset for `<xs:schema>` / `</defineSchema>` slice termination.
                XmlEvent::EndElement { name, location } => {
                    state.handle_end_element(&name, location.byte_offset);
                }
                // Ignore XML declaration, comments, and processing instructions outside raw schema slices.
                _ => {}
            }
        }

        Ok(state.suite)
    }
}

/// Resolves an external TDML file reference (schema, data file, or infoset file) to raw bytes.
///
/// Search order:
/// 1. If `rel` is an absolute path that exists on disk, read it directly.
/// 2. Strip any leading `/` (`trimmed`), strip an `org/apache/daffodil/` classpath prefix
///    (`stripped_daffodil`), and extract the trailing filename (`filename`).
/// 3. Walk ancestor directories from `base_dir` (stopping above `dfdl_schemas/` or at
///    `daffodil/`), queuing each ancestor and its `src/test/resources`, `src/main/resources`,
///    `src`, and `resources` subdirectories, followed by `tests/daffodil` and
///    `crates/dfdl-tests/tests/daffodil`.
/// 4. Under each queued search directory, probe `trimmed`, `stripped_daffodil`, `filename`,
///    `data/<filename>`, and `infosets/<filename>`.
/// 5. Finally attempt reading `trimmed` and `stripped_daffodil` relative to the current
///    working directory.
///
/// # Arguments
///
/// * `rel` - Relative path or Daffodil classpath resource path referenced by TDML (`model`,
///   `<tdml:documentPart type="file">`, or `<tdml:infoset type="file">`).
/// * `base_dir` - Optional directory containing the `.tdml` suite file.
///
/// # Returns
///
/// `Some(Vec<u8>)` with the file's raw bytes on the first matching candidate, or `None` if
/// no candidate exists or can be read.
pub(super) fn resolve_external_file_data(
    rel: &str,
    base_dir: Option<&std::path::Path>,
) -> Option<Vec<u8>> {
    // Fast path for explicit absolute filesystem paths.
    let p = std::path::Path::new(rel);
    if p.is_absolute() && p.exists() {
        return std::fs::read(p).ok();
    }
    // Normalize classpath-style leading `/` and `org/apache/daffodil/` prefix variants.
    let trimmed = rel.trim_start_matches('/');
    let stripped_daffodil = trimmed
        .strip_prefix("org/apache/daffodil/")
        .unwrap_or(trimmed);
    // Extract bare filename for `data/` and `infosets/` convention lookups.
    let filename = trimmed.rsplit('/').next().unwrap_or(trimmed);

    // Collect candidate root directories walking up from `base_dir` to suite/repo boundaries.
    let mut search_dirs = Vec::new();
    if let Some(dir) = base_dir {
        let mut curr = Some(dir);
        while let Some(d) = curr {
            // Queue the directory itself along with standard Maven/SBT/Daffodil resource roots.
            search_dirs.push(d.to_path_buf());
            search_dirs.push(d.join("src/test/resources"));
            search_dirs.push(d.join("src/main/resources"));
            search_dirs.push(d.join("src"));
            search_dirs.push(d.join("resources"));
            // Stop climbing once we reach the top of an external `dfdl_schemas` bundle or `daffodil` suite root.
            if let Some(parent) = d.parent() {
                // Avoid escaping a schema submodule under `dfdl_schemas/<repo>/` into unrelated repositories.
                if parent.file_name().and_then(|n| n.to_str()) == Some("dfdl_schemas") {
                    break;
                }
            }
            // Stop at the `daffodil/` root directory so relative lookups stay inside the conformance suite.
            if d.file_name().and_then(|n| n.to_str()) == Some("daffodil") {
                break;
            }
            // Advance to parent directory for the next ancestor search tier.
            curr = d.parent();
        }
    }
    // Append repository-level Daffodil fixture roots for both crate-root and workspace-root test runs.
    search_dirs.push(std::path::PathBuf::from("tests/daffodil"));
    search_dirs.push(std::path::PathBuf::from("crates/dfdl-tests/tests/daffodil"));

    // Probe candidate relative paths, filename fallbacks, and TDML `data/` / `infosets/` conventions.
    for d in &search_dirs {
        // Order candidates from most specific classpath-relative paths down to bare filename conventions.
        let cands = [
            // Full relative path (with leading `/` stripped).
            d.join(trimmed),
            // Classpath path with `org/apache/daffodil/` prefix stripped.
            d.join(stripped_daffodil),
            // Bare filename directly in the search root.
            d.join(filename),
            // Bare filename under `<root>/data/` (common TDML external document layout).
            d.join("data").join(filename),
            // Bare filename under `<root>/infosets/` (common TDML external infoset layout).
            d.join("infosets").join(filename),
        ];
        for cand in &cands {
            // Return the first readable existing candidate in priority order.
            if cand.exists() {
                if let Ok(bytes) = std::fs::read(cand) {
                    return Some(bytes);
                }
            }
        }
    }
    // Fall back to resolving `trimmed` and `stripped_daffodil` directly against the process working directory.
    if let Ok(bytes) = std::fs::read(trimmed) {
        return Some(bytes);
    }
    // Final fallback without the `org/apache/daffodil/` classpath prefix.
    std::fs::read(stripped_daffodil).ok()
}

/// Resolves an external TDML XML file reference and decodes it to a UTF-8 `String`.
///
/// First attempts resolution via `resolve_external_file_data` followed by encoding
/// autodetection via `decode_xml_bytes_to_string`; if that fails, falls back to
/// `read_xml_file_to_string` on `rel` directly.
///
/// # Arguments
///
/// * `rel` - Relative path or classpath resource path to an XML schema or infoset file.
/// * `base_dir` - Optional directory containing the `.tdml` suite file.
///
/// # Returns
///
/// `Some(String)` containing the decoded XML text, or `None` if the file could not be
/// located or decoded.
pub(super) fn resolve_external_file_string(
    rel: &str,
    base_dir: Option<&std::path::Path>,
) -> Option<String> {
    // Prefer search-directory resolution so relative paths honor `base_dir` before CWD fallback.
    if let Some(bytes) = resolve_external_file_data(rel, base_dir) {
        if let Ok(s) = decode_xml_bytes_to_string(&bytes) {
            return Some(s);
        }
    }
    // Direct path fallback (e.g., relative to current working directory).
    read_xml_file_to_string(std::path::Path::new(rel)).ok()
}

/// Wraps bare top-level `<dfdl:format>`, `<dfdl:defineFormat>`, `<dfdl:defineVariable>`, and
/// `<dfdl:defineEscapeScheme>` direct children inside `<tdml:defineSchema>` with standard
/// `<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">...</xs:appinfo></xs:annotation>`
/// so `TDML_STRICT_PROPS=1` measures genuine property conformance rather than TDML shorthand (`AUD-H18`).
fn wrap_bare_top_level_dfdl_annotations(inner: &str) -> String {
    let bytes = inner.as_bytes();
    let mut out = String::with_capacity(inner.len());
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut wrapping_tag: Option<&str> = None;

    let is_bare_dfdl_tag = |name: &str| {
        matches!(
            name,
            "dfdl:format" | "dfdl:defineFormat" | "dfdl:defineVariable" | "dfdl:defineEscapeScheme"
        )
    };

    while i < bytes.len() {
        let Some(rel_lt) = inner.get(i..).and_then(|s| s.find('<')) else {
            out.push_str(inner.get(i..).unwrap_or(""));
            break;
        };
        let lt = i.saturating_add(rel_lt);
        out.push_str(inner.get(i..lt).unwrap_or(""));
        let rest = inner.get(lt..).unwrap_or("");
        if rest.starts_with("<!--") {
            let end = rest
                .find("-->")
                .map(|p| lt.saturating_add(p).saturating_add(3))
                .unwrap_or(bytes.len());
            out.push_str(inner.get(lt..end).unwrap_or(""));
            i = end;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let end = rest
                .find("]]>")
                .map(|p| lt.saturating_add(p).saturating_add(3))
                .unwrap_or(bytes.len());
            out.push_str(inner.get(lt..end).unwrap_or(""));
            i = end;
            continue;
        }
        if rest.starts_with("<?") {
            let end = rest
                .find("?>")
                .map(|p| lt.saturating_add(p).saturating_add(2))
                .unwrap_or(bytes.len());
            out.push_str(inner.get(lt..end).unwrap_or(""));
            i = end;
            continue;
        }
        // Scan to matching '>' honoring quoted attribute values.
        let mut j = lt.saturating_add(1);
        let mut quote: Option<u8> = None;
        while j < bytes.len() {
            let Some(&b) = bytes.get(j) else {
                break;
            };
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None if b == b'>' => break,
                None => {}
            }
            j = j.saturating_add(1);
        }
        let end = j.saturating_add(1).min(bytes.len());
        let tag_slice = inner.get(lt..end).unwrap_or("");
        let is_close = tag_slice.starts_with("</");
        let is_self_close = !is_close && tag_slice.trim_end().ends_with("/>");
        let name_start = if is_close { 2 } else { 1 };
        let tag_name = tag_slice
            .get(name_start..)
            .unwrap_or("")
            .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .next()
            .unwrap_or("");

        if is_close {
            depth = depth.saturating_sub(1);
            out.push_str(tag_slice);
            if depth == 0 && wrapping_tag == Some(tag_name) {
                out.push_str("</xs:appinfo></xs:annotation>");
                wrapping_tag = None;
            }
        } else if depth == 0 && is_bare_dfdl_tag(tag_name) {
            out.push_str(r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">"#);
            out.push_str(tag_slice);
            if is_self_close {
                out.push_str("</xs:appinfo></xs:annotation>");
            } else {
                wrapping_tag = Some(tag_name);
                depth = depth.saturating_add(1);
            }
        } else {
            out.push_str(tag_slice);
            if !is_self_close {
                depth = depth.saturating_add(1);
            }
        }
        i = end;
    }
    out
}

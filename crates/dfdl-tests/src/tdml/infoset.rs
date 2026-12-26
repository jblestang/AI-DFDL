//! TDML expected infoset XML parsing and deep comparison logic.
//!
//! # Purpose
//! Parses XML infoset fixtures used by Test Data Markup Language (TDML) parser
//! and unparser test cases into `InfosetDocument` trees, captures optional
//! `xsi:type` metadata in a parallel `ExpectedTypeNode` tree, and compares
//! actual runtime infosets against expected XML infosets.
//!
//! # Architecture Role
//! Serves as the verification backend for `TdmlRunner` in `dfdl-tests`. It
//! bridges XML-serialized DFDL infoset fixtures (including Apache Daffodil
//! extensions such as `dfdlInfoset` wrappers, `stringAsXml` elements, and
//! `xs:anyURI` external binary payloads) with `dfdl_core::infoset` runtime
//! structures and `SemanticSchema` type/namespace metadata.
//!
//! # Key Invariants
//! - Hidden elements (`is_hidden == true`) and hidden schema model groups are
//!   ignored during infoset comparison and namespace discovery.
//! - Simple-type values follow DFDL/XSD comparison semantics: IEEE-754 float
//!   and double tolerances, canonical decimal normalization, calendar timezone
//!   and fractional-second normalization, and XML 1.0 PUA control-character
//!   remapping.
//! - Nilled elements (`xsi:nil="true"` or `ElementState::Nil`) must not contain
//!   non-whitespace character data or child elements.
//!
//! # XML-to-Infoset Mapping Rules
//! ```text
//! TDML Expected XML                    Parsed Representation
//! -----------------------------------  --------------------------------------------
//! <dfdlInfoset><root>...</root>...     Unwrapped to root `InfosetElement`
//! xsi:nil="true" | "1"                 `ElementState::Nil` + `nil_attribute = Some(true)`
//! xsi:type="xs:..."                    Stored in parallel `ExpectedTypeNode` tree
//! xsi:type="xs:anyURI"                 Resolved to `DfdlValue::HexBinary` if file exists
//! <e><stringAsXml><r/></stringAsXml>   Parsed from `DfdlValue::String` and compared as XML
//! ```
//!
//! # Value Equivalence Summary
//! - `xs:float` / `xs:double`: Case-sensitive `NaN`/`INF`/`+INF`/`-INF`, signed
//!   zero (unless `allow_unsigned_zero` is set), native precision equality, or
//!   <= 4 IEEE-754 ULPs tolerance (`AUD-010`).
//! - `xs:decimal` / `xs:integer` / `xs:nonNegativeInteger`: Canonicalized sign,
//!   leading integer zeros, and trailing fractional zeros per XSD 1.0 §3.2.3.2.
//! - `xs:dateTime`: `Z` normalized to `+00:00` with full XSD 1.0 sub-millisecond
//!   fractional precision preserved by default (trailing zeros trimmed). Optional
//!   3-digit millisecond truncation applies only when explicitly enabled for
//!   legacy Apache Daffodil `DAFFODIL-3086` compatibility.
//! - `xs:date` / `xs:time`: `Z` normalized to `+00:00` with exact fractional
//!   digits preserved (trailing fractional zeros stripped).
//! - `xs:string`: Raw vs XML-escaped PUA mapping (`U+E000..=U+E01F`, `U+F0FE`,
//!   `U+F0FF`) and XML 1.0 CRLF/CR-to-LF newline normalization.
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Infoset)
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (Element Information Items & PUA XML Mapping)
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Simple & Complex Elements)
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Simple Types)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Value Processing)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

use alloc::format;
use alloc::string::ToString;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::types::QName;
use dfdl_sir::semantic::{SemanticSchema, SemanticTermKind};
use dfdl_sir::types::NodeId;
use dfdl_xml::{XmlEvent, XmlReader};

use super::TdmlRunner;

/// Behavioral toggles controlling strictness during TDML infoset comparison.
///
/// Passed down recursively through `TdmlRunner::compare_infoset_elements_inner`
/// to accommodate test-suite edge cases involving root namespaces and signed
/// IEEE-754 zeros.
#[derive(Clone, Copy, Default)]
struct InfosetVerifyOptions {
    /// When `true`, skips namespace verification on the root infoset element.
    ///
    /// Used when a TDML test overrides or omits the expected root namespace.
    ignore_root_ns: bool,
    /// When `true`, treats `+0.0` and `-0.0` as equal in float/double checks.
    ///
    /// When `false` (default), sign bits on zero must match strictly.
    allow_unsigned_zero: bool,
    /// When `true`, truncates `xs:dateTime` fractional seconds to millisecond precision
    /// exclusively for `DAFFODIL-3086` cases (`AUD-010`). Defaults to `false` (exact).
    truncate_datetime_millis: bool,
}

/// Parallel tree of `xsi:type` expectations extracted from expected TDML XML.
///
/// Mirrors the element hierarchy of the parsed `InfosetDocument` so that child
/// nodes can be matched by positional index during comparison without storing
/// XML Schema type annotations directly inside `InfosetElement`.
#[derive(Clone)]
pub(super) struct ExpectedTypeNode {
    /// Explicit simple type parsed from an `xsi:type` attribute, if present
    /// and mapped to a `DfdlSimpleType` variant.
    pub(super) xsi_type: Option<DfdlSimpleType>,
    /// Ordered type expectation nodes corresponding 1:1 with parsed element
    /// children (including wrapped elements prior to `dfdlInfoset` unwrapping).
    pub(super) children: Vec<ExpectedTypeNode>,
}

/// Parses an `xsi:type` attribute value into a `DfdlSimpleType` and URI flag.
///
/// Strips any namespace prefix (e.g., `xs:int`, `xsd:string`) by splitting on
/// the rightmost `:` and matching the trimmed local type name against XSD
/// built-in simple types supported by DFDL.
///
/// # Arguments
/// * `type_attr` - Raw `xsi:type` attribute value string from the XML reader.
///
/// # Returns
/// A `(xsi_type, is_any_uri)` tuple:
/// - `xsi_type`: `Some(DfdlSimpleType)` for recognized primitive/derived DFDL
///   simple types, or `None` for `anyURI` or unrecognized/complex type names.
/// - `is_any_uri`: `true` exclusively when the local name is `"anyURI"`, which
///   TDML fixtures use to reference external binary payload files for
///   `xs:hexBinary` elements.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn parse_xsi_simple_type(type_attr: &str) -> (Option<DfdlSimpleType>, bool) {
    // Discard any namespace prefix (e.g. `xs:` or `xsd:`) and surrounding whitespace.
    let local = type_attr.trim().rsplit(':').next().unwrap_or("").trim();
    match local {
        // String and boolean XSD built-in simple types.
        "string" => (Some(DfdlSimpleType::String), false),
        "boolean" => (Some(DfdlSimpleType::Boolean), false),
        // Signed fixed-width integer types (8, 16, 32, and 64 bits).
        "byte" => (Some(DfdlSimpleType::Byte), false),
        "short" => (Some(DfdlSimpleType::Short), false),
        "int" => (Some(DfdlSimpleType::Int), false),
        "long" => (Some(DfdlSimpleType::Long), false),
        // Unsigned fixed-width integer types (8, 16, 32, and 64 bits).
        "unsignedByte" => (Some(DfdlSimpleType::UnsignedByte), false),
        "unsignedShort" => (Some(DfdlSimpleType::UnsignedShort), false),
        "unsignedInt" => (Some(DfdlSimpleType::UnsignedInt), false),
        "unsignedLong" => (Some(DfdlSimpleType::UnsignedLong), false),
        // Arbitrary-precision decimal and integer subtypes.
        "decimal" => (Some(DfdlSimpleType::Decimal), false),
        "integer" => (Some(DfdlSimpleType::Integer), false),
        "nonNegativeInteger" => (Some(DfdlSimpleType::NonNegativeInteger), false),
        // IEEE-754 binary floating-point types.
        "float" => (Some(DfdlSimpleType::Float), false),
        "double" => (Some(DfdlSimpleType::Double), false),
        // Opaque binary and ISO-8601 / XSD calendar types.
        "hexBinary" => (Some(DfdlSimpleType::HexBinary), false),
        "date" => (Some(DfdlSimpleType::Date), false),
        "time" => (Some(DfdlSimpleType::Time), false),
        "dateTime" => (Some(DfdlSimpleType::DateTime), false),
        // TDML represents external binary test data paths via `xsi:type="xs:anyURI"`.
        "anyURI" => (None, true),
        // Unknown or user-defined type names do not constrain `xsi:type` checks.
        _ => (None, false),
    }
}

/// Checks whether a parsed `DfdlValue` satisfies the expected TDML/schema simple type.
///
/// `DfdlValue::Decimal` backs `xs:decimal`, `xs:integer`, and `xs:nonNegativeInteger`,
/// so integer-backed schema expectations require integer lexical form (no decimal
/// point) and non-negativity (no leading `'-'`) for `xs:nonNegativeInteger`.
///
/// # Arguments
/// * `val` - Runtime value stored in the actual infoset element.
/// * `expected` - Expected `DfdlSimpleType` from `xsi:type` or the semantic schema.
///
/// # Returns
/// `true` if `val`'s runtime type directly matches `expected` or is a
/// decimal-backed value whose lexical representation satisfies the derived
/// integer subtype constraints.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn value_matches_expected_simple_type(val: &DfdlValue, expected: DfdlSimpleType) -> bool {
    // Fast path when the runtime variant tag equals the expected simple type.
    if val.simple_type() == expected {
        return true;
    }
    // `DfdlValue::Decimal` may hold integer or nonNegativeInteger values.
    match (val, expected) {
        (DfdlValue::Decimal(s), DfdlSimpleType::Integer) => !s.contains('.'),
        (DfdlValue::Decimal(s), DfdlSimpleType::NonNegativeInteger) => {
            !s.contains('.') && !s.starts_with('-')
        }
        _ => false,
    }
}

/// Checks whether the root start tag of an expected XML document explicitly
/// declares an empty default namespace (`xmlns=""` or `xmlns=''`).
///
/// TDML comparisons distinguish between an expected root element whose
/// namespace was omitted implicitly vs explicitly undeclared with `xmlns=""`.
///
/// # Arguments
/// * `xml` - Raw expected infoset XML document string.
///
/// # Returns
/// `true` if the first element start tag (after leading whitespace, XML
/// declarations/PIs, and XML comments) contains `xmlns=""` or `xmlns=''`;
/// `false` if malformed or absent.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
fn root_start_tag_has_empty_xmlns(xml: &str) -> bool {
    let mut s = xml.trim_start();
    // Skip any leading processing instructions (`<?...?>`) and comments (`<!--...-->`).
    loop {
        if let Some(rest) = s.strip_prefix("<?") {
            // Unclosed processing instruction means the XML prolog is malformed.
            let Some(end) = rest.find("?>") else {
                return false;
            };
            s = rest[end.saturating_add(2)..].trim_start();
        } else if let Some(rest) = s.strip_prefix("<!--") {
            // Unclosed XML comment before the root element cannot yield a valid start tag.
            let Some(end) = rest.find("-->") else {
                return false;
            };
            s = rest[end.saturating_add(3)..].trim_start();
        } else {
            break;
        }
    }
    // Locate the closing `>` of the root start tag and scan attributes for empty xmlns.
    let Some(gt) = s.find('>') else {
        return false;
    };
    let tag = &s[..gt];
    // Support both double-quoted and single-quoted empty XML namespace declarations.
    tag.contains("xmlns=\"\"") || tag.contains("xmlns=''")
}

/// Recursive context passed to `TdmlRunner::compare_infoset_elements_inner`.
struct CompareElementCtx<'a> {
    schema: Option<&'a SemanticSchema>,
    schema_cands: &'a [NodeId],
    check_namespaces: bool,
    is_root: bool,
    has_expected_root_ns: bool,
    expected_root_has_explicit_empty_xmlns: bool,
    expected_types: Option<&'a ExpectedTypeNode>,
    opts: InfosetVerifyOptions,
}

impl TdmlRunner {
    /// Verifies a parsed `InfosetDocument` against expected TDML XML without
    /// schema metadata or root-namespace constraints (unit-test convenience).
    ///
    /// Delegates to `verify_infoset_internal` with `schema = None` and
    /// `expected_root_ns = None`, relying on `infoset_has_any_namespace` to
    /// decide whether namespace checks apply.
    ///
    /// # Arguments
    /// * `doc` - Actual runtime `InfosetDocument` produced by parsing or unparsing.
    /// * `expected_xml` - Expected XML infoset fixture string.
    ///
    /// # Returns
    /// `true` if `doc` matches `expected_xml` structurally and by value under
    /// default verification options.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[cfg(test)]
    pub(super) fn verify_infoset(doc: &InfosetDocument, expected_xml: &str) -> bool {
        // Test-only shortcut without schema or explicit root namespace checks.
        Self::verify_infoset_internal(
            doc,
            expected_xml,
            None,
            None,
            InfosetVerifyOptions::default(),
        )
    }

    /// Test-only helper exercising the opt-in `xs:dateTime` millisecond truncation comparator.
    #[cfg(test)]
    pub(super) fn verify_infoset_truncating_datetime_millis(
        doc: &InfosetDocument,
        expected_xml: &str,
    ) -> bool {
        Self::verify_infoset_internal(
            doc,
            expected_xml,
            None,
            None,
            InfosetVerifyOptions {
                truncate_datetime_millis: true,
                ..Default::default()
            },
        )
    }

    /// Verifies a parsed `InfosetDocument` against expected TDML XML using the
    /// compiled `SemanticSchema` and optional required root namespace.
    ///
    /// # Arguments
    /// * `doc` - Actual runtime `InfosetDocument` to verify.
    /// * `expected_xml` - Expected XML infoset fixture string.
    /// * `schema` - Compiled `SemanticSchema` used to validate element types,
    ///   namespaces, and complex/simple content expectations.
    /// * `expected_root_ns` - Optional expected root element namespace URI.
    ///
    /// # Returns
    /// `true` if the root namespace, schema constraints, element structure, and
    /// values match under strict default options.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub(super) fn verify_infoset_with_schema(
        doc: &InfosetDocument,
        expected_xml: &str,
        schema: &SemanticSchema,
        expected_root_ns: Option<&str>,
    ) -> bool {
        // Strict schema-backed verification with default options.
        Self::verify_infoset_internal(
            doc,
            expected_xml,
            Some(schema),
            expected_root_ns,
            InfosetVerifyOptions::default(),
        )
    }

    /// Verifies an `InfosetDocument` against expected TDML XML using `schema`,
    /// ignoring any mismatch on the root element's namespace URI.
    ///
    /// # Arguments
    /// * `doc` - Actual runtime `InfosetDocument` to verify.
    /// * `expected_xml` - Expected XML infoset fixture string.
    /// * `schema` - Compiled `SemanticSchema` for child element resolution.
    /// * `expected_root_ns` - Root namespace metadata (ignored for root checks,
    ///   though `Some(_)` still enables child namespace checking).
    ///
    /// # Returns
    /// `true` if all elements and values match with `ignore_root_ns` enabled.
    ///
    /// # Normative References
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub(super) fn verify_infoset_with_schema_ignoring_root_ns(
        doc: &InfosetDocument,
        expected_xml: &str,
        schema: &SemanticSchema,
        expected_root_ns: Option<&str>,
    ) -> bool {
        // Disable root namespace enforcement while keeping child/type checks active.
        Self::verify_infoset_internal(
            doc,
            expected_xml,
            Some(schema),
            expected_root_ns,
            InfosetVerifyOptions {
                ignore_root_ns: true,
                allow_unsigned_zero: false,
                truncate_datetime_millis: false,
            },
        )
    }

    /// Verifies an `InfosetDocument` against expected TDML XML using `schema`,
    /// treating `+0.0` and `-0.0` as equivalent in floating-point comparisons.
    ///
    /// # Arguments
    /// * `doc` - Actual runtime `InfosetDocument` to verify.
    /// * `expected_xml` - Expected XML infoset fixture string.
    /// * `schema` - Compiled `SemanticSchema` for type/namespace validation.
    /// * `expected_root_ns` - Optional expected root element namespace URI.
    ///
    /// # Returns
    /// `true` if the infoset matches with `allow_unsigned_zero` enabled.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub(super) fn verify_infoset_with_schema_allowing_unsigned_zero(
        doc: &InfosetDocument,
        expected_xml: &str,
        schema: &SemanticSchema,
        expected_root_ns: Option<&str>,
    ) -> bool {
        // Relax IEEE-754 signed-zero parity for tests where TDML writes `0.0` for `-0.0`.
        Self::verify_infoset_internal(
            doc,
            expected_xml,
            Some(schema),
            expected_root_ns,
            InfosetVerifyOptions {
                ignore_root_ns: false,
                allow_unsigned_zero: true,
                truncate_datetime_millis: false,
            },
        )
    }

    /// Verifies an `InfosetDocument` against expected TDML XML using `schema`, truncating
    /// `xs:dateTime` fractional seconds to 3 digits strictly for `DAFFODIL-3086` tests.
    pub(super) fn verify_infoset_with_schema_truncating_datetime_millis(
        doc: &InfosetDocument,
        expected_xml: &str,
        schema: &SemanticSchema,
        expected_root_ns: Option<&str>,
    ) -> bool {
        Self::verify_infoset_internal(
            doc,
            expected_xml,
            Some(schema),
            expected_root_ns,
            InfosetVerifyOptions {
                ignore_root_ns: false,
                allow_unsigned_zero: false,
                truncate_datetime_millis: true,
            },
        )
    }

    /// Shared entry point for TDML infoset verification.
    ///
    /// Performs top-level preconditions (non-empty `expected_xml`, present
    /// `doc.root`, and optional root namespace check), parses `expected_xml`
    /// into an expected `InfosetDocument` plus `ExpectedTypeNode` tree, and
    /// invokes `compare_infoset_elements_inner` from the root element.
    ///
    /// # Arguments
    /// * `doc` - Actual runtime `InfosetDocument`.
    /// * `expected_xml` - Expected TDML infoset XML string.
    /// * `schema` - Optional compiled `SemanticSchema` for type and model-group checks.
    /// * `expected_root_ns` - Optional required root namespace URI.
    /// * `opts` - Verification flags (`ignore_root_ns`, `allow_unsigned_zero`).
    ///
    /// # Returns
    /// `true` if parsing `expected_xml` succeeds and the actual root matches the
    /// expected root recursively; `false` on empty XML, missing root, parse
    /// failure, or any structural/value/namespace mismatch.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    fn verify_infoset_internal(
        doc: &InfosetDocument,
        expected_xml: &str,
        schema: Option<&SemanticSchema>,
        expected_root_ns: Option<&str>,
        opts: InfosetVerifyOptions,
    ) -> bool {
        // Reject blank expected XML fixtures early.
        if expected_xml.trim().is_empty() {
            return false;
        }

        // An infoset without a root element cannot match any XML fixture.
        let Some(actual_root) = doc.root.as_ref() else {
            return false;
        };

        // Enforce expected root namespace upfront unless explicitly ignored.
        if !opts.ignore_root_ns {
            if let Some(req_ns) = expected_root_ns {
                let actual_ns = actual_root.name.namespace.as_ref().map(|n| n.as_str());
                if actual_ns != Some(req_ns) {
                    return false;
                }
            }
        }

        // Distinguish implicit no-namespace from explicit `xmlns=""` on the expected root.
        let expected_root_has_explicit_empty_xmlns = root_start_tag_has_empty_xmlns(expected_xml);
        // Parse expected XML into both a structural infoset and parallel `xsi:type` tree.
        if let Ok((expected_doc, expected_types)) = Self::parse_infoset_xml_with_types(expected_xml)
        {
            if let Some(ref expected_root) = expected_doc.root {
                // Enable namespace checks if a root namespace is expected or any visible
                // element in the expected tree carries a namespace URI.
                let check_namespaces =
                    expected_root_ns.is_some() || Self::infoset_has_any_namespace(expected_root);
                // Seed candidate schema terms with the compiled schema's root element ID.
                let root_cands = schema
                    .map(|s| alloc::vec![s.root_element_id()])
                    .unwrap_or_default();
                // Begin recursive root comparison (`is_root = true`).
                return Self::compare_infoset_elements_inner(
                    actual_root,
                    expected_root,
                    &CompareElementCtx {
                        schema,
                        schema_cands: &root_cands,
                        check_namespaces,
                        is_root: true,
                        has_expected_root_ns: expected_root_ns.is_some(),
                        expected_root_has_explicit_empty_xmlns,
                        expected_types: expected_types.as_ref(),
                        opts,
                    },
                );
            }
        }

        // Return `false` if XML parsing failed or yielded an empty document.
        false
    }

    /// Recursively checks whether `elem` or any visible (`!is_hidden`)
    /// descendant carries a non-`None` namespace URI.
    ///
    /// Used in schema-less comparisons to decide whether namespace equality
    /// should be enforced across the infoset tree.
    ///
    /// # Arguments
    /// * `elem` - Root of the `InfosetElement` subtree to inspect.
    ///
    /// # Returns
    /// `true` if `elem` or any non-hidden descendant has `name.namespace.is_some()`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    fn infoset_has_any_namespace(elem: &InfosetElement) -> bool {
        if elem.name.namespace.is_some() {
            return true;
        }
        // Hidden group elements are excluded from the visible infoset.
        elem.children.iter().any(|c| match c {
            InfosetNode::Element(e) if !e.is_hidden => Self::infoset_has_any_namespace(e),
            InfosetNode::Element(_) => false,
        })
    }

    /// Collects candidate schema element `NodeId`s within a model group matching
    /// `child_name`.
    ///
    /// Walks `Sequence`, `Choice`, and `GroupRef` terms recursively while
    /// skipping hidden terms (`term.framing.is_hidden`) and capping recursion
    /// at depth `64` to guard against cyclic schema references.
    ///
    /// # Arguments
    /// * `schema` - Compiled `SemanticSchema` containing term definitions.
    /// * `group_id` - Current `NodeId` (model group, group ref, or element) to inspect.
    /// * `child_name` - Runtime child `QName` (`local_name` + `namespace`) to match.
    /// * `out` - Output buffer receiving deduplicated matching element `NodeId`s.
    /// * `depth` - Current 0-based recursion depth; traversal stops when `depth > 64`.
    ///
    /// # Side Effects
    /// Appends each matching non-hidden element `NodeId` to `out` in schema
    /// traversal order without inserting duplicates.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    fn collect_child_term_candidates(
        schema: &SemanticSchema,
        group_id: NodeId,
        child_name: &QName,
        out: &mut Vec<NodeId>,
        depth: usize,
    ) {
        // Guard against cyclic or pathologically deep schema group nesting.
        if depth > 64 {
            return;
        }
        // Ignore missing/unresolved node IDs safely.
        let Some(term) = schema.semantic_term(group_id) else {
            return;
        };
        // Hidden groups do not project elements into the DFDL infoset.
        if term.framing.is_hidden {
            return;
        }
        match &term.kind {
            // Leaf element terms match when both local name and namespace equal `child_name`.
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
                // Deduplicate in case multiple schema paths reach the same element `NodeId`.
                if term.name.local_name == child_name.local_name
                    && term.name.namespace == child_name.namespace
                    && !out.contains(&term.id)
                {
                    out.push(term.id);
                }
            }
            // Traverse all sequence members because any non-hidden member may appear.
            SemanticTermKind::Sequence(seq) => {
                for m in &seq.members {
                    // Increment depth saturatingly to avoid overflow on extreme nesting.
                    Self::collect_child_term_candidates(
                        schema,
                        m.member_id,
                        child_name,
                        out,
                        depth.saturating_add(1),
                    );
                }
            }
            // Traverse all choice branches to gather every matching element candidate.
            SemanticTermKind::Choice(ch) => {
                for b in &ch.branches {
                    // Each choice branch starts its own sub-traversal at `depth + 1`.
                    Self::collect_child_term_candidates(
                        schema,
                        b.branch_id,
                        child_name,
                        out,
                        depth.saturating_add(1),
                    );
                }
            }
            // Follow group references transparently into the referenced model group.
            SemanticTermKind::GroupRef(gr) => {
                Self::collect_child_term_candidates(
                    schema,
                    gr.immediate_target,
                    child_name,
                    out,
                    depth.saturating_add(1),
                );
            }
        }
    }

    /// Canonicalizes a decimal string per XSD 1.0 §3.2.3.2 by normalizing sign,
    /// stripping leading integer zeros (preserving `"0"` before `.`), and
    /// trimming trailing fractional zeros.
    ///
    /// # Arguments
    /// * `s` - Lexical decimal string (e.g. `"+0012.3400"`, `"-0.00"`).
    ///
    /// # Returns
    /// Canonical lexical form (e.g. `"12.34"`, `"0"`, `"-5"`), omitting `.` when
    /// no non-zero fractional digits remain and omitting `-` for zero.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    fn canonical_decimal_str(s: &str) -> alloc::string::String {
        let trimmed = s.trim();
        // Extract optional sign prefix; `+` is omitted in canonical form.
        let (is_neg, body) = if let Some(rest) = trimmed.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = trimmed.strip_prefix('+') {
            (false, rest)
        } else {
            (false, trimmed)
        };
        // Split integer and fractional parts and normalize leading/trailing zeros.
        let (raw_int, raw_frac) = body.split_once('.').unwrap_or((body, ""));
        // Strip leading zeros from integer digits, defaulting empty (e.g. `.5` or `00`) to `"0"`.
        let int_trimmed = raw_int.trim_start_matches('0');
        let int_norm = if int_trimmed.is_empty() {
            "0"
        } else {
            int_trimmed
        };
        // Strip insignificant trailing zeros from fractional digits.
        let frac_norm = raw_frac.trim_end_matches('0');
        // Zero is always canonicalized without a negative sign or decimal point.
        if int_norm == "0" && frac_norm.is_empty() {
            return alloc::string::String::from("0");
        }
        // Reassemble signed canonical decimal, omitting `.` when fractional part is empty.
        let sign = if is_neg { "-" } else { "" };
        if frac_norm.is_empty() {
            alloc::format!("{sign}{int_norm}")
        } else {
            alloc::format!("{sign}{int_norm}.{frac_norm}")
        }
    }

    /// Normalizes a trailing `Z` UTC designator to `+00:00` and truncates sub-millisecond
    /// fractional second digits to millisecond precision per Apache Daffodil `DAFFODIL-3086`
    /// (`XMLGregorianCalendar` / `dateTimeIsSame`, verified by `datetimemicroseconds_01`/`02` and `datetimezeroMillis`).
    ///
    /// # Arguments
    /// * `s` - Lexical `xs:dateTime` string.
    ///
    /// # Returns
    /// Normalized `xs:dateTime` string with at most 3 fractional second digits and
    /// `+00:00` in place of trailing `Z`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    fn normalize_calendar_millis(s: &str) -> alloc::string::String {
        Self::normalize_calendar_impl(s, Some(3))
    }

    /// Normalizes a trailing `Z` UTC designator to `+00:00` and strips trailing fractional zeros
    /// without truncating sub-millisecond precision (used for `xs:date` and `xs:time`).
    ///
    /// # Arguments
    /// * `s` - Lexical `xs:date` or `xs:time` string.
    ///
    /// # Returns
    /// Normalized calendar string preserving all non-zero fractional digits.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    fn normalize_calendar_exact(s: &str) -> alloc::string::String {
        Self::normalize_calendar_impl(s, None)
    }

    /// Shared calendar normalization helper for `xs:date`, `xs:time`, and `xs:dateTime`.
    ///
    /// Converts trailing `Z` to `+00:00`, locates fractional second digits after
    /// `'T'` (or from index `0` for `xs:time`), optionally truncates to
    /// `max_frac_digits`, trims trailing `'0'` digits, and drops the `.` separator
    /// if no fractional digits remain.
    ///
    /// # Arguments
    /// * `s` - Raw calendar lexical string.
    /// * `max_frac_digits` - Optional maximum number of fractional-second digits
    ///   to keep (e.g. `Some(3)` for millisecond precision, `None` for exact).
    ///
    /// # Returns
    /// Canonicalized calendar lexical string for equality comparison.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    fn normalize_calendar_impl(s: &str, max_frac_digits: Option<usize>) -> alloc::string::String {
        let trimmed = s.trim();
        // Canonicalize UTC shorthand `Z` to explicit `+00:00` offset.
        let with_tz = if let Some(stem) = trimmed.strip_suffix('Z') {
            alloc::format!("{stem}+00:00")
        } else {
            trimmed.to_string()
        };
        // Search for fractional seconds starting after `'T'` (or index 0 for `xs:time`).
        let time_start = with_tz.find('T').map_or(0, |i| i.saturating_add(1));
        // If no `.` exists in the time portion, return the timezone-normalized string as-is.
        let Some(dot_rel) = with_tz.get(time_start..).and_then(|t| t.find('.')) else {
            return with_tz;
        };
        let dot_idx = time_start.saturating_add(dot_rel);
        let after_dot = with_tz.get(dot_idx.saturating_add(1)..).unwrap_or("");
        // Partition fractional digits from any trailing timezone suffix (`+HH:MM` / `-HH:MM`).
        let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        let frac = after_dot.get(..frac_len).unwrap_or("");
        let tz_tail = after_dot.get(frac_len..).unwrap_or("");
        // Optionally cap fractional digits (e.g., 3 for millis) and strip trailing zeros.
        let kept_frac = match max_frac_digits {
            Some(limit) => frac.get(..frac.len().min(limit)).unwrap_or(""),
            None => frac,
        };
        let frac_trimmed = kept_frac.trim_end_matches('0');
        // Slice prefix up to (excluding) the `.` separator.
        let prefix = with_tz.get(..dot_idx).unwrap_or("");
        // Omit the decimal point entirely when all fractional digits are zero/stripped.
        if frac_trimmed.is_empty() {
            alloc::format!("{prefix}{tz_tail}")
        } else {
            alloc::format!("{prefix}.{frac_trimmed}{tz_tail}")
        }
    }

    /// Compares an actual `f32`/`f64` runtime value (promoted to `f64`) against an
    /// expected XML lexical floating-point string with strict ULP tolerance (`<= 4` ULPs).
    ///
    /// Enforces case-sensitive XSD special literals (`"NaN"`, `"INF"`, `"+INF"`,
    /// `"-INF"`), rejects non-XSD spellings (`"nan"`, `"Infinity"`), checks
    /// signed zero unless `allow_unsigned_zero` is set, and compares finite
    /// same-sign values within `max_ulps` IEEE-754 Units in the Last Place (`AUD-010`).
    fn float_matches_expected(
        actual: f64,
        expected_str: &str,
        is_f32: bool,
        max_ulps: u64,
        allow_unsigned_zero: bool,
    ) -> bool {
        let trimmed = expected_str.trim();
        // XSD lexical space requires exact uppercase `NaN`, `INF`, `+INF`, `-INF`.
        // Unlike IEEE-754 `==`, TDML considers two `NaN` values equivalent.
        match trimmed {
            "NaN" => return actual.is_nan(),
            "INF" | "+INF" => return actual == f64::INFINITY,
            "-INF" => return actual == f64::NEG_INFINITY,
            _ => {}
        }
        // Reject Rust-accepted non-XSD spellings like `nan` or `Infinity` before `parse`.
        let lower = trimmed.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "nan" | "inf" | "+inf" | "-inf" | "infinity" | "+infinity" | "-infinity"
        ) {
            return false;
        }
        // Parse finite expected value at native precision (`f32` or `f64`).
        let Ok(e_f) = trimmed.parse::<f64>() else {
            return false;
        };
        // Enforce sign-bit parity on zero unless `allow_unsigned_zero` is enabled.
        if actual == 0.0 && e_f == 0.0 {
            return allow_unsigned_zero || actual.is_sign_negative() == e_f.is_sign_negative();
        }
        // Non-zero values never match zero.
        if actual == 0.0 || e_f == 0.0 {
            return false;
        }
        // Compare same-sign finite IEEE-754 bit representations within `max_ulps`.
        if is_f32 {
            if let Ok(e_f32) = trimmed.parse::<f32>() {
                let a_f32 = actual as f32;
                if a_f32 == e_f32 {
                    return true;
                }
                if a_f32.is_finite()
                    && e_f32.is_finite()
                    && a_f32.is_sign_negative() == e_f32.is_sign_negative()
                {
                    return u64::from(a_f32.to_bits().abs_diff(e_f32.to_bits())) <= max_ulps;
                }
            }
            false
        } else if actual == e_f {
            true
        } else if actual.is_finite()
            && e_f.is_finite()
            && actual.is_sign_negative() == e_f.is_sign_negative()
        {
            actual.to_bits().abs_diff(e_f.to_bits()) <= max_ulps
        } else {
            false
        }
    }

    /// Recursively compares two `InfosetElement` trees without schema context.
    ///
    /// Enables namespace checking automatically whenever `expected` or any of
    /// its visible descendants specifies a namespace URI.
    ///
    /// # Arguments
    /// * `actual` - Actual runtime `InfosetElement`.
    /// * `expected` - Expected `InfosetElement` parsed from TDML XML.
    ///
    /// # Returns
    /// `true` if `actual` and `expected` match across names, namespaces (when
    /// enabled), nil state, values, and visible children.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    pub(super) fn compare_infoset_elements(
        actual: &InfosetElement,
        expected: &InfosetElement,
    ) -> bool {
        // Infer namespace checking from whether `expected` declares any namespace.
        let check_namespaces = Self::infoset_has_any_namespace(expected);
        // Delegate to the full comparator without schema or root-xmlns metadata.
        Self::compare_infoset_elements_inner(
            actual,
            expected,
            &CompareElementCtx {
                schema: None,
                schema_cands: &[],
                check_namespaces,
                is_root: true,
                has_expected_root_ns: false,
                expected_root_has_explicit_empty_xmlns: false,
                expected_types: None,
                opts: InfosetVerifyOptions::default(),
            },
        )
    }

    /// Recursively compares an actual runtime `InfosetElement` against an
    /// expected TDML `InfosetElement` with optional schema and `xsi:type` checks.
    ///
    /// Performs comparison in the following order:
    /// 1. Local element name equality.
    /// 2. Namespace verification (schema-aware handling of implicit vs explicit
    ///    `xmlns=""` root namespaces, or strict equality in schema-less mode).
    /// 3. Optional `xsi:type` simple-type compatibility check via `expected_types`.
    /// 4. Nilness parity (`ElementState::Nil` or `nil_attribute == Some(true)`).
    /// 5. Schema term candidate matching (`schema_cands`) for namespace and
    ///    simple type compatibility, plus `schema_is_complex` determination.
    /// 6. Element state & value comparison (including float/double tolerances,
    ///    canonical decimals, PUA & newline normalization, `stringAsXml`,
    ///    calendar normalization, and empty-scalar vs complex-empty rules).
    /// 7. Recursive pairwise comparison of visible (`!is_hidden`) children.
    ///
    /// Set `TDML_DEBUG_COMPARE=1` in the environment to print detailed mismatch
    /// diagnostics to `stderr`.
    ///
    /// # Arguments
    /// * `actual` - Actual runtime `InfosetElement`.
    /// * `expected` - Expected `InfosetElement` parsed from TDML XML.
    /// * `schema` - Optional compiled `SemanticSchema`.
    /// * `schema_cands` - Candidate `NodeId`s in `schema` that could correspond
    ///   to `actual` at the current position.
    /// * `check_namespaces` - Enables namespace equality checks in schema-less mode.
    /// * `is_root` - `true` only for the top-level document element.
    /// * `has_expected_root_ns` - `true` when the TDML test explicitly declared an
    ///   expected root namespace.
    /// * `expected_root_has_explicit_empty_xmlns` - `true` when the expected XML
    ///   root start tag contains `xmlns=""` or `xmlns=''`.
    /// * `expected_types` - Optional `ExpectedTypeNode` subtree for `xsi:type`.
    /// * `opts` - Verification flags (`ignore_root_ns`, `allow_unsigned_zero`).
    ///
    /// # Returns
    /// `true` if `actual` and `expected` (and all visible descendants) are
    /// equivalent; `false` on the first mismatch.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
    /// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    fn compare_infoset_elements_inner(
        actual: &InfosetElement,
        expected: &InfosetElement,
        ctx: &CompareElementCtx<'_>,
    ) -> bool {
        let CompareElementCtx {
            schema,
            schema_cands,
            check_namespaces,
            is_root,
            has_expected_root_ns,
            expected_root_has_explicit_empty_xmlns,
            expected_types,
            opts,
        } = *ctx;
        let debug = std::env::var("TDML_DEBUG_COMPARE").is_ok();
        // Step 1: Element local names must always match exactly.
        if actual.name.local_name != expected.name.local_name {
            if debug {
                eprintln!(
                    "NAME MISMATCH: actual '{}' vs expected '{}'",
                    actual.name.local_name, expected.name.local_name
                );
            }
            return false;
        }

        // Step 2: Validate namespaces according to schema-aware or schema-less rules.
        if let Some(sch) = schema {
            // Honor `ignore_root_ns` only at the document root; descendants are still checked.
            let skip_this_ns = is_root && opts.ignore_root_ns;
            if !skip_this_ns {
                // Handle asymmetric namespace cases: TDML fixtures sometimes omit a
                // namespace on unqualified elements or rely on default-ns inheritance.
                let ns_ok = match (&actual.name.namespace, &expected.name.namespace) {
                    // Both elements have explicit namespaces: require exact URI equality.
                    (Some(a_ns), Some(e_ns)) => a_ns == e_ns,
                    // Both elements are in no namespace.
                    (None, None) => true,
                    // Actual has a namespace while expected omits one: permit only when
                    // the expected root neither declared a namespace nor explicitly
                    // undeclared `xmlns=""` (`AUD-H09`).
                    (Some(_), None) => {
                        !has_expected_root_ns && !expected_root_has_explicit_empty_xmlns
                    }
                    // Actual has no namespace while expected has one: allow only for
                    // unqualified local children inheriting the root's default namespace
                    // when no explicit root namespace was required by the TDML test.
                    (None, Some(e_ns)) => {
                        !is_root
                            && !has_expected_root_ns
                            && sch.root_term().and_then(|t| t.name.namespace.as_ref()) == Some(e_ns)
                    }
                };
                if !ns_ok {
                    if debug {
                        eprintln!(
                            "NAMESPACE MISMATCH on '{}': actual {:?} vs expected {:?}",
                            actual.name.local_name, actual.name.namespace, expected.name.namespace
                        );
                    }
                    return false;
                }
            }
        } else if check_namespaces && actual.name.namespace != expected.name.namespace {
            // In schema-less mode, enforce exact namespace parity whenever enabled.
            if debug {
                eprintln!(
                    "NAMESPACE MISMATCH on '{}': actual {:?} vs expected {:?}",
                    actual.name.local_name, actual.name.namespace, expected.name.namespace
                );
            }
            return false;
        }

        // Step 3: If the expected XML specified `xsi:type`, verify the runtime value's type.
        if let Some(exp_st) = expected_types.and_then(|t| t.xsi_type) {
            // Only value-bearing simple elements have a runtime `DfdlValue` to check.
            if let ElementState::Value(ref a_val) = actual.state {
                // Checks both exact `DfdlSimpleType` parity and decimal-backed integer subtypes.
                if !value_matches_expected_simple_type(a_val, exp_st) {
                    if debug {
                        eprintln!(
                            "XSI:TYPE MISMATCH on '{}': actual {:?} vs expected {:?}",
                            actual.name.local_name,
                            a_val.simple_type(),
                            exp_st
                        );
                    }
                    return false;
                }
            }
        }

        // Step 4: Both sides must agree on nil status (either via state or attribute).
        // Check both `ElementState::Nil` and `nil_attribute` because complex nilled
        // elements or partially constructed nodes may carry one or both indicators.
        let actual_is_nil = actual.state == ElementState::Nil || actual.nil_attribute == Some(true);
        let expected_is_nil =
            expected.state == ElementState::Nil || expected.nil_attribute == Some(true);
        if actual_is_nil != expected_is_nil {
            if debug {
                eprintln!(
                    "NIL MISMATCH: elem '{}' actual nil={} vs expected nil={}",
                    actual.name.local_name, actual_is_nil, expected_is_nil
                );
            }
            return false;
        }

        // Step 5: Confirm at least one schema candidate matches actual namespace and simple type.
        // Multiple candidates can arise from choices or overloaded local elements.
        if let Some(sch) = schema {
            let mut schema_matched = false;
            for &cid in schema_cands {
                if let Some(term) = sch.semantic_term(cid) {
                    // Only element terms (not model groups) can match an infoset element.
                    if term.is_element() {
                        // Candidate must match the actual element's namespace URI.
                        if term.name.namespace != actual.name.namespace {
                            continue;
                        }
                        // For simple values, confirm the candidate's schema simple type
                        // accepts the runtime `DfdlValue`. For nil elements, confirm the
                        // schema candidate is nillable (`AUD-H09`).
                        let val_ok = match actual.state {
                            ElementState::Value(ref a_val) => {
                                term.simple_type().is_some_and(|expected_st| {
                                    value_matches_expected_simple_type(a_val, expected_st)
                                })
                            }
                            ElementState::Nil => term.is_nillable(),
                            _ => true,
                        };
                        if val_ok {
                            schema_matched = true;
                            break;
                        }
                    }
                }
            }
            // Abort if no schema candidate matched both namespace and value simple type.
            if !schema_matched {
                if debug {
                    eprintln!(
                        "SCHEMA/TYPE/NS MISMATCH on '{}': actual ns={:?}, state={:?}",
                        actual.name.local_name, actual.name.namespace, actual.state
                    );
                }
                return false;
            }
        }

        // Determine whether any matching schema candidate is a complex element.
        // Used below to distinguish empty complex elements from empty simple scalars.
        let schema_is_complex = schema.is_some_and(|sch| {
            schema_cands.iter().any(|&cid| {
                sch.semantic_term(cid).is_some_and(|t| {
                    t.name.namespace == actual.name.namespace && t.complex_child_id().is_some()
                })
            })
        });

        // Step 6: Compare element states and simple/complex values.
        match (&actual.state, &expected.state) {
            (ElementState::Value(a_val), ElementState::Value(e_val)) => {
                let a_str = a_val.to_string();
                let e_str = e_val.to_string();
                // Fast path: identical lexical strings require no type-specific normalization.
                if a_str != e_str {
                    let matched = match a_val {
                        // Single-precision float: compare within 4 IEEE-754 ULPs (`AUD-010`).
                        DfdlValue::Float(af) => Self::float_matches_expected(
                            f64::from(*af),
                            &e_str,
                            true,
                            4,
                            opts.allow_unsigned_zero,
                        ),
                        // Double-precision float: compare within 4 IEEE-754 ULPs (`AUD-010`).
                        DfdlValue::Double(ad) => Self::float_matches_expected(
                            *ad,
                            &e_str,
                            false,
                            4,
                            opts.allow_unsigned_zero,
                        ),
                        // Decimals (including integer/nonNegativeInteger) compare canonically.
                        DfdlValue::Decimal(_) => {
                            Self::canonical_decimal_str(&a_str)
                                == Self::canonical_decimal_str(&e_str)
                        }
                        DfdlValue::String(_) => {
                            // First try DFDL's full PUA remapping for XML-illegal control characters.
                            let pua = dfdl_core::util::remap_raw_chars_to_pua(&a_str);
                            if pua == e_str {
                                true
                            } else {
                                // Also support XML 1.0 PUA mapping for C0 controls (except TAB/LF/CR)
                                // and non-characters U+FFFE/U+FFFF.
                                let xml10_pua = |s: &str| -> String {
                                    s.chars()
                                        .map(|c| {
                                            let u = c as u32;
                                            // Map XML-forbidden C0 controls `[0x00, 0x1F]` (except
                                            // TAB `0x09`, LF `0x0A`, CR `0x0D`) into `U+E000..=U+E01F`.
                                            if u <= 0x1F && u != 0x09 && u != 0x0A && u != 0x0D {
                                                char::from_u32(u.saturating_add(0xE000))
                                                    .unwrap_or(c)
                                            } else if u == 0xFFFE {
                                                // Map non-character `U+FFFE` per DFDL §4.1.2.1.
                                                '\u{F0FE}'
                                            } else if u == 0xFFFF {
                                                // Map non-character `U+FFFF` per DFDL §4.1.2.1.
                                                '\u{F0FF}'
                                            } else {
                                                c
                                            }
                                        })
                                        .collect()
                                };
                                if xml10_pua(&a_str) == e_str {
                                    true
                                } else if e_str.contains('\n')
                                    && !e_str.contains('\r')
                                    && !e_str.contains('\u{E00D}')
                                {
                                    // XML 1.0 parsers normalize CRLF/CR line endings to LF (`\n`).
                                    // Only apply when `e_str` itself lacks raw `\r` or PUA `\u{E00D}`.
                                    let norm_eol = a_str.replace("\r\n", "\n").replace('\r', "\n");
                                    dfdl_core::util::remap_raw_chars_to_pua(&norm_eol) == e_str
                                        || xml10_pua(&norm_eol) == e_str
                                } else {
                                    false
                                }
                            }
                        }
                        // `xs:dateTime` compares exact fractional digits by default; truncate to
                        // 3 digits only for explicitly scoped `DAFFODIL-3086` cases (`AUD-010`).
                        DfdlValue::DateTime(_) => {
                            if opts.truncate_datetime_millis {
                                Self::normalize_calendar_millis(&a_str)
                                    == Self::normalize_calendar_millis(&e_str)
                            } else {
                                Self::normalize_calendar_exact(&a_str)
                                    == Self::normalize_calendar_exact(&e_str)
                            }
                        }
                        // `xs:date` and `xs:time` preserve full fractional-second precision.
                        DfdlValue::Date(_) | DfdlValue::Time(_) => {
                            Self::normalize_calendar_exact(&a_str)
                                == Self::normalize_calendar_exact(&e_str)
                        }
                        // Integers, booleans, and hexBinary must match lexically (`a_str == e_str`).
                        _ => false,
                    };
                    if !matched {
                        if debug {
                            eprintln!(
                                "VALUE MISMATCH on '{}': actual '{}' vs expected '{}'",
                                actual.name.local_name, a_str, e_str
                            );
                        }
                        return false;
                    }
                }
            }
            (ElementState::Value(v), ElementState::NoValue | ElementState::Empty) => {
                // Support Daffodil stringAsXml infoset representation:
                // `<elem><stringAsXml><root>...</root></stringAsXml></elem>`.
                if let DfdlValue::String(xml_str) = v {
                    // Collect visible children of `expected` to detect a single `<stringAsXml>` wrapper.
                    let exp_visible: Vec<&InfosetElement> = expected
                        .children
                        .iter()
                        .filter_map(|c| match c {
                            InfosetNode::Element(e) if !e.is_hidden => Some(e),
                            _ => None,
                        })
                        .collect();
                    if let Some(wrapper) = exp_visible.first().filter(|w| {
                        // Trigger only when `<stringAsXml>` is the sole visible child.
                        exp_visible.len() == 1 && w.name.local_name == "stringAsXml"
                    }) {
                        // Extract the single embedded XML document root inside `<stringAsXml>`.
                        let inner_expected: Vec<&InfosetElement> = wrapper
                            .children
                            .iter()
                            .filter_map(|c| match c {
                                InfosetNode::Element(e) if !e.is_hidden => Some(e),
                                _ => None,
                            })
                            .collect();
                        if let Some(exp_inner) =
                            inner_expected.first().filter(|_| inner_expected.len() == 1)
                        {
                            // Parse the actual string value as XML and compare subtrees directly.
                            if let Ok(parsed_doc) = Self::parse_infoset_xml(xml_str) {
                                if let Some(ref actual_inner) = parsed_doc.root {
                                    // Compare inner XML infosets without outer schema context.
                                    return Self::compare_infoset_elements(actual_inner, exp_inner);
                                }
                            }
                            // Malformed or empty embedded XML string fails comparison.
                            return false;
                        }
                    }
                }
                // An empty string or empty hexBinary scalar serializes as an empty XML element,
                // which `parse_infoset_xml` reads back as `ElementState::NoValue`/`Empty`.
                let is_empty_scalar = match v {
                    DfdlValue::String(s) => s.is_empty(),
                    DfdlValue::HexBinary(b) => b.is_empty(),
                    _ => false,
                };
                // Complex elements with visible children cannot match an empty scalar value.
                let expected_has_visible_children = expected.children.iter().any(|c| match c {
                    InfosetNode::Element(e) => !e.is_hidden,
                });
                // When schema is known, only simple elements may match an empty scalar.
                let state_ok = if schema.is_some() {
                    !schema_is_complex
                } else {
                    true
                };
                if !state_ok || !is_empty_scalar || expected_has_visible_children {
                    if debug {
                        eprintln!(
                            "STATE MISMATCH on '{}': actual has value {:?}, expected empty/NoValue (children={})",
                            actual.name.local_name,
                            v,
                            expected.children.len()
                        );
                    }
                    return false;
                }
            }
            (ElementState::NoValue | ElementState::Empty, ElementState::Value(v)) => {
                // Symmetric empty-scalar check when `expected` holds `""` or empty `hexBinary`
                // while `actual` is an empty simple element (`NoValue` or `Empty`).
                let is_empty_scalar = match v {
                    DfdlValue::String(s) => s.is_empty(),
                    DfdlValue::HexBinary(b) => b.is_empty(),
                    _ => false,
                };
                // Reject if the actual element actually holds visible child elements.
                let actual_has_visible_children = actual.children.iter().any(|c| match c {
                    InfosetNode::Element(e) => !e.is_hidden,
                });
                // When schema is known, require a simple element for empty-scalar equivalence.
                let state_ok = if schema.is_some() {
                    !schema_is_complex
                } else {
                    true
                };
                if !state_ok || !is_empty_scalar || actual_has_visible_children {
                    if debug {
                        eprintln!(
                            "STATE MISMATCH on '{}': actual empty/NoValue (children={}), expected has value {:?}",
                            actual.name.local_name,
                            actual.children.len(),
                            v
                        );
                    }
                    return false;
                }
            }
            // Identical non-value states match directly.
            (ElementState::Nil, ElementState::Nil)
            | (ElementState::Empty, ElementState::Empty)
            | (ElementState::NoValue, ElementState::NoValue)
            | (ElementState::Absent, ElementState::Absent) => {}
            // `NoValue` and `Empty` are compatible for complex elements or empty simple elements.
            (ElementState::NoValue, ElementState::Empty)
            | (ElementState::Empty, ElementState::NoValue) => {
                // Reject when schema says simple element yet either side carries child elements.
                if schema.is_some()
                    && !schema_is_complex
                    && !(actual.children.is_empty() && expected.children.is_empty())
                {
                    return false;
                }
            }
            // `Absent` only matches `Absent`.
            (ElementState::Absent, _) | (_, ElementState::Absent) => {
                if debug {
                    eprintln!(
                        "ABSENT STATE MISMATCH on '{}': actual={:?}, expected={:?}",
                        actual.name.local_name, actual.state, expected.state
                    );
                }
                return false;
            }
            // `Nil` only matches `Nil` (already checked above, kept exhaustive).
            (ElementState::Nil, _) | (_, ElementState::Nil) => {
                return false;
            }
        }

        // Step 7: Filter out hidden elements before comparing child sequences.
        // Hidden groups exist in the runtime infoset for unparsing/expressions but
        // must not appear in the canonical XML infoset projection (DFDL §14.5).
        let actual_children: Vec<&InfosetElement> = actual
            .children
            .iter()
            .filter_map(|c| match c {
                InfosetNode::Element(e) if !e.is_hidden => Some(e),
                _ => None,
            })
            .collect();

        // Filter expected children identically so hidden markers cannot skew indices.
        let expected_children: Vec<&InfosetElement> = expected
            .children
            .iter()
            .filter_map(|c| match c {
                InfosetNode::Element(e) if !e.is_hidden => Some(e),
                _ => None,
            })
            .collect();

        // Visible child counts must match in order.
        if actual_children.len() != expected_children.len() {
            if debug {
                eprintln!(
                    "CHILD LEN MISMATCH on '{}': actual {} vs expected {}",
                    actual.name.local_name,
                    actual_children.len(),
                    expected_children.len()
                );
            }
            return false;
        }

        // Recurse pairwise across visible children, resolving schema candidates per child.
        for (idx, (a_child, e_child)) in actual_children
            .iter()
            .zip(expected_children.iter())
            .enumerate()
        {
            // Derive matching child element `NodeId`s from each candidate's complex model group.
            let mut child_cands = Vec::new();
            if let Some(sch) = schema {
                for &cid in schema_cands {
                    if let Some(term) = sch.semantic_term(cid) {
                        // Only complex elements expose a child model group (`Sequence`/`Choice`).
                        if let Some(group_id) = term.complex_child_id() {
                            Self::collect_child_term_candidates(
                                sch,
                                group_id,
                                &a_child.name,
                                &mut child_cands,
                                0,
                            );
                        }
                    }
                }
            }
            // Align `ExpectedTypeNode` child positionally with visible child index `idx`.
            let child_type = expected_types.and_then(|t| t.children.get(idx));
            // Propagate verification options and root metadata down (`is_root = false`).
            if !Self::compare_infoset_elements_inner(
                a_child,
                e_child,
                &CompareElementCtx {
                    schema,
                    schema_cands: &child_cands,
                    check_namespaces,
                    is_root: false,
                    has_expected_root_ns,
                    expected_root_has_explicit_empty_xmlns,
                    expected_types: child_type,
                    opts,
                },
            ) {
                return false;
            }
        }

        // All structural, schema, namespace, state, value, and child checks passed.
        true
    }

    /// Remaps XML-escaped DFDL Private Use Area (PUA) characters back to raw
    /// control codepoints in `InfosetDocument` strings after parsing an XML
    /// infoset for `unparserTestCase`.
    ///
    /// DFDL §4.1.2.1 maps XML-illegal control characters into Unicode PUA
    /// codepoints (`U+E000..=U+E01F`, `U+F0FE`, `U+F0FF`) when projecting the
    /// infoset to XML. Unparser input documents must therefore have PUA
    /// placeholders restored to raw control bytes/chars before unparsing.
    ///
    /// # Arguments
    /// * `doc` - Mutable `InfosetDocument` whose string values are updated in place.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
    pub(super) fn remap_infoset_pua_to_raw(doc: &mut InfosetDocument) {
        /// Recursively remaps PUA characters to raw control characters on an
        /// element and all of its child elements.
        fn visit_elem(elem: &mut InfosetElement) {
            // Only string-typed simple values can contain XML PUA-escaped controls.
            if let ElementState::Value(dfdl_core::infoset::value::DfdlValue::String(ref mut s)) =
                elem.state
            {
                *s = dfdl_core::util::remap_pua_to_raw_chars_legacy(s);
            }
            // Descend into all child elements (including any hidden nodes if present).
            for child in &mut elem.children {
                match child {
                    InfosetNode::Element(e) => visit_elem(e),
                }
            }
        }
        if let Some(ref mut root) = doc.root {
            visit_elem(root);
        }
    }

    /// Parses a TDML infoset XML string into an `InfosetDocument`, discarding
    /// extracted `xsi:type` metadata.
    ///
    /// # Arguments
    /// * `xml` - Raw XML infoset string.
    ///
    /// # Returns
    /// Parsed `InfosetDocument` on success.
    ///
    /// # Errors
    /// Returns a `DFDLError` if the XML is malformed, contains invalid `xsi:nil`
    /// attributes or content inside a nilled element, or has no root element.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    pub(super) fn parse_infoset_xml(xml: &str) -> DFDLResult<InfosetDocument> {
        let (doc, _) = Self::parse_infoset_xml_with_types(xml)?;
        Ok(doc)
    }

    /// Parses a TDML infoset XML string into an `InfosetDocument` paired with an
    /// optional parallel `ExpectedTypeNode` tree of `xsi:type` annotations.
    ///
    /// Maintains parallel stacks for open `InfosetElement`s, `ExpectedTypeNode`s,
    /// `xs:anyURI` flags, and accumulated text buffers:
    /// - Pre-binds `xs` and `xsi` prefixes to standard XML Schema namespaces so
    ///   fragments without explicit `xmlns:xsi` declarations still resolve.
    /// - Validates `xsi:nil` values (`true`/`1`/`false`/`0`) and rejects
    ///   non-whitespace text, CDATA, or child elements inside nilled elements.
    /// - Resolves `xsi:type="xs:anyURI"` paths relative to `tests/daffodil` into
    ///   `DfdlValue::HexBinary` when the referenced file exists.
    /// - Infers `Boolean`, `Int`, `Long`, or `String` values for untyped leaf text
    ///   while preserving leading-zero strings (e.g. `"007"`) and untrimmed
    ///   whitespace as `DfdlValue::String`.
    /// - Unwraps Apache Daffodil's `<dfdlInfoset>` outer wrapper element if present.
    ///
    /// # Arguments
    /// * `xml` - Raw expected or unparser-input infoset XML string.
    ///
    /// # Returns
    /// Tuple `(InfosetDocument, Option<ExpectedTypeNode>)` for the parsed root.
    ///
    /// # Errors
    /// Returns:
    /// - `DFDLErrorKind::Unparse` if `xsi:nil` is not a valid XSD boolean or a
    ///   nilled simple/complex element contains non-empty content.
    /// - `DFDLErrorKind::Parse` if XML tokenization fails or produces no root element.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    pub(super) fn parse_infoset_xml_with_types(
        xml: &str,
    ) -> DFDLResult<(InfosetDocument, Option<ExpectedTypeNode>)> {
        let mut reader = XmlReader::new(xml);
        // Pre-register standard XSD/XSI prefixes for standalone infoset snippets.
        reader.add_namespace_binding("xs", "http://www.w3.org/2001/XMLSchema");
        reader.add_namespace_binding("xsi", "http://www.w3.org/2001/XMLSchema-instance");
        // Final root infoset element and its parallel `ExpectedTypeNode` once closed.
        let mut root_elem: Option<InfosetElement> = None;
        let mut root_type: Option<ExpectedTypeNode> = None;
        // Parallel open-element stacks kept strictly in lockstep across Start/End events.
        let mut elem_stack: Vec<InfosetElement> = Vec::new();
        let mut type_stack: Vec<ExpectedTypeNode> = Vec::new();
        let mut is_uri_stack: Vec<bool> = Vec::new();
        let mut text_stack: Vec<alloc::string::String> = Vec::new();

        // Stream XML events to build the infoset tree and parallel type annotations.
        while let Some(event) = reader
            .next_event()
            .map_err(dfdl_schema::xml_error_to_dfdl)?
        {
            match event {
                XmlEvent::StartElement {
                    name, attributes, ..
                } => {
                    let mut nil_attr: Option<bool> = None;
                    let mut xsi_type: Option<DfdlSimpleType> = None;
                    let mut is_uri = false;
                    // Extract `xsi:nil` and `xsi:type` attributes from the start tag.
                    for attr in &attributes {
                        // `xsi:nil` must use the XMLSchema-instance namespace URI.
                        if attr.name.local_name == "nil"
                            && attr.name.namespace.as_deref()
                                == Some("http://www.w3.org/2001/XMLSchema-instance")
                        {
                            let val = attr.value.trim();
                            // Accept XSD boolean lexical forms `true`/`1` and `false`/`0`.
                            match val {
                                "true" | "1" => nil_attr = Some(true),
                                "false" | "0" => nil_attr = Some(false),
                                other => {
                                    let msg = format!(
                                        "Unparse Error: xsi:nil value '{}' is not a valid boolean",
                                        other
                                    );
                                    return Err(DFDLError::unparse(
                                        dfdl_core::UnparseKind::InvalidBooleanLexical,
                                        &msg,
                                    ));
                                }
                            }
                        } else if attr.name.local_name == "type"
                            && (attr.name.prefix == Some("xsi")
                                || attr.name.namespace.as_deref()
                                    == Some("http://www.w3.org/2001/XMLSchema-instance"))
                        {
                            // Match `xsi:type` by either `xsi` prefix or XSI namespace URI.
                            let (parsed_ty, attr_is_uri) = parse_xsi_simple_type(&attr.value);
                            xsi_type = parsed_ty;
                            is_uri = attr_is_uri;
                        }
                    }
                    // Push parallel per-element tracking frames onto all stacks.
                    type_stack.push(ExpectedTypeNode {
                        xsi_type,
                        children: Vec::new(),
                    });
                    is_uri_stack.push(is_uri);
                    text_stack.push(alloc::string::String::new());
                    // Construct QName preserving namespace and prefix if bound.
                    let elem_name = if let Some(ref ns) = name.namespace {
                        QName::with_namespace(ns.as_str(), &name.local_name, name.prefix.as_deref())
                    } else {
                        QName::local(&name.local_name)
                    };
                    // Initialize element as complex/empty; leaf text turns it into `Value` on close.
                    let mut elem = InfosetElement::complex(elem_name);
                    elem.nil_attribute = nil_attr;
                    // Mark `ElementState::Nil` immediately so child Text/CData handlers reject content.
                    if nil_attr == Some(true) {
                        elem.state = ElementState::Nil;
                    }
                    elem_stack.push(elem);
                }
                XmlEvent::Text { ref content, .. } => {
                    if let Some(top) = elem_stack.last() {
                        // Nilled elements may contain XML indentation whitespace only, never data.
                        if top.state == ElementState::Nil
                            && !content
                                .trim_matches(|c: char| {
                                    c == ' ' || c == '\t' || c == '\r' || c == '\n'
                                })
                                .is_empty()
                        {
                            return Err(DFDLError::unparse_static(
                                dfdl_core::UnparseKind::NilMismatch,
                                "Unparse Error: nilled simple element has content",
                            ));
                        }
                        // Append text chunk to the active element's text accumulator.
                        if let Some(buf) = text_stack.last_mut() {
                            buf.push_str(content);
                        }
                    }
                }
                XmlEvent::CData { content, .. } => {
                    if let Some(top) = elem_stack.last() {
                        // Any non-empty CDATA inside a nilled element is an unparse error.
                        if top.state == ElementState::Nil && !content.is_empty() {
                            return Err(DFDLError::unparse_static(
                                dfdl_core::UnparseKind::NilMismatch,
                                "Unparse Error: nilled simple element has content",
                            ));
                        }
                        // Append CDATA payload verbatim into the current element's text buffer.
                        if let Some(buf) = text_stack.last_mut() {
                            buf.push_str(content.as_ref());
                        }
                    }
                }
                XmlEvent::EndElement { name, .. } => {
                    // Pop all parallel stacks in reverse of `StartElement`.
                    let finished_type = type_stack.pop();
                    let is_uri = is_uri_stack.pop().unwrap_or(false);
                    let raw_text = text_stack.pop().unwrap_or_default();
                    if let Some(mut finished) = elem_stack.pop() {
                        // Nilled complex elements cannot contain child elements.
                        if finished.state == ElementState::Nil && !finished.children.is_empty() {
                            return Err(DFDLError::unparse_static(
                                dfdl_core::UnparseKind::NilMismatch,
                                "Unparse Error: nilled complex element has content",
                            ));
                        }
                        // Populate leaf scalar value when element has text, no children, and is not nil.
                        // Complex elements ignore indentation whitespace between child tags; empty
                        // non-nil simple elements remain `ElementState::Empty`/`NoValue`.
                        if finished.children.is_empty()
                            && finished.state != ElementState::Nil
                            && !raw_text.is_empty()
                        {
                            let trimmed = raw_text.trim();
                            let val = if is_uri {
                                // Resolve `xsi:type="xs:anyURI"` payload files against TDML fixture dirs.
                                let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                                    .join("tests/daffodil");
                                // Strip Daffodil classpath prefix if present in the TDML URI.
                                let stripped = trimmed
                                    .strip_prefix("org/apache/daffodil/")
                                    .unwrap_or(trimmed);
                                // Check manifest-relative full path, stripped path, then CWD-relative path.
                                let cands = [
                                    manifest_dir.join(trimmed),
                                    manifest_dir.join(stripped),
                                    std::path::PathBuf::from(trimmed),
                                ];
                                // Probe candidate paths in priority order and read raw bytes if found.
                                let mut loaded = None;
                                for cand in &cands {
                                    if cand.exists() {
                                        if let Ok(bytes) = std::fs::read(cand) {
                                            loaded = Some(bytes);
                                            break;
                                        }
                                    }
                                }
                                if let Some(bytes) = loaded {
                                    DfdlValue::HexBinary(bytes)
                                } else {
                                    // Fall back to literal string if the external URI file is absent.
                                    DfdlValue::String(raw_text)
                                }
                            } else if raw_text == trimmed {
                                // Infer scalar type for untrimmed-equal text; keep leading-zero strings intact.
                                if trimmed == "true" {
                                    DfdlValue::Boolean(true)
                                } else if trimmed == "false" {
                                    DfdlValue::Boolean(false)
                                } else if (trimmed.starts_with('0')
                                    || trimmed.starts_with("+0")
                                    || trimmed.starts_with("-0"))
                                    && trimmed.len() > 1
                                    && !trimmed.starts_with("0.")
                                {
                                    // Preserve multi-digit leading-zero tokens (e.g. `"007"`, `"-01"`)
                                    // as strings rather than coercing to integer types.
                                    DfdlValue::String(raw_text)
                                } else if let Ok(n) = trimmed.parse::<i32>() {
                                    // Prefer 32-bit `Int` when value fits in `i32` range.
                                    DfdlValue::Int(n)
                                } else if let Ok(n) = trimmed.parse::<i64>() {
                                    // Promote larger signed integers to 64-bit `Long`.
                                    DfdlValue::Long(n)
                                } else {
                                    // Unparsed tokens (decimals, floats, dates, general text) stay strings;
                                    // `compare_infoset_elements_inner` performs type-aware comparison later.
                                    DfdlValue::String(raw_text)
                                }
                            } else {
                                // Preserve strings containing significant leading/trailing whitespace.
                                DfdlValue::String(raw_text)
                            };
                            finished.state = ElementState::Value(val);
                        }
                        // Attach finished element to its parent or record it as the document root.
                        // Verify matching closing tag name before attaching to parent/root.
                        if finished.name.local_name == name.local_name {
                            if let Some(parent) = elem_stack.last_mut() {
                                // Append completed child element and sync its `ExpectedTypeNode`.
                                parent.try_add_child(InfosetNode::Element(finished))?;
                                if let (Some(pt), Some(ft)) = (type_stack.last_mut(), finished_type)
                                {
                                    pt.children.push(ft);
                                }
                            } else {
                                // Stack is empty: this closing tag finishes the root element.
                                root_elem = Some(finished);
                                root_type = finished_type;
                            }
                        }
                    }
                }
                // Ignore comments, processing instructions, and declarations in infoset XML.
                _ => {}
            }
        }

        // Fail if the XML contained no root element.
        let mut root = root_elem.ok_or_else(|| {
            DFDLError::parse_static(
                dfdl_core::ParseKind::General,
                "Failed to parse infoset XML into InfosetDocument",
            )
        })?;

        // Unwrap Daffodil's `<dfdlInfoset>` container if the fixture uses it.
        if root.name.local_name == "dfdlInfoset" {
            // Replace the wrapper with its inner root element and matching type node.
            if let Some(child_node) = root.children.pop() {
                let InfosetNode::Element(child_elem) = child_node;
                root = child_elem;
            }
            // Keep `root_type` aligned with the unwrapped inner root element.
            if let Some(child_type) = root_type.as_mut().and_then(|rt| rt.children.pop()) {
                root_type = Some(child_type);
            }
        }

        // Return the assembled `InfosetDocument` and optional `ExpectedTypeNode` tree.
        Ok((InfosetDocument::with_root(root), root_type))
    }
}

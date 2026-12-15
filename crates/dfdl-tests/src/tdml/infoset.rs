//! TDML expected infoset XML parsing and deep comparison logic.
//!
//! Normative reference: [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049), [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051), [Apache Daffodil TDML](https://daffodil.apache.org/tdml/), [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/).

use alloc::format;
use alloc::string::ToString;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::schema::ir::{CompiledSchema, CompiledType, NodeId, TermKind};
use dfdl_core::types::QName;
use dfdl_xml::{XmlEvent, XmlReader};

use super::TdmlRunner;

#[derive(Clone, Copy, Default)]
struct InfosetVerifyOptions {
    ignore_root_ns: bool,
    allow_unsigned_zero: bool,
}

#[derive(Clone)]
pub(super) struct ExpectedTypeNode {
    pub(super) xsi_type: Option<DfdlSimpleType>,
    pub(super) children: Vec<ExpectedTypeNode>,
}

fn parse_xsi_simple_type(type_attr: &str) -> (Option<DfdlSimpleType>, bool) {
    let local = type_attr.trim().rsplit(':').next().unwrap_or("").trim();
    match local {
        "string" => (Some(DfdlSimpleType::String), false),
        "boolean" => (Some(DfdlSimpleType::Boolean), false),
        "byte" => (Some(DfdlSimpleType::Byte), false),
        "short" => (Some(DfdlSimpleType::Short), false),
        "int" => (Some(DfdlSimpleType::Int), false),
        "long" => (Some(DfdlSimpleType::Long), false),
        "unsignedByte" => (Some(DfdlSimpleType::UnsignedByte), false),
        "unsignedShort" => (Some(DfdlSimpleType::UnsignedShort), false),
        "unsignedInt" => (Some(DfdlSimpleType::UnsignedInt), false),
        "unsignedLong" => (Some(DfdlSimpleType::UnsignedLong), false),
        "decimal" => (Some(DfdlSimpleType::Decimal), false),
        "integer" => (Some(DfdlSimpleType::Integer), false),
        "nonNegativeInteger" => (Some(DfdlSimpleType::NonNegativeInteger), false),
        "float" => (Some(DfdlSimpleType::Float), false),
        "double" => (Some(DfdlSimpleType::Double), false),
        "hexBinary" => (Some(DfdlSimpleType::HexBinary), false),
        "date" => (Some(DfdlSimpleType::Date), false),
        "time" => (Some(DfdlSimpleType::Time), false),
        "dateTime" => (Some(DfdlSimpleType::DateTime), false),
        "anyURI" => (None, true),
        _ => (None, false),
    }
}

/// Checks whether a parsed [`DfdlValue`] satisfies the expected TDML/schema simple type.
///
/// `DfdlValue::Decimal` backs `xs:decimal`, `xs:integer`, and `xs:nonNegativeInteger`,
/// so integer-backed schema expectations require integer lexical form (and non-negativity
/// for `xs:nonNegativeInteger`).
fn value_matches_expected_simple_type(val: &DfdlValue, expected: DfdlSimpleType) -> bool {
    if val.simple_type() == expected {
        return true;
    }
    match (val, expected) {
        (DfdlValue::Decimal(s), DfdlSimpleType::Integer) => !s.contains('.'),
        (DfdlValue::Decimal(s), DfdlSimpleType::NonNegativeInteger) => {
            !s.contains('.') && !s.starts_with('-')
        }
        _ => false,
    }
}

fn root_start_tag_has_empty_xmlns(xml: &str) -> bool {
    let mut s = xml.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("<?") {
            let Some(end) = rest.find("?>") else {
                return false;
            };
            s = rest[end.saturating_add(2)..].trim_start();
        } else if let Some(rest) = s.strip_prefix("<!--") {
            let Some(end) = rest.find("-->") else {
                return false;
            };
            s = rest[end.saturating_add(3)..].trim_start();
        } else {
            break;
        }
    }
    let Some(gt) = s.find('>') else {
        return false;
    };
    let tag = &s[..gt];
    tag.contains("xmlns=\"\"") || tag.contains("xmlns=''")
}

impl TdmlRunner {
    #[cfg(test)]
    pub(super) fn verify_infoset(doc: &InfosetDocument, expected_xml: &str) -> bool {
        Self::verify_infoset_internal(
            doc,
            expected_xml,
            None,
            None,
            InfosetVerifyOptions::default(),
        )
    }

    pub(super) fn verify_infoset_with_schema(
        doc: &InfosetDocument,
        expected_xml: &str,
        schema: &CompiledSchema,
        expected_root_ns: Option<&str>,
    ) -> bool {
        Self::verify_infoset_internal(
            doc,
            expected_xml,
            Some(schema),
            expected_root_ns,
            InfosetVerifyOptions::default(),
        )
    }

    pub(super) fn verify_infoset_with_schema_ignoring_root_ns(
        doc: &InfosetDocument,
        expected_xml: &str,
        schema: &CompiledSchema,
        expected_root_ns: Option<&str>,
    ) -> bool {
        Self::verify_infoset_internal(
            doc,
            expected_xml,
            Some(schema),
            expected_root_ns,
            InfosetVerifyOptions {
                ignore_root_ns: true,
                allow_unsigned_zero: false,
            },
        )
    }

    pub(super) fn verify_infoset_with_schema_allowing_unsigned_zero(
        doc: &InfosetDocument,
        expected_xml: &str,
        schema: &CompiledSchema,
        expected_root_ns: Option<&str>,
    ) -> bool {
        Self::verify_infoset_internal(
            doc,
            expected_xml,
            Some(schema),
            expected_root_ns,
            InfosetVerifyOptions {
                ignore_root_ns: false,
                allow_unsigned_zero: true,
            },
        )
    }

    fn verify_infoset_internal(
        doc: &InfosetDocument,
        expected_xml: &str,
        schema: Option<&CompiledSchema>,
        expected_root_ns: Option<&str>,
        opts: InfosetVerifyOptions,
    ) -> bool {
        if expected_xml.trim().is_empty() {
            return false;
        }

        let Some(actual_root) = doc.root.as_ref() else {
            return false;
        };

        if !opts.ignore_root_ns {
            if let Some(req_ns) = expected_root_ns {
                let actual_ns = actual_root.name.namespace.as_ref().map(|n| n.as_str());
                if actual_ns != Some(req_ns) {
                    return false;
                }
            }
        }

        let expected_root_has_explicit_empty_xmlns = root_start_tag_has_empty_xmlns(expected_xml);
        if let Ok((expected_doc, expected_types)) = Self::parse_infoset_xml_with_types(expected_xml)
        {
            if let Some(ref expected_root) = expected_doc.root {
                let check_namespaces =
                    expected_root_ns.is_some() || Self::infoset_has_any_namespace(expected_root);
                let root_cands = schema
                    .map(|s| alloc::vec![s.root_element_id()])
                    .unwrap_or_default();
                return Self::compare_infoset_elements_inner(
                    actual_root,
                    expected_root,
                    schema,
                    &root_cands,
                    check_namespaces,
                    true,
                    expected_root_ns.is_some(),
                    expected_root_has_explicit_empty_xmlns,
                    expected_types.as_ref(),
                    opts,
                );
            }
        }

        false
    }

    fn infoset_has_any_namespace(elem: &InfosetElement) -> bool {
        if elem.name.namespace.is_some() {
            return true;
        }
        elem.children.iter().any(|c| match c {
            InfosetNode::Element(e) if !e.is_hidden => Self::infoset_has_any_namespace(e),
            InfosetNode::Element(_) => false,
        })
    }

    fn collect_child_term_candidates(
        schema: &CompiledSchema,
        group_id: NodeId,
        child_name: &QName,
        out: &mut Vec<NodeId>,
        depth: usize,
    ) {
        if depth > 64 {
            return;
        }
        let Some(term) = schema.get_term(group_id) else {
            return;
        };
        if term.properties.is_hidden {
            return;
        }
        match &term.kind {
            TermKind::Element(el) => {
                if el.name.local_name == child_name.local_name
                    && el.name.namespace == child_name.namespace
                    && !out.contains(&term.id)
                {
                    out.push(term.id);
                }
            }
            TermKind::Sequence(seq) => {
                for &m in &seq.members {
                    Self::collect_child_term_candidates(
                        schema,
                        m,
                        child_name,
                        out,
                        depth.saturating_add(1),
                    );
                }
            }
            TermKind::Choice(ch) => {
                for &b in &ch.branches {
                    Self::collect_child_term_candidates(
                        schema,
                        b,
                        child_name,
                        out,
                        depth.saturating_add(1),
                    );
                }
            }
            TermKind::GroupRef(target) => {
                Self::collect_child_term_candidates(
                    schema,
                    *target,
                    child_name,
                    out,
                    depth.saturating_add(1),
                );
            }
        }
    }

    /// Canonicalizes a decimal string per XSD 1.0 §3.2.3.2 by normalizing sign, stripping
    /// leading integer zeros (preserving `"0"` before `.`), and trimming trailing fractional zeros.
    fn canonical_decimal_str(s: &str) -> alloc::string::String {
        let trimmed = s.trim();
        let (is_neg, body) = if let Some(rest) = trimmed.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = trimmed.strip_prefix('+') {
            (false, rest)
        } else {
            (false, trimmed)
        };
        let (raw_int, raw_frac) = body.split_once('.').unwrap_or((body, ""));
        let int_trimmed = raw_int.trim_start_matches('0');
        let int_norm = if int_trimmed.is_empty() { "0" } else { int_trimmed };
        let frac_norm = raw_frac.trim_end_matches('0');
        if int_norm == "0" && frac_norm.is_empty() {
            return alloc::string::String::from("0");
        }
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
    fn normalize_calendar_millis(s: &str) -> alloc::string::String {
        Self::normalize_calendar_impl(s, Some(3))
    }

    /// Normalizes a trailing `Z` UTC designator to `+00:00` and strips trailing fractional zeros
    /// without truncating sub-millisecond precision (used for `xs:date` / `xs:time`).
    fn normalize_calendar_exact(s: &str) -> alloc::string::String {
        Self::normalize_calendar_impl(s, None)
    }

    fn normalize_calendar_impl(
        s: &str,
        max_frac_digits: Option<usize>,
    ) -> alloc::string::String {
        let trimmed = s.trim();
        let with_tz = if let Some(stem) = trimmed.strip_suffix('Z') {
            alloc::format!("{stem}+00:00")
        } else {
            trimmed.to_string()
        };
        let time_start = with_tz.find('T').map_or(0, |i| i.saturating_add(1));
        let Some(dot_rel) = with_tz.get(time_start..).and_then(|t| t.find('.')) else {
            return with_tz;
        };
        let dot_idx = time_start.saturating_add(dot_rel);
        let after_dot = with_tz.get(dot_idx.saturating_add(1)..).unwrap_or("");
        let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        let frac = after_dot.get(..frac_len).unwrap_or("");
        let tz_tail = after_dot.get(frac_len..).unwrap_or("");
        let kept_frac = match max_frac_digits {
            Some(limit) => frac.get(..frac.len().min(limit)).unwrap_or(""),
            None => frac,
        };
        let frac_trimmed = kept_frac.trim_end_matches('0');
        let prefix = with_tz.get(..dot_idx).unwrap_or("");
        if frac_trimmed.is_empty() {
            alloc::format!("{prefix}{tz_tail}")
        } else {
            alloc::format!("{prefix}.{frac_trimmed}{tz_tail}")
        }
    }

    fn float_matches_expected(
        actual: f64,
        expected_str: &str,
        is_f32: bool,
        rel_tol: f64,
        allow_unsigned_zero: bool,
    ) -> bool {
        let trimmed = expected_str.trim();
        match trimmed {
            "NaN" => return actual.is_nan(),
            "INF" | "+INF" => return actual == f64::INFINITY,
            "-INF" => return actual == f64::NEG_INFINITY,
            _ => {}
        }
        let lower = trimmed.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "nan" | "inf" | "+inf" | "-inf" | "infinity" | "+infinity" | "-infinity"
        ) {
            return false;
        }
        let Ok(e_f) = trimmed.parse::<f64>() else {
            return false;
        };
        if actual == 0.0 && e_f == 0.0 {
            return allow_unsigned_zero || actual.is_sign_negative() == e_f.is_sign_negative();
        }
        if actual == 0.0 || e_f == 0.0 {
            return false;
        }
        if is_f32 {
            if let Ok(e_f32) = trimmed.parse::<f32>() {
                if (actual as f32) == e_f32 {
                    return true;
                }
            }
        } else if actual == e_f {
            return true;
        }
        let scale = actual.abs().max(e_f.abs());
        (actual - e_f).abs() <= rel_tol * scale
    }

    pub(super) fn compare_infoset_elements(actual: &InfosetElement, expected: &InfosetElement) -> bool {
        let check_namespaces = Self::infoset_has_any_namespace(expected);
        Self::compare_infoset_elements_inner(
            actual,
            expected,
            None,
            &[],
            check_namespaces,
            true,
            false,
            false,
            None,
            InfosetVerifyOptions::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn compare_infoset_elements_inner(
        actual: &InfosetElement,
        expected: &InfosetElement,
        schema: Option<&CompiledSchema>,
        schema_cands: &[NodeId],
        check_namespaces: bool,
        is_root: bool,
        has_expected_root_ns: bool,
        expected_root_has_explicit_empty_xmlns: bool,
        expected_types: Option<&ExpectedTypeNode>,
        opts: InfosetVerifyOptions,
    ) -> bool {
        let debug = std::env::var("TDML_DEBUG_COMPARE").is_ok();
        if actual.name.local_name != expected.name.local_name {
            if debug {
                eprintln!(
                    "NAME MISMATCH: actual '{}' vs expected '{}'",
                    actual.name.local_name, expected.name.local_name
                );
            }
            return false;
        }

        if let Some(sch) = schema {
            let skip_this_ns = is_root && opts.ignore_root_ns;
            if !skip_this_ns {
                let ns_ok = match (&actual.name.namespace, &expected.name.namespace) {
                    (Some(a_ns), Some(e_ns)) => a_ns == e_ns,
                    (None, None) => true,
                    (Some(_), None) => {
                        !(is_root && (has_expected_root_ns || expected_root_has_explicit_empty_xmlns))
                    }
                    (None, Some(e_ns)) => {
                        !is_root
                            && !has_expected_root_ns
                            && sch
                                .root_term()
                                .and_then(|t| t.name.namespace.as_ref())
                                == Some(e_ns)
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
            if debug {
                eprintln!(
                    "NAMESPACE MISMATCH on '{}': actual {:?} vs expected {:?}",
                    actual.name.local_name, actual.name.namespace, expected.name.namespace
                );
            }
            return false;
        }

        if let Some(exp_st) = expected_types.and_then(|t| t.xsi_type) {
            if let ElementState::Value(ref a_val) = actual.state {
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

        if let Some(sch) = schema {
            let mut schema_matched = false;
            for &cid in schema_cands {
                if let Some(term) = sch.get_term(cid) {
                    if let TermKind::Element(ref el) = term.kind {
                        if el.name.namespace != actual.name.namespace {
                            continue;
                        }
                        let val_ok = match actual.state {
                            ElementState::Value(ref a_val) => matches!(
                                el.type_ir,
                                CompiledType::Simple(expected_st)
                                    if value_matches_expected_simple_type(a_val, expected_st)
                            ),
                            _ => true,
                        };
                        if val_ok {
                            schema_matched = true;
                            break;
                        }
                    }
                }
            }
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

        let schema_is_complex = schema.is_some_and(|sch| {
            schema_cands.iter().any(|&cid| {
                sch.get_term(cid).is_some_and(|t| {
                    matches!(
                        &t.kind,
                        TermKind::Element(el)
                            if el.name.namespace == actual.name.namespace
                                && matches!(el.type_ir, CompiledType::Complex(_))
                    )
                })
            })
        });

        match (&actual.state, &expected.state) {
            (ElementState::Value(a_val), ElementState::Value(e_val)) => {
                let a_str = a_val.to_string();
                let e_str = e_val.to_string();
                if a_str != e_str {
                    let matched = match a_val {
                        DfdlValue::Float(af) => Self::float_matches_expected(
                            f64::from(*af),
                            &e_str,
                            true,
                            1e-6_f64,
                            opts.allow_unsigned_zero,
                        ),
                        DfdlValue::Double(ad) => Self::float_matches_expected(
                            *ad,
                            &e_str,
                            false,
                            1e-14_f64,
                            opts.allow_unsigned_zero,
                        ),
                        DfdlValue::Decimal(_) => {
                            Self::canonical_decimal_str(&a_str)
                                == Self::canonical_decimal_str(&e_str)
                        }
                        DfdlValue::String(_) => {
                            let pua = dfdl_core::util::remap_raw_chars_to_pua(&a_str);
                            if pua == e_str {
                                true
                            } else {
                                let xml10_pua = |s: &str| -> String {
                                    s.chars()
                                        .map(|c| {
                                            let u = c as u32;
                                            if u <= 0x1F && u != 0x09 && u != 0x0A && u != 0x0D {
                                                char::from_u32(u.saturating_add(0xE000)).unwrap_or(c)
                                            } else if u == 0xFFFE {
                                                '\u{F0FE}'
                                            } else if u == 0xFFFF {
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
                                    let norm_eol = a_str.replace("\r\n", "\n").replace('\r', "\n");
                                    dfdl_core::util::remap_raw_chars_to_pua(&norm_eol) == e_str
                                        || xml10_pua(&norm_eol) == e_str
                                } else {
                                    false
                                }
                            }
                        }
                        DfdlValue::DateTime(_) => {
                            Self::normalize_calendar_millis(&a_str)
                                == Self::normalize_calendar_millis(&e_str)
                        }
                        DfdlValue::Date(_) | DfdlValue::Time(_) => {
                            Self::normalize_calendar_exact(&a_str)
                                == Self::normalize_calendar_exact(&e_str)
                        }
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
                // <elem><stringAsXml><root>...</root></stringAsXml></elem>.
                if let DfdlValue::String(xml_str) = v {
                    let exp_visible: Vec<&InfosetElement> = expected
                        .children
                        .iter()
                        .filter_map(|c| match c {
                            InfosetNode::Element(e) if !e.is_hidden => Some(e),
                            _ => None,
                        })
                        .collect();
                    if let Some(wrapper) = exp_visible.first().filter(|w| {
                        exp_visible.len() == 1 && w.name.local_name == "stringAsXml"
                    }) {
                        let inner_expected: Vec<&InfosetElement> = wrapper
                            .children
                            .iter()
                            .filter_map(|c| match c {
                                InfosetNode::Element(e) if !e.is_hidden => Some(e),
                                _ => None,
                            })
                            .collect();
                        if let Some(exp_inner) = inner_expected.first().filter(|_| inner_expected.len() == 1) {
                            if let Ok(parsed_doc) = Self::parse_infoset_xml(xml_str) {
                                if let Some(ref actual_inner) = parsed_doc.root {
                                    return Self::compare_infoset_elements(actual_inner, exp_inner);
                                }
                            }
                            return false;
                        }
                    }
                }
                let is_empty_scalar = match v {
                    DfdlValue::String(s) => s.is_empty(),
                    DfdlValue::HexBinary(b) => b.is_empty(),
                    _ => false,
                };
                let expected_has_visible_children = expected.children.iter().any(|c| match c {
                    InfosetNode::Element(e) => !e.is_hidden,
                });
                let state_ok = if schema.is_some() { !schema_is_complex } else { true };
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
                let is_empty_scalar = match v {
                    DfdlValue::String(s) => s.is_empty(),
                    DfdlValue::HexBinary(b) => b.is_empty(),
                    _ => false,
                };
                let actual_has_visible_children = actual.children.iter().any(|c| match c {
                    InfosetNode::Element(e) => !e.is_hidden,
                });
                let state_ok = if schema.is_some() { !schema_is_complex } else { true };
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
            (ElementState::Nil, ElementState::Nil)
            | (ElementState::Empty, ElementState::Empty)
            | (ElementState::NoValue, ElementState::NoValue)
            | (ElementState::Absent, ElementState::Absent) => {}
            (ElementState::NoValue, ElementState::Empty)
            | (ElementState::Empty, ElementState::NoValue) => {
                if schema.is_some()
                    && !schema_is_complex
                    && !(actual.children.is_empty() && expected.children.is_empty())
                {
                    return false;
                }
            }
            (ElementState::Absent, _) | (_, ElementState::Absent) => {
                if debug {
                    eprintln!(
                        "ABSENT STATE MISMATCH on '{}': actual={:?}, expected={:?}",
                        actual.name.local_name, actual.state, expected.state
                    );
                }
                return false;
            }
            (ElementState::Nil, _) | (_, ElementState::Nil) => {
                return false;
            }
        }

        let actual_children: Vec<&InfosetElement> = actual
            .children
            .iter()
            .filter_map(|c| match c {
                InfosetNode::Element(e) if !e.is_hidden => Some(e),
                _ => None,
            })
            .collect();

        let expected_children: Vec<&InfosetElement> = expected
            .children
            .iter()
            .filter_map(|c| match c {
                InfosetNode::Element(e) if !e.is_hidden => Some(e),
                _ => None,
            })
            .collect();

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

        for (idx, (a_child, e_child)) in actual_children
            .iter()
            .zip(expected_children.iter())
            .enumerate()
        {
            let mut child_cands = Vec::new();
            if let Some(sch) = schema {
                for &cid in schema_cands {
                    if let Some(term) = sch.get_term(cid) {
                        if let TermKind::Element(ref el) = term.kind {
                            if let CompiledType::Complex(group_id) = el.type_ir {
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
            }
            let child_type = expected_types.and_then(|t| t.children.get(idx));
            if !Self::compare_infoset_elements_inner(
                a_child,
                e_child,
                schema,
                &child_cands,
                check_namespaces,
                false,
                has_expected_root_ns,
                expected_root_has_explicit_empty_xmlns,
                child_type,
                opts,
            ) {
                return false;
            }
        }

        true
    }

    /// Remaps XML-escaped DFDL PUA characters back to raw control codepoints in `InfosetDocument`
    /// strings after parsing an XML infoset for `unparserTestCase` (DFDL §4.1.2.1).
    pub(super) fn remap_infoset_pua_to_raw(doc: &mut InfosetDocument) {
        fn visit_elem(elem: &mut InfosetElement) {
            if let ElementState::Value(dfdl_core::infoset::value::DfdlValue::String(ref mut s)) =
                elem.state
            {
                *s = dfdl_core::util::remap_pua_to_raw_chars(s);
            }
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

    pub(super) fn parse_infoset_xml(xml: &str) -> DFDLResult<InfosetDocument> {
        let (doc, _) = Self::parse_infoset_xml_with_types(xml)?;
        Ok(doc)
    }

    pub(super) fn parse_infoset_xml_with_types(
        xml: &str,
    ) -> DFDLResult<(InfosetDocument, Option<ExpectedTypeNode>)> {
        let mut reader = XmlReader::new(xml);
        reader.add_namespace_binding("xs", "http://www.w3.org/2001/XMLSchema");
        reader.add_namespace_binding("xsi", "http://www.w3.org/2001/XMLSchema-instance");
        let mut root_elem: Option<InfosetElement> = None;
        let mut root_type: Option<ExpectedTypeNode> = None;
        let mut elem_stack: Vec<InfosetElement> = Vec::new();
        let mut type_stack: Vec<ExpectedTypeNode> = Vec::new();
        let mut is_uri_stack: Vec<bool> = Vec::new();
        let mut text_stack: Vec<alloc::string::String> = Vec::new();

        while let Some(event) = reader.next_event()? {
            match event {
                XmlEvent::StartElement {
                    name, attributes, ..
                } => {
                    let mut nil_attr: Option<bool> = None;
                    let mut xsi_type: Option<DfdlSimpleType> = None;
                    let mut is_uri = false;
                    for attr in &attributes {
                        if attr.name.local_name == "nil"
                            && attr.name.namespace.as_deref()
                                == Some("http://www.w3.org/2001/XMLSchema-instance")
                        {
                            let val = attr.value.trim();
                            match val {
                                "true" | "1" => nil_attr = Some(true),
                                "false" | "0" => nil_attr = Some(false),
                                other => {
                                    let msg = format!(
                                        "Unparse Error: xsi:nil value '{}' is not a valid boolean",
                                        other
                                    );
                                    return Err(DFDLError::new(DFDLErrorKind::Unparse, &msg));
                                }
                            }
                        } else if attr.name.local_name == "type"
                            && (attr.name.prefix == Some("xsi")
                                || attr.name.namespace.as_deref()
                                    == Some("http://www.w3.org/2001/XMLSchema-instance"))
                        {
                            let (parsed_ty, attr_is_uri) = parse_xsi_simple_type(&attr.value);
                            xsi_type = parsed_ty;
                            is_uri = attr_is_uri;
                        }
                    }
                    type_stack.push(ExpectedTypeNode {
                        xsi_type,
                        children: Vec::new(),
                    });
                    is_uri_stack.push(is_uri);
                    text_stack.push(alloc::string::String::new());
                    let elem_name = if let Some(ref ns) = name.namespace {
                        QName::with_namespace(ns.as_str(), &name.local_name, name.prefix.as_deref())
                    } else {
                        QName::local(&name.local_name)
                    };
                    let mut elem = InfosetElement::complex(elem_name);
                    elem.nil_attribute = nil_attr;
                    if nil_attr == Some(true) {
                        elem.state = ElementState::Nil;
                    }
                    elem_stack.push(elem);
                }
                XmlEvent::Text { ref content, .. } => {
                    if let Some(top) = elem_stack.last() {
                        if top.state == ElementState::Nil
                            && !content
                                .trim_matches(|c: char| c == ' ' || c == '\t' || c == '\r' || c == '\n')
                                .is_empty()
                        {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: nilled simple element has content",
                            ));
                        }
                        if let Some(buf) = text_stack.last_mut() {
                            buf.push_str(content);
                        }
                    }
                }
                XmlEvent::CData { content, .. } => {
                    if let Some(top) = elem_stack.last() {
                        if top.state == ElementState::Nil && !content.is_empty() {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: nilled simple element has content",
                            ));
                        }
                        if let Some(buf) = text_stack.last_mut() {
                            buf.push_str(content.as_ref());
                        }
                    }
                }
                XmlEvent::EndElement { name, .. } => {
                    let finished_type = type_stack.pop();
                    let is_uri = is_uri_stack.pop().unwrap_or(false);
                    let raw_text = text_stack.pop().unwrap_or_default();
                    if let Some(mut finished) = elem_stack.pop() {
                        if finished.state == ElementState::Nil && !finished.children.is_empty() {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Unparse,
                                "Unparse Error: nilled complex element has content",
                            ));
                        }
                        if finished.children.is_empty()
                            && finished.state != ElementState::Nil
                            && !raw_text.is_empty()
                        {
                            let trimmed = raw_text.trim();
                            let val = if is_uri {
                                let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                                    .join("tests/daffodil");
                                let stripped = trimmed
                                    .strip_prefix("org/apache/daffodil/")
                                    .unwrap_or(trimmed);
                                let cands = [
                                    manifest_dir.join(trimmed),
                                    manifest_dir.join(stripped),
                                    std::path::PathBuf::from(trimmed),
                                ];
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
                                    DfdlValue::String(raw_text)
                                }
                            } else if raw_text == trimmed {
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
                                    DfdlValue::String(raw_text)
                                } else if let Ok(n) = trimmed.parse::<i32>() {
                                    DfdlValue::Int(n)
                                } else if let Ok(n) = trimmed.parse::<i64>() {
                                    DfdlValue::Long(n)
                                } else {
                                    DfdlValue::String(raw_text)
                                }
                            } else {
                                DfdlValue::String(raw_text)
                            };
                            finished.state = ElementState::Value(val);
                        }
                        if finished.name.local_name == name.local_name {
                            if let Some(parent) = elem_stack.last_mut() {
                                parent.try_add_child(InfosetNode::Element(finished))?;
                                if let (Some(pt), Some(ft)) = (type_stack.last_mut(), finished_type)
                                {
                                    pt.children.push(ft);
                                }
                            } else {
                                root_elem = Some(finished);
                                root_type = finished_type;
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        let mut root = root_elem.ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Failed to parse infoset XML into InfosetDocument",
            )
        })?;

        if root.name.local_name == "dfdlInfoset" {
            if let Some(child_node) = root.children.pop() {
                let InfosetNode::Element(child_elem) = child_node;
                root = child_elem;
            }
            if let Some(child_type) = root_type.as_mut().and_then(|rt| rt.children.pop()) {
                root_type = Some(child_type);
            }
        }

        Ok((InfosetDocument::with_root(root), root_type))
    }
}


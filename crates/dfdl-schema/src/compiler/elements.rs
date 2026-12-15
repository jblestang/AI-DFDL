//! Element, simple type, and complex type parsing and facet validation.
//!
//! Normative reference: [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use crate::annotation::{
    extract_dfdl_attributes, extract_dfdl_attributes_collecting,
    extract_dfdl_attributes_for_element, is_dfdl_ns, is_dfdlx_ns,
};
use crate::xsd_ast::{XsdElement, XsdSequence, XsdType};
use super::*;

pub(crate) struct SimpleTypeBodyArgs<'a> {
    pub ctx: super::ParseNodeContext<'a>,
    pub props: &'a mut PropertyStore,
    pub named_simple_types: Option<&'a [crate::xsd_ast::XsdNamedSimpleType]>,
    pub validation_errors: &'a mut Vec<String>,
    pub owner_name: Option<&'a str>,
    pub st_has_fmt: &'a mut bool,
    pub rest_has_fmt: &'a mut bool,
    pub seen_rep_items: &'a mut Vec<(String, RepRangeOrVal)>,
}

pub(crate) struct SimpleTypeBodyResult {
    pub xsd_type: XsdType,
    pub base_type_name: Option<String>,
    pub has_type_def: bool,
}

fn resolve_named_simple_base_in_slice(
    named_simple_types: &[crate::xsd_ast::XsdNamedSimpleType],
    reader: &XmlReader,
    q: &QName,
) -> Option<XsdType> {
    let mut cur_ns = q.namespace.as_ref().map(|ns| String::from(ns.as_str()));
    if cur_ns.is_none() {
        cur_ns = q
            .prefix
            .as_deref()
            .and_then(|pfx| reader.resolve_prefix(pfx))
            .or_else(|| if q.prefix.is_none() { reader.resolve_default_ns() } else { None })
            .map(String::from);
    }
    let mut cur_loc = q.local_name.clone();
    for _ in 0..32 {
        let nst = named_simple_types
            .iter()
            .find(|st| st.name.local_name == cur_loc && st.name.namespace.as_deref() == cur_ns.as_deref())
            .or_else(|| {
                if cur_ns.is_none() {
                    named_simple_types.iter().find(|st| st.name.local_name == cur_loc)
                } else {
                    None
                }
            })?;
        match &nst.xsd_type {
            XsdType::Simple(p) => return Some(XsdType::Simple(*p)),
            XsdType::Complex(nq) => {
                cur_ns = nq.prefix.as_deref().and_then(|pfx| {
                    nst.local_props
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(p, _)| p == pfx)
                        .map(|(_, u)| u.clone())
                });
                cur_loc = nq.local_name.clone();
            }
            _ => return None,
        }
    }
    None
}

pub(crate) fn validate_simple_type_facets(
    st: DfdlSimpleType,
    props: &PropertyStore,
    elem_name: &str,
    invalid_restriction_policy: InvalidRestrictionPolicy,
) -> DFDLResult<()> {
    if st != DfdlSimpleType::String
        && props.get_property("pattern").is_some()
        && invalid_restriction_policy == InvalidRestrictionPolicy::Error
    {
        let msg = alloc::format!(
            "Schema Definition Error: Pattern restriction is only allowed on types derived from string on element '{}'",
            elem_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    let xsd_type_lower = match st {
        DfdlSimpleType::String => "string",
        DfdlSimpleType::Int => "int",
        DfdlSimpleType::Long => "long",
        DfdlSimpleType::Short => "short",
        DfdlSimpleType::Byte => "byte",
        DfdlSimpleType::UnsignedInt => "unsignedInt",
        DfdlSimpleType::UnsignedLong => "unsignedLong",
        DfdlSimpleType::UnsignedShort => "unsignedShort",
        DfdlSimpleType::UnsignedByte => "unsignedByte",
        DfdlSimpleType::Decimal => "decimal",
        DfdlSimpleType::Integer => "integer",
        DfdlSimpleType::NonNegativeInteger => "nonNegativeInteger",
        DfdlSimpleType::Float => "float",
        DfdlSimpleType::Double => "double",
        DfdlSimpleType::Boolean => "boolean",
        DfdlSimpleType::HexBinary => "hexBinary",
        DfdlSimpleType::Date => "date",
        DfdlSimpleType::Time => "time",
        DfdlSimpleType::DateTime => "dateTime",
    };

    // Validate lexical totalDigits/fractionDigits values before type-applicability checks.
    if let Some(td_str) = props.get_property("totalDigits") {
        match td_str.trim().parse::<i64>() {
            Ok(v) if v > 0 => {}
            Ok(_) => {
                let msg = alloc::format!(
                    "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '1' for type 'positiveInteger' (totalDigits facet must be a positive integer greater than 0) on element '{}'",
                    td_str, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            Err(_) => {
                let msg = alloc::format!(
                    "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '1' for type 'positiveInteger' (totalDigits facet value '{}' is not a valid positive integer) on element '{}'",
                    td_str, td_str, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }
    if let Some(fd_str) = props.get_property("fractionDigits") {
        match fd_str.trim().parse::<i64>() {
            Ok(v) if v >= 0 => {}
            Ok(_) => {
                let msg = alloc::format!(
                    "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '0' for type 'nonNegativeInteger' (fractionDigits) on element '{}'",
                    fd_str, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            Err(_) => {
                let msg = alloc::format!(
                    "Schema Definition Error: '{}' is not a valid value for 'integer' (fractionDigits) on element '{}'",
                    fd_str, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    // 1. Facet applicability:
    // minLength, maxLength, length are ONLY applicable to xs:string and xs:hexBinary.
    // XSD Part 2 §4.3.1–§4.3.3. (Note: 'length' is stored under 'xsdLength').
    if !matches!(st, DfdlSimpleType::String | DfdlSimpleType::HexBinary) {
        if props.get_property("xsdLength").is_some() {
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'length' is not valid for type '{:?}' on element '{}'",
                st, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if props.get_property("minLength").is_some() {
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'minLength' is not valid for type '{:?}' (facets minLength and maxLength are not allowed on type derived from {}) on element '{}'",
                st, xsd_type_lower, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if props.get_property("maxLength").is_some() {
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'maxLength' is not valid for type '{:?}' (facets minLength and maxLength are not allowed on type derived from {}) on element '{}'",
                st, xsd_type_lower, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }

    // 2. fractionDigits is ONLY applicable to xs:decimal and its derived integer types
    // (where fractionDigits must be 0 on integer types).
    let raw_xsd_type = props.meta().xsd_raw_type.as_deref().unwrap_or("");
    let is_integer_kind = matches!(
        st,
        DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger
    ) || matches!(raw_xsd_type, "integer" | "nonNegativeInteger");
    if let Some(fd_str) = props.get_property("fractionDigits") {
        if st != DfdlSimpleType::Decimal && !is_integer_kind {
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'fractionDigits' is not valid for type '{:?}' on element '{}'",
                st, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        if is_integer_kind && fd_str.trim().parse::<i64>() != Ok(0) {
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'fractionDigits' is not valid for type '{:?}' with value '{}' (must be '0' for integer types) on element '{}'",
                st, fd_str, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }

    // 2b. Ordering facets (minInclusive/maxInclusive/minExclusive/maxExclusive) do not apply
    // to unordered types (xs:string, xs:boolean, xs:hexBinary) per W3C XSD Part 2 §4.3.
    if matches!(
        st,
        DfdlSimpleType::String | DfdlSimpleType::Boolean | DfdlSimpleType::HexBinary
    ) {
        for ord_facet in &[
            "minInclusive",
            "maxInclusive",
            "minExclusive",
            "maxExclusive",
        ] {
            if props.get_property(ord_facet).is_some() {
                let msg = alloc::format!(
                    "Schema Definition Error: Facet '{}' is not applicable to type '{:?}' on element '{}'",
                    ord_facet, st, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    // 3. totalDigits is ONLY applicable to xs:decimal and integer derived types.
    if !matches!(
        st,
        DfdlSimpleType::Decimal
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger
            | DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte
    ) && props.get_property("totalDigits").is_some()
    {
        let msg = alloc::format!(
            "Schema Definition Error: Facet 'totalDigits' is not valid for type '{:?}' on element '{}'",
            st, elem_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }

    // 4. totalDigits vs fractionDigits relationship.
    if let Some(td_str) = props.get_property("totalDigits") {
        match td_str.parse::<u32>() {
            Ok(0) => {
                let msg = alloc::format!(
                    "Schema Definition Error: totalDigits facet must be a positive integer greater than 0 on element '{}'",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            Err(_) => {
                let msg = alloc::format!(
                    "Schema Definition Error: totalDigits facet value '{}' is not a valid positive integer on element '{}'",
                    td_str, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            Ok(td) => {
                if let Some(fd_str) = props.get_property("fractionDigits") {
                    if let Ok(fd) = fd_str.parse::<u32>() {
                        if fd > td {
                            let msg = alloc::format!(
                                "Schema Definition Error: FractionDigits facet must not exceed TotalDigits ({} > {}) on element '{}'",
                                fd, td, elem_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }
    }

    // 5. minLength and maxLength consistency:
    for facet_key in &["minLength", "maxLength", "xsdLength"] {
        if let Some(raw_l) = props.get_property(facet_key) {
            if let Ok(signed_l) = raw_l.trim().parse::<i64>() {
                if signed_l < 0 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '0' for type 'nonNegativeInteger' ({}) on element '{}'",
                        raw_l, facet_key, elem_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            } else {
                let msg = alloc::format!(
                    "Schema Definition Error: '{}' is not a valid value for 'integer' ({}) on element '{}'",
                    raw_l, facet_key, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }
    if let (Some(min_l_str), Some(max_l_str)) = (
        props.get_property("minLength"),
        props.get_property("maxLength"),
    ) {
        if let (Ok(min_l), Ok(max_l)) = (min_l_str.parse::<usize>(), max_l_str.parse::<usize>()) {
            if min_l > max_l {
                let msg = alloc::format!(
                    "Schema Definition Error: MinLength facet ({}) must be less than or equal to maxLength facet ({}) on element '{}'",
                    min_l, max_l, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    // 5b. length and minLength/maxLength cannot both be specified in the same restriction chain (XSD §4.3.1.4).
    if props.get_property("xsdLength").is_some()
        && (props.get_property("minLength").is_some() || props.get_property("maxLength").is_some())
    {
        let msg = alloc::format!(
            "Schema Definition Error: Facet restriction invalid due to length-minLength-maxLength: base or current restriction must not have a minLength facet if the current restriction has the minLength facet and the current restriction or base has the length facet on element '{}'",
            elem_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }

    // 6. Range facets cannot have value "NaN".
    for facet_name in &[
        "minInclusive",
        "maxInclusive",
        "minExclusive",
        "maxExclusive",
    ] {
        if let Some(val) = props.get_property(facet_name) {
            let val_clean = val.trim();
            if val_clean.eq_ignore_ascii_case("nan") {
                let msg = alloc::format!(
                    "Schema Definition Error: Facet '{}' cannot be NaN on element '{}'",
                    facet_name,
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    // 7. Numeric range facet bounds for integer types must be integer literals fitting their type.
    for facet_name in &[
        "minInclusive",
        "maxInclusive",
        "minExclusive",
        "maxExclusive",
    ] {
        if let Some(val_str) = props.get_property(facet_name) {
            let val_clean = val_str.trim();
            let fits = if is_integer_kind && val_clean.contains('.') {
                val_clean
                    .parse::<f64>()
                    .is_ok_and(|f| !f.is_nan() && f.is_finite())
            } else {
                match st {
                    DfdlSimpleType::Byte => val_clean.parse::<i8>().is_ok(),
                    DfdlSimpleType::Short => val_clean.parse::<i16>().is_ok(),
                    DfdlSimpleType::Int => val_clean.parse::<i32>().is_ok(),
                    DfdlSimpleType::Long => val_clean.parse::<i64>().is_ok(),
                    DfdlSimpleType::UnsignedByte => val_clean.parse::<u8>().is_ok(),
                    DfdlSimpleType::UnsignedShort => val_clean.parse::<u16>().is_ok(),
                    DfdlSimpleType::UnsignedInt => val_clean.parse::<u32>().is_ok(),
                    DfdlSimpleType::UnsignedLong => val_clean.parse::<u64>().is_ok(),
                    DfdlSimpleType::NonNegativeInteger => val_clean.parse::<u128>().is_ok(),
                    DfdlSimpleType::Integer => val_clean.parse::<i128>().is_ok(),
                    DfdlSimpleType::Decimal if raw_xsd_type == "nonNegativeInteger" => {
                        val_clean.parse::<u128>().is_ok()
                    }
                    DfdlSimpleType::Decimal if raw_xsd_type == "integer" => {
                        val_clean.parse::<i128>().is_ok()
                    }
                    _ => true,
                }
            };
            if !fits {
                let msg = alloc::format!(
                    "Schema Definition Error: Facet '{}' value '{}' does not fit in type '{:?}' on element '{}'",
                    facet_name, val_str, st, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    for facet_name in &["length", "minLength", "maxLength"] {
        if let Some(val_str) = props.get_property(facet_name) {
            if let Ok(v) = val_str.trim().parse::<i64>() {
                if v < 0 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '0' for type 'nonNegativeInteger' on element '{}'",
                        v, elem_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }
    }

    // 8. Inclusivity / Exclusivity conflict checks:
    if props.get_property("minInclusive").is_some() && props.get_property("minExclusive").is_some()
    {
        let msg = alloc::format!(
            "Schema Definition Error: minInclusive and minExclusive cannot both be specified on element '{}'",
            elem_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    if props.get_property("maxInclusive").is_some() && props.get_property("maxExclusive").is_some()
    {
        let msg = alloc::format!(
            "Schema Definition Error: maxInclusive and maxExclusive cannot both be specified on element '{}'",
            elem_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }

    if is_integer_kind {
        let min_i = if let Some(s) = props.get_property("minInclusive") {
            s.trim().parse::<i128>().ok().map(|v| (v, true))
        } else if let Some(s) = props.get_property("minExclusive") {
            s.trim().parse::<i128>().ok().map(|v| (v, false))
        } else {
            None
        };
        let max_i = if let Some(s) = props.get_property("maxInclusive") {
            s.trim().parse::<i128>().ok().map(|v| (v, true))
        } else if let Some(s) = props.get_property("maxExclusive") {
            s.trim().parse::<i128>().ok().map(|v| (v, false))
        } else {
            None
        };
        if let (Some((min_val, min_inc)), Some((max_val, max_inc))) = (min_i, max_i) {
            if min_val > max_val || (min_val == max_val && (!min_inc || !max_inc)) {
                let msg = alloc::format!(
                    "Schema Definition Error: {}({}) must be less than or equal to {}({}) on element '{}'",
                    if min_inc { "MinInclusive" } else { "MinExclusive" },
                    min_val,
                    if max_inc { "MaxInclusive" } else { "MaxExclusive" },
                    max_val,
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    } else {
        let min_b = if let Some(s) = props.get_property("minInclusive") {
            s.trim().parse::<f64>().ok().map(|v| (v, true))
        } else if let Some(s) = props.get_property("minExclusive") {
            s.trim().parse::<f64>().ok().map(|v| (v, false))
        } else {
            None
        };
        let max_b = if let Some(s) = props.get_property("maxInclusive") {
            s.trim().parse::<f64>().ok().map(|v| (v, true))
        } else if let Some(s) = props.get_property("maxExclusive") {
            s.trim().parse::<f64>().ok().map(|v| (v, false))
        } else {
            None
        };
        if let (Some((min_val, min_inc)), Some((max_val, max_inc))) = (min_b, max_b) {
            if min_val > max_val || (min_val == max_val && (!min_inc || !max_inc)) {
                let msg = alloc::format!(
                    "Schema Definition Error: {}({}) must be less than or equal to {}({}) on element '{}'",
                    if min_inc { "MinInclusive" } else { "MinExclusive" },
                    min_val,
                    if max_inc { "MaxInclusive" } else { "MaxExclusive" },
                    max_val,
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    Ok(())
}



impl SchemaCompiler<'_> {
    pub(crate) fn parse_element_node(
        &self,
        reader: &mut XmlReader,
        elem_qname: &dfdl_xml::XmlQName,
        attributes: &[Attribute],
        elem_location: dfdl_core::types::SourceLocation,
        ctx: super::ParseNodeContext<'_>,
        is_top_level: bool,
    ) -> DFDLResult<XsdElement> {
        let super::ParseNodeContext {
            xsd_prefixes,
            target_namespace,
            element_form_default,
        } = ctx;
        let mut name_opt = None;
        let mut ref_opt = None;
        let mut type_opt = None;
        let mut form_opt = None;
        let mut min_occurs = 1;
        let mut max_occurs = Some(1);
        let mut has_min_occurs_attr = false;
        let mut has_max_occurs_attr = false;
        let mut has_nillable_attr = false;
        let mut nillable = false;
        let mut default_val = None;
        let mut fixed_val = None;
        let mut local_props = PropertyStore::new();
        let (src_line, src_col) = reader.line_col_at(elem_location.byte_offset);
        local_props.meta_mut().source_line = Some(src_line);
        local_props.meta_mut().source_col = Some(src_col);
        let mut elem_val_errs: Vec<String> = Vec::new();

        for attr in attributes {
            if attr.name.prefix.is_some() {
                continue;
            }
            match attr.name.local_name {
                "name" => name_opt = Some(alloc::string::ToString::to_string(&attr.value)),
                "ref" => ref_opt = Some(alloc::string::ToString::to_string(&attr.value)),
                "type" => type_opt = Some(alloc::string::ToString::to_string(&attr.value)),
                "form" => {
                    if !matches!(attr.value.trim(), "qualified" | "unqualified") {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Invalid form '{}' on xs:element",
                                attr.value
                            ),
                        ));
                    }
                    form_opt = Some(alloc::string::ToString::to_string(attr.value.trim()));
                }
                "minOccurs" => {
                    has_min_occurs_attr = true;
                    min_occurs = attr.value.parse::<usize>().map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Invalid minOccurs attribute integer",
                        )
                    })?;
                }
                "maxOccurs" => {
                    has_max_occurs_attr = true;
                    if attr.value == "unbounded" {
                        max_occurs = None;
                    } else {
                        max_occurs = Some(attr.value.parse::<usize>().map_err(|_| {
                            DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Invalid maxOccurs attribute integer",
                            )
                        })?);
                    }
                }
                "nillable" => {
                    has_nillable_attr = true;
                    match attr.value.trim() {
                        "true" | "1" => nillable = true,
                        "false" | "0" => nillable = false,
                        other => {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid boolean value '{}' for attribute 'nillable'",
                                    other
                                ),
                            ));
                        }
                    }
                }
                "default" => default_val = Some(alloc::string::ToString::to_string(&attr.value)),
                "fixed" => fixed_val = Some(alloc::string::ToString::to_string(&attr.value)),
                _ => {}
            }
        }

        extract_dfdl_attributes_collecting(
            attributes,
            &mut local_props,
            Some("xs:element"),
            &mut elem_val_errs,
            is_top_level,
        )?;
        local_props.add_namespaces(&reader.in_scope_namespace_bindings());

        if let Some(ref raw_name) = name_opt {
            if !crate::annotation::is_valid_xml_ncname(raw_name) {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid NCName '{}' for xs:element/@name",
                    raw_name
                );
                if is_top_level {
                    if raw_name
                        .split_once(':')
                        .is_some_and(|(pfx, _)| reader.resolve_prefix(pfx).is_none())
                    {
                        elem_val_errs.push(alloc::format!(
                            "Schema Definition Error: Value '{}' is not facet-valid with respect to pattern for type 'NCName'",
                            raw_name
                        ));
                    } else {
                        local_props.add_deferred_schema_error(&msg);
                    }
                } else {
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        if is_top_level && (has_min_occurs_attr || has_max_occurs_attr || form_opt.is_some()) {
            // Defer to component lowering so unused global declarations in multi-root schemas do not break unrelated roots.
            local_props.add_deferred_schema_error(
                "Schema Definition Error: Global xs:element cannot specify 'minOccurs', 'maxOccurs', or 'form'",
            );
        }

        if default_val.is_some() && fixed_val.is_some() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Element '{}' cannot specify both 'default' and 'fixed' attributes",
                    name_opt.as_deref().unwrap_or("")
                ),
            ));
        }

        if let Some(ref r) = ref_opt {
            if name_opt.is_some()
                || type_opt.is_some()
                || has_nillable_attr
                || default_val.is_some()
                || fixed_val.is_some()
                || form_opt.is_some()
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: The 'name', 'type', 'nillable', 'default', 'fixed', and 'form' attributes cannot appear when 'ref' is specified on an element declaration",
                ));
            }
            local_props.meta_mut().element_ref = Some(String::from(r));
        }
        if form_opt.as_deref() == Some("qualified") {
            local_props.meta_mut().form_qualified = true;
        }

        if name_opt.is_none() && ref_opt.is_none() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: The 'name' attribute is required for an element declaration without 'ref'",
            ));
        }

        let parsed_ref = ref_opt.as_ref().map(|r| QName::parse(r));
        let name_str = name_opt
            .as_ref()
            .cloned()
            .or_else(|| parsed_ref.as_ref().map(|p| p.local_name.clone()))
            .unwrap_or_else(|| elem_qname.local_name.clone());

        let ref_ns = if let Some(ref p) = parsed_ref {
            if let Some(ref pref) = p.prefix {
                let Some(uri) = reader.resolve_prefix(pref) else {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Undeclared namespace prefix '{}' in element ref '{}'",
                            pref,
                            ref_opt.as_deref().unwrap_or("")
                        ),
                    ));
                };
                Some(alloc::string::ToString::to_string(uri))
            } else {
                reader
                    .resolve_default_ns()
                    .map(alloc::string::ToString::to_string)
            }
        } else {
            None
        };

        let is_qualified = if is_top_level {
            target_namespace.is_some()
        } else if let Some(ref form) = form_opt {
            form == "qualified" && target_namespace.is_some()
        } else if ref_opt.is_some() {
            ref_ns.is_some()
        } else {
            element_form_default && target_namespace.is_some()
        };

        let qname = if is_qualified {
            let effective_ns = if ref_opt.is_some() {
                ref_ns.as_deref()
            } else {
                target_namespace
            };
            if let Some(target_ns) = effective_ns {
                let prefix = reader.find_prefixes_for_uri(target_ns).into_iter().next();
                QName::with_namespace(target_ns, &name_str, prefix.as_deref())
            } else {
                QName::local(&name_str)
            }
        } else {
            QName::local(&name_str)
        };

        let mut inline_type = None;
        let mut inline_base_type_name = None;
        let mut in_complex_type = false;
        let mut elem_has_fmt = false;
        let mut st_has_fmt = false;
        let mut rest_has_fmt = false;
        let mut complex_type_has_model_group = false;
        let mut seen_rep_items: Vec<(String, RepRangeOrVal)> = Vec::new();
        let elem_default_ns_is_xsd =
            reader.resolve_default_ns() == Some("http://www.w3.org/2001/XMLSchema");
        // Capture whether `type`'s namespace resolves to XSD before consuming child events
        // pops any xmlns:* bindings declared directly on this <xs:element>.
        let type_is_xsd = match type_opt.as_deref().and_then(|t| t.split_once(':').map(|(p, _)| p)) {
            Some(p) => match reader.resolve_prefix(p) {
                Some(uri) => uri == "http://www.w3.org/2001/XMLSchema",
                None => xsd_prefixes.iter().any(|xp| xp == p),
            },
            None => elem_default_ns_is_xsd,
        };

        while let Some(event) = reader.next_event()? {
            match event {
                XmlEvent::StartElement {
                    ref name,
                    ref attributes,
                    ..
                } => {
                    let local = name.local_name.as_str();
                    if local == "sequence" {
                        if in_complex_type {
                            let seq = self.parse_sequence_node(reader, attributes, ctx)?;
                            inline_type = Some(XsdType::InlineSequence(seq));
                            complex_type_has_model_group = true;
                        } else if super::is_xsd_element_name(name, xsd_prefixes) {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: 'xs:sequence' is not allowed directly inside 'xs:element' without 'xs:complexType'",
                            ));
                        } else {
                            reader.push_back(event);
                            break;
                        }
                    } else if local == "choice" {
                        if in_complex_type {
                            let choice = self.parse_choice_node(
                                reader,
                                attributes,
                                xsd_prefixes,
                                target_namespace,
                                element_form_default,
                            )?;
                            inline_type = Some(XsdType::InlineChoice(choice));
                            complex_type_has_model_group = true;
                        } else if super::is_xsd_element_name(name, xsd_prefixes) {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: 'xs:choice' is not allowed directly inside 'xs:element' without 'xs:complexType'",
                            ));
                        } else {
                            reader.push_back(event);
                            break;
                        }

                    } else if local == "group" {
                        if in_complex_type {
                            let group_term =
                                self.parse_group_ref_node(reader, attributes, xsd_prefixes)?;
                            let seq = XsdSequence {
                                members: alloc::vec![group_term],
                                properties: PropertyStore::new(),
                            };
                            inline_type = Some(XsdType::InlineSequence(seq));
                            complex_type_has_model_group = true;
                        } else if super::is_xsd_element_name(name, xsd_prefixes) {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: 'xs:group' is not allowed directly inside 'xs:element' without 'xs:complexType'",
                            ));
                        } else {
                            reader.push_back(event);
                            break;
                        }
                    } else if local == "format" {
                        if crate::annotation::is_dfdl_ns(
                            name.namespace.as_deref(),
                            name.prefix.as_deref(),
                        ) {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:format annotation is not allowed on xs:element",
                            ));
                        }
                        if !in_complex_type {
                            extract_dfdl_attributes(attributes, &mut local_props)?;
                        }
                    } else if (local == "annotation" || local == "appinfo")
                        && super::is_xsd_element_name(name, xsd_prefixes)
                    {
                        let mut dummy_defs = Vec::new();
                        let mut dummy_fmts = Vec::new();
                        let mut dummy_schemes = Vec::new();
                        let mut dummy_val_errs = Vec::new();
                        if in_complex_type {
                            let mut ct_has_fmt = false;
                            let mut dummy_props = PropertyStore::new();
                            let mut targets = super::AnnotationParseTargets {
                                store: &mut dummy_props,
                                defined_vars: &mut dummy_defs,
                                defined_formats: &mut dummy_fmts,
                                defined_escape_schemes: &mut dummy_schemes,
                                validation_errors: &mut dummy_val_errs,
                                has_format_annotation: &mut ct_has_fmt,
                                owner_name: name_opt.as_deref(),
                            };
                            self.parse_annotation_container(
                                reader,
                                local,
                                &mut targets,
                                Some("xs:complexType"),
                                ctx,
                            )?;
                            if local == "appinfo"
                                || ct_has_fmt
                                || !dummy_props.bindings().is_empty()
                                || !dummy_defs.is_empty()
                                || !dummy_fmts.is_empty()
                                || !dummy_schemes.is_empty()
                                || !dummy_props.asserts().is_empty()
                                || !dummy_props.deferred_schema_errors().is_empty()
                                || dummy_props.discriminator_count > 0
                                || !dummy_props.set_variables().is_empty()
                                || !dummy_props.new_variable_instances().is_empty()
                            {
                                local_props.meta_mut().complex_type_annotation_warn = true;
                            }
                        } else {
                            if local == "appinfo"
                                && !Self::appinfo_source_is_dfdl(attributes, &mut local_props)
                            {
                                Self::skip_element_subtree(reader, local)?;
                                continue;
                            }
                            let (annot_comp, comp_has_fmt): (Option<&str>, &mut bool) =
                                (Some("xs:element"), &mut elem_has_fmt);
                            let mut targets = super::AnnotationParseTargets {
                                store: &mut local_props,
                                defined_vars: &mut dummy_defs,
                                defined_formats: &mut dummy_fmts,
                                defined_escape_schemes: &mut dummy_schemes,
                                validation_errors: &mut dummy_val_errs,
                                has_format_annotation: comp_has_fmt,
                                owner_name: name_opt.as_deref(),
                            };
                            self.parse_annotation_container(
                                reader,
                                local,
                                &mut targets,
                                annot_comp,
                                ctx,
                            )?;
                        }
                    } else if local == "assert"
                        && crate::annotation::is_dfdl_ns(
                            name.namespace.as_deref(),
                            name.prefix.as_deref(),
                        )
                    {
                        if in_complex_type {
                            continue;
                        }
                        Self::parse_assert_like_attributes(reader, attributes, &mut local_props, false)?;
                    } else if local == "complexType" {
                        if attributes.iter().any(|a| {
                            a.name.prefix.is_none()
                                && a.name.local_name == "mixed"
                                && matches!(a.value.trim(), "true" | "1")
                        }) {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: mixed=\"true\" is not supported on xs:complexType in DFDL",
                            ));
                        }
                        let mut ct_dummy = PropertyStore::new();
                        extract_dfdl_attributes_for_element(
                            attributes,
                            &mut ct_dummy,
                            Some("xs:complexType"),
                        )?;
                        in_complex_type = true;
                    } else if local == "simpleType" && !in_complex_type {
                        extract_dfdl_attributes_for_element(
                            attributes,
                            &mut local_props,
                            Some("xs:simpleType"),
                        )?;
                        local_props.update_namespaces(&reader.current_element_namespace_bindings());
                        let mut dummy_val_errs = Vec::new();
                        let res = self.parse_simple_type_body(
                            reader,
                            SimpleTypeBodyArgs {
                                ctx,
                                props: &mut local_props,
                                named_simple_types: None,
                                validation_errors: &mut dummy_val_errs,
                                owner_name: name_opt.as_deref(),
                                st_has_fmt: &mut st_has_fmt,
                                rest_has_fmt: &mut rest_has_fmt,
                                seen_rep_items: &mut seen_rep_items,
                            },
                        )?;
                        if res.has_type_def {
                            inline_type = Some(res.xsd_type);
                        }
                        if inline_base_type_name.is_none() {
                            inline_base_type_name = res.base_type_name;
                        }
                        if !dummy_val_errs.is_empty() {
                            elem_val_errs.extend(dummy_val_errs);
                        }
                    } else if super::is_xsd_element_name(name, xsd_prefixes)
                        && matches!(
                            local,
                            "attribute"
                                | "attributeGroup"
                                | "anyAttribute"
                                | "all"
                                | "any"
                                | "list"
                                | "complexContent"
                                | "simpleContent"
                                | "extension"
                                | "whiteSpace"
                                | "notation"
                                | "redefine"
                                | "unique"
                                | "key"
                                | "keyref"
                                | "selector"
                                | "field"
                        )
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                local
                            ),
                        ));
                    } else if is_top_level
                        && !in_complex_type
                        && name
                            .prefix
                            .as_deref()
                            .is_some_and(|p| xsd_prefixes.iter().any(|xp| xp == p))
                        && local != "union"
                    {
                        let qtag = if let Some(ref p) = name.prefix {
                            alloc::format!("{}:{}", p, local)
                        } else {
                            alloc::string::ToString::to_string(local)
                        };
                        elem_val_errs.push(alloc::format!(
                            "Schema Definition Error: Invalid element '{}' inside 'xs:element'",
                            qtag
                        ));
                        let mut sub_depth: usize = 1;
                        while sub_depth > 0 {
                            match reader.next_event()? {
                                Some(XmlEvent::StartElement { .. }) => {
                                    sub_depth = sub_depth.saturating_add(1);
                                }
                                Some(XmlEvent::EndElement { .. }) => {
                                    sub_depth = sub_depth.saturating_sub(1);
                                }
                                None => break,
                                _ => {}
                            }
                        }
                    } else {
                        reader.push_back(event);
                        break;
                    }
                }
                XmlEvent::EndElement { ref name, .. } => {
                    let local = name.local_name.as_str();
                    if local == "complexType" {
                        if in_complex_type {
                            in_complex_type = false;
                            if !complex_type_has_model_group {
                                inline_type = Some(XsdType::EmptyComplex);
                            }
                        }
                    } else if local == "element" && super::is_xsd_element_name(name, xsd_prefixes) {
                        break;
                    } else if local == "annotation"
                        || local == "appinfo"
                        || local == "format"
                        || local == "assert"
                        || local == "discriminator"
                    {
                        // Child end tags, skip
                    } else {
                        reader.push_back(event);
                        break;
                    }
                }
                _ => {}
            }
        }

        if ref_opt.is_some() && inline_type.is_some() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: xs:element with 'ref' cannot contain an inline type definition",
            ));
        }
        if type_opt.is_some() && inline_type.is_some() {
            // Defer until after simpleType facet validation in pre-resolution so XSD facet
            // diagnostics surface first when schemas combine type= with inline simpleType.
            local_props.meta_mut().type_and_inline_conflict = true;
        }

        let elem_type = if let Some(ref it) = inline_type {
            if let Some(ref base_n) = inline_base_type_name {
                let local_base = base_n.split_once(':').map_or(base_n.as_str(), |(_, l)| l);
                if matches!(local_base, "decimal" | "integer" | "nonNegativeInteger") {
                    local_props.meta_mut().xsd_raw_type = Some(String::from(local_base));
                } else if local_base == "anyURI" {
                    local_props.meta_mut().xsd_any_uri = true;
                }
            }
            it.clone()
        } else if let Some(ref type_name) = type_opt {
            let parsed = self.parse_xsd_type_name_resolved(type_name, type_is_xsd);
            if type_is_xsd {
                let local_t = type_name.trim().split_once(':').map_or(type_name.trim(), |(_, l)| l);
                if matches!(local_t, "decimal" | "integer" | "nonNegativeInteger") {
                    local_props.meta_mut().xsd_raw_type = Some(String::from(local_t));
                } else if local_t == "anyURI" {
                    local_props.meta_mut().xsd_any_uri = true;
                }
            }
            if type_name.matches(':').count() > 1 {
                let msg = alloc::format!(
                    "Schema Definition Error: Error loading schema: '{}' is not a valid value for 'QName' (Unknown type '{}' on element '{}')",
                    type_name, type_name, name_str
                );
                local_props.add_deferred_schema_error(&msg);
            } else if type_is_xsd && matches!(parsed, XsdType::Complex(_)) {
                let msg = alloc::format!(
                    "Schema Definition Error: Error resolving component '{}' (No type definition found for '{}' on element '{}')",
                    type_name, type_name, name_str
                );
                // Defer to component lowering so unused top-level elements in multi-root
                // schemas do not abort compilation of unrelated valid roots.
                local_props.add_deferred_schema_error(&msg);
            }
            parsed
        } else {
            XsdType::Simple(DfdlSimpleType::String)
        };

        let effective_type_name = type_opt.clone().or_else(|| inline_base_type_name.clone());

        if !in_complex_type {
            let elem_rep_type = local_props.get_property("repType").map(String::from);
            if let Some(ref rep_type_name) = elem_rep_type {
                if inline_base_type_name.is_some() && seen_rep_items.is_empty() {
                    let has_enums = local_props.bindings().iter().any(|b| b.key == "enumeration");
                    if !has_enums {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: A type with dfdlx:repType must define at least one enumeration.",
                        ));
                    }
                    local_props.meta_mut().needs_rep_values = Some(String::from(rep_type_name));
                }
                if type_opt.is_some() && inline_base_type_name.is_none() {
                    let msg = alloc::format!(
                        "Schema Definition Error: A simpleType with dfdlx:repType '{}' must have an xs:restriction base. A restriction is required.",
                        rep_type_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
            let has_ovc = local_props.get_property("outputValueCalc").is_some();
            let has_reptype = elem_rep_type.is_some();
            if has_ovc && has_reptype {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:outputValueCalc and dfdlx:repType cannot be defined on the same element",
                ));
            }
        }

        if !elem_val_errs.is_empty() {
            local_props.meta_mut().validation_errors = elem_val_errs;
        }
        Ok(XsdElement {
            name: qname,
            elem_type,
            type_name: effective_type_name,
            min_occurs,
            max_occurs,
            is_nillable: nillable,
            default_value: default_val,
            fixed_value: fixed_val,
            properties: local_props,
        })
    }

    /// Parses the inner body of an `<xs:simpleType>` (inline or top-level) up to its closing `</xs:simpleType>`.
    pub(crate) fn parse_simple_type_body(
        &self,
        reader: &mut XmlReader,
        args: SimpleTypeBodyArgs<'_>,
    ) -> DFDLResult<SimpleTypeBodyResult> {
        let SimpleTypeBodyArgs {
            ctx,
            props,
            named_simple_types,
            validation_errors,
            owner_name,
            st_has_fmt,
            rest_has_fmt,
            seen_rep_items,
        } = args;
        let super::ParseNodeContext { xsd_prefixes, .. } = ctx;
        let mut xsd_type = XsdType::Simple(DfdlSimpleType::String);
        let mut base_type_name: Option<String> = None;
        let mut has_type_def = false;

        let mut depth: usize = 1;
        let mut in_direct_restriction = false;
        let mut in_union = false;
        let mut union_member_store: Option<PropertyStore> = None;

        while let Some(sub_ev) = reader.next_event()? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref child_name,
                    ref attributes,
                    ..
                } => {
                    depth = depth.saturating_add(1);
                    let child_local = child_name.local_name.as_str();
                    if depth == 2 {
                        if !matches!(child_local, "annotation" | "appinfo" | "format") {
                            let comp_tag = if child_local == "restriction" {
                                "xs:restriction"
                            } else {
                                child_local
                            };
                            extract_dfdl_attributes_for_element(attributes, props, Some(comp_tag))?;
                        }
                        props.update_namespaces(&reader.current_element_namespace_bindings());
                    }
                    if super::is_xsd_element_name(child_name, xsd_prefixes)
                        && matches!(
                            child_local,
                            "attribute"
                                | "attributeGroup"
                                | "anyAttribute"
                                | "all"
                                | "any"
                                | "list"
                                | "complexContent"
                                | "simpleContent"
                                | "extension"
                                | "whiteSpace"
                                | "notation"
                                | "redefine"
                                | "unique"
                                | "key"
                                | "keyref"
                                | "selector"
                                | "field"
                        )
                    {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                child_local
                            ),
                        ));
                    }
                    if depth == 2 && child_local == "union" {
                        in_union = true;
                        if let Some(member_types) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "memberTypes")
                            .map(|a| &a.value[..])
                        {
                            props.meta_mut().union_member_types = Some(String::from(member_types));
                            if let Some(first_type) = member_types.split_whitespace().next() {
                                let (parsed_type, _) = self.parse_xsd_type_name_in_scope(
                                    reader,
                                    first_type,
                                    xsd_prefixes,
                                );
                                match parsed_type {
                                    XsdType::Simple(p) => {
                                        xsd_type = XsdType::Simple(p);
                                        has_type_def = true;
                                    }
                                    XsdType::Complex(ref q) => {
                                        if let Some(nsts) = named_simple_types {
                                            let resolved = resolve_named_simple_base_in_slice(
                                                nsts, reader, q,
                                            );
                                            if resolved.is_none() {
                                                props.meta_mut().union_member_base =
                                                    Some(String::from(first_type));
                                            }
                                            xsd_type =
                                                resolved.unwrap_or(XsdType::Simple(DfdlSimpleType::String));
                                            has_type_def = true;
                                        }
                                    }
                                    other => {
                                        xsd_type = other;
                                        has_type_def = true;
                                    }
                                }
                            }
                        }
                    } else if in_union && depth == 3 && child_local == "simpleType" {
                        let mut ms = PropertyStore::new();
                        ms.update_namespaces(&reader.in_scope_namespace_bindings());
                        union_member_store = Some(ms);
                    } else if depth == 2 && child_local == "restriction" {
                        in_direct_restriction = true;
                        if let Some(base) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "base")
                            .map(|a| &a.value[..])
                        {
                            if base.starts_with(char::is_whitespace)
                                || base.ends_with(char::is_whitespace)
                            {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Failed to resolve base property reference for xs:restriction: '{}'",
                                    base
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            let (parsed_st_type, is_xsd) =
                                self.parse_xsd_type_name_in_scope(reader, base, xsd_prefixes);
                            if is_xsd {
                                let local_base = base.split_once(':').map_or(base, |(_, l)| l);
                                if matches!(local_base, "decimal" | "integer" | "nonNegativeInteger") {
                                    props.meta_mut().xsd_raw_type = Some(String::from(local_base));
                                } else if local_base == "anyURI" {
                                    props.meta_mut().xsd_any_uri = true;
                                }
                            }
                            if is_xsd && matches!(parsed_st_type, XsdType::Complex(_)) {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Unknown base type for xs:restriction: '{}'",
                                    base
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            xsd_type = parsed_st_type;
                            base_type_name = Some(String::from(base));
                            has_type_def = true;
                        } else {
                            // Defer missing-base SDE until after facet validation in pre-resolution.
                            props.meta_mut().restriction_missing_base = true;
                        }
                    } else if in_union && child_local == "restriction" {
                        if let Some(base) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "base")
                            .map(|a| &a.value[..])
                        {
                            let (parsed, _) =
                                self.parse_xsd_type_name_in_scope(reader, base, xsd_prefixes);
                            match parsed {
                                XsdType::Simple(p) => {
                                    if named_simple_types.is_some() || !has_type_def {
                                        xsd_type = XsdType::Simple(p);
                                        has_type_def = true;
                                    }
                                }
                                XsdType::Complex(ref q) => {
                                    if let Some(nsts) = named_simple_types {
                                        let resolved =
                                            resolve_named_simple_base_in_slice(nsts, reader, q);
                                        if resolved.is_none()
                                            && props.meta().union_member_base.is_none()
                                        {
                                            props.meta_mut().union_member_base =
                                                Some(String::from(base));
                                        }
                                        xsd_type =
                                            resolved.unwrap_or(XsdType::Simple(DfdlSimpleType::String));
                                        has_type_def = true;
                                    }
                                }
                                _ => {}
                            }
                            if base_type_name.is_none() {
                                base_type_name = Some(String::from(base));
                            }
                        }
                    } else if (in_direct_restriction || union_member_store.is_some())
                        && matches!(
                            child_local,
                            "minInclusive"
                                | "maxInclusive"
                                | "minExclusive"
                                | "maxExclusive"
                                | "pattern"
                                | "enumeration"
                                | "minLength"
                                | "maxLength"
                                | "totalDigits"
                                | "fractionDigits"
                                | "length"
                        )
                    {
                        if let Some(val) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "value")
                            .map(|a| &a.value[..])
                        {
                            let is_inline_union_member = union_member_store.is_some();
                            let target_store = union_member_store.as_mut().unwrap_or(props);
                            if child_local == "enumeration" {
                                target_store.add_enumeration(val)?;
                                if !is_inline_union_member {
                                    parse_and_validate_enumeration_rep_attributes(
                                        attributes,
                                        val,
                                        target_store,
                                        seen_rep_items,
                                    )?;
                                }
                            } else if child_local == "pattern" {
                                let combined = match target_store.get_property("pattern") {
                                    Some(prev) => alloc::format!("({})|({})", prev, val),
                                    None => String::from(val),
                                };
                                let _ = target_store.set_property("pattern", &combined);
                            } else {
                                let prop_name = if child_local == "length" {
                                    "xsdLength"
                                } else {
                                    child_local
                                };
                                let _ = target_store.set_property(prop_name, val);
                            }
                        }
                    } else if matches!(child_local, "annotation" | "appinfo" | "format") {
                        let mut dummy_vars = Vec::new();
                        let mut dummy_fmts = Vec::new();
                        let mut dummy_schemes = Vec::new();
                        let (annot_comp, comp_has_fmt): (Option<&str>, &mut bool) =
                            if in_direct_restriction {
                                (Some("xs:restriction"), rest_has_fmt)
                            } else {
                                (Some("xs:simpleType"), st_has_fmt)
                            };
                        let mut targets = super::AnnotationParseTargets {
                            store: props,
                            defined_vars: &mut dummy_vars,
                            defined_formats: &mut dummy_fmts,
                            defined_escape_schemes: &mut dummy_schemes,
                            validation_errors,
                            has_format_annotation: comp_has_fmt,
                            owner_name,
                        };
                        self.parse_annotation_container(
                            reader,
                            child_local,
                            &mut targets,
                            annot_comp,
                            ctx,
                        )?;
                        depth = depth.saturating_sub(1);
                    }
                }
                XmlEvent::EndElement { name: ref end_n, .. } => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                    if end_n.local_name == "restriction" && depth == 1 {
                        in_direct_restriction = false;
                    } else if end_n.local_name == "simpleType" && depth == 2 && in_union {
                        if let Some(ms) = union_member_store.take() {
                            props.add_union_member(ms);
                        }
                    } else if end_n.local_name == "union" && depth == 1 {
                        in_union = false;
                    }
                }
                _ => {}
            }
        }

        Ok(SimpleTypeBodyResult {
            xsd_type,
            base_type_name,
            has_type_def,
        })
    }

    /// Parses an XSD type reference string with a pre-resolved XMLSchema-namespace flag.
    pub(crate) fn parse_xsd_type_name_resolved(
        &self,
        type_name: &str,
        is_xsd_ns: bool,
    ) -> XsdType {
        let clean = type_name.trim();
        let (prefix_opt, name) = if let Some((p, l)) = clean.split_once(':') {
            (Some(p), l)
        } else {
            (None, clean)
        };

        if is_xsd_ns {
            match name {
                "int" => return XsdType::Simple(DfdlSimpleType::Int),
                "long" => return XsdType::Simple(DfdlSimpleType::Long),
                "integer" => return XsdType::Simple(DfdlSimpleType::Integer),
                "nonNegativeInteger" => return XsdType::Simple(DfdlSimpleType::NonNegativeInteger),
                "short" => return XsdType::Simple(DfdlSimpleType::Short),
                "byte" => return XsdType::Simple(DfdlSimpleType::Byte),
                "unsignedInt" => return XsdType::Simple(DfdlSimpleType::UnsignedInt),
                "unsignedLong" => return XsdType::Simple(DfdlSimpleType::UnsignedLong),
                "unsignedShort" => return XsdType::Simple(DfdlSimpleType::UnsignedShort),
                "unsignedByte" => return XsdType::Simple(DfdlSimpleType::UnsignedByte),
                "boolean" => return XsdType::Simple(DfdlSimpleType::Boolean),
                "float" => return XsdType::Simple(DfdlSimpleType::Float),
                "double" => return XsdType::Simple(DfdlSimpleType::Double),
                "hexBinary" => return XsdType::Simple(DfdlSimpleType::HexBinary),
                "dateTime" => return XsdType::Simple(DfdlSimpleType::DateTime),
                "date" => return XsdType::Simple(DfdlSimpleType::Date),
                "time" => return XsdType::Simple(DfdlSimpleType::Time),
                "decimal" => return XsdType::Simple(DfdlSimpleType::Decimal),
                "string" | "anyURI" => {
                    return XsdType::Simple(DfdlSimpleType::String);
                }
                _ => {}
            }
        }

        XsdType::Complex(QName::new(
            String::from(name),
            prefix_opt.map(String::from),
            None,
        ))
    }

    /// Resolves whether `type_name` refers to an XSD built-in simpleType in the current XML scope.
    pub(crate) fn parse_xsd_type_name_in_scope(
        &self,
        reader: &XmlReader,
        type_name: &str,
        xsd_prefixes: &[String],
    ) -> (XsdType, bool) {
        let clean = type_name.trim();
        let default_ns_is_xsd =
            reader.resolve_default_ns() == Some("http://www.w3.org/2001/XMLSchema");
        let is_xsd = match clean.split_once(':') {
            Some((p, _)) => {
                reader.resolve_prefix(p) == Some("http://www.w3.org/2001/XMLSchema")
                    || xsd_prefixes.iter().any(|xp| xp == p)
            }
            None => default_ns_is_xsd,
        };
        (self.parse_xsd_type_name_resolved(clean, is_xsd), is_xsd)
    }

    pub(crate) fn parse_xsd_type_name_with_default(
        &self,
        type_name: &str,
        xsd_prefixes: &[String],
        default_ns_is_xsd: bool,
    ) -> XsdType {
        let clean = type_name.trim();
        let is_xsd_ns = match clean.split_once(':') {
            Some((p, _)) => xsd_prefixes.iter().any(|xp| xp == p),
            None => default_ns_is_xsd,
        };
        self.parse_xsd_type_name_resolved(clean, is_xsd_ns)
    }

    pub(crate) fn parse_xsd_type_name(&self, type_name: &str, xsd_prefixes: &[String]) -> XsdType {
        self.parse_xsd_type_name_with_default(type_name, xsd_prefixes, false)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RepRangeOrVal {
    Single(i64, String),
    Range(i64, i64, String),
}

pub(crate) fn parse_and_validate_enumeration_rep_attributes(
    attributes: &[Attribute],
    val: &str,
    st_props: &mut PropertyStore,
    seen_rep_items: &mut Vec<(String, RepRangeOrVal)>,
) -> DFDLResult<()> {
    let ranges_attr = attributes.iter().find(|a| {
        (is_dfdlx_ns(a.name.namespace.as_deref(), a.name.prefix)
            || is_dfdl_ns(a.name.namespace.as_deref(), a.name.prefix)
            || (a.name.namespace.is_none() && a.name.prefix.is_none()))
            && a.name.local_name == "repValueRanges"
    });
    if let Some(attr) = ranges_attr {
        let tokens: Vec<&str> = attr.value.split_whitespace().collect();
        if !tokens.len().is_multiple_of(2) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdlx:repValueRanges must have an even number of values",
            ));
        }
        for chunk in tokens.chunks(2) {
            let (Some(&c0), Some(&c1)) = (chunk.first(), chunk.get(1)) else {
                continue;
            };
            let low: i64 = c0.parse().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Could not parse value in dfdlx:repValueRanges as integer",
                )
            })?;
            let high: i64 = c1.parse().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Could not parse value in dfdlx:repValueRanges as integer",
                )
            })?;
            if low > high {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: In dfdlx:repValueRanges, low value must be less than or equal to high value",
                ));
            }
            let range_str = alloc::format!("{} {}", c0, c1);
            for (_, existing) in seen_rep_items.iter() {
                match existing {
                    RepRangeOrVal::Single(s, raw) => {
                        if *s >= low && *s <= high {
                            let msg = alloc::format!(
                                "Schema Definition Error: Overlapping dfdlx:repValueRanges '{}' and dfdlx:repValues '{}'",
                                range_str, raw
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    RepRangeOrVal::Range(el, eh, raw) => {
                        if low <= *eh && high >= *el {
                            let msg = alloc::format!(
                                "Schema Definition Error: Overlapping dfdlx:repValueRanges '{}' and dfdlx:repValueRanges '{}'",
                                range_str, raw
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
            seen_rep_items.push((String::from(val), RepRangeOrVal::Range(low, high, range_str)));
        }
    }

    let values_attr = attributes.iter().find(|a| {
        (is_dfdlx_ns(a.name.namespace.as_deref(), a.name.prefix)
            || is_dfdl_ns(a.name.namespace.as_deref(), a.name.prefix)
            || (a.name.namespace.is_none() && a.name.prefix.is_none()))
            && a.name.local_name == "repValues"
    });
    if let Some(attr) = values_attr {
        let mut has_token = false;
        for tok in attr.value.split_whitespace() {
            has_token = true;
            let v: i64 = tok.parse().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Could not parse value in dfdlx:repValues as integer",
                )
            })?;
            for (_, existing) in seen_rep_items.iter() {
                match existing {
                    RepRangeOrVal::Single(s, raw) => {
                        if *s == v {
                            let msg = alloc::format!(
                                "Schema Definition Error: Overlapping dfdlx:repValues '{}' and dfdlx:repValues '{}'",
                                tok, raw
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    RepRangeOrVal::Range(el, eh, raw) => {
                        if v >= *el && v <= *eh {
                            let msg = alloc::format!(
                                "Schema Definition Error: Overlapping dfdlx:repValueRanges '{}' and dfdlx:repValues '{}'",
                                raw, tok
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
            seen_rep_items.push((String::from(val), RepRangeOrVal::Single(v, String::from(tok))));
        }
        if !has_token {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: '' is not a valid value for 'NonEmptyListofDFDLStringLiteralOrNonEmptyListOfInteger'",
            ));
        }
    }

    if let Some(attr) = values_attr {
        for tok in attr.value.split_whitespace() {
            st_props.add_enumeration_rep(val, tok);
        }
    }

    if let Some(attr) = ranges_attr {
        for chunk in attr.value.split_whitespace().collect::<Vec<_>>().chunks(2) {
            if let (Some(&c0), Some(&c1)) = (chunk.first(), chunk.get(1)) {
                if let (Ok(low), Ok(high)) = (c0.parse::<i64>(), c1.parse::<i64>()) {
                    if high.saturating_sub(low) <= 100_000 {
                        for r in low..=high {
                            let r_str = alloc::format!("{}", r);
                            st_props.add_enumeration_rep(val, &r_str);
                        }
                    } else {
                        st_props.add_enumeration_rep(val, c0);
                    }
                }
            }
        }
    }

    Ok(())
}


//! Post-resolution `dfdlx:repType`, `prefixLengthType`, facet, and binary/decimal alignment validation.
//!
//! Normative reference: [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/), [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/).

use alloc::collections::BTreeSet;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::schema::ir::{CompiledType, ResolvedProperties};
use dfdl_core::types::QName;

use dfdl_core::schema::builder::compute_type_implicit_alignment;
use crate::compiler::{InvalidRestrictionPolicy, SchemaCompiler};
use crate::xsd_ast::{XsdElement, XsdSchema, XsdType};

pub(crate) fn check_facets_contradict_warnings(
    props: &ResolvedProperties,
    warnings: &mut alloc::vec::Vec<alloc::string::String>,
) {
    let facets = &props.facets;
    if facets.enumeration.is_empty() {
        return;
    }
    for ev in &facets.enumeration {
        let ev_len = ev.chars().count();
        if let Some(min_l) = facets.min_length {
            if ev_len < min_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet minLength ({})",
                    ev, min_l
                ));
            }
        }
        if let Some(max_l) = facets.max_length {
            if ev_len > max_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet maxLength ({})",
                    ev, max_l
                ));
            }
        }
        if let Some(exact_l) = facets.length {
            if ev_len != exact_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet length ({})",
                    ev, exact_l
                ));
            }
        }
    }
}

impl SchemaCompiler<'_> {
    pub(super) fn validate_rep_type_and_facets_resolved(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        args: &super::super::ResolvedValidationArgs<'_>,
        resolved_props: &mut ResolvedProperties,
        warnings: &mut alloc::vec::Vec<alloc::string::String>,
    ) -> DFDLResult<()> {
        let &super::super::ResolvedValidationArgs {
            target_global: _,
            parent_props,
            effective_elem_props,
            elem_scope: _,
            compiled_type,
            ref direct_prefix_desc,
            elem_has_direct_pat: _,
        } = args;
        if let Some(ref desc) = direct_prefix_desc {
            resolved_props.prefix_length_type = Some(alloc::boxed::Box::new(desc.clone()));
        }
        if self.invalid_restriction_policy == InvalidRestrictionPolicy::Ignore {
            if let CompiledType::Simple(st) = compiled_type {
                if *st != DfdlSimpleType::String {
                    resolved_props.facets.pattern = None;
                    resolved_props.facets.compiled_pattern = None;
                    resolved_props.facets.extra_patterns = alloc::boxed::Box::new([]);
                }
            }
        }
        // If dfdlx:repType is present, resolve representation simple type and inherit representation properties.
        if matches!(compiled_type, CompiledType::Complex(_)) {
            if let Some(rt) = elem
                .properties
                .get_property_or_inherited(PropertyKey::RepType, Some(effective_elem_props))
            {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: DFDL property was ignored: repType=\"{}\"",
                    rt
                ));
            }
            if let Some(ref mut ext) = resolved_props.ext {
                ext.rep_type = None;
                ext.rep_simple_type = None;
            }
        } else if let Some(rep_type_str) = resolved_props.rep_type().map(alloc::string::String::from) {
            let parsed_rep = QName::parse(&rep_type_str);
            let rep_ns = if let Some(ref pfx) = parsed_rep.prefix {
                let resolved = effective_elem_props
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(p, _)| p == pfx)
                    .map(|(_, uri)| uri.as_str());
                if resolved.is_none() {
                    let msg = alloc::format!(
                        "Schema Definition Error: Undeclared prefix '{}' in dfdlx:repType '{}'",
                        pfx, rep_type_str
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                resolved
            } else {
                effective_elem_props
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(p, _)| p.is_empty())
                    .map(|(_, uri)| uri.as_str())
                    .or(elem.name.namespace.as_deref())
                    .or(schema.target_namespace.as_deref())
            };
            let rep_st_opt = if rep_ns == Some("http://www.w3.org/2001/XMLSchema") {
                None
            } else {
                schema
                    .find_named_simple_type(rep_ns, &parsed_rep.local_name)
                    .or_else(|| {
                        if parsed_rep.prefix.is_none() {
                            schema.find_named_simple_type_by_local(&parsed_rep.local_name)
                        } else {
                            None
                        }
                    })
            };
            if let Some(rep_st) = rep_st_opt {
                let mut rep_props_resolved = rep_st.effective_props.clone();
                let mut curr_rep = &rep_st.xsd_type;
                let mut curr_rep_ns = rep_st.local_props.in_scope_namespaces();
                let mut visited: BTreeSet<(Option<alloc::string::String>, alloc::string::String)> =
                    BTreeSet::new();
                visited.insert((
                    rep_st.name.namespace.as_deref().map(alloc::string::String::from),
                    rep_st.name.local_name.clone(),
                ));
                let mut is_raw_dec =
                    rep_st.local_props.meta().xsd_raw_type.as_deref() == Some("decimal");
                while let XsdType::Complex(ref next_qname) = curr_rep {
                    let next_ns = if let Some(ref pfx) = next_qname.prefix {
                        curr_rep_ns
                            .iter()
                            .rfind(|(p, _)| p == pfx)
                            .map(|(_, u)| u.as_str())
                    } else {
                        next_qname.namespace.as_deref().or_else(|| {
                            curr_rep_ns
                                .iter()
                                .rfind(|(p, _)| p.is_empty())
                                .map(|(_, u)| u.as_str())
                        })
                    };
                    let vkey = (
                        next_ns.map(alloc::string::String::from),
                        next_qname.local_name.clone(),
                    );
                    if !visited.insert(vkey) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Circular dfdlx:repType simpleType chain detected involving '{}'",
                            next_qname.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    if let Some(next_st) = schema
                        .find_named_simple_type(next_ns, &next_qname.local_name)
                        .or_else(|| {
                            if next_qname.prefix.is_none() {
                                schema.find_named_simple_type_by_local(&next_qname.local_name)
                            } else {
                                None
                            }
                        })
                    {
                        if next_st.local_props.meta().xsd_raw_type.as_deref() == Some("decimal") {
                            is_raw_dec = true;
                        }
                        for b in next_st.effective_props.bindings() {
                            if rep_props_resolved.get_property(&b.key).is_none() {
                                let _ = rep_props_resolved.set_property(&b.key, &b.value);
                            }
                        }
                        curr_rep = &next_st.xsd_type;
                        curr_rep_ns = next_st.local_props.in_scope_namespaces();
                    } else {
                        let msg = alloc::format!(
                            "Schema Definition Error: Unresolved base simpleType '{}' in dfdlx:repType '{}'",
                            next_qname.local_name, rep_type_str
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                self.resolve_ref_formats(&mut rep_props_resolved, &schema.defined_formats)?;
                if let XsdType::Simple(st) = curr_rep {
                    let is_int_subtype = !is_raw_dec
                        && matches!(
                            st,
                            DfdlSimpleType::Byte
                                | DfdlSimpleType::UnsignedByte
                                | DfdlSimpleType::Short
                                | DfdlSimpleType::UnsignedShort
                                | DfdlSimpleType::Int
                                | DfdlSimpleType::UnsignedInt
                                | DfdlSimpleType::Long
                                | DfdlSimpleType::UnsignedLong
                                | DfdlSimpleType::Decimal
                                | DfdlSimpleType::Integer
                                | DfdlSimpleType::NonNegativeInteger
                        );
                    if !is_int_subtype {
                        let actual_name = match st {
                            DfdlSimpleType::String => "xs:string",
                            DfdlSimpleType::Float => "xs:float",
                            DfdlSimpleType::Double => "xs:double",
                            DfdlSimpleType::Boolean => "xs:boolean",
                            DfdlSimpleType::HexBinary => "xs:hexBinary",
                            DfdlSimpleType::Date => "xs:date",
                            DfdlSimpleType::Time => "xs:time",
                            DfdlSimpleType::DateTime => "xs:dateTime",
                            _ => "non-integer",
                        };
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdlx:repType '{}' must be derived from xs:integer, not {}",
                            rep_type_str, actual_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    resolved_props.ext_mut().rep_simple_type = Some(*st);
                }
                if let Some(needs_rep) = effective_elem_props.meta().needs_rep_values.as_deref() {
                    let msg = alloc::format!(
                        "Schema Definition Error: enumerations must define dfdlx:repValues or dfdlx:repValueRanges when dfdlx:repType '{}' is defined",
                        needs_rep
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                let structural_parent =
                    crate::compiler::lower::helpers::structural_parent_context(parent_props);
                let resolved_rep_props = rep_props_resolved
                    .to_resolved_properties_with_limits(
                        Some(&structural_parent),
                        &self.resource_limits(),
                    )?;
                if resolved_rep_props.length_kind != dfdl_core::schema::ir::LengthKind::Implicit
                    || resolved_rep_props.length.is_some()
                    || resolved_rep_props.length_prop.is_some()
                {
                    resolved_props.length_kind = resolved_rep_props.length_kind;
                    resolved_props.length = resolved_rep_props.length;
                    resolved_props.length_prop = resolved_rep_props.length_prop.clone();
                }
                if resolved_rep_props.representation != dfdl_core::schema::ir::Representation::Text {
                    resolved_props.representation = resolved_rep_props.representation;
                }
                resolved_props.length_units = resolved_rep_props.length_units;
                resolved_props.alignment = resolved_rep_props.alignment;
                resolved_props.alignment_units = resolved_rep_props.alignment_units;
                resolved_props.binary_number_rep = resolved_rep_props.binary_number_rep;
                resolved_props.byte_order = resolved_rep_props.byte_order;
                resolved_props.bit_order = resolved_rep_props.bit_order;
                resolved_props.encoding = resolved_rep_props.encoding.clone();
                if resolved_props.prefix_length_type.is_none() {
                    resolved_props.prefix_length_type = resolved_rep_props.prefix_length_type.clone();
                }
                resolved_props.text_number_extras_mut().text_number_pattern =
                    resolved_rep_props.text_number_pattern().map(alloc::string::String::from);
                resolved_props.text_number_rep = resolved_rep_props.text_number_rep;
                resolved_props.text_standard_base = resolved_rep_props.text_standard_base;
                if let Some(prop) = resolved_rep_props.text_standard_decimal_separator_prop() {
                    resolved_props
                        .text_number_extras_mut()
                        .text_standard_decimal_separator_prop = prop.clone();
                }
                if let Some(prop) = resolved_rep_props.text_standard_grouping_separator_prop() {
                    resolved_props
                        .text_number_extras_mut()
                        .text_standard_grouping_separator_prop = prop.clone();
                }
                resolved_props.text_pad_kind = resolved_rep_props.text_pad_kind;
                resolved_props.text_trim_kind = resolved_rep_props.text_trim_kind;
            } else {
                let parsed = self.parse_xsd_type_name(&rep_type_str, &schema.xsd_prefixes);
                if matches!(parsed, XsdType::Simple(_)) {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdlx:repType '{}' cannot be a primitive type (must be a named simpleType)",
                        rep_type_str
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                let msg = alloc::format!(
                    "Schema Definition Error: Unresolved dfdlx:repType '{}'",
                    rep_type_str
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
        if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::String)) {
            check_facets_contradict_warnings(resolved_props, warnings);
        }
        if resolved_props.length_kind == dfdl_core::schema::ir::LengthKind::Explicit {
            if let Some(explicit_len) = resolved_props.length {
                if resolved_props.text_output_min_length > 0
                    && explicit_len < resolved_props.text_output_min_length
                {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: Explicit dfdl:length ({}) is out of range of textOutputMinLength ({})",
                        explicit_len, resolved_props.text_output_min_length
                    ));
                }
            }
        }
        if let Some(ref def_val) = elem.default_value {
            if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::String))
                && resolved_props.length_kind == dfdl_core::schema::ir::LengthKind::Explicit
                && resolved_props.length.is_some_and(|l| l > 0)
                && resolved_props.text_pad_kind == dfdl_core::schema::ir::TextPadKind::None
                && args.effective_elem_props.get_property("nillable") != Some("true")
                && !elem.is_nillable
                && resolved_props
                    .initiator_prop
                    .as_ref()
                    .is_none_or(|p| p.as_constant().is_some_and(|s| s.is_empty()))
                && resolved_props
                    .terminator_prop
                    .as_ref()
                    .is_none_or(|p| p.as_constant().is_some_and(|s| s.is_empty()))
            {
                let suppressed_local = args
                    .elem_scope
                    .get_property(PropertyKey::SuppressSchemaDefinitionWarnings)
                    .is_some_and(|s| s.contains("noEmptyDefault") || s.contains("all"));
                if !suppressed_local && !self.is_warning_suppressed("noEmptyDefault") {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: Element with no empty representation. XSD default='{}' will be ignored when parsing.",
                        def_val
                    ));
                }
            }
        }
        if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::Float)) {
            if let Some(ivc) = resolved_props.input_value_calc_str() {
                fn ast_has_int_div(ast: &dfdl_core::expr::ExprAst) -> bool {
                    use dfdl_core::expr::{BinaryOp, ExprAst};
                    fn contains_int_cast(e: &ExprAst) -> bool {
                        match e {
                            ExprAst::FnCall { name, args } => {
                                matches!(
                                    name.local_name.as_str(),
                                    "short" | "int" | "long" | "byte" | "integer"
                                ) || args.iter().any(contains_int_cast)
                            }
                            ExprAst::Unary { expr, .. } => contains_int_cast(expr),
                            ExprAst::Binary { left, right, .. } => {
                                contains_int_cast(left) || contains_int_cast(right)
                            }
                            ExprAst::IfThenElse {
                                cond,
                                then_expr,
                                else_expr,
                            } => {
                                contains_int_cast(cond)
                                    || contains_int_cast(then_expr)
                                    || contains_int_cast(else_expr)
                            }
                            _ => false,
                        }
                    }
                    match ast {
                        ExprAst::Binary {
                            op: BinaryOp::Div,
                            left,
                            right,
                        } => contains_int_cast(left) || contains_int_cast(right),
                        ExprAst::Binary { left, right, .. } => {
                            ast_has_int_div(left) || ast_has_int_div(right)
                        }
                        ExprAst::Unary { expr, .. } => ast_has_int_div(expr),
                        ExprAst::IfThenElse {
                            cond,
                            then_expr,
                            else_expr,
                        } => {
                            ast_has_int_div(cond)
                                || ast_has_int_div(then_expr)
                                || ast_has_int_div(else_expr)
                        }
                        ExprAst::FnCall { args, .. } => args.iter().any(ast_has_int_div),
                        _ => false,
                    }
                }
                if let Some(inner) = dfdl_core::expr::PropertySyntax::parse(ivc).as_expression() {
                    if let Ok(ast) = dfdl_core::expr::parse_expr(inner) {
                        if ast_has_int_div(&ast)
                            && !self.is_warning_suppressed("deprecatedExpressionResultCoercion")
                        {
                            warnings.push(alloc::format!(
                                "Schema Definition Warning: Performing deprecated automatic conversion from xs:decimal to xs:float in expression '{}'",
                                ivc
                            ));
                        }
                    }
                }
            }
        }
        if matches!(compiled_type, CompiledType::Simple(_))
            && resolved_props.representation == dfdl_core::schema::ir::Representation::Text
            && resolved_props.input_value_calc_prop.is_none()
        {
            let required = [
                (
                    "encodingErrorPolicy",
                    self.require_encoding_error_policy,
                    self.warn_encoding_error_policy,
                ),
                ("textBidi", self.require_text_bidi, self.warn_text_bidi),
                ("floating", self.require_floating, self.warn_floating),
            ];
            for (name, on, warn_on) in required {
                let defined = if name == "encodingErrorPolicy" {
                    resolved_props.encoding_error_policy_defined
                } else {
                    effective_elem_props.get_property(name).is_some()
                };
                if on && !defined {
                    let msg = alloc::format!(
                        "Schema Definition Error: Property dfdl:{} is not defined.",
                        name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if warn_on && !defined {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: dfdl:{} is required but not defined.",
                        name
                    ));
                }
            }
            if resolved_props.encoding_error_policy_error {
                warnings.push(alloc::string::String::from(
                    "Schema Definition Warning: encodingErrorPolicyError: dfdl:encodingErrorPolicy=\"error\" is not yet implemented, 'replace' value will be used.",
                ));
            }
        }

        // Batch 1 element-level warnings: invalid annotation point, ignored properties, EVDP, vpattern, word-char, expression property.
        if elem.properties.meta().complex_type_annotation_warn {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: complexType is not a valid annotation point. Annotation ignored.",
            ));
        }
        if elem.properties.meta().daf_parse_unparse_policy_warn
            && !self.is_warning_suppressed("deprecatedParseUnparsePolicy")
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: Property daf:parseUnparsePolicy is deprecated. Use dfdlx:parseUnparsePolicy instead.",
            ));
        }
        if elem.properties.meta().element_ref.is_none()
            && resolved_props.length_kind == dfdl_core::schema::ir::LengthKind::Implicit
            && elem.properties.get_property("length").is_some()
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: DFDL property was ignored: dfdl:lengthKind=\"implicit\" causes dfdl:length to be ignored.",
            ));
        }
        if resolved_props.representation == dfdl_core::schema::ir::Representation::Text
            && elem.properties.get_property("binaryNumberRep").is_some()
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: DFDL property was ignored: binaryNumberRep",
            ));
        }
        if elem.properties.get_property("inputValueCalc").is_some()
            && elem.properties.get_property("textNumberPattern").is_some()
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: DFDL property was ignored: textNumberPattern",
            ));
        }
        if let Some(cdk) = elem.properties.get_property("choiceDispatchKey") {
            warnings.push(alloc::format!(
                "Schema Definition Warning: DFDL property was ignored: choiceDispatchKey=\"{}\"",
                cdk
            ));
        }
        if !matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::Boolean)) {
            for bool_prop in [
                "textBooleanTrueRep",
                "textBooleanFalseRep",
                "textBooleanJustification",
            ] {
                if elem.properties.get_property(bool_prop).is_some() {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: DFDL property was ignored: {}",
                        bool_prop
                    ));
                }
            }
        }
        for non_expr_prop in [
            "textStandardInfinityRep",
            "textStandardNaNRep",
            "textStandardZeroRep",
            "calendarTimeZone",
            "calendarPattern",
        ] {
            if let Some(val) = elem.properties.get_property(non_expr_prop) {
                if !dfdl_core::expr::PropertySyntax::parse(val).is_literal() {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: Property {} value '{}' looks like an expression but expressions are not allowed.",
                        non_expr_prop, val
                    ));
                }
            }
        }
        if let Some(pat) = elem.properties.get_property("textNumberPattern") {
            if let Some((pos, neg)) = pat.split_once(';') {
                if (pos.contains('V') || pos.contains('v'))
                    && neg
                        .chars()
                        .any(|c| matches!(c, '0'..='9' | '#' | '.' | ',' | 'V' | 'v'))
                {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: textNumberPattern negative numeric part '{}' is ignored in pattern '{}'",
                        neg, pos
                    ));
                }
            }
        }
        if resolved_props.representation == dfdl_core::schema::ir::Representation::Text
            && elem.properties.get_property("emptyValueDelimiterPolicy") == Some("none")
            && elem.min_occurs >= 1
            && args.effective_elem_props.get_property("nillable") != Some("true")
            && !elem.is_nillable
            && (elem
                .properties
                .get_property("initiator")
                .is_some_and(|s| !s.is_empty())
                || elem
                    .properties
                    .get_property("terminator")
                    .is_some_and(|s| !s.is_empty()))
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: emptyValueDelimiterPolicyWarning: emptyValueDelimiterPolicy='none' is ignored; using 'both'.",
            ));
        }
        if resolved_props.encoding == dfdl_core::encoding::EncodingKind::Utf8
            && (resolved_props.asserts.iter().any(|a| {
                a.test_kind == dfdl_core::schema::ir::TestKind::Pattern
                    && a.test_expr.contains(r"\w")
            }) || (resolved_props.discriminator_test_kind
                == dfdl_core::schema::ir::TestKind::Pattern
                && resolved_props
                    .discriminator
                    .as_deref()
                    .is_some_and(|d| d.contains(r"\w"))))
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: encoding is 'UTF-8' and \\w was detected in pattern.",
            ));
        }

        // Standard built-in simple type restrictions (§5.1, §5.2)
        let clean_type_name = effective_elem_props
            .meta()
            .xsd_raw_type
            .as_deref()
            .unwrap_or_else(|| super::clean_elem_type_name(elem));
        if let CompiledType::Simple(ref _st) = compiled_type {
            match clean_type_name {
                "integer" => {
                    if resolved_props.facets.fraction_digits.is_none() {
                        resolved_props.facets.fraction_digits = Some(0);
                    }
                }
                "nonNegativeInteger" => {
                    if resolved_props.facets.fraction_digits.is_none() {
                        resolved_props.facets.fraction_digits = Some(0);
                    }
                    if resolved_props.facets.min_inclusive.is_none() {
                        resolved_props.facets.min_inclusive =
                            Some(alloc::string::ToString::to_string("0"));
                    }
                }
                "positiveInteger" => {
                    if resolved_props.facets.fraction_digits.is_none() {
                        resolved_props.facets.fraction_digits = Some(0);
                    }
                    if resolved_props.facets.min_exclusive.is_none() {
                        resolved_props.facets.min_exclusive =
                            Some(alloc::string::ToString::to_string("0"));
                    }
                }
                "nonPositiveInteger" => {
                    if resolved_props.facets.fraction_digits.is_none() {
                        resolved_props.facets.fraction_digits = Some(0);
                    }
                    if resolved_props.facets.max_inclusive.is_none() {
                        resolved_props.facets.max_inclusive =
                            Some(alloc::string::ToString::to_string("0"));
                    }
                }
                "negativeInteger" => {
                    if resolved_props.facets.fraction_digits.is_none() {
                        resolved_props.facets.fraction_digits = Some(0);
                    }
                    if resolved_props.facets.max_exclusive.is_none() {
                        resolved_props.facets.max_exclusive =
                            Some(alloc::string::ToString::to_string("0"));
                    }
                }
                _ => {}
            }
        }

        if matches!(
            compiled_type,
            CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String)
        ) && resolved_props.rep_type().is_none()
        {
            resolved_props.representation = dfdl_core::schema::ir::Representation::Text;
        } else if matches!(
            compiled_type,
            CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::HexBinary)
        ) {
            // DFDL §13.1/§13.14: xs:hexBinary is always binary-represented regardless of text defaults.
            resolved_props.representation = dfdl_core::schema::ir::Representation::Binary;
        }
        let align_prop =
            effective_elem_props.resolve_property(Some(parent_props), "alignment", "1");
        if align_prop == "implicit" {
            resolved_props.alignment = compute_type_implicit_alignment(compiled_type, resolved_props);
        }

        if matches!(compiled_type, CompiledType::Complex(_))
            && resolved_props.length_kind == dfdl_core::schema::ir::LengthKind::Prefixed
            && resolved_props.length_units == dfdl_core::schema::ir::LengthUnits::Characters
            && dfdl_core::encoding::is_variable_width_encoding(&resolved_props.encoding)
        {
            let msg = alloc::format!(
                "Schema Definition Error: Unparsing dfdl:lengthKind='prefixed' with dfdl:lengthUnits='characters' and a variable-width encoding ({}) is not supported for complex types",
                resolved_props.encoding
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        if matches!(compiled_type, CompiledType::Simple(st) if *st != dfdl_core::infoset::DfdlSimpleType::HexBinary)
            && resolved_props.representation == dfdl_core::schema::ir::Representation::Binary
            && matches!(
                resolved_props.length_kind,
                dfdl_core::schema::ir::LengthKind::Explicit
                    | dfdl_core::schema::ir::LengthKind::Prefixed
            )
            && resolved_props.length_units == dfdl_core::schema::ir::LengthUnits::Characters
        {
            let msg = alloc::format!(
                "Schema Definition Error: The dfdl:lengthUnits property cannot be 'characters' when dfdl:representation is 'binary' for element '{}'",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        if resolved_props.length_kind == dfdl_core::schema::ir::LengthKind::Implicit
            && resolved_props.input_value_calc_prop.is_none()
        {
            if let CompiledType::Simple(ref st) = compiled_type {
                let type_name = if !clean_type_name.is_empty() {
                    clean_type_name
                } else {
                    match st {
                        dfdl_core::infoset::DfdlSimpleType::Decimal => "decimal",
                        dfdl_core::infoset::DfdlSimpleType::Integer => "integer",
                        dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger => {
                            "nonNegativeInteger"
                        }
                        dfdl_core::infoset::DfdlSimpleType::Double => "double",
                        dfdl_core::infoset::DfdlSimpleType::Float => "float",
                        dfdl_core::infoset::DfdlSimpleType::Int => "int",
                        dfdl_core::infoset::DfdlSimpleType::Long => "long",
                        dfdl_core::infoset::DfdlSimpleType::Short => "short",
                        dfdl_core::infoset::DfdlSimpleType::Byte => "byte",
                        dfdl_core::infoset::DfdlSimpleType::UnsignedLong => "unsignedLong",
                        dfdl_core::infoset::DfdlSimpleType::UnsignedInt => "unsignedInt",
                        dfdl_core::infoset::DfdlSimpleType::UnsignedShort => "unsignedShort",
                        dfdl_core::infoset::DfdlSimpleType::UnsignedByte => "unsignedByte",
                        dfdl_core::infoset::DfdlSimpleType::String => "string",
                        dfdl_core::infoset::DfdlSimpleType::HexBinary => "hexBinary",
                        dfdl_core::infoset::DfdlSimpleType::Boolean => "boolean",
                        dfdl_core::infoset::DfdlSimpleType::Date => "date",
                        dfdl_core::infoset::DfdlSimpleType::Time => "time",
                        dfdl_core::infoset::DfdlSimpleType::DateTime => "dateTime",
                    }
                };

                if resolved_props.representation == dfdl_core::schema::ir::Representation::Text {
                    let is_valid_implicit = match st {
                        dfdl_core::infoset::DfdlSimpleType::Decimal
                        | dfdl_core::infoset::DfdlSimpleType::Integer
                        | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
                        | dfdl_core::infoset::DfdlSimpleType::Long
                        | dfdl_core::infoset::DfdlSimpleType::Int
                        | dfdl_core::infoset::DfdlSimpleType::Short
                        | dfdl_core::infoset::DfdlSimpleType::Byte
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                        | dfdl_core::infoset::DfdlSimpleType::UnsignedByte
                        | dfdl_core::infoset::DfdlSimpleType::Double
                        | dfdl_core::infoset::DfdlSimpleType::Float => false,
                        dfdl_core::infoset::DfdlSimpleType::Date
                        | dfdl_core::infoset::DfdlSimpleType::Time
                        | dfdl_core::infoset::DfdlSimpleType::DateTime => true,
                        dfdl_core::infoset::DfdlSimpleType::Boolean => false,
                        dfdl_core::infoset::DfdlSimpleType::String => {
                            let has_fixed_facets = match (
                                resolved_props.facets.min_length,
                                resolved_props.facets.max_length,
                            ) {
                                (Some(min), Some(max)) => min == max,
                                _ => false,
                            };
                            if (has_fixed_facets
                                || resolved_props.facets.max_length.is_some()
                                || resolved_props.facets.length.is_some())
                                && resolved_props.length.is_none()
                            {
                                resolved_props.length = resolved_props
                                    .facets
                                    .length
                                    .or(resolved_props.facets.max_length);
                            }
                            if resolved_props.length_units == dfdl_core::schema::ir::LengthUnits::Bytes
                                && (dfdl_core::encoding::is_variable_width_encoding(&resolved_props.encoding)
                                    || matches!(
                                        resolved_props.encoding,
                                        dfdl_core::encoding::EncodingKind::Utf16Be
                                            | dfdl_core::encoding::EncodingKind::Utf16Le
                                            | dfdl_core::encoding::EncodingKind::Utf32Be
                                            | dfdl_core::encoding::EncodingKind::Utf32Le
                                    ))
                            {
                                let msg = alloc::format!(
                                    "Schema Definition Error: dfdl:lengthKind='implicit' with dfdl:lengthUnits='bytes' for xs:string requires a single-byte fixed-width encoding, not '{}' on element '{}'",
                                    resolved_props.encoding,
                                    elem.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            has_fixed_facets
                                || resolved_props.facets.length.is_some()
                                || (resolved_props.facets.min_length.is_none()
                                    && resolved_props.facets.max_length.is_none()
                                    && (resolved_props.initiator_prop.is_some()
                                        || resolved_props.terminator_prop.is_some()
                                        || resolved_props.separator_prop.is_some()
                                        || elem.min_occurs == 0
                                        || args.effective_elem_props.get_property("nillable") == Some("true")
                                        || elem.is_nillable))
                        }
                        dfdl_core::infoset::DfdlSimpleType::HexBinary => false,
                    };
                    if !is_valid_implicit {
                        let msg = alloc::format!(
                            "Schema Definition Error: Type '{}': lengthKind='implicit' is not allowed with representation='text' on element '{}'",
                            type_name,
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                } else if resolved_props.representation
                    == dfdl_core::schema::ir::Representation::Binary
                    && matches!(st, dfdl_core::infoset::DfdlSimpleType::HexBinary)
                {
                    let has_fixed_facets = match (
                        resolved_props.facets.min_length,
                        resolved_props.facets.max_length,
                    ) {
                        (Some(min), Some(max)) => min == max,
                        _ => false,
                    };
                    if (has_fixed_facets
                        || resolved_props.facets.max_length.is_some()
                        || resolved_props.facets.length.is_some())
                        && resolved_props.length.is_none()
                    {
                        resolved_props.length = resolved_props
                            .facets
                            .length
                            .or(resolved_props.facets.max_length);
                    }
                    let valid_hex_implicit = has_fixed_facets
                        || resolved_props.facets.length.is_some()
                        || (resolved_props.facets.min_length.is_none()
                            && resolved_props.facets.max_length.is_none()
                            && (resolved_props.initiator_prop.is_some()
                                || resolved_props.terminator_prop.is_some()
                                || resolved_props.separator_prop.is_some()
                                || elem.min_occurs == 0
                                || args.effective_elem_props.get_property("nillable") == Some("true")
                                || elem.is_nillable));
                    if !valid_hex_implicit {
                        let msg = alloc::format!(
                            "Schema Definition Error: Length of binary data 'hexBinary' cannot be determined implicitly on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                } else if resolved_props.representation
                    == dfdl_core::schema::ir::Representation::Binary
                    && matches!(
                        st,
                        dfdl_core::infoset::DfdlSimpleType::Decimal
                            | dfdl_core::infoset::DfdlSimpleType::Integer
                            | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
                    )
                    && resolved_props.binary_number_rep
                        == dfdl_core::schema::ir::BinaryNumberRep::Binary
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: Length of binary data '{}' cannot be determined implicitly.",
                        type_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        Ok(())
    }
}

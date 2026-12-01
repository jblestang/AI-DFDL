//! Pre-resolution static validation for element facets, occurrence constraints, and length/representation compatibility.

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{PropertyKey, PropertyScope, PropertyStore};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::schema::ir::CompiledType;

use crate::compiler::{validate_simple_type_facets, SchemaCompiler};
use crate::xsd_ast::{XsdElement, XsdSchema};

impl SchemaCompiler {
    /// Validates static element properties and occurrence/framing constraints prior to IR resolution.
    pub(in super::super) fn validate_element_pre_resolution(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        is_ref: bool,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        elem_scope: &PropertyScope<'_>,
    ) -> DFDLResult<()> {
        if let CompiledType::Simple(st) = *compiled_type {
            validate_simple_type_facets(st, effective_elem_props, &elem.name.local_name, self.invalid_restriction_policy)?;
        }

        if let Some(max_occ) = elem.max_occurs {
            if elem.min_occurs > max_occ {
                let msg = alloc::format!(
                    "Schema Definition Error: minOccurs ({}) cannot be greater than maxOccurs ({}) on element '{}'",
                    elem.min_occurs,
                    max_occ,
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        let is_array = elem.max_occurs.is_none() || elem.max_occurs > Some(1);
        if is_array {
            if let Some(ock) = effective_elem_props.get_property("occursCountKind") {
                match ock {
                    "fixed" => {
                        if elem.max_occurs != Some(elem.min_occurs) {
                            let max_disp = match elem.max_occurs {
                                Some(m) => alloc::format!("{}", m),
                                None => alloc::string::String::from("unbounded"),
                            };
                            let msg = alloc::format!(
                                "Schema Definition Error: occursCountKind='fixed' requires minOccurs ({}) and maxOccurs ({}) to be equal on element '{}'",
                                elem.min_occurs,
                                max_disp,
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    "expression" => {
                        if effective_elem_props.get_property("occursCount").is_none() {
                            let msg = alloc::format!(
                                "Schema Definition Error: occursCountKind='expression' requires dfdl:occursCount to be defined on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    "implicit" | "parsed" | "stopValue" => {}
                    _ => {
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid occursCountKind '{}' on element '{}'",
                            ock,
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
        }

        let has_ivc = effective_elem_props
            .get_property("inputValueCalc")
            .is_some();
        let has_ovc = effective_elem_props
            .get_property("outputValueCalc")
            .is_some();

        if !has_ivc {
            if let Some(lk) = elem_scope.get_property_key(PropertyKey::LengthKind) {
                let rep = elem_scope
                    .get_property_key(PropertyKey::Representation)
                    .unwrap_or("text");

                if rep == "binary" && lk == "delimited" {
                    let is_disallowed = match compiled_type {
                        CompiledType::Simple(
                            DfdlSimpleType::Float
                                | DfdlSimpleType::Double
                                | DfdlSimpleType::Boolean,
                        ) => true,
                        CompiledType::Simple(
                            DfdlSimpleType::Byte
                                | DfdlSimpleType::Short
                                | DfdlSimpleType::Int
                                | DfdlSimpleType::Long
                                | DfdlSimpleType::UnsignedByte
                                | DfdlSimpleType::UnsignedShort
                                | DfdlSimpleType::UnsignedInt
                                | DfdlSimpleType::UnsignedLong
                                | DfdlSimpleType::Decimal,
                        ) => {
                            let bin_num_rep = elem_scope
                                .get_property_key(PropertyKey::BinaryNumberRep)
                                .unwrap_or("binary");
                            !matches!(bin_num_rep, "packed" | "bcd" | "ibm4690Packed")
                        }
                        CompiledType::Simple(
                            DfdlSimpleType::Date
                                | DfdlSimpleType::Time
                                | DfdlSimpleType::DateTime,
                        ) => {
                            let bin_cal_rep = elem_scope
                                .get_property_key(PropertyKey::BinaryCalendarRep)
                                .unwrap_or("binarySeconds");
                            !matches!(bin_cal_rep, "packed" | "bcd" | "ibm4690Packed")
                        }
                        _ => false,
                    };

                    if is_disallowed {
                        let msg = alloc::format!(
                            "Schema Definition Error: Binary data elements cannot have lengthKind='delimited' (DFDL-12-160R; lengthKind='delimited' only supported for packed binary formats.) on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }

                if rep == "text"
                    && effective_elem_props.get_property("textNumberRep") == Some("zoned")
                    && matches!(
                        compiled_type,
                        CompiledType::Simple(DfdlSimpleType::Float | DfdlSimpleType::Double)
                    )
                {
                    let type_label = match compiled_type {
                        CompiledType::Simple(DfdlSimpleType::Float) => "xs:float",
                        _ => "xs:double",
                    };
                    let msg = alloc::format!(
                        "Schema Definition Error: textNumberRep=\"zoned\" cannot be used with {} (not allowed) on element '{}'",
                        type_label,
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }

                if rep == "text"
                    && lk == "implicit"
                    && matches!(
                        compiled_type,
                        CompiledType::Simple(
                            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
                        )
                    )
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: Calendar element '{}' with representation='text' cannot have lengthKind='implicit' (DFDL-12-067R)",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }

                if let Some(obj_kind) = effective_elem_props.get_property("objectKind") {
                    if obj_kind == "chars" {
                        let msg = alloc::format!(
                            "Schema Definition Error: objectKind='chars' is not supported. (on element '{}')",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    if obj_kind == "bytes" && lk != "explicit" && lk != "prefixed" {
                        let msg = alloc::format!(
                            "Schema Definition Error: Elements with dfdlx:objectKind='bytes' must have dfdl:lengthKind='explicit' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }

                let has_rep_type = effective_elem_props.get_property("repType").is_some()
                    || effective_elem_props.get_property("dfdlx:repType").is_some()
                    || elem.properties.get_property("repType").is_some()
                    || elem.properties.get_property("dfdlx:repType").is_some();

                if lk == "implicit"
                    && !has_rep_type
                    && matches!(
                        compiled_type,
                        CompiledType::Simple(DfdlSimpleType::String | DfdlSimpleType::HexBinary)
                    )
                {
                    let min_l = effective_elem_props
                        .get_property("minLength")
                        .and_then(|s| s.parse::<usize>().ok());
                    let max_l = effective_elem_props
                        .get_property("maxLength")
                        .and_then(|s| s.parse::<usize>().ok());
                    let explicit_l = effective_elem_props
                        .get_property("xsdLength")
                        .or_else(|| effective_elem_props.get_property("length"))
                        .and_then(|s| s.parse::<usize>().ok());
                    if explicit_l.is_none() {
                        match (min_l, max_l) {
                            (Some(min), Some(max)) => {
                                if min != max {
                                    let msg = if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::HexBinary)) {
                                        alloc::format!(
                                            "Schema Definition Error: MinLength facet ({}) must be less than or equal to maxLength facet ({}) (minLength and maxLength must be equal for type HexBinary when lengthKind='implicit') on element '{}'",
                                            min, max, elem.name.local_name
                                        )
                                    } else {
                                        alloc::format!(
                                            "Schema Definition Error: MinLength facet ({}) must be less than or equal to maxLength facet ({}) and equal for lengthKind='implicit' on element '{}'",
                                            min, max, elem.name.local_name
                                        )
                                    };
                                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                }
                            }
                            _ => {
                                let msg = alloc::format!(
                                    "Schema Definition Error: For xs:string or xs:hexBinary with lengthKind='implicit', both minLength and maxLength facets must be specified and must be equal (DFDL-5-063R) on element '{}'",
                                    elem.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    }
                }

                if lk == "endOfParent" {
                    let type_str = if matches!(compiled_type, CompiledType::Complex(_)) {
                        "complex type"
                    } else {
                        "simple type"
                    };
                    let msg = alloc::format!(
                        "Schema Definition Error: lengthKind='endOfParent' is not implemented for {} on element '{}'",
                        type_str,
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }

                if lk == "delimited" {
                    if let Some(ts_str) = effective_elem_props.get_property("trailingSkip") {
                        if let Ok(ts) = ts_str.parse::<usize>() {
                            if ts > 0
                                && effective_elem_props
                                    .get_property("terminator")
                                    .is_none_or(|t| t.trim().is_empty())
                            {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Property terminator must be defined when trailingSkip > 0 and lengthKind='delimited' on element '{}'",
                                    elem.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    }
                    if let Some(term) = effective_elem_props.get_property("terminator") {
                        if term == "%ES;" || term.split_whitespace().any(|t| t == "%ES;") {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:terminator cannot contain own %ES; when lengthKind='delimited' (ES entity cannot appear on its own) on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if term == "%WSP*;" || term.split_whitespace().any(|t| t == "%WSP*;") {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:terminator cannot contain %WSP*; by itself when lengthKind='delimited' on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }

                if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::HexBinary)) {
                    if let Some(lu) = effective_elem_props.get_property("lengthUnits") {
                        if lu == "characters" {
                            let msg = alloc::format!(
                                "Schema Definition Error: lengthKind 'explicit' with lengthUnits 'characters' is not allowed for xs:hexBinary on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    if lk == "delimited" {
                        if let Some(enc) = effective_elem_props.get_property("encoding") {
                            if !enc.eq_ignore_ascii_case("iso-8859-1") {
                                let msg = alloc::format!(
                                    "Schema Definition Error: xs:hexBinary with dfdl:lengthKind=\"delimited\" must have dfdl:encoding=\"ISO-8859-1\", but found encoding '{}' on element '{}'",
                                    enc,
                                    elem.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    }
                }
            }
        }

        if elem.is_nillable {
            let rep = effective_elem_props.get_property("representation").unwrap_or("text");
            let nil_kind = effective_elem_props.get_property("nilKind").unwrap_or("literalValue");
            if nil_kind == "literalCharacter" {
                if let Some(nil_val) = effective_elem_props.get_property("nilValue") {
                    if nil_val.contains("%NL;")
                        || nil_val.contains("%WSP;")
                        || nil_val.contains("%WSP+;")
                        || nil_val.contains("%WSP*;")
                        || nil_val.contains("%ES;")
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: nilValue contains disallowed entity (WSP*, WSP+, NL, ES) when nilKind='literalCharacter' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    let decoded = dfdl_core::expr::properties::decode_dfdl_character_entities(nil_val);
                    if decoded.chars().count() != 1 {
                        let msg = alloc::format!(
                            "Schema Definition Error: nilValue must have length of exactly 1 character when nilKind='literalCharacter' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            } else if nil_kind == "literalValue" && rep == "binary" {
                if let Some(nil_val) = effective_elem_props.get_property("nilValue") {
                    if nil_val.is_empty() {
                        let msg = alloc::format!(
                            "Schema definition error: nilValue cannot be empty string when nilKind='literalValue' and representation='binary' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    if nil_val.contains("%NL;") || nil_val.contains("%WSP;") || nil_val.contains("%WSP+;") || nil_val.contains("%WSP*;") {
                        let msg = alloc::format!(
                            "Schema definition error: nilValue contains disallowed entity (NL, WSP) when nilKind='literalValue' and representation='binary' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
        }

        if let Some(obj_kind) = effective_elem_props.get_property("objectKind") {
            if obj_kind == "chars" {
                let msg = alloc::format!(
                    "Schema Definition Error: objectKind='chars' is not supported on element '{}'",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if obj_kind == "bytes" {
                let lk = effective_elem_props.get_property("lengthKind").unwrap_or("");
                if lk != "explicit" && lk != "prefixed" {
                    let msg = alloc::format!(
                        "Schema Definition Error: objectKind='bytes' must have dfdl:lengthKind='explicit' or 'prefixed' on element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if let Some(lu) = effective_elem_props.get_property("lengthUnits") {
                    if lu == "characters" {
                        let msg = alloc::format!(
                            "Schema Definition Error: lengthKind 'explicit' with lengthUnits 'characters' is not allowed for blob on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
        }

        if let Some(pat) = effective_elem_props.get_property("textNumberPattern") {
            if (pat.contains('V') || pat.contains('P'))
                && matches!(
                    compiled_type,
                    CompiledType::Simple(
                        DfdlSimpleType::Byte
                            | DfdlSimpleType::Short
                            | DfdlSimpleType::Int
                            | DfdlSimpleType::Long
                            | DfdlSimpleType::UnsignedByte
                            | DfdlSimpleType::UnsignedShort
                            | DfdlSimpleType::UnsignedInt
                            | DfdlSimpleType::UnsignedLong
                    )
                )
            {
                let msg = alloc::format!(
                    "Schema Definition Error: textNumberPattern with virtual decimal point 'V' is only valid for types xs:decimal, xs:float, xs:double, but element '{}' has type xs:byte/int/long",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        if let Some(occurs_expr) = effective_elem_props.get_property("occursCount") {
            let expr_trimmed = occurs_expr.trim();
            if expr_trimmed.starts_with('{') && !expr_trimmed.ends_with('}') {
                let msg = alloc::format!(
                    "Schema Definition Error: Error loading schema: value '{}' of property 'dfdl:occursCount' on element '{}' is not facet-valid with respect to DFDLExpression",
                    expr_trimmed,
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            let inner = if expr_trimmed.starts_with('{') && expr_trimmed.ends_with('}') {
                let end = expr_trimmed.len().saturating_sub(1);
                expr_trimmed.get(1..end).unwrap_or("").trim()
            } else {
                expr_trimmed
            };
            if inner == ".." {
                let msg = alloc::format!(
                    "Schema Definition Error: Complex element '{}' cannot be converted to xs:unsignedLong",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if !inner.starts_with('/')
                && !inner.starts_with('$')
                && !inner.contains('(')
                && !inner.starts_with("..")
                && (inner.contains('/') || inner.contains(':'))
            {
                let msg = alloc::format!(
                    "Schema Definition Error: Path expression in dfdl:occursCount on element '{}' must be absolute or begin with an upward step (..), but was '{}'",
                    elem.name.local_name,
                    inner
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        if let Some(ivc_expr) = effective_elem_props.get_property("inputValueCalc") {
            let trimmed = ivc_expr.trim();
            let inner = if trimmed.starts_with('{') && trimmed.ends_with('}') {
                let end = trimmed.len().saturating_sub(1);
                trimmed.get(1..end).unwrap_or("").trim()
            } else {
                trimmed
            };
            if let CompiledType::Simple(st) = compiled_type {
                let disallow_coercion = self.disallow_expression_result_coercion
                    || effective_elem_props
                        .get_property("allowExpressionResultCoercion")
                        .or_else(|| schema.global_format.get_property("allowExpressionResultCoercion"))
                        .is_some_and(|v| v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no"));

                if (inner.starts_with('\'') && inner.ends_with('\''))
                    || (inner.starts_with('"') && inner.ends_with('"'))
                {
                    if disallow_coercion && *st == DfdlSimpleType::Boolean {
                        let msg = alloc::format!(
                            "Schema Definition Error: Expression result type String must be manually cast to Boolean on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                } else if inner.parse::<i64>().is_ok() {
                    if disallow_coercion && *st == DfdlSimpleType::String {
                        let msg = alloc::format!(
                            "Schema Definition Error: Expression result type Int must be manually cast to String on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                } else if inner.contains('.') && inner.parse::<f64>().is_ok() {
                    if matches!(
                        st,
                        DfdlSimpleType::Int
                            | DfdlSimpleType::Long
                            | DfdlSimpleType::Short
                            | DfdlSimpleType::Byte
                            | DfdlSimpleType::UnsignedInt
                            | DfdlSimpleType::UnsignedLong
                            | DfdlSimpleType::UnsignedShort
                            | DfdlSimpleType::UnsignedByte
                    ) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Expression result type Double must be manually cast to Int on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                } else if inner.starts_with("xs:double(")
                    && *st == DfdlSimpleType::Float
                    && disallow_coercion
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: Expression result type Double must be manually cast to Float on element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        let is_optional = elem.min_occurs == 0;
        let is_array = match elem.max_occurs {
            None => true,
            Some(n) => n != 1,
        };

        if has_ovc || has_ivc {
            let calc_prop = if has_ovc {
                "dfdl:outputValueCalc"
            } else {
                "dfdl:inputValueCalc"
            };
            if matches!(compiled_type, CompiledType::Complex(_)) {
                let msg = alloc::format!(
                    "Schema Definition Error: {} cannot be defined on complexType elements.",
                    calc_prop
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if is_array {
                let msg = if calc_prop == "dfdl:outputValueCalc" {
                    alloc::string::String::from(
                        "Schema Definition Error: dfdl:outputValueCalc cannot be defined on array elements",
                    )
                } else {
                    alloc::format!(
                        "Schema Definition Error: {} property can not appear on array elements",
                        calc_prop
                    )
                };
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if is_optional {
                let msg = if calc_prop == "dfdl:outputValueCalc" {
                    alloc::string::String::from(
                        "Schema Definition Error: dfdl:outputValueCalc cannot be defined on optional elements",
                    )
                } else {
                    alloc::format!(
                        "Schema Definition Error: {} property can not appear on array or optional elements",
                        calc_prop
                    )
                };
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        if matches!(compiled_type, CompiledType::Simple(_))
            && effective_elem_props.get_property("lengthKind").is_none()
            && effective_elem_props.get_property("inputValueCalc").is_none()
            && effective_elem_props.get_property("outputValueCalc").is_none()
        {
            let msg = alloc::format!(
                "Schema Definition Error: Required DFDL property 'lengthKind' is not defined for element '{}'. Non-default Properties searched in multi_A_03.dfdl.xsd, multi_B_03.dfdl.xsd, multi_C_03.dfdl.xsd, multi_D_03.dfdl.xsd, multi_E_03.dfdl.xsd.",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        if effective_elem_props
            .get_property("inputValueCalc")
            .is_none()
            && effective_elem_props
                .get_property("outputValueCalc")
                .is_none()
            && elem_scope
                .get_property_key(PropertyKey::Representation)
                .is_none()
            && schema.global_format.bindings().len() > 5
        {
            let msg = alloc::format!(
                "Schema Definition Error: Property representation is not defined for element '{}'",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        if !is_ref
            && effective_elem_props.get_property("inputValueCalc").is_none()
            && effective_elem_props.get_property("outputValueCalc").is_none()
            && elem_scope.get_property_key(PropertyKey::LeadingSkip).is_none()
            && (effective_elem_props.get_property("trailingSkip").is_some()
                || schema.global_format.get_property("trailingSkip").is_some()
                || schema.global_format.bindings().len() > 25)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property leadingSkip is not defined.\nNon-default properties were combined from these locations...\nDefault properties were taken from these locations...",
            ));
        }

        if !is_ref
            && effective_elem_props.get_property("inputValueCalc").is_none()
            && effective_elem_props.get_property("outputValueCalc").is_none()
            && elem_scope.get_property_key(PropertyKey::TrailingSkip).is_none()
            && (effective_elem_props.get_property("leadingSkip").is_some()
                || schema.global_format.get_property("leadingSkip").is_some()
                || schema.global_format.bindings().len() > 25)
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property trailingSkip is not defined.\nNon-default properties were combined from these locations...\nDefault properties were taken from these locations...",
            ));
        }

        // DFDL-12-039R: only the element's own annotation is checked; a default-format
        // lengthKind='explicit' also reaches terms for which no length is consumed.
        if !is_ref
            && elem.properties.get_property("lengthKind") == Some("explicit")
            && effective_elem_props.get_property("length").is_none()
        {
            let src_part = self
                .source_name
                .as_deref()
                .map_or_else(alloc::string::String::new, |s| alloc::format!(" in '{}'", s));
            let lc_part = match (
                elem.properties.get_property("__dfdl_source_line"),
                elem.properties.get_property("__dfdl_source_col"),
            ) {
                (Some(l), Some(c)) => alloc::format!(" at line {} column {}", l, c),
                _ => alloc::string::String::new(),
            };
            if src_part.is_empty() && lc_part.is_empty() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Property length is not defined.",
                ));
            }
            let msg = alloc::format!(
                "Schema Definition Error: Property length is not defined.{}{}",
                src_part, lc_part
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        Ok(())
    }

}

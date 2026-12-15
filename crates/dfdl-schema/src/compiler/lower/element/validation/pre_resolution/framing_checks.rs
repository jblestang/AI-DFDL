//! Pre-resolution representation, implicit/explicit length, and framing property checks.
//!
//! Normative reference: [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149), [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150).

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{PropertyKey, PropertyScope, PropertyStore};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::schema::ir::CompiledType;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema};

impl SchemaCompiler<'_> {
    pub(super) fn validate_pre_resolution_representation_lengths(
        &self,
        elem: &XsdElement,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        elem_scope: &PropertyScope<'_>,
        has_ivc: bool,
    ) -> DFDLResult<()> {
        if let Some(obj_kind) = elem_scope
            .get_property(PropertyKey::ObjectKind)
            .or_else(|| effective_elem_props.get_property(PropertyKey::ObjectKind))
        {
            if obj_kind == "chars" {
                let msg = alloc::format!(
                    "Schema Definition Error: objectKind='chars' is not supported on element '{}'",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if obj_kind == "bytes" && !has_ivc {
                let lk = elem_scope
                    .get_property(PropertyKey::LengthKind)
                    .or_else(|| effective_elem_props.get_property("lengthKind"))
                    .unwrap_or("");
                if lk != "explicit" && lk != "prefixed" {
                    let msg = alloc::format!(
                        "Schema Definition Error: Elements with dfdlx:objectKind='bytes' must have dfdl:lengthKind='explicit' or 'prefixed' on element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                let lu = elem_scope
                    .get_property(PropertyKey::LengthUnits)
                    .or_else(|| effective_elem_props.get_property("lengthUnits"))
                    .unwrap_or("bytes");
                if lu == "characters" {
                    let msg = alloc::format!(
                        "Schema Definition Error: lengthKind 'explicit' with lengthUnits 'characters' is not allowed for blob on element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        if !has_ivc {
            if let Some(lk) = elem_scope.get_property(PropertyKey::LengthKind) {
                let rep = elem_scope
                    .get_property(PropertyKey::Representation)
                    .unwrap_or("text");

                if rep == "text"
                    && elem_scope
                        .get_property(PropertyKey::TextNumberRep)
                        .unwrap_or("standard")
                        == "zoned"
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
                                | DfdlSimpleType::Decimal
                                | DfdlSimpleType::Integer
                                | DfdlSimpleType::NonNegativeInteger,
                        ) => {
                            let bin_num_rep = elem_scope
                                .get_property(PropertyKey::BinaryNumberRep)
                                .unwrap_or("binary");
                            !matches!(bin_num_rep, "packed" | "bcd" | "ibm4690Packed")
                        }
                        CompiledType::Simple(
                            DfdlSimpleType::Date
                                | DfdlSimpleType::Time
                                | DfdlSimpleType::DateTime,
                        ) => {
                            let bin_cal_rep = elem_scope
                                .get_property(PropertyKey::BinaryCalendarRep)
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
                        .get_property_or_alternative("xsdLength", PropertyKey::Length)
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
                        if lu == "characters" && matches!(lk, "explicit" | "prefixed") {
                            let msg = alloc::format!(
                                "Schema Definition Error: lengthKind 'explicit' with lengthUnits 'characters' is not allowed for xs:hexBinary on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    if lk == "delimited" || lk == "pattern" {
                        let enc = elem_scope
                            .get_property(PropertyKey::Encoding)
                            .unwrap_or("UTF-8");
                        if !enc.eq_ignore_ascii_case("iso-8859-1") {
                            let msg = alloc::format!(
                                "Schema Definition Error: xs:hexBinary with dfdl:lengthKind=\"{}\" must have dfdl:encoding=\"ISO-8859-1\", but found encoding '{}' on element '{}'",
                                lk,
                                enc,
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }

        Ok(())
    }

    pub(super) fn validate_pre_resolution_required_lengths(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        is_ref: bool,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        elem_scope: &PropertyScope<'_>,
    ) -> DFDLResult<()> {
        if matches!(compiled_type, CompiledType::Simple(_))
            && effective_elem_props.get_property("lengthKind").is_none()
            && effective_elem_props.get_property("inputValueCalc").is_none()
        {
            let mut searched_docs: alloc::collections::BTreeSet<alloc::string::String> =
                alloc::collections::BTreeSet::new();
            let mut push_doc = |raw: &str| {
                let clean = raw.strip_prefix("doc:").unwrap_or(raw);
                let base = clean.rsplit('/').next().unwrap_or(clean);
                if !base.is_empty() && !base.starts_with("anon") {
                    searched_docs.insert(alloc::string::String::from(base));
                }
            };
            if let Some(dk) = elem.properties.meta().doc_key.as_deref() {
                push_doc(dk);
            }
            for (_, df) in &schema.doc_formats {
                if let Some(dk) = df.meta().doc_key.as_deref() {
                    push_doc(dk);
                }
            }
            for top_el in &schema.top_level_elements {
                if let Some(dk) = top_el.properties.meta().doc_key.as_deref() {
                    push_doc(dk);
                }
            }
            for st in &schema.named_simple_types {
                if let Some(dk) = st.local_props.meta().doc_key.as_deref() {
                    push_doc(dk);
                }
            }
            if let Some(ref sname) = self.source_name {
                push_doc(sname);
            }
            let docs_str = if searched_docs.is_empty() {
                alloc::string::String::from("element and format definitions")
            } else {
                searched_docs
                    .into_iter()
                    .collect::<alloc::vec::Vec<_>>()
                    .join(", ")
            };
            let msg = alloc::format!(
                "Schema Definition Error: Required DFDL property 'lengthKind' is not defined for element '{}'. Non-default Properties searched in {}.",
                elem.name.local_name,
                docs_str
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        if matches!(
            compiled_type,
            CompiledType::Simple(st)
                if !matches!(st, DfdlSimpleType::String | DfdlSimpleType::HexBinary)
        ) && effective_elem_props.get_property("inputValueCalc").is_none()
            && effective_elem_props.get_property("repType").is_none()
            && effective_elem_props.get_property("dfdlx:repType").is_none()
            && elem_scope
                .get_property(PropertyKey::Representation)
                .is_none()
        {
            let msg = alloc::format!(
                "Schema Definition Error: Property representation is not defined for element '{}'",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        if !is_ref
            && effective_elem_props.get_property("inputValueCalc").is_none()
            && elem_scope.get_property(PropertyKey::LeadingSkip).is_none()
            && (effective_elem_props.get_property("trailingSkip").is_some()
                || elem_scope.get_property(PropertyKey::TrailingSkip).is_some())
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property leadingSkip is not defined.\nNon-default properties were combined from these locations...\nDefault properties were taken from these locations...",
            ));
        }

        if !is_ref
            && effective_elem_props.get_property("inputValueCalc").is_none()
            && elem_scope.get_property(PropertyKey::TrailingSkip).is_none()
            && (effective_elem_props.get_property("leadingSkip").is_some()
                || elem_scope.get_property(PropertyKey::LeadingSkip).is_some())
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property trailingSkip is not defined.\nNon-default properties were combined from these locations...\nDefault properties were taken from these locations...",
            ));
        }

        // DFDL-12-039R: simple elements check element/ref/simpleType; complex elements check only
        // their own annotation so a default/ref lengthKind='explicit' does not spuriously fail containers.
        let explicit_missing_target = if matches!(compiled_type, CompiledType::Simple(_)) {
            effective_elem_props.get_property("lengthKind") == Some("explicit")
        } else {
            elem.properties.get_property("lengthKind") == Some("explicit")
        };
        if !is_ref
            && effective_elem_props.get_property("inputValueCalc").is_none()
            && effective_elem_props.get_property("repType").is_none()
            && explicit_missing_target
            && elem_scope.get_property(PropertyKey::Length).is_none()
        {
            let src_part = self
                .source_name
                .as_deref()
                .map_or_else(alloc::string::String::new, |s| alloc::format!(" in '{}'", s));
            let lc_part = match (
                elem.properties.meta().source_line,
                elem.properties.meta().source_col,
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

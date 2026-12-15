//! Pre-resolution nillable and nil-kind compatibility checks.
//!
//! Normative reference: [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179), [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180).

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{PropertyKey, PropertyScope, PropertyStore};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::schema::ir::CompiledType;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

impl SchemaCompiler<'_> {
    pub(super) fn validate_pre_resolution_nillable(
        elem: &XsdElement,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        elem_scope: &PropertyScope<'_>,
        has_ivc: bool,
    ) -> DFDLResult<()> {
        let effective_nillable =
            effective_elem_props.get_property("nillable") == Some("true") || elem.is_nillable;
        let has_use_nil_default = elem.properties.get_property("useNilForDefault").is_some()
            || elem.default_value.is_some()
            || elem.fixed_value.is_some();
        if has_use_nil_default {
            if let Some(use_nil) = effective_elem_props.get_property("useNilForDefault") {
                if use_nil.eq_ignore_ascii_case("yes") {
                    if !effective_nillable {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:useNilForDefault='yes' requires nillable='true' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    if matches!(compiled_type, CompiledType::Complex(_)) {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:useNilForDefault='yes' is only valid on simple elements, not complex element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
        }

        if effective_nillable && !has_ivc {
            let rep = effective_elem_props.get_property("representation").unwrap_or("text");
            let nil_kind = effective_elem_props.get_property("nilKind").unwrap_or("literalValue");
            let nil_val_opt = elem_scope
                .get_property(PropertyKey::NilValue)
                .or_else(|| effective_elem_props.get_property("nilValue"));
            if nil_val_opt.is_none() {
                let msg = alloc::format!(
                    "Schema Definition Error: Property dfdl:nilValue is required on nillable element '{}'",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if let Some(nv) = nil_val_opt {
                if nv.trim().is_empty() {
                    let msg = alloc::format!(
                        "Schema Definition Error: Property dfdl:nilValue cannot be empty string on nillable element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
            if matches!(compiled_type, CompiledType::Complex(_)) {
                if nil_kind != "literalValue" {
                    let msg = alloc::format!(
                        "Schema Definition Error: Complex nillable element '{}' only supports nilKind='literalValue', not '{}'",
                        elem.name.local_name, nil_kind
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                if let Some(nv) = nil_val_opt {
                    if nv.trim() != "%ES;" {
                        let msg = alloc::format!(
                            "Schema Definition Error: Complex nillable element '{}' only supports nilValue='%ES;', found '{}'",
                            elem.name.local_name, nv
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
            let lk = effective_elem_props.get_property("lengthKind").unwrap_or("delimited");
            if nil_kind == "literalCharacter" {
                if lk == "delimited" || lk == "pattern" {
                    let msg = alloc::format!(
                        "Schema Definition Error: nilKind='literalCharacter' cannot be used with lengthKind='{}' on element '{}'",
                        lk, elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            } else if nil_kind == "logicalValue" {
                if let Some(nil_val) = nil_val_opt {
                    if nil_val.split_whitespace().next().is_none() {
                        let msg = alloc::format!(
                            "Schema Definition Error: nilValue cannot be empty when nilKind='logicalValue' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    match dfdl_core::expr::PropertySyntax::parse(nil_val) {
                        dfdl_core::expr::PropertySyntax::Expression(_) => {
                            let msg = alloc::format!(
                                "Schema Definition Error: nilValue cannot be a DFDL expression when nilKind='logicalValue' on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        dfdl_core::expr::PropertySyntax::Literal(nil_lit) => {
                            if let CompiledType::Simple(st) = compiled_type {
                                for tok in nil_lit.split_whitespace() {
                                    if tok == "%ES;" {
                                        continue;
                                    }
                                    let dv = dfdl_core::infoset::value::DfdlValue::String(
                                        alloc::string::String::from(tok),
                                    );
                                    if st.coerce_value(&dv).is_none() {
                                        let msg = alloc::format!(
                                            "Schema Definition Error: nilValue '{}' with nilKind='logicalValue' is not valid for type '{:?}' on element '{}'",
                                            tok, st, elem.name.local_name
                                        );
                                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                                    }
                                }
                            }
                        }
                    }
                }
            } else if nil_kind == "literalValue" && rep == "binary" {
                if let Some(nil_val) = nil_val_opt {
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

        if let Some(pat) = effective_elem_props.get_property("textNumberPattern") {
            let rep = effective_elem_props.get_property("representation").unwrap_or("text");
            let is_integer_like = matches!(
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
                        | DfdlSimpleType::Integer
                        | DfdlSimpleType::NonNegativeInteger
                )
            );
            if rep == "text" && is_integer_like {
                let mut unquoted_has_vp = false;
                let mut in_quote = false;
                let mut chars = pat.chars().peekable();
                while let Some(c) = chars.next() {
                    if c == '\'' {
                        if in_quote && chars.peek() == Some(&'\'') {
                            let _ = chars.next();
                        } else {
                            in_quote = !in_quote;
                        }
                    } else if !in_quote && (c == 'V' || c == 'P') {
                        unquoted_has_vp = true;
                        break;
                    }
                }
                if unquoted_has_vp {
                    let msg = alloc::format!(
                        "Schema Definition Error: textNumberPattern with virtual decimal point 'V' is only valid for types xs:decimal, xs:float, xs:double, but element '{}' has type xs:byte/int/long",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        Ok(())
    }
}

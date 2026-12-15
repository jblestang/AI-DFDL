//! DFDL `dfdl:assert` and `dfdl:discriminator` annotation parsing.
//!
//! Normative reference: [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086), [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088).

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyStore;
use dfdl_xml::{Attribute, XmlReader};

use crate::compiler::SchemaCompiler;

impl SchemaCompiler<'_> {
    /// Parses `<dfdl:assert>` or `<dfdl:discriminator>` per OGF DFDL v1.0 §7.5.
    pub(crate) fn parse_assert_like_attributes(
        reader: &mut XmlReader,
        attributes: &[Attribute],
        store: &mut PropertyStore,
        is_discriminator: bool,
    ) -> DFDLResult<()> {
        let local = if is_discriminator {
            "discriminator"
        } else {
            "assert"
        };
        if !is_discriminator && store.get_property("discriminator").is_some() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: A component cannot have both a discriminator and an assert statement.",
            ));
        }
        if is_discriminator {
            store.discriminator_count = store.discriminator_count.saturating_add(1);
        }
        let allowed: &[&str] = if is_discriminator {
            &["test", "testKind", "testPattern", "message"]
        } else {
            &["test", "testKind", "testPattern", "message", "failureType"]
        };
        Self::check_allowed_annotation_attrs(
            attributes,
            allowed,
            if is_discriminator {
                "dfdl:discriminator"
            } else {
                "dfdl:assert"
            },
        )?;
        let test_attr = attributes
            .iter()
            .find(|a| a.name.local_name == "test")
            .map(|a| a.value.trim());
        let test_pattern_attr = attributes
            .iter()
            .find(|a| a.name.local_name == "testPattern")
            .map(|a| a.value.trim());
        let inner_text = Self::read_annotation_inner_text_static(reader, local)?;
        let body_text = inner_text.trim();

        if test_attr.is_some() && test_pattern_attr.is_some() {
            store.add_deferred_schema_error(
                "Schema Definition Error: You may not specify both test and testPattern attributes",
            );
        }
        if test_attr.is_some() && !body_text.is_empty() {
            store.add_deferred_schema_error(
                "Schema Definition Error: You may not specify both test attribute and a body expression",
            );
        }
        if test_pattern_attr.is_some() && !body_text.is_empty() {
            store.add_deferred_schema_error(
                "Schema Definition Error: You may not specify both testPattern attribute and a body expression",
            );
        }

        let final_test = test_attr.or(test_pattern_attr).unwrap_or(body_text);

        let test_kind_attr = attributes
            .iter()
            .find(|a| a.name.local_name == "testKind")
            .map(|a| a.value.trim());
        let test_kind = match test_kind_attr {
            Some("expression") => {
                if test_pattern_attr.is_some() {
                    store.add_deferred_schema_error(
                        "Schema Definition Error: Cannot specify 'testPattern' attribute when testKind='expression'",
                    );
                }
                dfdl_core::schema::ir::TestKind::Expression
            }
            Some("pattern") => {
                if test_attr.is_some() {
                    store.add_deferred_schema_error(
                        "Schema Definition Error: Cannot specify 'test' attribute when testKind='pattern'",
                    );
                }
                dfdl_core::schema::ir::TestKind::Pattern
            }
            Some(other) => {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid testKind '{}' on dfdl:{} (expected 'expression' or 'pattern')",
                    other, local
                );
                store.add_deferred_schema_error(&msg);
                dfdl_core::schema::ir::TestKind::Expression
            }
            None => {
                if test_pattern_attr.is_some() {
                    dfdl_core::schema::ir::TestKind::Pattern
                } else {
                    dfdl_core::schema::ir::TestKind::Expression
                }
            }
        };

        if final_test.trim().is_empty() {
            let msg = if test_kind == dfdl_core::schema::ir::TestKind::Pattern {
                "Schema Definition Error: The attribute testPattern must not be empty for testKind='pattern'"
            } else {
                "Schema Definition Error: dfdl:assert/discriminator requires a non-empty test expression or testPattern"
            };
            store.add_deferred_schema_error(msg);
        }

        let msg_opt = attributes
            .iter()
            .find(|a| a.name.local_name == "message")
            .map(|a| &a.value[..]);

        if !is_discriminator {
            let failure_type = match attributes
                .iter()
                .find(|a| a.name.local_name == "failureType")
                .map(|a| a.value.trim())
            {
                Some("recoverableError") => dfdl_core::schema::ir::FailureType::RecoverableError,
                Some("processingError") | None => {
                    dfdl_core::schema::ir::FailureType::ProcessingError
                }
                Some(other) => {
                    let msg = alloc::format!(
                        "Schema Definition Error: Invalid failureType '{}' on dfdl:assert (expected 'processingError' or 'recoverableError')",
                        other
                    );
                    store.add_deferred_schema_error(&msg);
                    dfdl_core::schema::ir::FailureType::ProcessingError
                }
            };
            store.add_assert_with_failure_type(test_kind, final_test, msg_opt, failure_type);
        } else {
            let tk_str = match test_kind {
                dfdl_core::schema::ir::TestKind::Pattern => "pattern",
                dfdl_core::schema::ir::TestKind::Expression => "expression",
            };
            store.set_property("discriminator", final_test)?;
            store.set_property("discriminatorTestKind", tk_str)?;
            if let Some(m) = msg_opt {
                store.set_property("discriminatorMessage", m)?;
            }
        }
        Ok(())
    }

}

//! DFDL `<dfdl:assert>` and `<dfdl:discriminator>` annotation parsing.
//!
//! This module translates `<dfdl:assert>` and `<dfdl:discriminator>` XML
//! annotation elements encountered inside `<xs:appinfo>` blocks (or inline on
//! schema components) into entries on a `PropertyStore`.
//!
//! # Architecture Role
//!
//! Invoked during schema annotation compilation from `annotations/mod.rs` and
//! `elements.rs`, `parse_assert_like_attributes` normalizes both short-attribute
//! forms (`test="..."`, `testPattern="..."`) and body-expression forms
//! (`<dfdl:assert>...</dfdl:assert>`). Semantic errors discovered within an
//! annotation (such as conflicting test sources or unknown `testKind` /
//! `failureType` values) are recorded via `add_deferred_schema_error` on the
//! target `PropertyStore` so downstream term validation reports them in context.
//!
//! # Key Invariants
//!
//! - A single schema component cannot combine `<dfdl:assert>` with
//!   `<dfdl:discriminator>`; attempting to parse an assertion when a
//!   `discriminator` property is already present returns an immediate
//!   `DFDLErrorKind::SchemaDefinition` error.
//! - The three test-body sources (`test`, `testPattern`, and non-empty element
//!   text) are pairwise mutually exclusive.
//! - When `testKind` is omitted, it defaults to `TestKind::Pattern` if
//!   `testPattern` is present and `TestKind::Expression` otherwise.
//! - Assertions support `failureType` (`processingError` by default, or
//!   `recoverableError`), whereas `dfdl:discriminator` disallows `failureType`
//!   and increments `store.discriminator_count`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (DFDL annotation elements and attribute rules)
//! - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:assert` statement)
//! - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:discriminator` statement)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (expression syntax used when `testKind="expression"`)

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{Attribute, XmlReader};

use crate::compiler::SchemaCompiler;

impl SchemaCompiler<'_> {
    /// Parses a `<dfdl:assert>` or `<dfdl:discriminator>` annotation element into `store`.
    ///
    /// Reads the element's text/CDATA body up to its matching closing tag, validates
    /// allowed attributes and mutual-exclusion constraints, resolves `testKind` and
    /// `failureType`, and records the resulting assertion or discriminator metadata
    /// on `store`.
    ///
    /// # Arguments
    ///
    /// - `reader`: Mutable `XmlReader` positioned immediately after the opening
    ///   `<dfdl:assert>` or `<dfdl:discriminator>` `StartElement` event; advanced
    ///   through the matching `EndElement`.
    /// - `attributes`: Slice of XML attributes declared on the annotation start tag.
    /// - `store`: Target `PropertyStore` receiving the parsed assertion (`CompiledAssert`)
    ///   or discriminator properties, `discriminator_count` update, and any deferred
    ///   schema definition errors.
    /// - `is_discriminator`: `true` when parsing `<dfdl:discriminator>`, `false` when
    ///   parsing `<dfdl:assert>`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` once the element subtree is consumed and stored. Per-annotation
    /// semantic violations (such as conflicting `test`/`testPattern`/body or invalid
    /// `testKind`/`failureType` values) are queued on `store` via
    /// `add_deferred_schema_error` rather than aborting parsing.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLError)` with `DFDLErrorKind::SchemaDefinition` immediately if:
    /// - `is_discriminator` is `false` and `store` already defines `"discriminator"`;
    /// - `attributes` contains any disallowed, prefixed, or `dfdl:`-qualified attribute;
    /// - storing discriminator keys into `store` fails.
    ///
    /// Also propagates any XML parsing error returned by
    /// `read_annotation_inner_text_static`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086)
    /// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088)
    pub(crate) fn parse_assert_like_attributes(
        reader: &mut XmlReader,
        attributes: &[Attribute],
        store: &mut PropertyStore,
        is_discriminator: bool,
    ) -> DFDLResult<()> {
        // Determine the XML local name used for closing-tag matching and diagnostics.
        let local = if is_discriminator {
            "discriminator"
        } else {
            "assert"
        };
        // DFDL forbids mixing assert and discriminator annotations on the same component.
        if !is_discriminator && store.get_property("discriminator").is_some() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: A component cannot have both a discriminator and an assert statement.",
            ));
        }
        // Track discriminator multiplicity with saturating arithmetic so downstream
        // validation can detect multiple discriminators on one schema component.
        if is_discriminator {
            store.discriminator_count = store.discriminator_count.saturating_add(1);
        }
        // `failureType` is valid only on `dfdl:assert`; discriminators always act on
        // the enclosing point of uncertainty and disallow `failureType`.
        let allowed: &[&str] = if is_discriminator {
            &["test", "testKind", "testPattern", "message"]
        } else {
            &["test", "testKind", "testPattern", "message", "failureType"]
        };
        // Reject unknown, prefixed, or `dfdl:`-qualified attributes per DFDL §7.2.
        Self::check_allowed_annotation_attrs(
            attributes,
            allowed,
            if is_discriminator {
                "dfdl:discriminator"
            } else {
                "dfdl:assert"
            },
        )?;
        // Extract trimmed `test` (XPath expression) and `testPattern` (DFDL regex) attributes.
        let test_attr = attributes
            .iter()
            .find(|a| a.name.local_name == "test")
            .map(|a| a.value.trim());
        let test_pattern_attr = attributes
            .iter()
            .find(|a| a.name.local_name == "testPattern")
            .map(|a| a.value.trim());
        // Consume text/CDATA inside the annotation element up to `</dfdl:assert>` or `</dfdl:discriminator>`.
        let inner_text = Self::read_annotation_inner_text_static(reader, local)?;
        let body_text = inner_text.trim();

        // Enforce pairwise mutual exclusion among `test`, `testPattern`, and non-empty body text.
        // Errors are deferred on `store` so all malformed fields on the annotation are captured.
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

        // Select the effective test string in priority order: `test`, then `testPattern`, then body text.
        let final_test = test_attr.or(test_pattern_attr).unwrap_or(body_text);

        // Resolve `testKind` ("expression" or "pattern") and check attribute consistency.
        let test_kind_attr = attributes
            .iter()
            .find(|a| a.name.local_name == "testKind")
            .map(|a| a.value.trim());
        let test_kind = match test_kind_attr {
            Some("expression") => {
                // `testPattern` cannot be paired with an explicit `testKind="expression"`.
                if test_pattern_attr.is_some() {
                    store.add_deferred_schema_error(
                        "Schema Definition Error: Cannot specify 'testPattern' attribute when testKind='expression'",
                    );
                }
                dfdl_core::schema::types::TestKind::Expression
            }
            Some("pattern") => {
                // `test` cannot be paired with an explicit `testKind="pattern"`.
                if test_attr.is_some() {
                    store.add_deferred_schema_error(
                        "Schema Definition Error: Cannot specify 'test' attribute when testKind='pattern'",
                    );
                }
                dfdl_core::schema::types::TestKind::Pattern
            }
            Some(other) => {
                // Record invalid `testKind` as a deferred error and fall back to Expression.
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid testKind '{}' on dfdl:{} (expected 'expression' or 'pattern')",
                    other, local
                );
                store.add_deferred_schema_error(&msg);
                dfdl_core::schema::types::TestKind::Expression
            }
            None => {
                // Default `testKind`: Pattern when `testPattern` is supplied, otherwise Expression.
                if test_pattern_attr.is_some() {
                    dfdl_core::schema::types::TestKind::Pattern
                } else {
                    dfdl_core::schema::types::TestKind::Expression
                }
            }
        };

        // Guard against missing or whitespace-only test expressions and patterns.
        if final_test.trim().is_empty() {
            let msg = if test_kind == dfdl_core::schema::types::TestKind::Pattern {
                "Schema Definition Error: The attribute testPattern must not be empty for testKind='pattern'"
            } else {
                "Schema Definition Error: dfdl:assert/discriminator requires a non-empty test expression or testPattern"
            };
            store.add_deferred_schema_error(msg);
        }

        // Preserve `message` verbatim (untrimmed) for runtime failure diagnostics.
        let msg_opt = attributes
            .iter()
            .find(|a| a.name.local_name == "message")
            .map(|a| &a.value[..]);

        if !is_discriminator {
            // Parse `failureType` for `<dfdl:assert>`; defaults to `ProcessingError` per DFDL §7.5.
            let failure_type = match attributes
                .iter()
                .find(|a| a.name.local_name == "failureType")
                .map(|a| a.value.trim())
            {
                Some("recoverableError") => dfdl_core::schema::types::FailureType::RecoverableError,
                Some("processingError") | None => {
                    dfdl_core::schema::types::FailureType::ProcessingError
                }
                Some(other) => {
                    // Defer unknown `failureType` error and fall back to ProcessingError.
                    let msg = alloc::format!(
                        "Schema Definition Error: Invalid failureType '{}' on dfdl:assert (expected 'processingError' or 'recoverableError')",
                        other
                    );
                    store.add_deferred_schema_error(&msg);
                    dfdl_core::schema::types::FailureType::ProcessingError
                }
            };
            // Append the compiled assertion entry (pre-parsing XPath or regex when valid).
            store.add_assert_with_failure_type(test_kind, final_test, msg_opt, failure_type);
        } else {
            // Store discriminator settings as flat properties on `store` for lowering.
            let tk_str = match test_kind {
                dfdl_core::schema::types::TestKind::Pattern => "pattern",
                dfdl_core::schema::types::TestKind::Expression => "expression",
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

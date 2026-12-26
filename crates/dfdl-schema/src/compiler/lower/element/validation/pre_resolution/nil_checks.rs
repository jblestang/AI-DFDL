//! Pre-resolution nillable, default-nil, nil-kind, and integer text-pattern validation.
//!
//! # Architecture Role
//!
//! Invoked by `validate_element_pre_resolution` inside
//! `crates::compiler::lower::element::validation::pre_resolution` prior to lowering raw
//! `PropertyStore` entries into `ResolvedProperties`. Catching invalid nillability and
//! `textNumberPattern` combinations here ensures Schema Definition Errors surface early with
//! element-level context.
//!
//! # Key Invariants
//!
//! - Elements carrying `dfdl:inputValueCalc` (`has_ivc = true`) have no physical wire
//!   representation and therefore skip physical `nilKind` / `nilValue` checks.
//! - `dfdl:nilValue` is resolved from `elem_scope` first and falls back to
//!   `effective_elem_props`, preserving lexical property scoping precedence.
//! - Single-quoted literals (`'...'` and escaped `''`) inside `dfdl:textNumberPattern` are
//!   skipped when detecting unquoted virtual decimal point indicators (`V` or `P`).
//!
//! # Nil-Kind Compatibility Rules
//!
//! ```text
//! nilKind             | Allowed on Complex? | Length / Representation Constraints
//! --------------------|---------------------|-----------------------------------------------
//! "literalValue"      | Yes (only "%ES;")   | Binary forbids empty string and %NL;/%WSP*
//! "literalCharacter"  | No                  | Disallowed with lengthKind="delimited"/"pattern"
//! "logicalValue"      | No                  | Static literal tokens only; coerced to SimpleType
//! ```
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length properties and `lengthKind`)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberPattern` and virtual decimal points)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil value processing: `nilKind`, `nilValue`, `useNilForDefault`)
//! - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (Default value processing)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated value properties: `inputValueCalc`)

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_hir::ir::CompiledType;
use dfdl_hir::properties::{PropertyScope, PropertyStore};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

/// Pre-resolution static checks for nillability, `dfdl:useNilForDefault`, and integer `textNumberPattern`.
impl SchemaCompiler<'_> {
    /// Validates nillability, `nilKind`/`nilValue` compatibility, and integer `textNumberPattern` syntax.
    ///
    /// Executes three pre-resolution validation passes over an element before `ResolvedProperties`
    /// is materialized:
    /// 1. **`useNilForDefault` guard**: When the element specifies `useNilForDefault` locally or has
    ///    an XSD `default`/`fixed` value, verifies that `useNilForDefault="yes"` is only used on
    ///    nillable simple elements.
    /// 2. **Physical nil representation**: For nillable elements without `dfdl:inputValueCalc`,
    ///    ensures `dfdl:nilValue` is present and non-empty, restricts complex elements to
    ///    `nilKind="literalValue"` with `nilValue="%ES;"`, rejects `nilKind="literalCharacter"`
    ///    with `delimited`/`pattern` length kinds, validates `nilKind="logicalValue"` tokens via
    ///    `DfdlSimpleType::coerce_value`, and forbids `%NL;` / `%WSP*` entities in binary
    ///    `literalValue` nil values.
    /// 3. **Integer virtual decimal point check**: For text integer elements, rejects unquoted `V`
    ///    or `P` virtual decimal point specifiers in `dfdl:textNumberPattern`.
    ///
    /// # Arguments
    ///
    /// * `elem` - Parsed `<xs:element>` AST node providing `name`, `is_nillable`, `default_value`,
    ///   `fixed_value`, and local `properties`.
    /// * `compiled_type` - Pre-resolved `CompiledType` (`Simple` or `Complex`) used to gate
    ///   complex-type nil rules, `logicalValue` type coercion, and integer pattern checks.
    /// * `effective_elem_props` - Merged effective `PropertyStore` for the element.
    /// * `elem_scope` - Lexical `PropertyScope` chain checked first when resolving `PropertyKey::NilValue`.
    /// * `has_ivc` - `true` if `dfdl:inputValueCalc` is set on the element, skipping physical nil checks.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all pre-resolution nillability and text-number-pattern checks pass.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLError)` with `DFDLErrorKind::SchemaDefinition` when any DFDL nillability,
    /// `useNilForDefault`, `nilKind`/`nilValue`, or integer `textNumberPattern` constraint is
    /// violated, or an unterminated-expression error from `PropertySyntax::unterminated_error` if
    /// `nilValue` contains an unclosed `{` under `nilKind="logicalValue"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180)
    pub(super) fn validate_pre_resolution_nillable(
        elem: &XsdElement,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        elem_scope: &PropertyScope<'_>,
        has_ivc: bool,
    ) -> DFDLResult<()> {
        // Determine effective nillability from either DFDL property overrides or the XSD `nillable` attribute.
        // Note: `effective_elem_props` holds stringified property values while `elem.is_nillable` carries the parsed XML attribute.
        let effective_nillable =
            effective_elem_props.get_property("nillable") == Some("true") || elem.is_nillable;
        // Only enforce `useNilForDefault` when explicitly set on the element or when default/fixed semantics apply.
        // An inherited `useNilForDefault` from an enclosing format has no effect on elements without `default`/`fixed`.
        let has_use_nil_default = elem.properties.get_property("useNilForDefault").is_some()
            || elem.default_value.is_some()
            || elem.fixed_value.is_some();
        if has_use_nil_default {
            if let Some(use_nil) = effective_elem_props.get_property("useNilForDefault") {
                // `useNilForDefault="yes"` is matched case-insensitively and requires a nillable simple element.
                // Per DFDL 1.0 §13.16, when an occurrence is missing/empty and has a default value, `useNilForDefault`
                // produces a nilled infoset element instead of the XSD default/fixed value.
                if use_nil.eq_ignore_ascii_case("yes") {
                    // Reject `useNilForDefault="yes"` on non-nillable elements because an empty occurrence cannot produce nil.
                    if !effective_nillable {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:useNilForDefault='yes' requires nillable='true' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                    // Complex elements cannot take a nil default value under DFDL 1.0 §13.15/§13.16.
                    if matches!(compiled_type, CompiledType::Complex(_)) {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:useNilForDefault='yes' is only valid on simple elements, not complex element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::NotSimpleValue, &msg));
                    }
                }
            }
        }

        // Physical nil representation checks apply only when the element is nillable and not `inputValueCalc`-computed.
        if effective_nillable && !has_ivc {
            // Default physical representation is `"text"` and default `nilKind` is `"literalValue"`.
            let rep = effective_elem_props
                .get_property("representation")
                .unwrap_or("text");
            let nil_kind = effective_elem_props
                .get_property("nilKind")
                .unwrap_or("literalValue");
            // Prefer the scoped `PropertyKey::NilValue` lookup before falling back to the flat property store.
            // This preserves element/type/format lexical inheritance for `nilValue`.
            let nil_val_opt = elem_scope
                .get_property(PropertyKey::NilValue)
                .or_else(|| effective_elem_props.get_property("nilValue"));
            // Every physical nillable element must define `dfdl:nilValue` (no DFDL default exists).
            if nil_val_opt.is_none() {
                let msg = alloc::format!(
                    "Schema Definition Error: Property dfdl:nilValue is required on nillable element '{}'",
                    elem.name.local_name
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
            }
            // Reject empty or whitespace-only `nilValue` strings, which cannot identify a valid nil token.
            // Empty-string nil matching must be written explicitly with the `%ES;` character entity.
            if let Some(nv) = nil_val_opt {
                if nv.trim().is_empty() {
                    let msg = alloc::format!(
                        "Schema Definition Error: Property dfdl:nilValue cannot be empty string on nillable element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
            // Complex nillable elements only permit `nilKind="literalValue"` with `nilValue="%ES;"` (empty string).
            if matches!(compiled_type, CompiledType::Complex(_)) {
                // Complex elements have nested child content and cannot use `literalCharacter` or `logicalValue`.
                if nil_kind != "literalValue" {
                    let msg = alloc::format!(
                        "Schema Definition Error: Complex nillable element '{}' only supports nilKind='literalValue', not '{}'",
                        elem.name.local_name, nil_kind
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                }
                // Complex nillable elements only become nil when their physical content region is empty (`%ES;`).
                if let Some(nv) = nil_val_opt {
                    if nv.trim() != "%ES;" {
                        let msg = alloc::format!(
                            "Schema Definition Error: Complex nillable element '{}' only supports nilValue='%ES;', found '{}'",
                            elem.name.local_name, nv
                        );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                    }
                }
            }
            // `nilKind="literalCharacter"` requires a bounded/non-delimited length (incompatible with `delimited` or `pattern`).
            // Infer fallback `lengthKind` consistently with `dfdl-core::expr::properties::resolution::length`.
            let default_lk = if effective_elem_props.get_property("length").is_some() {
                "explicit"
            } else {
                "implicit"
            };
            let lk = effective_elem_props
                .get_property("lengthKind")
                .unwrap_or(default_lk);
            if nil_kind == "literalCharacter" {
                // Repeating a single nil fill character across the content length is undefined when length is delimited or regex-matched.
                if lk == "delimited" || lk == "pattern" {
                    let msg = alloc::format!(
                        "Schema Definition Error: nilKind='literalCharacter' cannot be used with lengthKind='{}' on element '{}'",
                        lk, elem.name.local_name
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidRegex, &msg));
                }
            } else if nil_kind == "logicalValue" {
                // `nilKind="logicalValue"` requires a static space-separated list of logical values (no DFDL expressions).
                if let Some(nil_val) = nil_val_opt {
                    // Defensive check ensuring at least one non-whitespace token exists before parsing property syntax.
                    if nil_val.split_whitespace().next().is_none() {
                        let msg = alloc::format!(
                            "Schema Definition Error: nilValue cannot be empty when nilKind='logicalValue' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                            &msg,
                        ));
                    }
                    // Parse `nilValue` syntax to reject DFDL `{...}` expressions and surface malformed braces early.
                    match dfdl_core::expr::PropertySyntax::parse(nil_val) {
                        // Logical nil values must be known statically at schema compilation time for type coercion.
                        dfdl_core::expr::PropertySyntax::Expression(_) => {
                            let msg = alloc::format!(
                                "Schema Definition Error: nilValue cannot be a DFDL expression when nilKind='logicalValue' on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax, &msg));
                        }
                        // Propagate standardized diagnostic for unclosed `{` expression delimiters.
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        // Static literal string: validate every space-separated token against the target simple type.
                        dfdl_core::expr::PropertySyntax::Literal(nil_lit) => {
                            // Verify each non-`%ES;` whitespace-delimited token coerces to the element's simple type.
                            if let CompiledType::Simple(st) = compiled_type {
                                for tok in nil_lit.split_whitespace() {
                                    // `%ES;` denotes an empty physical representation and bypasses logical type coercion.
                                    if tok == "%ES;" {
                                        continue;
                                    }
                                    // Wrap the token as a `DfdlValue::String` and test whether `st.coerce_value` accepts it.
                                    let dv = dfdl_core::infoset::value::DfdlValue::String(
                                        alloc::string::String::from(tok),
                                    );
                                    // Coercion failure means the nil token is not a valid lexical value for `st` (e.g., `"NA"` for `xs:int`).
                                    if st.coerce_value(&dv).is_none() {
                                        let msg = alloc::format!(
                                            "Schema Definition Error: nilValue '{}' with nilKind='logicalValue' is not valid for type '{:?}' on element '{}'",
                                            tok, st, elem.name.local_name
                                        );
                                        return Err(DFDLError::sde(
                                            dfdl_core::SdeKind::General,
                                            &msg,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            } else if nil_kind == "literalValue" && rep == "binary" {
                // Binary `literalValue` nil markers cannot be empty or contain text whitespace/newline character entities.
                if let Some(nil_val) = nil_val_opt {
                    // Guard against an empty string in binary nil matching (use `%ES;` if empty content is intended).
                    if nil_val.is_empty() {
                        let msg = alloc::format!(
                            "Schema definition error: nilValue cannot be empty string when nilKind='literalValue' and representation='binary' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                    // Reject `%NL;`, `%WSP;`, `%WSP+;`, and `%WSP*;` entities, which are invalid in binary nil literals.
                    // Binary nil literals match fixed byte/character patterns rather than variable text whitespace classes.
                    if nil_val.contains("%NL;")
                        || nil_val.contains("%WSP;")
                        || nil_val.contains("%WSP+;")
                        || nil_val.contains("%WSP*;")
                    {
                        let msg = alloc::format!(
                            "Schema definition error: nilValue contains disallowed entity (NL, WSP) when nilKind='literalValue' and representation='binary' on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                    }
                }
            }
        }

        // Validate that text integer elements do not use virtual decimal point (`V`) or scaling (`P`) pattern symbols.
        // Per DFDL 1.0 §13.6, `V` and `P` require fractional numeric types (`xs:decimal`, `xs:float`, or `xs:double`).
        if let Some(pat) = effective_elem_props.get_property("textNumberPattern") {
            // Virtual decimal point restrictions apply only when `representation` defaults to or equals `"text"`.
            let rep = effective_elem_props
                .get_property("representation")
                .unwrap_or("text");
            // Match all signed, unsigned, and unbounded integer simple types (excluding `Decimal`, `Float`, and `Double`).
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
            // Only text-represented integer elements interpret `textNumberPattern`.
            if rep == "text" && is_integer_like {
                // Scan `textNumberPattern` tracking ICU single-quote literals (`'...'`) and doubled-quote escapes (`''`).
                let mut unquoted_has_vp = false;
                let mut in_quote = false;
                let mut chars = pat.chars().peekable();
                // Single-pass character scanner using 1-char lookahead to distinguish `''` escapes from quote toggles.
                while let Some(c) = chars.next() {
                    if c == '\'' {
                        // A doubled `''` inside quotes represents a literal apostrophe and keeps `in_quote` active.
                        if in_quote && chars.peek() == Some(&'\'') {
                            // Consume the second apostrophe so it does not toggle `in_quote` off.
                            let _ = chars.next();
                        } else {
                            // Enter or exit a single-quoted literal prefix/suffix span.
                            in_quote = !in_quote;
                        }
                    } else if !in_quote && (c == 'V' || c == 'P') {
                        // Unquoted `V` or `P` implies a virtual decimal point / scaling factor unsupported by integer types.
                        unquoted_has_vp = true;
                        break;
                    }
                }
                // Abort compilation with a Schema Definition Error if any unquoted `V` or `P` specifier was found.
                if unquoted_has_vp {
                    let msg = alloc::format!(
                        "Schema Definition Error: textNumberPattern with virtual decimal point 'V' is only valid for types xs:decimal, xs:float, xs:double, but element '{}' has type xs:byte/int/long",
                        elem.name.local_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidNumberPattern,
                        &msg,
                    ));
                }
            }
        }

        // All pre-resolution nillability and integer pattern checks succeeded.
        Ok(())
    }
}

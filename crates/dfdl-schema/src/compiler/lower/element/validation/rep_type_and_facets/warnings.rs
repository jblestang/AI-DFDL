//! Element facet contradiction and property diagnostic warning emitters.

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_hir::ir::{CompiledType, ResolvedProperties};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

/// Checks whether any `xs:enumeration` value on a string type violates length facets.
///
/// Compares the Unicode scalar value count (`str::chars().count()`) of every entry in
/// `props.facets.enumeration` against `min_length`, `max_length`, and exact `length`
/// constraints, appending a `Schema Definition Warning: FacetsContradict` message for
/// each contradiction found.
///
/// This is reported as a warning rather than a hard schema definition error to match
/// Apache Daffodil's `FacetsContradict` diagnostic behavior: the schema remains
/// compilable, while runtime facet validation will reject any contradictory instance
/// matching that enumeration value.
///
/// # Arguments
///
/// * `props` - Resolved element/simpleType properties containing compiled XSD facets.
/// * `warnings` - Output buffer receiving human-readable `FacetsContradict` warnings.
///
/// # Behavior and Edge Cases
///
/// - Returns immediately without scanning if `facets.enumeration` is empty.
/// - Measures length in Unicode scalar values (not UTF-8 byte length or UTF-16 code
///   units) to match XML Schema Part 2 `string` length facet semantics.
/// - Emits independent warnings if an enumeration value violates multiple facets
///   simultaneously (for example, both `min_length` and `length`).
/// - Assumes `props.facets` already reflects merged restriction facets when called
///   for an element or named `simpleType`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (§4.3.1 `length`, §4.3.2 `minLength`, §4.3.3 `maxLength`, §4.3.5 `enumeration`)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple type restrictions)
pub(crate) fn check_facets_contradict_warnings(
    props: &ResolvedProperties,
    warnings: &mut alloc::vec::Vec<alloc::string::String>,
) {
    let facets = &props.facets;
    // Fast path: nothing to cross-check when no enumeration values are constrained.
    if facets.enumeration.is_empty() {
        return;
    }
    // Check each enumeration literal independently against all present length bounds.
    for ev in &facets.enumeration {
        // XML Schema string length facets count Unicode characters, not encoded bytes.
        let ev_len = ev.chars().count();
        if let Some(min_l) = facets.min_length {
            // Enumeration literal shorter than `xs:minLength` can never satisfy both facets.
            if ev_len < min_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet minLength ({})",
                    ev, min_l
                ));
            }
        }
        if let Some(max_l) = facets.max_length {
            // Enumeration literal longer than `xs:maxLength` can never satisfy both facets.
            if ev_len > max_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet maxLength ({})",
                    ev, max_l
                ));
            }
        }
        if let Some(exact_l) = facets.length {
            // Enumeration literal whose character count differs from `xs:length` can never match.
            if ev_len != exact_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet length ({})",
                    ev, exact_l
                ));
            }
        }
    }
}

/// Emits post-resolution warnings for facet contradictions, `textOutputMinLength`,
/// non-emptyable XSD defaults, integer `div` coercion, tunable requirements, and ignored
/// element-level properties.
pub(super) fn emit_element_property_warnings(
    compiler: &SchemaCompiler<'_>,
    elem: &XsdElement,
    args: &super::super::super::ResolvedValidationArgs<'_>,
    resolved_props: &ResolvedProperties,
    warnings: &mut alloc::vec::Vec<alloc::string::String>,
) -> DFDLResult<()> {
    let &super::super::super::ResolvedValidationArgs {
        effective_elem_props,
        compiled_type,
        ..
    } = args;
    // Run enumeration-vs-length-facet contradiction warnings on `xs:string` elements.
    if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::String)) {
        check_facets_contradict_warnings(resolved_props, warnings);
    }
    // Warn when an explicit `dfdl:length` is shorter than `dfdl:textOutputMinLength`.
    // During unparsing `textOutputMinLength` enforces a minimum character/byte output width
    // via padding, which cannot be satisfied cleanly when `explicit_len` is smaller.
    if resolved_props.length_kind == dfdl_hir::types::LengthKind::Explicit {
        if let Some(explicit_len) = resolved_props.length {
            // Zero `text_output_min_length` means no minimum output padding constraint is active.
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
    // Per DFDL §9.2.2 / §9.4.2, a non-nillable explicit-length (> 0) `xs:string` with
    // `textPadKind="none"` and empty initiator/terminator has no empty representation, so
    // an XSD `default="..."` attribute can never trigger during parsing.
    // Note: a dynamic initiator/terminator expression (`as_constant() == None`) could
    // evaluate to `""` at runtime, so this warning conservatively requires constant empty
    // (or absent) delimiters.
    if let Some(ref def_val) = elem.default_value {
        // Check every condition required for a non-emptyable explicit string:
        // 1. Simple `xs:string` with `lengthKind="explicit"` and positive fixed length.
        // 2. No padding (`TextPadKind::None`) that could produce empty content after unpadding.
        // 3. Not nillable (checking both raw `"nillable"` attribute and `elem.is_nillable`).
        // 4. Initiator and terminator are either absent or constant empty strings.
        if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::String))
            && resolved_props.length_kind == dfdl_hir::types::LengthKind::Explicit
            && resolved_props.length.is_some_and(|l| l > 0)
            && resolved_props.text_pad_kind == dfdl_hir::types::TextPadKind::None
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
            // Respect either local `dfdl:suppressSchemaDefinitionWarnings` on the element scope
            // or global warning suppression configured on `SchemaCompiler`.
            // Matching `"all"` follows Daffodil's wildcard warning-suppression convention.
            let suppressed_local = args
                .elem_scope
                .get_property(PropertyKey::SuppressSchemaDefinitionWarnings)
                .is_some_and(|s| s.contains("noEmptyDefault") || s.contains("all"));
            if !suppressed_local && !compiler.is_warning_suppressed("noEmptyDefault") {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: Element with no empty representation. XSD default='{}' will be ignored when parsing.",
                    def_val
                ));
            }
        }
    }
    // Warn when an `xs:float` element's `dfdl:inputValueCalc` performs XPath `div` on
    // integer-cast operands: XPath 2.0 `xs:integer div xs:integer` yields `xs:decimal`,
    // requiring deprecated implicit coercion from `xs:decimal` to `xs:float`.
    if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::Float)) {
        if let Some(ivc) = resolved_props.input_value_calc_str() {
            /// Recursively detects whether an XPath expression AST contains a `div` binary
            /// operation with at least one explicit integer constructor cast operand.
            ///
            /// Integer division via `BinaryOp::IDiv` (`idiv`) returns `xs:integer` rather
            /// than `xs:decimal` and is intentionally excluded here.
            ///
            /// # Arguments
            ///
            /// * `ast` - Parsed XPath expression AST extracted from `dfdl:inputValueCalc`.
            ///
            /// # Returns
            ///
            /// `true` if any `div` operator in `ast` has an operand containing an integer
            /// cast constructor (`xs:short`, `xs:int`, `xs:long`, `xs:byte`, `xs:integer`).
            fn ast_has_int_div(ast: &dfdl_core::expr::ExprAst) -> bool {
                use dfdl_core::expr::{BinaryOp, ExprAst};
                /// Returns `true` if `e` contains an `xs:short`/`int`/`long`/`byte`/`integer`
                /// constructor cast call anywhere within its subexpression tree.
                ///
                /// Checks `FnCall.name.local_name` against XSD signed integer constructor names
                /// and recurses through unary, binary, and conditional (`if-then-else`) nodes.
                fn contains_int_cast(e: &ExprAst) -> bool {
                    match e {
                        // Direct integer constructor call (e.g. `xs:int(...)`), or nested in arguments.
                        ExprAst::FnCall { name, args } => {
                            matches!(
                                name.local_name.as_str(),
                                "short" | "int" | "long" | "byte" | "integer"
                            ) || args.iter().any(contains_int_cast)
                        }
                        // Propagate through unary negation/plus.
                        ExprAst::Unary { expr, .. } => contains_int_cast(expr),
                        // Propagate through arithmetic/comparison sub-operands.
                        ExprAst::Binary { left, right, .. } => {
                            contains_int_cast(left) || contains_int_cast(right)
                        }
                        // Propagate through condition and both conditional branches.
                        ExprAst::IfThenElse {
                            cond,
                            then_expr,
                            else_expr,
                        } => {
                            contains_int_cast(cond)
                                || contains_int_cast(then_expr)
                                || contains_int_cast(else_expr)
                        }
                        // Literals, path expressions, and variables without casts return false.
                        _ => false,
                    }
                }
                // Inspect `BinaryOp::Div` directly, or recurse into compound AST nodes.
                match ast {
                    // Flag `div` when either numerator or denominator contains an integer cast.
                    ExprAst::Binary {
                        op: BinaryOp::Div,
                        left,
                        right,
                    } => contains_int_cast(left) || contains_int_cast(right),
                    // Recurse into non-division binary expressions (e.g. `1.0 + (xs:int(a) div 2)`).
                    ExprAst::Binary { left, right, .. } => {
                        ast_has_int_div(left) || ast_has_int_div(right)
                    }
                    // Recurse through unary prefix operators.
                    ExprAst::Unary { expr, .. } => ast_has_int_div(expr),
                    // Recurse through conditional branches and predicate.
                    ExprAst::IfThenElse {
                        cond,
                        then_expr,
                        else_expr,
                    } => {
                        ast_has_int_div(cond)
                            || ast_has_int_div(then_expr)
                            || ast_has_int_div(else_expr)
                    }
                    // Recurse into function call argument expressions (e.g. `xs:float(a div b)`).
                    ExprAst::FnCall { args, .. } => args.iter().any(ast_has_int_div),
                    // Leaf AST nodes cannot contain a division operator.
                    _ => false,
                }
            }
            // Parse `{ ... }` expression syntax and inspect the compiled XPath AST when valid;
            // literal values or malformed expressions (validated elsewhere) are skipped quietly.
            if let Some(inner) = dfdl_core::expr::PropertySyntax::parse(ivc).as_expression() {
                if let Ok(ast) = dfdl_core::expr::parse_expr(inner) {
                    if ast_has_int_div(&ast)
                        && !compiler.is_warning_suppressed("deprecatedExpressionResultCoercion")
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
    // For physical text simple elements (excluding `inputValueCalc`), enforce compiler-configured
    // requirements/warnings on `encodingErrorPolicy`, `textBidi`, and `floating` (DFDL §11.1 / §13.2).
    // These tunables mirror Apache Daffodil's strict/warn property checks for portable schemas.
    if matches!(compiled_type, CompiledType::Simple(_))
        && resolved_props.representation == dfdl_hir::types::Representation::Text
        && resolved_props.input_value_calc_prop.is_none()
    {
        // Table of `(property_name, require_error_flag, warn_flag)` checked uniformly below:
        // - `encodingErrorPolicy`: behavior on invalid byte sequences during decode/encode.
        // - `textBidi`: bidirectional text reordering mode (DFDL §13.2).
        // - `floating`: floating-component placement inside sequences (DFDL §14).
        let required = [
            (
                "encodingErrorPolicy",
                compiler.require_encoding_error_policy,
                compiler.warn_encoding_error_policy,
            ),
            (
                "textBidi",
                compiler.require_text_bidi,
                compiler.warn_text_bidi,
            ),
            (
                "floating",
                compiler.require_floating,
                compiler.warn_floating,
            ),
        ];
        // `encodingErrorPolicy` tracks explicit definition separately because `ResolvedProperties`
        // defaults its runtime behavior even when omitted in the schema.
        // Checking `effective_elem_props` for `textBidi` / `floating` ensures explicit schema
        // presence is verified across the full lexical property inheritance chain.
        for (name, on, warn_on) in required {
            // `encodingErrorPolicy` tracks explicit definition separately because `ResolvedProperties`
            // defaults its runtime behavior even when omitted in the schema.
            let defined = if name == "encodingErrorPolicy" {
                resolved_props.encoding_error_policy_defined
            } else {
                effective_elem_props.get_property(name).is_some()
            };
            // Escalate missing property to a Schema Definition Error when `require_*` is enabled.
            if on && !defined {
                let msg = alloc::format!(
                    "Schema Definition Error: Property dfdl:{} is not defined.",
                    name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            // Otherwise emit a non-fatal warning when only `warn_*` is enabled.
            if warn_on && !defined {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: dfdl:{} is required but not defined.",
                    name
                ));
            }
        }
    }

    // Batch 1 element-level warnings: invalid annotation point, ignored properties, vpattern, word-char, expression property.
    // DFDL §7.1: `<xs:complexType>` is not a valid DFDL annotation point (annotations must
    // sit on `<xs:element>`, `<xs:sequence>`, `<xs:choice>`, or `<xs:group>`).
    if elem.properties.meta().complex_type_annotation_warn {
        warnings.push(alloc::string::String::from(
            "Schema Definition Warning: complexType is not a valid annotation point. Annotation ignored.",
        ));
    }
    // `daf:parseUnparsePolicy` was superseded by `dfdlx:parseUnparsePolicy` in Daffodil.
    if elem.properties.meta().daf_parse_unparse_policy_warn
        && !compiler.is_warning_suppressed("deprecatedParseUnparsePolicy")
    {
        warnings.push(alloc::string::String::from(
            "Schema Definition Warning: Property daf:parseUnparsePolicy is deprecated. Use dfdlx:parseUnparsePolicy instead.",
        ));
    }
    // Local `dfdl:length` on a non-ref element has no effect under `lengthKind="implicit"`.
    // Element references (`element_ref.is_some()`) are excluded here because their `length`
    // may originate from the referenced global element's different `lengthKind` context.
    if elem.properties.meta().element_ref.is_none()
        && resolved_props.length_kind == dfdl_hir::types::LengthKind::Implicit
        && elem.properties.get_property("length").is_some()
    {
        warnings.push(alloc::string::String::from(
            "Schema Definition Warning: DFDL property was ignored: dfdl:lengthKind=\"implicit\" causes dfdl:length to be ignored.",
        ));
    }
    // `dfdl:binaryNumberRep` only governs `representation="binary"` numeric elements (DFDL §13.7).
    if resolved_props.representation == dfdl_hir::types::Representation::Text
        && elem.properties.get_property("binaryNumberRep").is_some()
    {
        warnings.push(alloc::string::String::from(
            "Schema Definition Warning: DFDL property was ignored: binaryNumberRep",
        ));
    }
    // Computed `dfdl:inputValueCalc` elements derive their value from XPath evaluation rather
    // than parsing physical text numbers, so `textNumberPattern` is unused on parse.
    if elem.properties.get_property("inputValueCalc").is_some()
        && elem.properties.get_property("textNumberPattern").is_some()
    {
        warnings.push(alloc::string::String::from(
            "Schema Definition Warning: DFDL property was ignored: textNumberPattern",
        ));
    }
    // `dfdl:choiceDispatchKey` belongs on `<xs:choice>`, not on `<xs:element>` (DFDL §15.1.2).
    if let Some(cdk) = elem.properties.get_property("choiceDispatchKey") {
        warnings.push(alloc::format!(
            "Schema Definition Warning: DFDL property was ignored: choiceDispatchKey=\"{}\"",
            cdk
        ));
    }
    // Text boolean properties (DFDL §13.10) are ignored when the element type is not `xs:boolean`.
    // Note: `textBooleanPadCharacter` is checked separately in `repr_checks` when relevant.
    if !matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::Boolean)) {
        for bool_prop in [
            "textBooleanTrueRep",
            "textBooleanFalseRep",
            "textBooleanJustification",
        ] {
            // Only warn for properties placed directly on the element/type, not inherited defaults.
            if elem.properties.get_property(bool_prop).is_some() {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: DFDL property was ignored: {}",
                    bool_prop
                ));
            }
        }
    }
    // Warn if properties that require static literals per DFDL §13.6 / §13.11 look like `{...}`
    // expressions (for instance, `textStandardZeroRep="{0}"` instead of `"0"`).
    // Checking `elem.properties` directly ensures inherited global defaults aren't re-warned per element.
    for non_expr_prop in [
        "textStandardInfinityRep",
        "textStandardNaNRep",
        "textStandardZeroRep",
        "calendarTimeZone",
        "calendarPattern",
    ] {
        if let Some(val) = elem.properties.get_property(non_expr_prop) {
            // `PropertySyntax::parse` classifies unescaped `{...}` values as expressions.
            if !dfdl_core::expr::PropertySyntax::parse(val).is_literal() {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: Property {} value '{}' looks like an expression but expressions are not allowed.",
                    non_expr_prop, val
                ));
            }
        }
    }
    // In DFDL §13.6, when a `textNumberPattern` uses virtual decimal scaling (`V`/`v`) in the
    // positive subpattern, any numeric formatting characters in the negative subpattern are ignored
    // (only the negative prefix/suffix affixes apply).
    if let Some(pat) = elem.properties.get_property("textNumberPattern") {
        // ICU/DFDL number patterns separate positive and negative subpatterns with `;`.
        if let Some((pos, neg)) = pat.split_once(';') {
            // Trigger when positive pattern specifies virtual decimal point (`V`/`v`) and negative
            // pattern includes digit/separator/scaling characters.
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
    // Per DFDL §12.2, `emptyValueDelimiterPolicy="none"` cannot apply to a required, non-nillable
    // Under UTF-8, `\w` in `dfdl:assert` or `dfdl:discriminator` pattern tests can exhibit
    // locale/Unicode word-class differences across regex engines; emit a portability warning.
    // Inspect both element assertions (`asserts`) and any attached `discriminator` pattern.
    if resolved_props.encoding == dfdl_core::encoding::EncodingKind::Utf8
        && (resolved_props.asserts.iter().any(|a| {
            a.test_kind == dfdl_hir::types::TestKind::Pattern && a.test_expr.contains(r"\w")
        }) || (resolved_props.discriminator_test_kind == dfdl_hir::types::TestKind::Pattern
            && resolved_props
                .discriminator
                .as_deref()
                .is_some_and(|d| d.contains(r"\w"))))
    {
        warnings.push(alloc::string::String::from(
            "Schema Definition Warning: encoding is 'UTF-8' and \\w was detected in pattern.",
        ));
    }
    Ok(())
}

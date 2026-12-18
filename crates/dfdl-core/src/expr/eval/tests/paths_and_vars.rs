//! Unit tests for infoset path resolution, path normalization, and function evaluation.
//!
//! # Architecture Role
//!
//! Submodule of `crate::expr::eval::tests` exercising the expression evaluator's
//! path-resolution engine (`resolve_path`), path normalizer (`normalize_infoset_path`),
//! AST evaluator (`eval_expr`), and function dispatcher (`eval_fn_call`).
//!
//! # Key Invariants Tested
//!
//! - **Infoset element state matrix**: Distinguishes `ElementState::Value`, untyped and
//!   schema-typed `ElementState::Empty` (`xs:hexBinary`, `xs:string`, `xs:int`),
//!   `ElementState::NoValue`, complex elements, absent nodes (retryable
//!   `DFDLErrorKind::ExpressionError`), self-reference detection (`.`), and
//!   `outputValueCalc` (`ovc_values`) overrides.
//! - **Path normalization guards**: Rejects `..` traversal above root, `.(name)` self-step
//!   mismatches, and array indexing on `.` or `..` axis steps as
//!   `DFDLErrorKind::SchemaDefinition`.
//! - **Path-accepting built-ins**: Verifies `fn:count` (named and wildcard steps),
//!   `fn:exists`, `fn:empty`, `dfdlx:trace`, and `dfdl:valueLength` unit conversion via
//!   `enclosing_lengths`.
//! - **Function dispatch & namespace resolution**: Covers XPath 2.0 string, math, logic,
//!   and calendar functions, `xs:` casts, `dfdlx:` bitwise operations, DFDL entity decoding,
//!   and UDF resolution precedence (explicit prefix vs default `xmlns` binding).
//!
//! # DFDL 1.0 vs XPath 2.0 Evaluation Semantics
//!
//! - **Path-form vs value-form functions**: Functions that inspect node sequences or
//!   representation metadata (`fn:count`, `fn:exists`, `fn:empty`, `dfdlx:trace`,
//!   `dfdl:valueLength`) require AST-level evaluation (`eval_expr`) with `ExprAst::Path`
//!   operands, because `eval_fn_call` operates only on already-atomized `DfdlValue` slices.
//! - **Backtrackable vs fatal expression errors**: Missing runtime nodes and `NoValue`
//!   elements produce retryable/backtrackable `DFDLErrorKind::ExpressionError` values
//!   (allowing forward references during unparsing and choice backtracking during parsing),
//!   whereas malformed steps (`..` past root, `.[1]`, `..[1]`, `.(wrong)`) are static
//!   `DFDLErrorKind::SchemaDefinition` errors.
//! - **Typed empty elements**: When `ctx.schema` is attached, `ElementState::Empty`
//!   resolves according to the target element's `DfdlSimpleType` (`xs:hexBinary` produces
//!   an empty byte vector, `xs:string` produces `""`, and numeric types such as `xs:int`
//!   raise `DFDLErrorKind::ExpressionError`). Without a schema, `ElementState::Empty`
//!   falls back to an empty `DfdlValue::String`.
//! - **Default-namespace UDF dispatch**: Unprefixed calls resolve to `FN_NS` by default,
//!   unless `ctx.in_scope_namespaces` binds the empty prefix `""` to a registered UDF
//!   namespace URI containing that local name (verified here for `compare`).
//!
//! # Test Suite Inventory
//!
//! - `test_resolve_path_all_states_and_errors`: Missing doc, `Value`, `Empty`, `NoValue`,
//!   complex node, missing node, self-reference `.`, and `ovc_values` override.
//! - `test_normalize_infoset_path_steps_and_errors`: `..` past root, `.(wrong)` mismatch,
//!   and `.[1]` / `..[1]` axis-indexing SDE guards.
//! - `test_eval_expr_fncall_path_forms`: `fn:count`, `fn:exists`, `fn:empty`, `dfdlx:trace`,
//!   and `dfdl:valueLength` (`"bits"` and `"bytes"`).
//! - `test_eval_builtin_functions_comprehensive`: End-to-end `eval_fn_call` coverage for
//!   XPath 2.0, `xs:`, `dfdl:`, `dfdlx:`, Scala UDFs, and Java string UDFs.
//! - `test_wave_pu29_empty_typed_path_and_exactly_one`: Schema-typed `ElementState::Empty`
//!   evaluation and `fn:exactly-one` propagation for `xs:hexBinary`, `xs:string`, `xs:int`.
//!
//! # Coverage Scope & Relationship to Sibling Modules
//!
//! This module focuses on infoset path resolution (`resolve_path`), step normalization
//! (`normalize_infoset_path`), path-accepting AST functions (`fn:count`, `fn:exists`,
//! `fn:empty`, `dfdlx:trace`, `dfdl:valueLength`), schema-typed empty-element coercion,
//! and a broad cross-section of `eval_fn_call` dispatch. Sibling modules cover specialized
//! domains in depth (`arithmetic.rs` for decimal/IEEE-754 edge cases, `operators.rs` for
//! binary/unary operators, `casts_and_edges.rs` for type promotion and calendar edges,
//! and `functions.rs` for full UDF registry isolation and Daffodil parity suites).
//!
//! # Infoset & Schema Fixture Patterns
//!
//! Tests use two lightweight fixture styles depending on whether schema types are needed:
//! - **Untyped `InfosetDocument` trees**: Constructed directly from `InfosetElement::complex`
//!   and `InfosetElement::simple` to test raw `ElementState` transitions and path stepping
//!   without schema compilation overhead.
//! - **Compiled `SemanticSchema` fixtures**: Built via `SchemaBuilder::build_semantic`
//!   when `resolve_path` must inspect `DfdlSimpleType` metadata (for example, distinguishing
//!   empty `xs:hexBinary`, `xs:string`, and `xs:int` elements).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL string literals and entities
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) — DFDL Infoset
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Calculated values (`outputValueCalc`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — Expression language
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — DFDL functions
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) — Constructor functions
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — Core expression subset
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Path steps, predicates, and built-in functions
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in simple datatypes

use super::*;

    /// Verifies `resolve_path` behavior across all infoset element states and error paths.
    ///
    /// Exercises eight distinct resolution scenarios against a synthetic infoset document
    /// without an attached compiled schema (`ctx.schema == None`):
    /// 1. Missing document and builder in `ExprContext` returns `ExpressionError`.
    /// 2. Simple element in `ElementState::Value` returns its typed `DfdlValue`.
    /// 3. Untyped simple element in `ElementState::Empty` defaults to `DfdlValue::String("")`.
    /// 4. Simple element in `ElementState::NoValue` yields `ExpressionError`.
    /// 5. Complex element cannot be atomized to a simple value and errors.
    /// 6. Missing node yields a non-fatal (backtrackable/retryable) `ExpressionError`.
    /// 7. Self-reference (`.`) on a `NoValue` element reports circular/self-reference error.
    /// 8. An `ovc_values` entry overrides an unpopulated `NoValue` node during evaluation.
    ///
    /// # Edge Cases & Preconditions
    ///
    /// - Without `ctx.schema`, `ElementState::Empty` cannot determine whether the target
    ///   element is binary, numeric, or string, so it falls back to `""`. Schema-aware
    ///   empty-element typing is covered separately by
    ///   `test_wave_pu29_empty_typed_path_and_exactly_one`.
    /// - Missing nodes return a retryable suspension error (`!err.is_fatal()`) so unparsing
    ///   expressions can suspend until forward-referenced elements are populated.
    /// - When `ctx.ovc_values` is provided, precomputed `outputValueCalc` entries are checked
    ///   after path normalization and before infoset node lookup, bypassing `ElementState::NoValue`.
    /// - Self-reference checks compare syntactic `.` as well as normalized path equivalence so
    ///   an element referencing itself while still `NoValue` fails with a circular-reference
    ///   diagnostic rather than silently reading an uninitialized value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) — Infoset states
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `outputValueCalc`
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — Expression language
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — Core expression subset
    #[test]
    fn test_resolve_path_all_states_and_errors() {
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};

        // Arrange: target path used both for the no-document check and relative navigation baseline.
        let path = InfosetPath::parse("/root/child");

        // 1. Precondition guard: when both `doc` and `builder` are `None`, `resolve_path`
        // returns an `ExpressionError` indicating no infoset document was provided.
        let ctx_nodoc = ExprContext::new(None, &path, &[]);
        // Act & Assert: expect immediate error with descriptive missing-document message.
        let err_nodoc = resolve_path(&path, &ctx_nodoc).unwrap_err();
        assert!(err_nodoc.message.as_str().contains("No Infoset document"));

        // Arrange: build a 5-node infoset tree covering Value, Empty, NoValue, and Complex states.
        // Simple child holding a concrete `xs:int` value of 42.
        let simple_val = InfosetElement::simple(
            QName::local("child"),
            ElementState::Value(DfdlValue::Int(42)),
        );
        // Simple child parsed/initialized with empty content (`ElementState::Empty`).
        let empty_val = InfosetElement::simple(QName::local("empty_child"), ElementState::Empty);
        // Simple child whose value has not yet been populated (`ElementState::NoValue`).
        let noval_val = InfosetElement::simple(QName::local("noval_child"), ElementState::NoValue);
        // Complex child containing a nested `inner` simple element (verifies complex nodes are rejected as scalars).
        let mut complex_el = InfosetElement::complex(QName::local("complex_child"));
        complex_el
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("inner"),
                ElementState::Value(DfdlValue::String(String::from("inside"))),
            )));

        // Assemble the root complex element and attach all four test children in declaration order.
        let mut root = InfosetElement::complex(QName::local("root"));
        root.children.push(InfosetNode::Element(simple_val));
        root.children.push(InfosetNode::Element(empty_val));
        root.children.push(InfosetNode::Element(noval_val));
        root.children.push(InfosetNode::Element(complex_el));

        // Wrap the tree in an `InfosetDocument` with exact total node count (root + 3 simple + 1 complex/inner).
        let doc = InfosetDocument {
            root: Some(root),
            total_nodes: 5,
        };

        // Anchor the evaluation context at `/root` with no namespace bindings or schema attached.
        let curr_path = InfosetPath::parse("/root");
        let ctx = ExprContext::new(Some(&doc), &curr_path, &[]);

        // 2. Act & Assert: populated simple element (`ElementState::Value`) yields `DfdlValue::Int(42)`.
        assert_eq!(
            resolve_path(&InfosetPath::parse("/root/child"), &ctx).unwrap(),
            DfdlValue::Int(42)
        );

        // 3. Act & Assert: untyped empty element (`ElementState::Empty`) yields `DfdlValue::String("")`.
        assert_eq!(
            resolve_path(&InfosetPath::parse("/root/empty_child"), &ctx).unwrap(),
            DfdlValue::String(String::new())
        );

        // 4. Act & Assert: `NoValue` simple element fails because it has no assigned value yet.
        let err_noval = resolve_path(&InfosetPath::parse("/root/noval_child"), &ctx).unwrap_err();
        assert!(err_noval.message.as_str().contains("does not have a value"));

        // 5. Act & Assert: complex element cannot be resolved to a simple value without a child step.
        let err_complex =
            resolve_path(&InfosetPath::parse("/root/complex_child"), &ctx).unwrap_err();
        assert!(err_complex.message.as_str().contains("Complex element"));

        // 6. Act & Assert: missing node yields a non-fatal, backtrackable `ExpressionError`.
        // Note: non-fatal ensures parser discrimination/choice backtracking and unparser suspension work.
        let err_notfound = resolve_path(&InfosetPath::parse("/root/missing"), &ctx).unwrap_err();
        assert_eq!(err_notfound.kind, DFDLErrorKind::ExpressionError);
        assert!(!err_notfound.is_fatal());

        // 7. Arrange: move `current_path` onto `/root/noval_child` so `.` resolves to itself.
        let noval_path = InfosetPath::parse("/root/noval_child");
        let self_ctx = ExprContext::new(Some(&doc), &noval_path, &[]);
        // Act & Assert: self-reference on a `NoValue` node reports a circular/self-reference diagnostic.
        let err_self = resolve_path(&InfosetPath::parse("."), &self_ctx).unwrap_err();
        assert!(
            err_self.message.as_str().contains("Circular reference")
                || err_self.message.as_str().contains("Self referencing")
        );

        // 8. Arrange: populate an `ovc_values` map overriding `/root/noval_child` with `Int(100)`.
        // `resolve_path` consults `ctx.ovc_values` after normalizing the path and before tree lookup.
        let mut ovc_map = alloc::collections::BTreeMap::new();
        ovc_map.insert(String::from("/root/noval_child"), DfdlValue::Int(100));
        let ctx_ovc = ExprContext::new(Some(&doc), &curr_path, &[])
            .with_ovc_values(Some(&ovc_map));
        // Act & Assert: precomputed OVC value takes precedence over the underlying `NoValue` element.
        assert_eq!(
            resolve_path(&InfosetPath::parse("/root/noval_child"), &ctx_ovc).unwrap(),
            DfdlValue::Int(100)
        );
    }

    /// Verifies `normalize_infoset_path` validation errors for invalid axis steps and indexing.
    ///
    /// Checks four `DFDLErrorKind::SchemaDefinition` rejection cases:
    /// - Traversing upward with `..` past the document root (`/root` followed by `../..`).
    /// - Self-axis name test mismatch (`.(wrong)` when the current node is `root`).
    /// - Array predicate indexing on the self step (`.[1]`).
    /// - Array predicate indexing on the parent step (`..[1]`).
    ///
    /// # Invariants Verified
    ///
    /// - Relative paths start from `ctx.current_path` (`/root`, depth 1). One `..` pops to
    ///   the empty document root, and a second `..` must fail with `SchemaDefinition` rather
    ///   than clamping silently at `/`.
    /// - Axis steps `.` and `..` cannot carry array index predicates (`[1]`) even when
    ///   `ctx.schema` is `None`.
    ///
    /// # Preconditions & Setup
    ///
    /// - Requires a single-node `InfosetDocument` rooted at `/root` and an `ExprContext`
    ///   anchored at `current_path = /root`.
    /// - Constructs invalid relative `InfosetPath` instances via `InfosetPath::from_parts`
    ///   (`is_absolute = false`) to bypass lexer restrictions and exercise normalizer guards directly.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — Path step restrictions
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Abbreviated axis steps
    #[test]
    fn test_normalize_infoset_path_steps_and_errors() {
        use crate::infoset::tree::{InfosetDocument, InfosetElement};

        // Arrange: minimal single-node infoset rooted at `/root` with depth-1 `current_path`.
        let root = InfosetElement::complex(QName::local("root"));
        let doc = InfosetDocument {
            root: Some(root),
            total_nodes: 1,
        };
        let path = InfosetPath::parse("/root");
        let ctx = ExprContext::new(Some(&doc), &path, &[]);

        // Case 1: Two parent steps (`../..`) from `/root` attempt to walk above the root element.
        // First `..` pops `root` leaving empty path; second `..` triggers SDE underflow check.
        let rel_past_root =
            InfosetPath::from_parts(alloc::vec![String::from(".."), String::from("..")], false);
        let err_past_root = normalize_infoset_path(&rel_past_root, &ctx, Some(&doc)).unwrap_err();
        assert_eq!(err_past_root.kind, DFDLErrorKind::SchemaDefinition);

        // Case 2: Named self-axis step `.(wrong)` fails when current node local name is `root`.
        // `normalize_axis_step` validates explicit self-step name tests against `current_path`.
        let rel_self_mismatch =
            InfosetPath::from_parts(alloc::vec![String::from(".(wrong)")], false);
        let err_self_mismatch = normalize_infoset_path(&rel_self_mismatch, &ctx, Some(&doc)).unwrap_err();
        assert_eq!(err_self_mismatch.kind, DFDLErrorKind::SchemaDefinition);

        // Case 3: Array indexing on self step (`.[1]`) is forbidden by DFDL/XPath path rules.
        // Axis steps are always singleton context/parent references, never array occurrences.
        let rel_idx_dot = InfosetPath::from_parts(alloc::vec![String::from(".[1]")], false);
        let err_idx_dot = normalize_infoset_path(&rel_idx_dot, &ctx, Some(&doc)).unwrap_err();
        assert_eq!(err_idx_dot.kind, DFDLErrorKind::SchemaDefinition);

        // Case 4: Array indexing on parent step (`..[1]`) is likewise a Schema Definition Error.
        // Parent navigation always resolves to the unique enclosing parent element.
        let rel_idx_dotdot = InfosetPath::from_parts(alloc::vec![String::from("..[1]")], false);
        let err_idx_dotdot = normalize_infoset_path(&rel_idx_dotdot, &ctx, Some(&doc)).unwrap_err();
        assert_eq!(err_idx_dotdot.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies AST evaluation (`eval_expr`) of path-accepting built-in functions.
    ///
    /// Path-form functions inspect node sequences or representation lengths rather than
    /// atomized scalar values, so they must be evaluated through `eval_expr` with
    /// `ExprAst::Path` arguments rather than `eval_fn_call`.
    ///
    /// # Cases Covered
    ///
    /// - `fn:count` with wildcard (`/root/*`) and named child (`/root/item`) paths.
    /// - `fn:exists` and `fn:empty` on present 1-based indexed nodes (`/root/item[1]`) vs
    ///   absent nodes (`/root/nonexistent`).
    /// - `dfdlx:trace` pass-through on simple elements and local-name string on complex nodes.
    /// - `dfdl:valueLength` reading `enclosing_lengths` in both `"bits"` and `"bytes"` units.
    ///
    /// # Fixture Layout
    ///
    /// ```text
    /// /root
    /// ├── item[1] = 1 (xs:int)
    /// ├── item[2] = 2 (xs:int)
    /// └── subgroup (complex)
    ///     └── sub_item = 9 (xs:int)
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — `dfdl:valueLength`
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — `fn:count`, `fn:exists`, `fn:empty`
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Sequence functions and 1-based indexing
    #[test]
    fn test_eval_expr_fncall_path_forms() {
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};

        // Arrange: construct `/root` with two `item` array elements (`1`, `2`) and one complex `subgroup`.
        let child1 =
            InfosetElement::simple(QName::local("item"), ElementState::Value(DfdlValue::Int(1)));
        let child2 =
            InfosetElement::simple(QName::local("item"), ElementState::Value(DfdlValue::Int(2)));
        let mut parent = InfosetElement::complex(QName::local("root"));
        parent.children.push(InfosetNode::Element(child1));
        parent.children.push(InfosetNode::Element(child2));
        // Nested complex element containing `sub_item = 9` (verifies `count(/root/*)` only counts direct children).
        let mut subgroup = InfosetElement::complex(QName::local("subgroup"));
        subgroup
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("sub_item"),
                ElementState::Value(DfdlValue::Int(9)),
            )));
        parent.children.push(InfosetNode::Element(subgroup));

        // Document tracks 4 top-level/fixture nodes under test (`root`, `item[1]`, `item[2]`, `subgroup`).
        let doc = InfosetDocument {
            root: Some(parent),
            total_nodes: 4,
        };

        // Anchor context at `/root` with empty namespace bindings.
        let path = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(Some(&doc), &path, &[]);

        // Act & Assert 1: `fn:count(/root/*)` counts all direct child elements regardless of QName
        // (2 `item` elements + 1 `subgroup` = `Long(3)`; grandchildren like `sub_item` are excluded).
        let ast_count_star = ExprAst::FnCall {
            name: QName::local("count"),
            args: alloc::vec![ExprAst::Path(InfosetPath::from_parts(
                alloc::vec![String::from("root"), String::from("*")],
                true
            ))],
        };
        assert_eq!(
            eval_expr(&ast_count_star, &mut ctx).unwrap(),
            DfdlValue::Long(3)
        );

        // Act & Assert 2: `fn:count(/root/item)` counts only direct children matching `item` (`Long(2)`).
        let ast_count_item = ExprAst::FnCall {
            name: QName::local("count"),
            args: alloc::vec![ExprAst::Path(InfosetPath::from_parts(
                alloc::vec![String::from("root"), String::from("item")],
                true
            ))],
        };
        assert_eq!(
            eval_expr(&ast_count_item, &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );

        // Act & Assert 3: `fn:exists(/root/item[1])` returns `true` when the 1-based indexed element exists.
        let ast_exists_true = ExprAst::FnCall {
            name: QName::local("exists"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/item[1]"))],
        };
        assert_eq!(
            eval_expr(&ast_exists_true, &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );

        // Act & Assert 4: `fn:exists(/root/nonexistent)` returns `false` instead of raising `MissingNode`.
        let ast_exists_false = ExprAst::FnCall {
            name: QName::local("exists"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/nonexistent"))],
        };
        assert_eq!(
            eval_expr(&ast_exists_false, &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );

        // Act & Assert 5: `fn:empty(/root/item[1])` is the logical inverse of `fn:exists` -> `false`.
        let ast_empty_false = ExprAst::FnCall {
            name: QName::local("empty"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/item[1]"))],
        };
        assert_eq!(
            eval_expr(&ast_empty_false, &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );

        // Act & Assert 6: `fn:empty(/root/nonexistent)` returns `true` for an empty node sequence.
        let ast_empty_true = ExprAst::FnCall {
            name: QName::local("empty"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/nonexistent"))],
        };
        assert_eq!(
            eval_expr(&ast_empty_true, &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );

        // Helper constructing `dfdlx:`-prefixed function QNames (`fn:trace` is disallowed in DFDL).
        let dfdlx = |l: &str| QName::new(l, Some(String::from("dfdlx")), None);
        // Act & Assert 7: `dfdlx:trace(/root/item[1])` evaluates and passes through the simple element value (`Int(1)`).
        let ast_trace_simple = ExprAst::FnCall {
            name: dfdlx("trace"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/item[1]"))],
        };
        assert_eq!(
            eval_expr(&ast_trace_simple, &mut ctx).unwrap(),
            DfdlValue::Int(1)
        );

        // Act & Assert 8: `dfdlx:trace(/root/subgroup)` on a complex element returns the element's local name string
        // rather than failing with a "Complex element does not have a simple value" error.
        let ast_trace_complex = ExprAst::FnCall {
            name: dfdlx("trace"),
            args: alloc::vec![ExprAst::Path(InfosetPath::parse("/root/subgroup"))],
        };
        assert_eq!(
            eval_expr(&ast_trace_complex, &mut ctx).unwrap(),
            DfdlValue::String(String::from("subgroup"))
        );

        // Arrange 9: attach pre-recorded enclosing value length metadata `(name, len, units, encoding)`
        // representing 16 bits in ASCII for `/root` so `dfdl:valueLength` can query it.
        // Because the recorded units are `LengthUnits::Bits`, querying `"bits"` returns `16`
        // directly while querying `"bytes"` divides by 8 to yield `2`.
        let enc_lengths = [(
            String::from("root"),
            16usize,
            crate::schema::ir::LengthUnits::Bits,
            crate::encoding::EncodingKind::Ascii,
        )];
        let mut ctx_enc = ExprContext::new(Some(&doc), &path, &[])
            .with_enclosing_lengths(&enc_lengths);
        // Construct `dfdl:valueLength` QName; prefix `"dfdl"` maps to `DFDL_NS`.
        let dfdl_vl = QName::new("valueLength", Some(String::from("dfdl")), None);
        // Act & Assert 9a: `dfdl:valueLength(/root, 'bits')` returns the raw 16-bit count directly.
        let ast_vl_bits = ExprAst::FnCall {
            name: dfdl_vl.clone(),
            args: alloc::vec![
                ExprAst::Path(InfosetPath::parse("/root")),
                ExprAst::Literal(DfdlValue::String(String::from("bits"))),
            ],
        };
        assert_eq!(
            eval_expr(&ast_vl_bits, &mut ctx_enc).unwrap(),
            DfdlValue::Long(16)
        );
        // Act & Assert 9b: `dfdl:valueLength(/root, 'bytes')` converts 16 bits into 2 bytes (`16 / 8`).
        // Return type for `dfdl:valueLength` is always `DfdlValue::Long` (`xs:unsignedLong` / `i64`).
        let ast_vl_bytes = ExprAst::FnCall {
            name: dfdl_vl,
            args: alloc::vec![
                ExprAst::Path(InfosetPath::parse("/root")),
                ExprAst::Literal(DfdlValue::String(String::from("bytes"))),
            ],
        };
        assert_eq!(
            eval_expr(&ast_vl_bytes, &mut ctx_enc).unwrap(),
            DfdlValue::Long(2)
        );
    }

    /// Exercises `eval_fn_call` across all built-in and UDF function categories.
    ///
    /// Tests direct function invocation (where operands are already evaluated `DfdlValue`
    /// items) across nine functional groups:
    /// - **XPath 2.0 string functions**: `concat`, `string-length`, `substring`,
    ///   `substring-before`, `substring-after`, `contains`, `starts-with`, `ends-with`,
    ///   `upper-case`, `lower-case`.
    /// - **Java string UDF**: `str:replace` under `urn:example:com:javaudfs:stringfunctions`.
    /// - **Numeric rounding & magnitude**: `abs`, `ceiling`, `floor`, `round`.
    /// - **Ordering & Effective Boolean Value**: `compare`, `not`, `boolean`.
    /// - **Calendar component extraction**: `year-from-date`, `month-from-date`,
    ///   `day-from-date`, `hours-from-time`, `minutes-from-time`, `seconds-from-time`.
    /// - **XML Schema constructors & string coercion**: `xs:int`, `xs:long`, `xs:short`,
    ///   `xs:byte`, `xs:unsignedByte`, `xs:unsignedShort`, `xs:unsignedInt`,
    ///   `xs:unsignedLong`, `xs:float`, and `fn:string`.
    /// - **Daffodil bitwise extensions**: `dfdlx:bitAnd`, `dfdlx:bitOr`, `dfdlx:bitXor`,
    ///   `dfdlx:bitNot`, `dfdlx:leftShift`, `dfdlx:rightShift`.
    /// - **DFDL entity decoding & Scala UDF shims**: `dfdl:decodeDFDLEntities`,
    ///   `sgsu:sayHello`, `udf:addPrimitive`.
    /// - **Default-namespace UDF override**: Verifies unqualified `compare` dispatches to
    ///   `fn:compare` (`Int(0)`) without a default namespace, and to the Java string UDF
    ///   (`Boolean(true)`) when `xmlns` binds `""` to `urn:example:com:javaudfs:stringfunctions`.
    ///
    /// # Namespace Dispatch & Type Fidelity
    ///
    /// - Unprefixed `QName::local(...)` names resolve to XPath `FN_NS` unless a default
    ///   namespace binding (`""`) in `ctx.in_scope_namespaces` matches a UDF in the active
    ///   `FunctionRegistry`.
    /// - Built-in prefix shortcuts (`xs`, `dfdl`, `dfdlx`) resolve even when
    ///   `ctx.in_scope_namespaces` is empty, while custom UDFs supply explicit namespace URIs.
    /// - Numeric casts and bitwise operations preserve concrete integer bit-widths and
    ///   signedness (`Byte`, `Short`, `Int`, `Long`, `UnsignedByte`, `UnsignedShort`,
    ///   `UnsignedInt`, `UnsignedLong`) rather than widening everything to `i64` or `f64`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL entities
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — DFDL functions
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) — Constructor functions
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Core functions and operators
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Primitive types
    #[test]
    fn test_eval_builtin_functions_comprehensive() {
        // Arrange: minimal root context with no infoset document, schema, or namespace overrides.
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // --- 1. String functions ---
        // `fn:concat` accepts variadic heterogeneous atoms and coerces `Int(1)` to `"1"`.
        // Returns `DfdlValue::String("ab1")`.
        let res_cat = eval_fn_call(
            &QName::local("concat"),
            &[
                DfdlValue::String("a".into()),
                DfdlValue::String("b".into()),
                DfdlValue::Int(1),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_cat, DfdlValue::String("ab1".into()));

        // `fn:string-length` counts Unicode scalar values and returns `DfdlValue::Long(5)`.
        // Empty string returns 0; ASCII `"hello"` has 5 codepoints.
        let res_len = eval_fn_call(
            &QName::local("string-length"),
            &[DfdlValue::String("hello".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_len, DfdlValue::Long(5));

        // `fn:substring` uses 1-based starting position (`1`) and character length (`5`),
        // contrasting with 0-based Rust slice indexing (`"hello world"` -> `"hello"`).
        // Per XPath 2.0 F&O §7.4.3, positions <= 1 clamp to the start and length bounds the span.
        let res_sub = eval_fn_call(
            &QName::local("substring"),
            &[
                DfdlValue::String("hello world".into()),
                DfdlValue::Int(1),
                DfdlValue::Int(5),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sub, DfdlValue::String("hello".into()));

        // `fn:substring-before` returns the prefix strictly preceding the first `"-"` delimiter.
        // If the delimiter were absent, XPath 2.0 specifies returning the empty string `""`.
        let res_before = eval_fn_call(
            &QName::local("substring-before"),
            &[
                DfdlValue::String("abc-def".into()),
                DfdlValue::String("-".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_before, DfdlValue::String("abc".into()));

        // `fn:substring-after` returns the suffix strictly following the first `"-"` delimiter.
        // The delimiter itself is excluded from the returned string slice (`"def"`).
        let res_after = eval_fn_call(
            &QName::local("substring-after"),
            &[
                DfdlValue::String("abc-def".into()),
                DfdlValue::String("-".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_after, DfdlValue::String("def".into()));

        // `fn:contains` tests substring inclusion (`"est"` within `"testing"` -> `true`).
        // Comparison is exact codepoint matching with no regex interpretation.
        let res_has = eval_fn_call(
            &QName::local("contains"),
            &[
                DfdlValue::String("testing".into()),
                DfdlValue::String("est".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_has, DfdlValue::Boolean(true));

        // `fn:starts-with` tests leading prefix equality (`"test"` on `"testing"` -> `true`).
        // Returns `true` when the second argument is a prefix of the first.
        let res_sw = eval_fn_call(
            &QName::local("starts-with"),
            &[
                DfdlValue::String("testing".into()),
                DfdlValue::String("test".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sw, DfdlValue::Boolean(true));

        // `fn:ends-with` tests trailing suffix equality (`"ing"` on `"testing"` -> `true`).
        // Returns `true` when the second argument is a suffix of the first.
        let res_ew = eval_fn_call(
            &QName::local("ends-with"),
            &[
                DfdlValue::String("testing".into()),
                DfdlValue::String("ing".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ew, DfdlValue::Boolean(true));

        // `fn:upper-case` converts ASCII/Unicode characters to uppercase (`"abc"` -> `"ABC"`).
        // Uses Unicode simple case mapping on the input string.
        let res_up = eval_fn_call(
            &QName::local("upper-case"),
            &[DfdlValue::String("abc".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_up, DfdlValue::String("ABC".into()));

        // `fn:lower-case` converts ASCII/Unicode characters to lowercase (`"ABC"` -> `"abc"`).
        // Uses Unicode simple case mapping on the input string.
        let res_low = eval_fn_call(
            &QName::local("lower-case"),
            &[DfdlValue::String("ABC".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_low, DfdlValue::String("abc".into()));

        // Java UDF `str:replace` under `urn:example:com:javaudfs:stringfunctions` performs literal
        // substring replacement (note: XPath `fn:replace` itself is disallowed by DFDL §23).
        // Replaces all occurrences of `"-"` with `"_"` in `"a-b-c"` -> `"a_b_c"`.
        let res_rep = eval_fn_call(
            &QName::with_namespace("urn:example:com:javaudfs:stringfunctions", "replace", Some("str")),
            &[
                DfdlValue::String("a-b-c".into()),
                DfdlValue::String("-".into()),
                DfdlValue::String("_".into()),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_rep, DfdlValue::String("a_b_c".into()));

        // --- 2. Math functions ---
        // `fn:abs` preserves concrete `Int` representation while negating negative input (`-42` -> `42`).
        // Type preservation ensures downstream integer operations do not unexpectedly widen to `Double`.
        let res_abs = eval_fn_call(&QName::local("abs"), &[DfdlValue::Int(-42)], &ctx).unwrap();
        assert_eq!(res_abs, DfdlValue::Int(42));

        // `fn:ceiling` rounds toward positive infinity while preserving `Double` (`3.2` -> `4.0`).
        // Contrast with `floor` (toward negative infinity) and `round` (nearest).
        let res_ceil =
            eval_fn_call(&QName::local("ceiling"), &[DfdlValue::Double(3.2)], &ctx).unwrap();
        assert_eq!(res_ceil, DfdlValue::Double(4.0));

        // `fn:floor` rounds toward negative infinity while preserving `Double` (`3.8` -> `3.0`).
        // Positive fractional parts are truncated down to the greatest integer <= input.
        let res_fl = eval_fn_call(&QName::local("floor"), &[DfdlValue::Double(3.8)], &ctx).unwrap();
        assert_eq!(res_fl, DfdlValue::Double(3.0));

        // `fn:round` rounds half toward positive infinity (`3.5` -> `4.0`, unlike banker's `round-half-to-even`).
        // Preserves `Double` output type per XPath 2.0 `fn:round` rules.
        let res_rnd =
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(3.5)], &ctx).unwrap();
        assert_eq!(res_rnd, DfdlValue::Double(4.0));

        // --- 3. Logic & comparison ---
        // `fn:compare` performs Unicode codepoint ordering returning `-1`, `0`, or `1` (`"a"` < `"b"` -> `-1`).
        // Returns `DfdlValue::Int` when resolved in the standard XPath `FN_NS` namespace.
        let res_cmp = eval_fn_call(
            &QName::local("compare"),
            &[DfdlValue::String("a".into()), DfdlValue::String("b".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_cmp, DfdlValue::Int(-1));

        // `fn:not` negates Effective Boolean Value (`false` -> `true`).
        // Accepts any XPath EBV-compatible atom (booleans, numbers, strings).
        let res_not =
            eval_fn_call(&QName::local("not"), &[DfdlValue::Boolean(false)], &ctx).unwrap();
        assert_eq!(res_not, DfdlValue::Boolean(true));

        // `fn:boolean` computes XPath 2.0 EBV: any non-empty string evaluates to `true`.
        // Note: unlike `xs:boolean("false")`, `fn:boolean("false")` is also `true` because string EBV tests non-emptiness.
        let res_bool = eval_fn_call(
            &QName::local("boolean"),
            &[DfdlValue::String("true".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_bool, DfdlValue::Boolean(true));

        // --- 4. Calendar extraction ---
        // `fn:year-from-date` extracts the 4-digit year from `xs:date` as `DfdlValue::Long`.
        // Uses ISO-8601 `YYYY-MM-DD` lexical representation stored in `DfdlValue::Date`.
        let res_dt = eval_fn_call(
            &QName::local("year-from-date"),
            &[DfdlValue::Date("2026-10-08".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_dt, DfdlValue::Long(2026));

        // `fn:month-from-date` extracts the 1-based month (`10`) from `xs:date` as `DfdlValue::Long`.
        // Month values range from 1 (January) to 12 (December).
        let res_m = eval_fn_call(
            &QName::local("month-from-date"),
            &[DfdlValue::Date("2026-10-08".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_m, DfdlValue::Long(10));

        // `fn:day-from-date` extracts the 1-based day of month (`8`) from `xs:date` as `DfdlValue::Long`.
        // Leading zeroes in lexical `"08"` are parsed into integer `8`.
        let res_d = eval_fn_call(
            &QName::local("day-from-date"),
            &[DfdlValue::Date("2026-10-08".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_d, DfdlValue::Long(8));

        // `fn:hours-from-time` extracts the hour component (`14`) from `xs:time` as `DfdlValue::Long`.
        // Expects 24-hour ISO-8601 `HH:MM:SS` representation.
        let res_h = eval_fn_call(
            &QName::local("hours-from-time"),
            &[DfdlValue::Time("14:30:15".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_h, DfdlValue::Long(14));

        // `fn:minutes-from-time` extracts the minute component (`30`) from `xs:time` as `DfdlValue::Long`.
        // Values range from 0 to 59.
        let res_min = eval_fn_call(
            &QName::local("minutes-from-time"),
            &[DfdlValue::Time("14:30:15".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_min, DfdlValue::Long(30));

        // `fn:seconds-from-time` extracts the seconds component (`15`) as `DfdlValue::Decimal`
        // so fractional sub-seconds are retained without IEEE-754 rounding.
        // Note: unlike hour/minute extractors returning `Long`, XPath 2.0 specifies `xs:decimal` for seconds.
        let res_sec = eval_fn_call(
            &QName::local("seconds-from-time"),
            &[DfdlValue::Time("14:30:15".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sec, DfdlValue::Decimal("15".into()));

        // --- 5. XML Schema constructor casts (`xs:`) & `dfdlx:` QName helpers ---
        // Local closures constructing `xs:` and `dfdlx:` QNames for concise test invocations.
        // Both prefixes resolve via standard built-in prefix mappings even with empty `in_scope_namespaces`.
        let xs = |l: &str| QName::new(l, Some(String::from("xs")), None);
        let dfdlx = |l: &str| QName::new(l, Some(String::from("dfdlx")), None);
        // `xs:int` parses decimal lexical string `"123"` into signed 32-bit `Int(123)`.
        // Rejects non-numeric strings or values outside `[i32::MIN, i32::MAX]`.
        let res_i = eval_fn_call(
            &xs("int"),
            &[DfdlValue::String("123".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_i, DfdlValue::Int(123));

        // `xs:long` widens `Int(123)` to signed 64-bit `Long(123)`.
        // Preserves exact integer value while promoting the `DfdlValue` variant.
        let res_l = eval_fn_call(&xs("long"), &[DfdlValue::Int(123)], &ctx).unwrap();
        assert_eq!(res_l, DfdlValue::Long(123));

        // `xs:short` narrows `Int(123)` within `[-32768, 32767]` to signed 16-bit `Short(123)`.
        // Out-of-range inputs would fail with a numeric overflow error.
        let res_sh = eval_fn_call(&xs("short"), &[DfdlValue::Int(123)], &ctx).unwrap();
        assert_eq!(res_sh, DfdlValue::Short(123));

        // `xs:byte` narrows `Int(123)` within `[-128, 127]` to signed 8-bit `Byte(123)`.
        // Boundary value `127` is the max signed 8-bit integer; `123` fits safely.
        let res_by = eval_fn_call(&xs("byte"), &[DfdlValue::Int(123)], &ctx).unwrap();
        assert_eq!(res_by, DfdlValue::Byte(123));

        // `xs:unsignedByte` narrows `Int(250)` within `[0, 255]` to `UnsignedByte(250)`.
        // Confirms unsigned 8-bit values >= 128 do not wrap or fail signed `i8` checks.
        let res_ub =
            eval_fn_call(&xs("unsignedByte"), &[DfdlValue::Int(250)], &ctx).unwrap();
        assert_eq!(res_ub, DfdlValue::UnsignedByte(250));

        // `xs:unsignedShort` converts `Int(60000)` within `[0, 65535]` to `UnsignedShort(60000)`.
        // Confirms unsigned 16-bit values > 32767 are accepted accurately.
        let res_us = eval_fn_call(
            &xs("unsignedShort"),
            &[DfdlValue::Int(60000)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_us, DfdlValue::UnsignedShort(60000));

        // `xs:unsignedInt` narrows `Long(100000)` within `[0, u32::MAX]` to `UnsignedInt(100000)`.
        // Confirms widening from `Long` down to `u32` range succeeds when non-negative and in-bounds.
        let res_ui = eval_fn_call(
            &xs("unsignedInt"),
            &[DfdlValue::Long(100000)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ui, DfdlValue::UnsignedInt(100000));

        // `xs:unsignedLong` converts non-negative `Long(100000)` to `UnsignedLong(100000)`.
        // Negative values would be rejected by unsigned bounds validation.
        let res_ul = eval_fn_call(
            &xs("unsignedLong"),
            &[DfdlValue::Long(100000)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ul, DfdlValue::UnsignedLong(100000));

        // `xs:float` parses `"1.5"` into IEEE-754 single-precision `Float(1.5)`.
        // Produces `DfdlValue::Float(f32)` rather than `DfdlValue::Double(f64)`.
        let res_flt = eval_fn_call(
            &xs("float"),
            &[DfdlValue::String("1.5".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_flt, DfdlValue::Float(1.5));

        // `fn:string` formats integer `99` into its canonical XPath string `"99"`.
        // Equivalent to `xs:string(99)` for primitive numeric atoms.
        let res_str = eval_fn_call(&QName::local("string"), &[DfdlValue::Int(99)], &ctx).unwrap();
        assert_eq!(res_str, DfdlValue::String("99".into()));

        // --- 6. Bitwise operations (`dfdlx:`) ---
        // `dfdlx:bitAnd` of `0b1100` and `0b1010` yields `0b1000` while preserving `Long`.
        // Both operands share identical signedness and width (`Long`).
        let res_band = eval_fn_call(
            &dfdlx("bitAnd"),
            &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_band, DfdlValue::Long(0b1000));

        // `dfdlx:bitOr` of `0b1100` and `0b1010` yields `0b1110` while preserving `Long`.
        // Combines set bits from either operand.
        let res_bor = eval_fn_call(
            &dfdlx("bitOr"),
            &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_bor, DfdlValue::Long(0b1110));

        // `dfdlx:bitXor` of `0b1100` and `0b1010` yields `0b0110` while preserving `Long`.
        // Sets bits where the two operands differ.
        let res_bxor = eval_fn_call(
            &dfdlx("bitXor"),
            &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_bxor, DfdlValue::Long(0b0110));

        // `dfdlx:bitNot` on `Byte(0)` preserves signed 8-bit width, producing `Byte(-1)`.
        // Two's-complement inversion flips all 8 bits (`0x00` -> `0xFF` = `-1i8`).
        let res_bnot = eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::Byte(0)], &ctx).unwrap();
        assert_eq!(res_bnot, DfdlValue::Byte(-1));

        // `dfdlx:leftShift` shifts `Int(1)` left by 3 bits -> `Int(8)`.
        // Preserves the left operand's concrete `Int` type (`i32`).
        let res_shl = eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::Int(1), DfdlValue::Int(3)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_shl, DfdlValue::Int(8));

        // `dfdlx:rightShift` shifts `Int(8)` right by 3 bits -> `Int(1)`.
        // Preserves the left operand's concrete `Int` type (`i32`).
        let res_shr = eval_fn_call(
            &dfdlx("rightShift"),
            &[DfdlValue::Int(8), DfdlValue::Int(3)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_shr, DfdlValue::Int(1));

        // --- 7. Entities, UDF shims, and default-namespace disambiguation ---
        // `dfdl:decodeDFDLEntities` decodes DFDL character/whitespace entity `%SP;` into `" "`.
        // Useful when DFDL expressions pass literal strings containing `%SP;`, `%NL;`, or `%#x...;` entities.
        let res_ent = eval_fn_call(
            &QName::new("decodeDFDLEntities", Some(String::from("dfdl")), None),
            &[DfdlValue::String("%SP;".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ent, DfdlValue::String(" ".into()));

        // Helper closures for TDML Scala UDF namespace QNames (`sgsu` stateless and `udf` instance).
        // These built-in TDML compatibility shims are available via the default global registry.
        let sudf = |l: &str| {
            QName::with_namespace(
                "http://example.com/scala/sudfs",
                l,
                Some("sgsu"),
            )
        };
        let udf_q = |l: &str| {
            QName::with_namespace(
                "http://example.com/scala/iudfs",
                l,
                Some("udf"),
            )
        };
        // Zero-argument Scala UDF `sgsu:sayHello` returns `"Hello"`.
        // Verifies nullary UDF dispatch with an empty argument slice `&[]`.
        let res_hello = eval_fn_call(&sudf("sayHello"), &[], &ctx).unwrap();
        assert_eq!(res_hello, DfdlValue::String("Hello".into()));

        // Two-argument Scala UDF `udf:addPrimitive(10, 20)` returns `Int(30)`.
        // Verifies primitive integer argument marshaling to Scala UDF shims.
        let res_add = eval_fn_call(
            &udf_q("addPrimitive"),
            &[DfdlValue::Int(10), DfdlValue::Int(20)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_add, DfdlValue::Int(30));

        // Without a default `xmlns` UDF binding, unqualified `compare('a', 'a')` resolves to
        // XPath `fn:compare`, returning integer ordering `Int(0)`.
        // Note: `FN_NS` is the fallback namespace for unprefixed function names.
        let res_cmp_std = eval_fn_call(
            &QName::local("compare"),
            &[DfdlValue::String("a".into()), DfdlValue::String("a".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_cmp_std, DfdlValue::Int(0));

        // With default `xmlns=""` bound to `urn:example:com:javaudfs:stringfunctions`,
        // `resolve_fn_target` detects the UDF match and dispatches `compare` to the Java UDF (`Boolean(true)`).
        // Unlike `fn:compare` (which returns `-1/0/1`), the Java string UDF returns boolean equality.
        let ns = alloc::vec![(
            String::new(),
            String::from("urn:example:com:javaudfs:stringfunctions"),
        )];
        let ctx_udf = ExprContext::new(None, &path, &[]).with_namespaces(&ns);
        let res_cmp_udf = eval_fn_call(
            &QName::local("compare"),
            &[DfdlValue::String("a".into()), DfdlValue::String("a".into())],
            &ctx_udf,
        )
        .unwrap();
        assert_eq!(res_cmp_udf, DfdlValue::Boolean(true));
    }

    /// Verifies schema-typed `ElementState::Empty` path resolution and `fn:exactly-one`.
    ///
    /// Tests how `resolve_path` and `fn:exactly-one` behave when a compiled `SemanticSchema`
    /// is attached to `ExprContext` and child elements have `ElementState::Empty`:
    /// - `xs:hexBinary` empty element resolves to `DfdlValue::HexBinary(vec![])`, matching
    ///   `xs:hexBinary('')` under `eq`.
    /// - `xs:string` empty element resolves to `DfdlValue::String("")`.
    /// - `xs:int` empty element has no valid numeric lexical representation and raises
    ///   `DFDLErrorKind::ExpressionError` (both directly and inside `fn:exactly-one`).
    ///
    /// # Schema & Infoset Setup
    ///
    /// Builds a required sequence `root(hb: xs:hexBinary, num: xs:int, s: xs:string)` with
    /// `minOccurs = 1`, `maxOccurs = 1`, `is_nillable = false`, and `default_value = None`,
    /// then populates every child in `ElementState::Empty` (no default value substitution).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) — Empty infoset state
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — Expression language
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — `fn:exactly-one`
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Cardinality and value comparisons
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:hexBinary`, `xs:int`, `xs:string`
    #[test]
    fn test_wave_pu29_empty_typed_path_and_exactly_one() {
        use crate::infoset::{DfdlSimpleType, ElementState, InfosetDocument, InfosetElement, InfosetNode};
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{CompiledElement, CompiledSequence, CompiledType, TermKind};

        // Arrange: construct a minimal semantic schema: `root(seq(hb: hexBinary, num: int, s: string))`.
        let mut sb = SchemaBuilder::new();
        // Required scalar `xs:hexBinary` child `hb` (`minOccurs = 1, maxOccurs = 1`).
        let hb_id = sb
            .add_term(
                QName::local("hb"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hb"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Required scalar `xs:int` child `num` (`minOccurs = 1, maxOccurs = 1`).
        let num_id = sb
            .add_term(
                QName::local("num"),
                TermKind::Element(CompiledElement {
                    name: QName::local("num"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Required scalar `xs:string` child `s` (`minOccurs = 1, maxOccurs = 1`).
        let s_id = sb
            .add_term(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Sequence group containing all three typed elements in declaration order.
        let seq_id = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![hb_id, num_id, s_id],
                }),
            )
            .unwrap();
        // Root complex element wrapping `seq` and compiled into a `SemanticSchema`.
        let root_id = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root_id);
        let sch = sb.build_semantic().unwrap();

        // Populate an infoset document where every child is in `ElementState::Empty`.
        // Attach empty `xs:hexBinary` node (`hb`).
        let mut root_el = InfosetElement::complex(QName::local("root"));
        root_el.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("hb"),
            ElementState::Empty,
        )));
        // Attach empty `xs:int` node (`num`).
        root_el.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("num"),
            ElementState::Empty,
        )));
        // Attach empty `xs:string` node (`s`).
        root_el.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Empty,
        )));
        // Wrap the root element in an `InfosetDocument` and set `current_path` to `/root`.
        let doc = InfosetDocument::with_root(root_el);
        let cur = InfosetPath::parse("/root");
        // Attach the compiled semantic schema so `resolve_path` inspects each child's `DfdlSimpleType`.
        let mut ctx = ExprContext::new(Some(&doc), &cur, &[]).with_schema(&sch);

        // Act & Assert 1: empty `xs:hexBinary` resolves to `HexBinary([])`, matching `xs:hexBinary('')` via `eq`.
        // Confirms empty binary elements participate in hexBinary value equality rather than string coercion.
        let ast_eq = crate::expr::parse_expr("./hb eq xs:hexBinary('')").unwrap();
        assert_eq!(eval_expr(&ast_eq, &mut ctx).unwrap(), DfdlValue::Boolean(true));

        // Act & Assert 2: `fn:exactly-one(./hb)` preserves the empty byte vector `HexBinary([])` as a singleton.
        // Ensures `fn:exactly-one` treats a single empty-typed element as a 1-item sequence, not an empty sequence.
        let ast_exo_hb = crate::expr::parse_expr("fn:exactly-one(./hb)").unwrap();
        assert_eq!(eval_expr(&ast_exo_hb, &mut ctx).unwrap(), DfdlValue::HexBinary(alloc::vec![]));

        // Act & Assert 3: empty `xs:string` resolves to an empty string `""`.
        // Empty string is a valid lexical value for `xs:string`.
        let ast_s = crate::expr::parse_expr("./s").unwrap();
        assert_eq!(eval_expr(&ast_s, &mut ctx).unwrap(), DfdlValue::String(String::new()));

        // Act & Assert 4: empty `xs:int` cannot coerce `""` to an integer and must raise `ExpressionError`.
        // Unlike untyped contexts (which fall back to `""`), schema-typed numeric empty nodes must error.
        let ast_num = crate::expr::parse_expr("./num").unwrap();
        assert_eq!(
            eval_expr(&ast_num, &mut ctx).unwrap_err().kind,
            DFDLErrorKind::ExpressionError
        );
        // Act & Assert 5: `fn:exactly-one(./num)` propagates the `ExpressionError` rather than masking it.
        // Confirms cardinality wrappers do not turn invalid numeric empty-node errors into empty-sequence errors.
        let ast_exo_num = crate::expr::parse_expr("fn:exactly-one(./num)").unwrap();
        assert_eq!(
            eval_expr(&ast_exo_num, &mut ctx).unwrap_err().kind,
            DFDLErrorKind::ExpressionError
        );
    }


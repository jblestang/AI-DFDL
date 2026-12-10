# Post-Implementation Review: `PropertySyntax<'a>` & DFDL §6.3.1 / §23.1 Compliance

**Date:** 2026-12-03 21:54:34 +01:00  
**Scope:** Replacement of ad-hoc `starts_with('{')` / `starts_with("{{")` / `strip_prefix("{{")` checks with zero-copy `PropertySyntax<'a>` across `dfdl-core`, `dfdl-schema`, and `dfdl-payload-generator`.

---

## 1. DFDL 1.0 Specification Compliance (§6.3.1, §12, §17, §23.1)

- **Leading brace escape vs. expression (§6.3.1 & §23.1):**
  `PropertySyntax::parse(raw)` peels a single leading `{` after `trim_start()`:
  - If followed by a second `{`, it returns `PropertySyntax::Literal(after_open)` as a zero-copy slice starting at the second `{` (preserving trailing whitespace, e.g., `"{{ "` -> `"{ "`). Subsequent `{{` occurrences remain literal (`"{{ {{ ["` -> `"{ {{ ["`).
  - If followed by a single `{` and ending with `}` after `trim_end()`, it returns `PropertySyntax::Expression(body.trim())`.
  - If followed by a single `{` without a closing `}`, it returns `PropertySyntax::UnterminatedExpression(trimmed_start.trim_end())`.
- **Two pre-existing double-unescaping bugs exposed and fixed:**
  1. **`crates/dfdl-schema/src/compiler/lower/groups.rs` (`lower_sequence_to_ir_with_state`):** Passed `resolved_props.separator_str()` (already unescaped by `DfdlProp::parse_str`) into `lexical_child_parent_props` instead of the raw `effective_props.get_property("separator")`. Child elements inherited `"{ {{ ["` and failed `validate_property_entities()` as an unterminated expression (`expressionRules05`). Fixed to pass `effective_props.get_property("separator")`.
  2. **`crates/dfdl-core/src/kernel/unparser/groups.rs` (`unparse_sequence_members`):** Re-parsed `sep_opt` (sourced from `term.properties.separator_str()`) as if it were raw syntax, causing `expressionRules05` two-pass unparsing to reject `"{ {{ ["` as an unterminated expression. Fixed to consume `term.properties.separator_prop` (`DfdlProp::Constant` / `DfdlProp::Expression`) directly, falling back to `PropertySyntax::parse` only when `separator_prop` is `None`.
- **Correctly excluded non-expression constructs:**
  - XML Clark notation (`{namespace}localName`) in `dfdl-core/src/types.rs`, `dfdl-schema/src/compiler/annotations.rs`, `dfdl-schema/src/compiler/schema_doc.rs`, and `dfdl-tests/src/tdml/runner.rs`.
  - DFDL §13.2 `escapeSchemeRef="{}"` sentinel in `dfdl-schema/src/compiler/annotations.rs`.
  - Root-pruning preservation in `dfdl-schema/src/annotation.rs` (`check_dfdl_enum`) so unreferenced sibling roots (e.g., `e_06` alongside `e_01..e_05` in `expressions.tdml`) do not fail compilation before root selection.
  - Facet error preservation in `dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs` and `lower/validation.rs` so `dfdl:occursCount="{ ../../ex:ncols "` produces the expected `DFDLExpression` facet error (`no_closing_brace` in `expression_fail.tdml`).

---

## 2. Rust Safety, Zero-Copy, `no_std`, and Workspace Lints

- **Zero-copy:** Eliminated heap allocations from `alloc::format!("{{{stripped}")` and `replacen("{{", "{", 1)` across 7 call sites (`DfdlProp::parse_with`, `eval_property_or_literal`, `eval_prop_str_with_ctx`, `evaluate_property_str_at_with_namespaces`, `resolve_delimiter_string`, `extract_delimiter_tokens`, `parse_default_value`).
- **Lint & panic-safety compliance:** Uses only `strip_prefix` / `strip_suffix` / `trim_start` / `trim_end` — no indexing/slicing (`indexing_slicing = "deny"`), no unchecked arithmetic (`arithmetic_side_effects = "deny"`), no `unwrap`/`expect`/`panic` (`deny`), and full doc comments (`missing_docs = "warn"`).
- **`no_std`:** `cargo check -p dfdl-core --no-default-features` passed cleanly.
- **Deduplication:** Removed obsolete duplicate helpers `strip_expr_braces`, `unescape_leading_brace`, and `extract_dfdl_expr_body`; consolidated duplicated assert/discriminator message evaluation into `eval_statement_message` in `checks.rs` and separator validation into `resolve_single_char_sep` in `number_text.rs`.

---

## 3. Verification Results

- **Grep check (`rg -n "starts_with\(['\"]\{|strip_prefix\(['\"]\{\{" crates/`):** Only the 4 XML Clark-notation sites, `PropertySyntax` internals (`expr/mod.rs`), and the `DfdlProp` doc comment (`schema/ir/properties.rs`) remain.
- **Full workspace tests (`cargo test --workspace`):** 0 failures across all crates (`dfdl-core`: 375 passed, `dfdl-schema`: 188 passed, `dfdl-tests`: 185 passed / 2 ignored including `test_apache_daffodil_official_tdml_suite` with 4,687 TDML cases, `dfdl-regex`: 29 passed, `dfdl-layers`: 20 passed, `dfdl-payload-generator`: 18 passed, `dfdl-benchmark`: 16 passed, `dfdl-jit`: 15 passed, `dfdl-xml`: 9 passed, `dfdl-dump`: 9 passed, `dfdl-example`: 7 passed, doc-tests: 4 passed).
- **Clippy (`cargo clippy --workspace --all-targets -- -D warnings`):** Passed with 0 warnings.
- **Graft (`graft build`):** Rebuilt cleanly (4,528 nodes, 7,311 edges, 267 cards).

---

## 4. Residual Observations

- `crates/dfdl-core/src/expr/properties/resolution/groups.rs:57` (`parse_optional_prop_str`) uses `.unwrap_or_else(|_| DfdlProp::constant(String::from(s)))` when `DfdlProp::parse_str` returns `Err` so lazy validation happens in `validate_property_entities()` / `DfdlProp::parse_with` rather than failing unreferenced sibling properties. If strict eager rejection is desired later, `parse_optional_prop_str` can be changed to return `DFDLResult`.
- `crates/dfdl-core/src/schema/builder.rs` (`parse_expression_body`) still accepts unbraced expression strings for programmatic `SchemaBuilder` callers; all XML schema paths require `{ ... }` via `pre_resolution.rs` and `groups.rs`.

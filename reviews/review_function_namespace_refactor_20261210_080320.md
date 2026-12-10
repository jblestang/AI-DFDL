# Domain & Architecture Review: Function Namespace Handling, Extensible Registry & Per-Namespace Organization

**Date:** 2026-12-10 08:03:20 +01:00  
**Scope:** `crates/dfdl-core/src/expr/` (`eval/functions/*`, `eval/mod.rs`, `eval/context.rs`, `eval/helpers.rs`, `mod.rs`), `crates/dfdl-core/src/kernel/` (`parser/`, `unparser/`), `crates/dfdl-core/src/schema/ir/schema.rs`, `crates/dfdl-tests/src/tdml/{mod.rs,runner.rs,udfs.rs}`.

---

## 1. DFDL 1.0 / XPath 2.0 Semantics Review

### Resolved Issues
1. **Single-source namespace resolution (`namespace.rs`)**: Replaced duplicate `resolve_fn_namespace` / `is_fn_ns` / `is_dfdl_ns` / `is_dfdlx_ns` calls and 6 boolean flags on `FnCallCtx` with `FnNamespace<'a>` (`Fn`, `Xsd`, `Dfdl`, `Dfdlx`, `Math`, `Custom(&'a str)`, `Unresolved`) and `resolve_fn_target`.
2. **Eliminated cross-namespace leakage**:
   - `fn:roundHalfToEven` and `dfdlx:round-half-to-even` previously matched interchangeably; now strictly `(FnNamespace::Fn, "round-half-to-even")` and `(FnNamespace::Dfdlx, "roundHalfToEven")`.
   - Test/example UDFs previously shared a single `is_udf_ns` boolean across 4 URIs, allowing `sayHello` under `http://example.com/scala/iudfs`; now each namespace registers only its own functions.
3. **Default-namespace (`xmlns="..."`) UDF resolution + `compare()` regression fix**:
   - Removed the ad-hoc `in_scope_namespaces` scan inside `string::compare`.
   - `resolve_fn_target` checks `("", default_uri)` against the active `FunctionRegistry` for unprefixed calls, routing registered default-namespace UDFs (e.g., `udfs.tdml::test_udf_defaultNamespace`) without breaking unprefixed XPath builtins (`concat`, `true`).
   - Pre-resolved `QName::with_namespace("urn:example:com:javaudfs:stringfunctions", "compare", Some("str"))` now dispatches to the UDF even when `in_scope_namespaces` is empty.
4. **Unified static validation (`schema.rs`, `expr/mod.rs`)**:
   - Replaced hardcoded prefix string checks (`"fn" | "xpath"`, `"dfdl"`, `"xs" | "xsd"`) in `validate_ast_namespaces`, `collect_count_targets_in_ast`, `find_complex_self_cast`, and `check_ast_query_paths` with `resolve_fn_uri` / `resolve_fn_target` using `in_scope_namespaces`.
   - Unified static arity enforcement via `static_builtin_fn_arity` (keeping `fn:string-length` at `(1, 1)` per DFDL 1.0 §23.5.1 while runtime `builtin_fn_arity` supports `(0, 1)` for XPath 2.0 0-arg context calls).

### Observations / Minor Remarks
- **`eval_expr_fn_call` vs `functions/` boundary**: AST-level lazy/node-taking forms (`trace`, `exists`, `empty`, `count`, `not`, `boolean`, `exactly-one`, `local-name`, `nilled`, `namespace-uri`, `valueLength`, `contentLength`, `checkConstraints`) live in `expr/eval/mod.rs` because they require unevaluated `ExprAst::Path` or short-circuiting EBV, while value-level dispatch lives in `functions/`. Both now share a single `resolve_fn_target` call at the top of `eval_expr_fn_call`.
- **Static validation with context-scoped registries**: `CompiledSchema::validate_query_style_paths` consults `get_global_function_registry()`. If a schema relies on an unprefixed default-namespace UDF registered only on a context-scoped `FunctionRegistry` and its local name collides with an XPath builtin of different arity, static validation would treat the unprefixed name as `FnNamespace::Fn`. Passing an optional `&FunctionRegistry` to `validate_query_style_paths` would close this edge case if ever needed.

---

## 2. Rust `#![no_std]`, Safety & Concurrency Review

### Findings
- **`#![no_std]` + `alloc` verified**: `cargo check -p dfdl-core --no-default-features` compiles cleanly with 0 warnings. `FunctionRegistry` uses `alloc::collections::BTreeMap`, `alloc::sync::Arc`, and `alloc::vec::Vec`.
- **Deadlock-free global initialization (`registry.rs`)**: `get_global_function_registry` mirrors `kernel/layer.rs`, dropping `GLOBAL_FN_REGISTRY_STATE` lock before invoking `FunctionRegistryInitFn` (verified by `default_function_init_can_reenter_registry_without_deadlock`).
- **Context isolation**: When `ExprContext::function_registry` (propagated from `ParserEngine::with_function_registry` and `UnparserEngine::with_function_registry`, including sub-engines and `measure_element_content_core`) is `Some`, `eval_expr_fn_call` and `eval_fn_call` bypass the global mutex completely—zero lock contention and strict per-engine isolation.
- **Workspace lint compliance**: Zero `unwrap`/`expect`/`panic`/unchecked indexing/unchecked arithmetic in non-test code; `cargo clippy --workspace --all-targets -- -D warnings` passes with 0 warnings.

---

## 3. API Ergonomics & Per-Namespace Code Organization Review

### Findings
- **Both extension granularities supported**:
  - `UserDefinedFunction` for individual `(namespace, local_name)` functions.
  - `FunctionNamespaceProvider` for whole-namespace providers.
  - Precedence is deterministic: per-function registration > later `FunctionNamespaceProvider` > earlier `FunctionNamespaceProvider` > built-in namespaces.
- **Clean separation of test fixtures**: Example `javaudfs` and `scala/{sudfs,iudfs,audfs}` URIs are removed from `dfdl-core` production builds and live in `dfdl-tests/src/tdml/udfs.rs` (for TDML conformance) and `#[cfg(test)]` `functions/test_udfs.rs`.
- **Per-namespace module structure**:
  - `functions/mod.rs` (116 LOC): single `match ns` dispatch to `xpath`, `xsd`, `dfdl`, `dfdlx`, `math`.
  - `functions/xpath/{mod,string,numeric,calendar}.rs` (653 LOC total): cohesive XPath 2.0 `fn:*` implementation.
  - `functions/xsd.rs` (571 LOC): all 19 `xs:*` constructors.
  - `functions/dfdl.rs` (618 LOC): all `dfdl:*` functions, constraints, property lookup, casts, bit ops, timezone extractors.
  - `functions/dfdlx.rs` (269 LOC): all `dfdlx:*` / `daf:*` extensions.
  - `functions/math.rs` (213 LOC): `math:pow` and `#![no_std]` math primitives.
  - `functions/shared.rs` (515 LOC): shared `cast_to_int!`, `eval_hex_binary_cast`, `eval_round_half_to_even`, `resolve_zero_arg_context_str`.
- **Unmodified unrelated duplicates**: `expr/variables.rs` still defines local `const DFDL_NS` constants; intentionally left untouched per surgical-change discipline.

---

## 4. Verification Summary (All Run After Final Edit)

- `cargo check -p dfdl-core --no-default-features`: **passed** (0 errors, 0 warnings).
- `cargo clippy --workspace --all-targets -- -D warnings`: **passed** (0 warnings).
- `cargo test --release --workspace`: **passed** across all workspace crates (`dfdl-core`: 474 unit tests + integration suites, `dfdl-schema`: 189, `dfdl-tests`: 185 passed / 2 pre-existing ignored, `dfdl-benchmark`: 16, `dfdl-dump`: 11, `dfdl-jit`: 15 + integration, `dfdl-layers`: 10, `dfdl-regex`: 18, `dfdl-xml`: 9, `dfdl-example`: 6 + integration, `dfdl-payload-generator`: 20, doc-tests: 4 passed; 0 failures).

# dfdl-expression

DFDL 1.0 §18 / XPath 2.0 expression evaluator, built-in function library, and UDF registry (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 4 — runtime expression evaluator (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Evaluates precompiled `CompiledExprEntry` records (taking `BoundExprOp` fast paths when eligible) and general `ExprAst` trees during both parsing and unparsing.
- **Key invariants:**
  - Enforces bounded recursion via `MAX_EVAL_DEPTH` and returns structured `DFDLError` diagnostics for phase-specific failures.
  - Handles lazy node-taking special forms (`fn:exists`, `fn:empty`, `fn:count`, `fn:exactly-one`, `fn:local-name`, `fn:nilled`, `fn:namespace-uri`, `dfdl:valueLength`, `dfdl:contentLength`, `dfdl:checkConstraints`, `dfdlx:trace`).
  - Marks unresolved forward references during unparsing as retryable for suspension/replay.
  - Zero external crate dependencies and zero normal or dev dependencies on `dfdl-hir`.

## Key Modules & APIs

- Top-level entry points: `eval_expr` and `eval_compiled_expr`.
- `context`: `ExprContext`, `ContentLengthMeasurer`, `MeasurementRequest`, and `MAX_EVAL_DEPTH`.
- `navigation`: `resolve_path`, infoset path normalization, step traversal, and `outputValueCalc` map lookup.
- `operators`: unary and binary XPath/DFDL arithmetic, comparison, and boolean operators.
- `functions`: built-in `fn:`, `xs:`, `dfdl:`, `dfdlx:`/`daf:`, `math:` functions, `FunctionRegistry`, `set_default_function_init`, and `set_global_function_registry`.
- `helpers`: shared scalar/decimal coercion and rounding helpers.
- Internal `value_length` module: `dfdl:valueLength` and `dfdl:contentLength` measurement dispatch.

## Features & Dependencies

- **Features:** `default = []`, `std`.
- **Dependencies:** `dfdl-core`, `dfdl-infoset`, `dfdl-io`, `dfdl-kernel`, `dfdl-sir`, `dfdl-types` (all with `default-features = false`; zero external dependencies).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-expression
cargo test -p dfdl-expression
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.

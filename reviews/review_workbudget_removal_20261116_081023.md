# Technical Review: Complete Removal of Non-Standard WorkBudget

**Date**: 2026-11-16 08:10:23  
**Status**: Completed  
**Domain**: DFDL Specification Compliance, Safety & Architecture, Rust Development  

---

## 1. Context & Motivation

The `WorkBudget` construct in `AI-DFDL` was an artificial, non-standard resource-metering mechanism previously added to decrement a step counter on every parsed term, unparsed term, and XPath expression node.

### DFDL 1.0 Specification Conformance (OGF DFDL 1.0)
- The Open Grid Forum (OGF) DFDL 1.0 specification defines strict execution semantics for parsing, unparsing, backtracking at Points of Uncertainty (PoU), and error discrimination.
- The standard does not specify or permit a synthetic `WorkBudget` or `WorkBudgetExhausted` error concept. Speculative choice alternative resolution and optional array occurrences are strictly defined by delimiter matches, discriminators, and explicit/implicit length kinds.
- Resource protection in standards-compliant DFDL processors (such as Apache Daffodil) is governed by **tunables** and **structural limits** (e.g., `ResourceLimits::max_nesting_depth`, `max_array_occurrences`, `max_skip_length_in_bytes`), rather than an arbitrary decremental step budget.

---

## 2. Scope of Surgical Changes

### 2.1 `crates/dfdl-core`
1. **Limits & Error Representation**:
   - Removed `WorkBudget` struct and its implementation from [limits.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/limits.rs).
   - Removed `pub use limits::WorkBudget` from [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/lib.rs).
   - Removed `DFDLErrorKind::WorkBudgetExhausted` from [error.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/error.rs) and simplified `is_fatal()`.
   - Kept standard-compliant `ResourceLimits` (max nesting depth, max array occurrences, max skip length).

2. **Parser Engine**:
   - Removed `budget: &'a mut WorkBudget` from `ParserEngine`.
   - Simplified constructor signature to `pub fn new(schema: &'a CompiledSchema, reader: &'a mut BitReader<S>) -> Self`.
   - Removed hot-path overhead: deleted `self.budget.consume(1)?;` in `parse_term_inner` ([mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L460)) and `parse_element_with_occurrence_check` ([element.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element.rs#L1826)).
   - Removed `budget` threading through `run_sub_engine`, lookahead closures, and discriminator evaluations.

3. **Unparser Engine**:
   - Removed `budget: &'a mut WorkBudget` from `UnparserEngine`.
   - Simplified constructor signature to `pub fn new(schema: &'a CompiledSchema, writer: &'a mut BitWriter<S>) -> Self`.
   - Removed hot-path overhead: deleted `self.budget.consume(1)?;` in `unparse_term_internal` and `unparse_element_occurrences` ([mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs)).
   - Simplified suspensions and measurement passes in [suspensions.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs) and [element.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element.rs).

4. **Expression Evaluator (`ExprContext`)**:
   - Removed `budget: &'a mut WorkBudget` field and argument from `ExprContext::new(...)` and `ExprContext::with_variable_map(...)`.
   - Eliminated `ctx.budget.consume(1)?;` on every AST node evaluation in [eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs).
   - Removed local sub-budget creations in [navigation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs).

### 2.2 Dependent Crates Updated
All dependent crates were refactored to eliminate `WorkBudget` instantiation:
- **`dfdl-benchmark`**: Cleaned up `parse_faketdl` and `unparse_faketdl` in [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-benchmark/src/lib.rs).
- **`dfdl-example`**: Cleaned up NATO STANAG 5602, Link 16, and EUROCONTROL ADEXP parse helpers in [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/src/lib.rs).
- **`dfdl-dump`**: Streamlined CLI pipeline and delimiter tests in [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs).
- **`dfdl-payload-generator`**: Cleaned up unparser invocations in [valid.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/src/valid.rs), integration tests, and examples.
- **`dfdl-schema`**: Cleaned up default value expression evaluation and discriminator compiler tests.
- **`dfdl-tests`**: Cleaned up TDML runner engine invocations in [tdml.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml.rs) and [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/lib.rs). Removed synthetic budget depletion tests (`test_section_b_work_budget_depletion`, `test_section_g_expression_budget_depletion`).

---

## 3. Verification & Metrics

- **Compilation**: `RUSTFLAGS="-D warnings" cargo check --all-targets` passes with **0 warnings** across all crates.
- **Unit & Doc Tests**:
  - `dfdl-core`: 304 unit tests passed, 4 doc tests passed (0 failed).
  - `dfdl-jit`: 4 passed (0 failed).
  - `dfdl-benchmark`: 15 passed (0 failed).
  - `dfdl-dump`: 34 passed (0 failed).
  - `dfdl-example`: 9 passed (0 failed).
  - `dfdl-payload-generator`: 16 passed (0 failed).
  - `dfdl-schema`: 121 passed (0 failed).
- **Performance Impact**: Removing decremental branch checks in `ParserEngine`, `UnparserEngine`, and `eval_expr` eliminates instruction overhead from innermost parsing and expression loops.

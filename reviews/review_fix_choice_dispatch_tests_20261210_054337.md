# Post-Fix Review: `dfdl-jit` and `dfdl-schema` Root-Level `choiceDispatchKey` Tests

- **Timestamp:** 2026-12-10T05:43:37+01:00
- **Scope:**
  - [crates/dfdl-jit/src/lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/lib.rs#L1049-L1095)
  - [crates/dfdl-schema/src/compiler/tests/elements_and_validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/elements_and_validation.rs#L107-L124)
  - [crates/dfdl-schema/src/compiler/tests/lowering_and_discriminators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/lowering_and_discriminators.rs#L228-L246)
  - [crates/dfdl-schema/src/compiler/tests/wave_s3_conformance.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/wave_s3_conformance.rs#L679-L692)
- **Reviewers (Domain Perspectives):** DFDL 1.0 Specification (§15.1.2 / §23.2), Rust / Cranelift JIT Fail-Closed Safety

---

## 1. Root Cause Analysis (DFDL 1.0 Specification)

Per DFDL 1.0 §15.1.2 and §23.2, model groups (`<xs:sequence>`, `<xs:choice>`) are not Infoset elements; the XPath context node for `dfdl:choiceDispatchKey` on an `<xs:choice>` is the **innermost enclosing element**.

In [crates/dfdl-core/src/schema/ir/schema.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs#L587-L635) and [validate_term_exprs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs#L1017-L1030), static validation builds element ancestor stacks and checks relative path steps from that enclosing element ([check_path_for_query_style_from](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs#L2161-L2169)). Because the `<xs:choice>` in all four failing tests lived directly under the root `<xs:element>`, using `../tag` or `../k` navigated upward past the root element and triggered the normative error:

```text
Schema Definition Error: Relative path '...' navigates past root element on element 'choice'
```

By contrast, official Apache Daffodil TDML tests under [crates/dfdl-tests/tests/daffodil/section15/choice_groups/choice.tdml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/daffodil/section15/choice_groups/choice.tdml#L1574) and [choice2162.tdml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/daffodil/section15/choice_groups/choice2162.tdml#L41) use `./...` or bare child names when `<xs:choice>` sits directly inside the parent element whose child holds the tag, and `../` only when `<xs:choice>` is inside a nested child element.

`crates/dfdl-core` was **not** modified; its static validation behavior is spec-compliant.

---

## 2. Changes Made & Domain Review Findings

### A. `dfdl-jit` Fail-Closed Guard Coverage ([crates/dfdl-jit/src/lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/lib.rs#L1049-L1095))
1. Updated `BadDispatch` `dfdl:choiceDispatchKey="{ xs:string(../tag) }"` to `"{ xs:string(./tag) }"`.
2. **JIT Coverage Gap Closed:** In `BadDispatch`, `<xs:element name="tag"/>` precedes `<xs:choice>`, so [flatten_term](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/layout.rs#L606-L626) hits the sibling-fields guard (`!fields.is_empty()`) before evaluating `supported_dispatch_key`. Added a standalone `BadLookAheadDispatch` test schema with `<xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 16)) }">` (no sibling fields) asserting `Err(JitError::UnsupportedSchema(msg))` with `msg.contains("choiceDispatchKey")`, directly exercising the fail-closed non-`(0, 8)` dispatch key check.

### B. `dfdl-schema` Root-Level `choiceDispatchKey` Tests
1. [elements_and_validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/elements_and_validation.rs#L115) (`test_choice_branch_both_key_and_ranges`): `../tag` → `./tag`.
2. [lowering_and_discriminators.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/lowering_and_discriminators.rs#L235) (`test_lower_choice_dispatch_keys_and_ranges`): `../tag` → `./tag`.
3. [wave_s3_conformance.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/wave_s3_conformance.rs#L686) (`test_wave_s3_p1_24_to_p1_26_groups_subsets_and_reptype`): `../k` → `./k`.
4. Audited all remaining `choiceDispatchKey` `../` occurrences across the workspace via `rg`:
   - [facets_and_chameleon.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/tests/facets_and_chameleon.rs#L762) uses `<xs:group name="g">` instantiated inside `/r/e1/foo`, so `../foo/...` validly navigates from `foo` to `e1` and back into `foo`. Left untouched.
   - [stanag5602_control.dfdl.xsd](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/schemas/stanag5602_control.dfdl.xsd#L58) defines `SimpleControlPayloadType` used as a nested child element where `../sourceSubnode` navigates to its parent packet header. Left untouched.

---

## 3. Verification Results (Observed After Edits)

- `cargo test -p dfdl-jit`: **passed** (`15 passed; 0 failed` unit tests, `1 passed` `test_dump_assembly`, `2 passed` `test_faketdl_comparison`).
- `cargo test -p dfdl-schema`: **passed** (`188 passed; 0 failed` unit tests).
- `cargo clippy --workspace --all-targets -- -D warnings`: **passed** (`0` warnings, `0` errors).
- Earlier `cargo test --workspace --exclude dfdl-tests --exclude dfdl-jit --no-fail-fast` confirmed all other workspace crates (`dfdl-benchmark`, `dfdl-core`, `dfdl-dump`, `dfdl-example`, `dfdl-layers`, `dfdl-payload-generator`, `dfdl-regex`, `dfdl-xml`, plus all doc-tests) passed with `0` failures and only the 3 fixed `dfdl-schema` tests had failed.

---

## 4. Verdict
**Approved — No remaining issues.** Changes are minimal, surgical, DFDL 1.0 compliant, and verified across tests and Clippy without modifying `dfdl-core`.

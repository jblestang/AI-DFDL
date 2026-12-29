# `scenario2_14_req_term` (`section07/escapeScheme/escapeScenarios.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `scenario2_14_req_term` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section07/escapeScheme/escapeScenarios.tdml`](../../tests/daffodil/section07/escapeScheme/escapeScenarios.tdml#L410-L417) (lines 410–417) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L1170-L1178`](../../src/tdml/upstream_defects.rs#L1170-L1178) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `dfdl:terminator and dfdl:separator may not begin with` |

## Upstream TDML Excerpt

```xml
  <parserTestCase name="scenario2_14_req_term" model="es2-2"
    description="Section 13 - escapeCharacter - DFDL-13-029R" root="e">
    <document>foo$$$//$;</document>
    <errors>
      <error>Parse Error</error>
      <error>Terminator '$;' not found</error>
    </errors>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.2.1** (`DFDL-13-029R`) prohibits a `dfdl:initiator`, `dfdl:terminator`, or `dfdl:separator` from beginning with the active escape scheme's `dfdl:escapeCharacter`, `dfdl:escapeBlockStart`, or `dfdl:escapeEscapeCharacter` (lexical ambiguity between escaping and terminating markup).

## 2. What Our Implementation Does Today

Escape-scheme validation ([`crates/dfdl-schema/src/compiler/annotations/escape_scheme.rs`](../../../dfdl-schema/src/compiler/annotations/escape_scheme.rs#L395-L405)) checks `initiator`, `terminator`, and `separator` uniformly and raises `DFDLErrorKind::SchemaDefinition`: *"dfdl:initiator, dfdl:terminator and dfdl:separator may not begin with the dfdl:escapeCharacter, dfdl:escapeBlockStart or dfdl:escapeEscapeCharacter"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L1170-L1178)) strictly checks the suite suffix (`section07/escapeScheme/escapeScenarios.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `dfdl:terminator and dfdl:separator may not begin with` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

This test uses an invalid combination: `dfdl:terminator="$;"` starts with `dfdl:escapeEscapeCharacter="$"` (schema `es2-2`). Companion test `scenario2_1` in the same `escapeScenarios.tdml` file already asserts that this rule raises an SDE for `separator`; the specification applies identically to `terminator`.

**Verdict:** Confirmed upstream test defect (violates GFD.240 §13.2.1 / `DFDL-13-029R`).

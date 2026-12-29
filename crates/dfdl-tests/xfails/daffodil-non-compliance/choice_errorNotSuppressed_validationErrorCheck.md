# `choice_errorNotSuppressed_validationErrorCheck` (`section02/validation_errors/Validation.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `choice_errorNotSuppressed_validationErrorCheck` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section02/validation_errors/Validation.tdml`](../../tests/daffodil/section02/validation_errors/Validation.tdml#L1965-L1994) (lines 1965–1994) |
| Classification | `ExpectedRunnerSelfTestFailure` (Negative Scala runner self-test (`DUMMYERROR`)) |
| AI-DFDL Registry | [`upstream_defects.rs:L1030-L1038`](../../src/tdml/upstream_defects.rs#L1030-L1038) |
| Verified Substring | `DUMMYERROR` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="choice_errorNotSuppressed_validationErrorCheck"
    root="root4b" model="choiceValidation" description="Section 02 - Validation errors cannot be suppressed by points of uncertainty - DFDL-2-027R"
    validation="on">

    <tdml:document>20</tdml:document>
    <tdml:errors>

      <!-- Final Error -->
      <tdml:error>Parse Error</tdml:error>
      <tdml:error>All choice alternatives failed</tdml:error>
      
      <!-- Failure for branch1:e2  -->
      <tdml:error>Parse Error</tdml:error>
      <tdml:error>xs:nonNegativeInteger</tdml:error>
      <tdml:error>Unable to parse</tdml:error>
      <tdml:error>empty string</tdml:error>

      <!-- Failure for branch2  -->
      <tdml:error>Parse Error</tdml:error>
      <tdml:error>Alternative failed. Reason(s): List(Parse Error: Init('C') - branch2: Delimiter not found!</tdml:error>
      <tdml:error>Was looking for (C) but found "2" instead</tdml:error>
    </tdml:errors>

    <tdml:validationErrors>
        
		  <tdml:error>DUMMYERROR</tdml:error>

		</tdml:validationErrors>

  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

This case is an **Apache Daffodil TDML runner self-test**, not a DFDL 1.0 conformance test.

## 2. What Our Implementation Does Today

AI-DFDL produces the expected runtime error in `<tdml:errors>`; [`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs) checks via `is_runner_self_test_failure` that the `DUMMYERROR` sentinel is present in `<tdml:validationErrors>`.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`Validation.tdml` intentionally asserts a nonexistent `<tdml:validationErrors><tdml:error>DUMMYERROR</tdml:error>` so `TestValidation.scala` can verify it catches a `TDMLException`. The test is designed to fail in any compliant TDML runner.

**Verdict:** Apache Daffodil Scala harness self-test (not applicable as a DFDL test).

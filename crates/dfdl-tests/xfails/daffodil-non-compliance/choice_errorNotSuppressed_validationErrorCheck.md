# `choice_errorNotSuppressed_validationErrorCheck` (`section02/validation_errors/Validation.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `choice_errorNotSuppressed_validationErrorCheck` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section02/validation_errors/Validation.tdml`](../../tests/daffodil/section02/validation_errors/Validation.tdml#L1965-L1994) (lines 1965–1994) |
| Schema | [`Validation.tdml` (`dfdl:format`)](../../tests/daffodil/section02/validation_errors/Validation.tdml#L1531-L1531) & [`root4b`](../../tests/daffodil/section02/validation_errors/Validation.tdml#L1639-L1671) |
| Classification | `ExpectedRunnerSelfTestFailure` (Negative Scala runner self-test (`DUMMYERROR`)) |
| AI-DFDL Registry | [`upstream_defects.rs:L1030-L1038`](../../src/tdml/upstream_defects.rs#L1030-L1038) |
| Verified Substring | `DUMMYERROR` |

## Upstream TDML Excerpt

### Schema definition (`choiceValidation` in `Validation.tdml`)

```xml
<!-- <dfdl:format> lines 1531–1531 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="root4b"> lines 1639–1671 -->
    <xs:element name="root4b">
      <xs:complexType>
        <xs:choice>
          <xs:element name="branch1">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="e1" dfdl:lengthKind="delimited">
                  <xs:simpleType>
                    <xs:restriction base="xs:integer">
                      <xs:minInclusive value="30"/>
                    </xs:restriction>
                  </xs:simpleType>
                </xs:element>
                <xs:element name="e2" dfdl:terminator="B" dfdl:lengthKind="delimited">
                  <xs:simpleType>
                    <xs:restriction base="xs:nonNegativeInteger">
                      <xs:minInclusive value="10"/>
                    </xs:restriction>
                  </xs:simpleType>
                </xs:element>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
          <xs:element name="branch2" dfdl:initiator="C" dfdl:lengthKind="delimited">
            <xs:simpleType>
              <xs:restriction base="xs:int">
                <xs:minInclusive value="10"/>
              </xs:restriction>
            </xs:simpleType>
          </xs:element>
<!-- truncated; full element spans lines 1639–1671 -->
```

### Test case (lines 1965–1994)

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

This test is an **Apache Daffodil TDML runner negative self-test**, not a DFDL 1.0 conformance test.

| TDML Assertion | Expected by Schema? | Purpose |
| :--- | :--- | :--- |
| `<tdml:errors>` | Yes | Verified strictly by AI-DFDL |
| `<tdml:validationErrors><tdml:error>DUMMYERROR</tdml:error>` | **No (impossible)** | Ensures `TestValidation.scala` catches `TDMLException` |

## 2. What Our Implementation Does Today

AI-DFDL satisfies `<tdml:errors>` strictly, then [`upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L1030-L1038) matches `DUMMYERROR` via `is_runner_self_test_failure` and records `xfailed`.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Execute test & check `<tdml:errors>` | Matches strictly |
| 2 | Check `<tdml:validationErrors>` for `DUMMYERROR` | Absent as designed; recorded as `xfailed` |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Standalone TDML Runner | Daffodil Scala Driver |
| :--- | :--- | :--- |
| `DUMMYERROR` sentinel | Designed to fail | Wrapped in `intercept[TDMLException]` |

Any spec-compliant TDML runner must fail this case unless it knows it is an intentional runner self-test.

**Verdict:** Apache Daffodil Scala harness self-test (not applicable as a DFDL test).

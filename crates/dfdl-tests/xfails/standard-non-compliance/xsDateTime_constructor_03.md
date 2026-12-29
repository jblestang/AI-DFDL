# `xsDateTime_constructor_03` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `xsDateTime_constructor_03` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L8739-L8753) (lines 8739–8753) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L453-L461`](../../src/tdml/upstream_defects.rs#L453-L461) |
| XML Override (verified) | `<dateTime04><string>1998-03-04T12:30:34.123456+00:00</string><dateTime>1998-03-04T12:30:34.123456+00:00</dateTime></dateTime04>` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="xsDateTime_constructor_03" root="dateTime04" model="constructorSchema"
    description="Section 23 - Constructor Functions - xs:dateTime()  - DFDL-23-074R">

    <tdml:document>
      <tdml:documentPart type="text">1998-03-04T12:30:34.123456+00:00</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <dateTime04>
          <string>1998-03-04T12:30:34.123456</string>
          <dateTime>1998-03-04T12:30:34.123456</dateTime>
        </dateTime04>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 §13.11** and **XSD 1.0 §3.2.7**: an undelimited `xs:string` element consumes the entire input text (including `+00:00`), and `xs:dateTime(...)` preserves both the `+00:00` timezone and the full `.123456` fractional digits.

## 2. What Our Implementation Does Today

AI-DFDL outputs `<string>1998-03-04T12:30:34.123456+00:00</string>` and `<dateTime>1998-03-04T12:30:34.123456+00:00</dateTime>`, and verifies the round-trip using `override_expected_xml` in [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L547-L552).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The input document literally contains `1998-03-04T12:30:34.123456+00:00` with no delimiter; the expected infoset erroneously strips `+00:00` (even from the raw `<string>` field) and also assumes JVM millisecond truncation (`AUD-H19`).

**Verdict:** Stale upstream expected infoset (drops `+00:00` present in input).

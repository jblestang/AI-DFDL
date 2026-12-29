# `date_constructor_02a` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `date_constructor_02a` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L12449-L12463) (lines 12449–12463) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L442-L450`](../../src/tdml/upstream_defects.rs#L442-L450) |
| XML Override (verified) | `<date01><string>1991-03-04</string><date>1991-03-04</date></date01>` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="date_constructor_02a" root="date01" model="constructorSchema"
    description="Section 23 - Constructor Functions - xs:date()  - DFDL-23-076R">

    <tdml:document>
      <tdml:documentPart type="text">1991-03-04</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <date01>
          <string>1991-03-04</string>
          <date>1991-03-04+00:00</date>
        </date01>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XPath 2.0 / XSD 1.0 §3.2.9**: calling `xs:date('1991-03-04')` on a string without a timezone suffix returns a *zoneless* `xs:date` (`1991-03-04`), never `1991-03-04+00:00`.

## 2. What Our Implementation Does Today

AI-DFDL returns `<date>1991-03-04</date>` and verifies the corrected infoset in round-trip via [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L547-L552).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`date_constructor_02a` uses the **exact same** schema, `root="date01"`, and input (`1991-03-04`) as **passing** official test `date_constructor_02`, while appending a spurious `+00:00`.

**Verdict:** Confirmed upstream test defect (direct contradiction with `date_constructor_02`).

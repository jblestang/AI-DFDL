# `nonNeg_constructor_02a` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `nonNeg_constructor_02a` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14689-L14701) (lines 14689–14701) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L486-L494`](../../src/tdml/upstream_defects.rs#L486-L494) |
| XML Override (verified) | `<nonNeg01><string>-50</string><string2>60</string2><nonNeg>10</nonNeg></nonNeg01>` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="nonNeg_constructor_02a" root="nonNeg01" model="constructorSchema"
    description="Section 23 - Constructor Functions - xs:nonNegativeInteger()  - DFDL-23-083R">

    <tdml:document>
      <tdml:documentPart type="text">-50,60</tdml:documentPart>
    </tdml:document>
    <tdml:errors>
      <tdml:error>Parse Error</tdml:error>
      <tdml:error>-50</tdml:error>
      <tdml:error>convert</tdml:error>
      <tdml:error>nonNegativeInteger</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XPath 2.0 / XSD 1.0 §3.3.20** (`xs:nonNegativeInteger`): any integer value `>= 0` is valid. `xs:int('-50') + xs:int('60') = 10`, which is positive and valid.

## 2. What Our Implementation Does Today

AI-DFDL parses `'-50,60'` and computes `<nonNeg>10</nonNeg>`, matching passing companion test `nonNeg_constructor_02`. The runner verifies `override_expected_xml` via `find_upstream_positive_override` in [`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L486-L494).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`nonNeg_constructor_02a` uses the **exact same schema, `root="nonNeg01"`, and input `'-50,60'`** as **passing** official test `nonNeg_constructor_02`, yet expects a parse error.

**Verdict:** Confirmed upstream test defect (direct contradiction with `nonNeg_constructor_02`).

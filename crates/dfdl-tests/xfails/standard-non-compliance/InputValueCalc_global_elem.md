# `InputValueCalc_global_elem` (`section17/calc_value_properties/inputValueCalc.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `InputValueCalc_global_elem` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml`](../../tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml#L1368-L1375) (lines 1368–1375) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L1222-L1230`](../../src/tdml/upstream_defects.rs#L1222-L1230) |
| XML Override (verified) | `<ivc_26>5.0</ivc_26>` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="InputValueCalc_global_elem"
    root="ivc_26" model="inputValueCalc-Embedded.dfdl.xsd" description="DFDL-17-007R6">

    <tdml:document/>
    <tdml:errors>
      <tdml:error>Placeholder</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §17.1**: `dfdl:inputValueCalc` computes an element's logical value without consuming wire representation. Apache Daffodil itself allows `dfdl:inputValueCalc` on global/root elements across 400+ official tests in its TDML suite.

## 2. What Our Implementation Does Today

AI-DFDL evaluates `root="ivc_26"` and produces `<ivc_26>5.0</ivc_26>`. The runner strictly checks this infoset via `override_expected_xml`.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`inputValueCalc.tdml:1368` contains an unfinished stub `<tdml:error>Placeholder</tdml:error>` and is **disabled in Apache Daffodil's own Scala runner**.

**Verdict:** Disabled upstream test / unfinished stub (`Placeholder`).

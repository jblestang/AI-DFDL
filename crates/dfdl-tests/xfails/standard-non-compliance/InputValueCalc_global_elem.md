# `InputValueCalc_global_elem` (`section17/calc_value_properties/inputValueCalc.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `InputValueCalc_global_elem` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml`](../../tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml#L1368-L1375) (lines 1368–1375) |
| Schema | [`inputValueCalc.tdml` (`dfdl:format`)](../../tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml#L28-L31) & [`ivc_26`](../../tests/daffodil/section17/calc_value_properties/inputValueCalc.tdml#L630-L630) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L1222-L1230`](../../src/tdml/upstream_defects.rs#L1222-L1230) |
| XML Override (verified) | `<ivc_26>5.0</ivc_26>` |

## Upstream TDML Excerpt

### Schema definition (`inputValueCalc-Embedded.dfdl.xsd` in `inputValueCalc.tdml`)

```xml
<!-- <dfdl:format> lines 28–31 -->
    <dfdl:format ref="ex:GeneralFormat" lengthKind="delimited"
      lengthUnits="bytes" encoding="UTF-8" separator="" initiator=""
      terminator="" occursCountKind="parsed" ignoreCase="no"
      textNumberRep="standard" representation="text" />

<!-- <xs:element name="ivc_26"> lines 630–630 -->
    <xs:element name="ivc_26" type="xs:double" dfdl:inputValueCalc="{ 5 }" />
```

### Test case (lines 1368–1375)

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

**OGF GFD.240 (DFDL 1.0) §17.1**: `dfdl:inputValueCalc` computes a logical element value without consuming wire representation. 400+ official Apache Daffodil TDML tests use `inputValueCalc` on global/root elements.

| Element | Expected Error in TDML | Actual Value |
| :--- | :--- | :--- |
| `ivc_26` | Literal `<tdml:error>Placeholder</tdml:error>` | `<ivc_26>5.0</ivc_26>` |

## 2. What Our Implementation Does Today

AI-DFDL evaluates `ivc_26` to `<ivc_26>5.0</ivc_26>` and checks `override_expected_xml` via [`upstream_defects.rs:L1222-L1230`](../../src/tdml/upstream_defects.rs#L1222-L1230).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Compile & evaluate global `ivc_26` | `<ivc_26>5.0</ivc_26>` |
| 2 | Verify `override_expected_xml` | Exact match |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream TDML | Status |
| :--- | :--- | :--- |
| `<tdml:error>` | Literal `Placeholder` | Unfinished stub; disabled in Daffodil's Scala runner |
| Global IVC support | Used by 400+ passing TDML tests | Valid under Daffodil & AI-DFDL |

**Verdict:** Disabled upstream test / unfinished stub (`Placeholder`).

# `epochFillIn3` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `epochFillIn3` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L7525-L7533) (lines 7525–7533) |
| Classification | `UpstreamTypo` (Literal typo or truncated substring in upstream TDML expectation) |
| AI-DFDL Registry | [`upstream_defects.rs:L853-L861`](../../src/tdml/upstream_defects.rs#L853-L861) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `dfdl:calendarPattern contains no pattern letters` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="epochFillIn3" root="time24"
    model="dateTimeSchema" description="Section 13 Simple Types - Patterns with ommitted components - DFDL-13-164R">

    <tdml:document><![CDATA[.]]></tdml:document>
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
      <tdml:error>dfdl:calendarPatttern contains no pattern letters</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11** requires an explicit `dfdl:calendarPattern` to contain at least one valid calendar pattern letter.

## 2. What Our Implementation Does Today

Calendar property resolution ([`crates/dfdl-hir/src/properties/resolution/calendar.rs`](../../../dfdl-hir/src/properties/resolution/calendar.rs#L178-L183)) emits the exact `DFDLErrorKind::SchemaDefinition`: *"dfdl:calendarPattern contains no pattern letters"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L853-L861)) strictly checks the suite suffix (`section05/simple_types/SimpleTypes.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `dfdl:calendarPattern contains no pattern letters` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The test succeeds semantically; it fails strict literal matching only because the upstream TDML misspells **`dfdl:calendarPatttern`** with **three `t`s**.

**Verdict:** Confirmed literal typo in upstream TDML expectation (`calendarPatttern`).

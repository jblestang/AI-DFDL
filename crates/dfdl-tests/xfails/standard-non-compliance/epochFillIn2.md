# `epochFillIn2` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `epochFillIn2` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L7506-L7514) (lines 7506–7514) |
| Schema | [`SimpleTypes.tdml` (`dfdl:format`)](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5070-L5070) & [`time23`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5195-L5195) |
| Classification | `UpstreamTypo` (Literal typo or truncated substring in upstream TDML expectation) |
| AI-DFDL Registry | [`upstream_defects.rs:L843-L851`](../../src/tdml/upstream_defects.rs#L843-L851) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `dfdl:calendarPattern contains no pattern letters` |

## Upstream TDML Excerpt

### Schema definition (`dateTimeSchema` in `SimpleTypes.tdml`)

```xml
<!-- <dfdl:format> lines 5070–5070 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="time23"> lines 5195–5195 -->
    <xs:element name="time23" type="ex:strictExplicTime" dfdl:calendarPattern=""/>
```

### Test case (lines 7506–7514)

```xml
  <tdml:parserTestCase name="epochFillIn2" root="time23"
    model="dateTimeSchema" description="Section 13 Simple Types - Patterns with ommitted components - DFDL-13-164R">

    <tdml:document><![CDATA[]]></tdml:document>
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
      <tdml:error>dfdl:calendarPatttern contains no pattern letters</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11** requires an explicit `dfdl:calendarPattern` to contain at least one valid calendar pattern letter.

| Property | Requirement | Expected Error Substring |
| :--- | :--- | :--- |
| `dfdl:calendarPattern` | At least one pattern letter | `dfdl:calendarPattern contains no pattern letters` |

## 2. What Our Implementation Does Today

Calendar resolution ([`calendar.rs:L178-L183`](../../../dfdl-hir/src/properties/resolution/calendar.rs#L178-L183)) emits the exact normative SDE.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Validate `dfdl:calendarPattern` | Zero pattern letters found |
| 2 | SDE emission | `dfdl:calendarPattern contains no pattern letters` |

The TDML runner ([`upstream_defects.rs:L843-L851`](../../src/tdml/upstream_defects.rs#L843-L851)) strictly checks suite suffix `section05/simple_types/SimpleTypes.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `dfdl:calendarPattern contains no pattern letters` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Source | Spelling |
| :--- | :--- |
| Normative property / AI-DFDL | `dfdl:calendarPa`**`tt`**`ern` *(2 `t`s)* |
| Upstream `<tdml:error>` | `dfdl:calendarPa`**`ttt`**`ern` *(3 `t`s — typo!)* |

**Verdict:** Confirmed literal typo in upstream TDML expectation (`calendarPatttern`).

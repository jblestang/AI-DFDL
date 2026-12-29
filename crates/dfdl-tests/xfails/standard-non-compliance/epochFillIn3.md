# `epochFillIn3` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `epochFillIn3` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L7525-L7533) (lines 7525–7533) |
| Schema | [`SimpleTypes.tdml` (`dfdl:format`)](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5070-L5070) & [`time24`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5196-L5196) |
| Classification | `UpstreamTypo` (Literal typo or truncated substring in upstream TDML expectation) |
| AI-DFDL Registry | [`upstream_defects.rs:L853-L861`](../../src/tdml/upstream_defects.rs#L853-L861) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `dfdl:calendarPattern contains no pattern letters` |

## Upstream TDML Excerpt

### Schema definition (`dateTimeSchema` in `SimpleTypes.tdml`)

```xml
<!-- <dfdl:format> lines 5070–5070 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="time24"> lines 5196–5196 -->
    <xs:element name="time24" type="ex:strictExplicTime" dfdl:calendarPattern="."/>
```

### Test case (lines 7525–7533)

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

| Property | Requirement | Expected Error Substring |
| :--- | :--- | :--- |
| `dfdl:calendarPattern` | At least one pattern letter | `dfdl:calendarPattern contains no pattern letters` |

## 2. What Our Implementation Does Today

Calendar resolution ([`calendar.rs:L178-L183`](../../../dfdl-hir/src/properties/resolution/calendar.rs#L178-L183)) emits the exact normative SDE.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Validate `dfdl:calendarPattern` | Zero pattern letters found |
| 2 | SDE emission | `dfdl:calendarPattern contains no pattern letters` |

The TDML runner ([`upstream_defects.rs:L853-L861`](../../src/tdml/upstream_defects.rs#L853-L861)) strictly checks suite suffix `section05/simple_types/SimpleTypes.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `dfdl:calendarPattern contains no pattern letters` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Source | Spelling |
| :--- | :--- |
| Normative property / AI-DFDL | `dfdl:calendarPa`**`tt`**`ern` *(2 `t`s)* |
| Upstream `<tdml:error>` | `dfdl:calendarPa`**`ttt`**`ern` *(3 `t`s — typo!)* |

**Verdict:** Confirmed literal typo in upstream TDML expectation (`calendarPatttern`).

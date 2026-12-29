# `dateEpochFillIn2` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `dateEpochFillIn2` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5817-L5825) (lines 5817–5825) |
| Schema | [`SimpleTypes.tdml` (`dfdl:format`)](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5070-L5070) & [`date28`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5132-L5132) |
| Classification | `UpstreamTypo` (Literal typo or truncated substring in upstream TDML expectation) |
| AI-DFDL Registry | [`upstream_defects.rs:L833-L841`](../../src/tdml/upstream_defects.rs#L833-L841) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `dfdl:calendarPattern contains no pattern letters` |

## Upstream TDML Excerpt

### Schema definition (`dateTimeSchema` in `SimpleTypes.tdml`)

```xml
<!-- <dfdl:format> lines 5070–5070 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="date28"> lines 5132–5132 -->
    <xs:element name="date28" type="ex:explicDate" dfdl:calendarPattern=""/>
```

### Test case (lines 5817–5825)

```xml
  <tdml:parserTestCase name="dateEpochFillIn2" root="date28"
    model="dateTimeSchema" description="Section 13 Simple Types - epoch fill in - DFDL-13-164R">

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

The TDML runner ([`upstream_defects.rs:L833-L841`](../../src/tdml/upstream_defects.rs#L833-L841)) strictly checks suite suffix `section05/simple_types/SimpleTypes.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `dfdl:calendarPattern contains no pattern letters` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Source | Spelling |
| :--- | :--- |
| Normative property / AI-DFDL | `dfdl:calendarPa`**`tt`**`ern` *(2 `t`s)* |
| Upstream `<tdml:error>` | `dfdl:calendarPa`**`ttt`**`ern` *(3 `t`s — typo!)* |

**Verdict:** Confirmed literal typo in upstream TDML expectation (`calendarPatttern`).

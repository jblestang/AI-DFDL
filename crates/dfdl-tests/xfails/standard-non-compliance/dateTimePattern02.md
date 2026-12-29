# `dateTimePattern02` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `dateTimePattern02` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L7544-L7554) (lines 7544–7554) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L387-L395`](../../src/tdml/upstream_defects.rs#L387-L395) |
| XML Override (verified) | `<dateTime03>2008-12-03T11:00:00</dateTime03>` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="dateTimePattern02" root="dateTime03"
    model="dateTimeSchema" description="Section 13 Simple Types - calendarPatternKind - DFDL-13-138R"
    roundTrip="twoPass">

    <tdml:document><![CDATA[Twas a sunny Wednesday at 11 O'clock. The year was 2008, and it was the hottest December we had ever experienced.]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <dateTime03>2008-12-03T11:00:00+00:00</dateTime03>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11**: when `dfdl:calendarTimeZone=""` (no time zone configured and none present in the input data), the resulting `xs:dateTime` value in the infoset is *zoneless* (no `+00:00` suffix).

## 2. What Our Implementation Does Today

AI-DFDL produces `<dateTime03>2008-12-03T11:00:00</dateTime03>` without a `+00:00` suffix. The runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L547-L552)) substitutes `override_expected_xml` and still performs full infoset and round-trip verification.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`dateTimeSchema` inherits `calendarTimeZone=""` from `GeneralFormat`. All sibling tests (`dateTime01..dateTime09`, `dateTimePattern03`, `dateTimeCalendarDaysInFirstWeek`) omit `+00:00`. This test is commented out in `TestSimpleTypes.scala` (`DAFFODIL-521`).

**Verdict:** Stale upstream expected infoset (`DAFFODIL-521`, commented out in Daffodil).

# `dateCalendarCenturyStart` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `dateCalendarCenturyStart` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5875-L5884) (lines 5875–5884) |
| Schema | [`SimpleTypes.tdml` (`dfdl:format`)](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5070-L5070) & [`date22`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5124-L5124) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L1117-L1125`](../../src/tdml/upstream_defects.rs#L1117-L1125) |
| XML Override (verified) | `<date22>2045-03-22</date22>` |

## Upstream TDML Excerpt

### Schema definition (`dateTimeSchema` in `SimpleTypes.tdml`)

```xml
<!-- <dfdl:format> lines 5070–5070 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="date22"> lines 5124–5124 -->
    <xs:element name="date22" type="ex:explicDate" dfdl:calendarPattern="MM dd yy" dfdl:calendarCenturyStart="20"/>
```

### Test case (lines 5875–5884)

```xml
  <tdml:parserTestCase name="dateCalendarCenturyStart" root="date22"
    model="dateTimeSchema" description="Section 13 Simple Types - calendarCentury - DFDL-13-144R">

    <tdml:document><![CDATA[03 22 45]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <date22>1945-03-22</date22>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11** (`dfdl:calendarCenturyStart`) defines a sliding 100-year window anchored on the execution year (or explicit `reference_year`) for resolving 2-digit years (`yy`).

| Reference Year | `centuryStart` | Sliding 100-Year Window | Input `"03 22 45"` (`yy=45`) |
| :--- | ---: | :--- | :--- |
| `2013` *(test authoring era)* | `20` | `1920..=2019` | `1945-03-22` |
| **`2026` *(current)*** | `20` | **`2020..=2119`** | **`2045-03-22`** |

## 2. What Our Implementation Does Today

Implemented in [`calendar/mod.rs:L103`](../../../dfdl-kernel/src/shared/calendar/mod.rs#L103) and invoked by [`pattern_scan.rs:L485`](../../../dfdl-parser/src/calendar/parse/pattern_scan.rs#L485).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Compute 100-year window for `(century_start=20, reference_year=2026)` | `2020..=2119` |
| 2 | Map `yy = 45` into `2020..=2119` | **`2045-03-22`** |
| 3 | Explicit deterministic API | `set_reference_year(Some(2013))` reproduces `1945-03-22` |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream TDML Fixture | Normative GFD.240 §13.11 (in 2026) |
| :--- | :--- | :--- |
| Assumed clock | Pre-2020 (`1920..=2019`) | Current year `2026` (`2020..=2119`) |
| Expected `<date22>` | `1945-03-22` *(stale after 2019)* | **`2045-03-22`** (`AUD-F10b`) |

**Minimal fix upstream:** pin a fixed reference year in the test harness or update expected XML for the active century window.

**Verdict:** Stale expected infoset (GFD.240 §13.11 sliding window depends on execution year).

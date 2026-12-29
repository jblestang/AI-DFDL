# `dateCalendarCenturyStart` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `dateCalendarCenturyStart` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5875-L5884) (lines 5875–5884) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L1117-L1125`](../../src/tdml/upstream_defects.rs#L1117-L1125) |
| XML Override (verified) | `<date22>2045-03-22</date22>` |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §13.11** (`dfdl:calendarCenturyStart`) defines a sliding 100-year window anchored on the current year (or an explicit `reference_year`) for resolving two-digit years (`yy`). With `centuryStart="20"`, the window is `1920..=2019` before 2020, but shifts to **`2020..=2119`** from 2020 onward (including 2026).

## 2. What Our Implementation Does Today

Two-digit year resolution is implemented in [`crates/dfdl-kernel/src/shared/calendar/mod.rs`](../../../dfdl-kernel/src/shared/calendar/mod.rs#L103) and invoked by [`crates/dfdl-parser/src/calendar/parse/pattern_scan.rs`](../../../dfdl-parser/src/calendar/parse/pattern_scan.rs#L485). With `reference_year = 2026` and `century_start = 20`, `45` resolves to **`2045-03-22`**. The API also allows pinning a deterministic `reference_year` (e.g., `2013` → `1945`).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`SimpleTypes.tdml:5870` was authored prior to 2020 assuming a current year in `1920..=2019`, and hard-codes `<date22>1945-03-22</date22>`. Evaluated in 2026 under the normative GFD.240 §13.11 sliding window, the correct value is `2045-03-22` (`AUD-F10b`).

**Verdict:** Stale expected infoset (GFD.240 §13.11 sliding window depends on execution year).

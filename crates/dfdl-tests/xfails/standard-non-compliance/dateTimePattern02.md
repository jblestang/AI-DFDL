# `dateTimePattern02` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `dateTimePattern02` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L7544-L7554) (lines 7544–7554) |
| Schema | [`SimpleTypes.tdml` (`dfdl:format`)](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5070-L5070) & [`dateTime03`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5226-L5227) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L387-L395`](../../src/tdml/upstream_defects.rs#L387-L395) |
| XML Override (verified) | `<dateTime03>2008-12-03T11:00:00</dateTime03>` |

## Upstream TDML Excerpt

### Schema definition (`dateTimeSchema` in `SimpleTypes.tdml`)

```xml
<!-- <dfdl:format> lines 5070–5070 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="dateTime03"> lines 5226–5227 -->
    <xs:element name="dateTime03" type="xs:dateTime" dfdl:calendarCheckPolicy="lax" dfdl:calendarPatternKind="explicit" dfdl:lengthKind="delimited"
        dfdl:calendarPattern="'Twas a sunny 'EEEE' at 'hh' O''clock. The year was 'yyyy', and it was the hottest 'MMM' we had ever experienced.'" />
```

### Test case (lines 7544–7554)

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

**OGF GFD.240 (DFDL 1.0) §13.11**: when `dfdl:calendarTimeZone=""` and no timezone appears in the input text, the parsed `xs:dateTime` value is **zoneless** (no `+00:00` suffix).

| Property | Effective Value | Effect |
| :--- | :--- | :--- |
| `dfdl:calendarTimeZone` | `""` *(from `GeneralFormat`)* | Do **not** append `+00:00` |

## 2. What Our Implementation Does Today

AI-DFDL outputs `<dateTime03>2008-12-03T11:00:00</dateTime03>`. The runner ([`roundtrip.rs:L547-L552`](../../src/tdml/roundtrip.rs#L547-L552)) applies `override_expected_xml` and verifies full round-trip.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Parse input with `calendarTimeZone=""` | `2008-12-03T11:00:00` (zoneless) |
| 2 | Verify `override_expected_xml` + round-trip | Matches identically |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | Schema | Expected Suffix | Status |
| :--- | :--- | :--- | :--- |
| [`dateTimePattern03`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L7565-L7575) | `dateTimeSchema` | *(none)* | PASS |
| `dateTimePattern02` | `dateTimeSchema` | `+00:00` *(spurious)* | Commented out in `TestSimpleTypes.scala` (`DAFFODIL-521`) |

**Verdict:** Stale upstream expected infoset (`DAFFODIL-521`, commented out in Daffodil).

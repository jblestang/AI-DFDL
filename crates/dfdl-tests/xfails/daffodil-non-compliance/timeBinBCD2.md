# `timeBinBCD2` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `timeBinBCD2` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L2882-L2894) (lines 2882–2894) |
| Schema | [`SimpleTypes.tdml` (`dfdl:format`)](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L207-L209) & [`timeBinBCD2`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L303-L304) |
| Classification | `DaffodilMillisDateTimeFixture` (ICU4J/JVM millisecond-truncation fixture (DAFFODIL-3086)) |
| AI-DFDL Registry | [`upstream_defects.rs:L777-L785`](../../src/tdml/upstream_defects.rs#L777-L785) |

## Upstream TDML Excerpt

### Schema definition (`SimpleTypes-binary` in `SimpleTypes.tdml`)

```xml
<!-- <dfdl:format> lines 207–209 -->
    <dfdl:format ref="ex:GeneralFormat" representation="binary"
      lengthUnits="bytes" calendarTimeZone="UTC"
      textPadKind="padChar" textTrimKind="padChar" />

<!-- <xs:element name="timeBinBCD2"> lines 303–304 -->
    <xs:element name="timeBinBCD2" type="xs:time" dfdl:calendarPattern="HHmmssSSSS" dfdl:calendarPatternKind="explicit"
      dfdl:lengthKind="explicit" dfdl:length="{ 5 }" dfdl:lengthUnits="bytes" dfdl:binaryCalendarRep="bcd"/>
```

### Test case (lines 2882–2894)

```xml
  <tdml:parserTestCase name="timeBinBCD2" root="timeBinBCD2"
    model="SimpleTypes-binary" description="Section 5 Schema types-dateTime - DFDL-5-016R"
    roundTrip="twoPass">

    <tdml:document>
      <tdml:documentPart type="byte">01 45 00 99 87</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <timeBinBCD2>01:45:00.998000</timeBinBCD2>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11** and **XSD 1.0 Part 2 §3.2.7 / §3.2.8** preserve arbitrary fractional-second precision on `xs:dateTime` and `xs:time` (no normative cap at 3 digits). Apache Daffodil's systematic truncation to milliseconds originates from JVM/ICU4J `XMLGregorianCalendar` (**`DAFFODIL-3086`**).

| Field | Fixture Input / Pattern | Full XSD 1.0 Precision | ICU4J / Daffodil Expectation | Cause |
| :--- | :--- | :--- | :--- | :--- |
| `timeBinBCD2` | BCD `xs:time` `.9987` | `.9987` (4 digits) | `.998000` (truncated) | ICU4J 3-digit millisecond cap |

## 2. What Our Implementation Does Today

AI-DFDL preserves up to 9 fractional digits by default and exposes the opt-in `truncate_datetime_to_millis` tunable ([`compiler.rs:L677-L686`](../../../dfdl-schema/src/compiler.rs#L677-L686), [`context/mod.rs:L307`](../../../dfdl-expression/src/context/mod.rs#L307)).

| Step | Runner Mode | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Default engine | Preserves full sub-millisecond digits (up to 9) | Normative XSD 1.0 / GFD.240 §13.11 behavior |
| 2 | TDML runner | Enables `truncate_datetime_to_millis = true` ([`runner.rs:L1276`](../../src/tdml/runner.rs#L1276), [`roundtrip.rs:L707`](../../src/tdml/roundtrip.rs#L707)) | Matches upstream expectation under explicit compat tunable |
| 3 | Accounting | Records `CaseOutcome::Xfailed` | Transparently tracked (not hidden in `passed`) |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil / ICU4J | Normative XSD 1.0 / AI-DFDL Default |
| :--- | :--- | :--- |
| Fractional digits | `.998000` (truncated) | `.9987` (4 digits) |
| Standard basis | JVM `XMLGregorianCalendar` limit (`DAFFODIL-3086`) | XSD 1.0 §3.2.7/§3.2.8 (arbitrary precision) |

Users needing exact Apache Daffodil/ICU4J truncation can opt into `with_truncate_datetime_to_millis(true)`.

**Verdict:** Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable.

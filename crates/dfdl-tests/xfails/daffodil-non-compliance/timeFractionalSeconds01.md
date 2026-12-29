# `timeFractionalSeconds01` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `timeFractionalSeconds01` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L7031-L7041) (lines 7031–7041) |
| Schema | [`SimpleTypes.tdml` (`dfdl:format`)](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5070-L5070) & [`time03`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L5167-L5167) |
| Classification | `DaffodilMillisDateTimeFixture` (ICU4J/JVM millisecond-truncation fixture (DAFFODIL-3086)) |
| AI-DFDL Registry | [`upstream_defects.rs:L786-L794`](../../src/tdml/upstream_defects.rs#L786-L794) |

## Upstream TDML Excerpt

### Schema definition (`dateTimeSchema` in `SimpleTypes.tdml`)

```xml
<!-- <dfdl:format> lines 5070–5070 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="time03"> lines 5167–5167 -->
    <xs:element name="time03" type="ex:strictExplicTime" dfdl:calendarPattern="hh:mm:ss.SSSS"/>
```

### Test case (lines 7031–7041)

```xml
  <tdml:parserTestCase name="timeFractionalSeconds01" root="time03"
    model="dateTimeSchema" description="Section 13 Simple Types - fractional seconds - DFDL-13-150R"
    roundTrip="twoPass">

    <tdml:document><![CDATA[08:43:30.9678]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <time03>08:43:30.967000</time03>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11** and **XSD 1.0 Part 2 §3.2.7 / §3.2.8** preserve arbitrary fractional-second precision on `xs:dateTime` and `xs:time` (no normative cap at 3 digits). Apache Daffodil's systematic truncation to milliseconds originates from JVM/ICU4J `XMLGregorianCalendar` (**`DAFFODIL-3086`**).

| Field | Fixture Input / Pattern | Full XSD 1.0 Precision | ICU4J / Daffodil Expectation | Cause |
| :--- | :--- | :--- | :--- | :--- |
| `time03` | Text `xs:time` `.9678` | `.9678` (4 digits) | `.967000` (truncated) | ICU4J 3-digit millisecond cap |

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
| Fractional digits | `.967000` (truncated) | `.9678` (4 digits) |
| Standard basis | JVM `XMLGregorianCalendar` limit (`DAFFODIL-3086`) | XSD 1.0 §3.2.7/§3.2.8 (arbitrary precision) |

Users needing exact Apache Daffodil/ICU4J truncation can opt into `with_truncate_datetime_to_millis(true)`.

**Verdict:** Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable.

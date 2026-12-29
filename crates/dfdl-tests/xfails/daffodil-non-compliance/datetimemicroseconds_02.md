# `datetimemicroseconds_02` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `datetimemicroseconds_02` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14790-L14801) (lines 14790–14801) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14742-L14742) & [`timestampNano`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14744-L14746) |
| Classification | `DaffodilMillisDateTimeFixture` (ICU4J/JVM millisecond-truncation fixture (DAFFODIL-3086)) |
| AI-DFDL Registry | [`upstream_defects.rs:L768-L776`](../../src/tdml/upstream_defects.rs#L768-L776) |

## Upstream TDML Excerpt

### Schema definition (`MicrosecondsDateTime` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 14742–14742 -->
    <dfdl:format ref="ex:GeneralFormat" representation="text" lengthKind="delimited" />

<!-- <xs:element name="timestampNano"> lines 14744–14746 -->
    <xs:element name="timestampNano" type="xs:dateTime"
                dfdl:calendarPatternKind="explicit"
                dfdl:calendarPattern="yyyy-MM-dd'T'HH:mm:ss.SSSXXX" />
```

### Test case (lines 14790–14801)

```xml
  <tdml:parserTestCase name="datetimemicroseconds_02" root="timestampNano"
                       model="MicrosecondsDateTime"
                       description="Microsecond dateTime round-trips under twoPass;
                       runner ignores fractional microseconds in comparison"
                       roundTrip="twoPass">
    <tdml:document>2003-08-24T05:14:15.000003-07:00</tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:timestampNano>2003-08-24T05:14:15.000003-07:00</ex:timestampNano>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11** and **XSD 1.0 Part 2 §3.2.7 / §3.2.8** preserve arbitrary fractional-second precision on `xs:dateTime` and `xs:time` (no normative cap at 3 digits). Apache Daffodil's systematic truncation to milliseconds originates from JVM/ICU4J `XMLGregorianCalendar` (**`DAFFODIL-3086`**).

| Field | Fixture Input / Pattern | Full XSD 1.0 Precision | ICU4J / Daffodil Expectation | Cause |
| :--- | :--- | :--- | :--- | :--- |
| `timestampNano` | `.000003` `twoPass` / pattern `.SSS` | `.000003` (6 digits) | `.000000` on unparse | `DAFFODIL-3086` `.SSS` millisecond truncation |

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
| Fractional digits | `.000000` on unparse | `.000003` (6 digits) |
| Standard basis | JVM `XMLGregorianCalendar` limit (`DAFFODIL-3086`) | XSD 1.0 §3.2.7/§3.2.8 (arbitrary precision) |

Users needing exact Apache Daffodil/ICU4J truncation can opt into `with_truncate_datetime_to_millis(true)`.

**Verdict:** Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable.

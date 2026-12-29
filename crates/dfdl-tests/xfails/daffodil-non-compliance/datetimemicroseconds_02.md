# `datetimemicroseconds_02` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `datetimemicroseconds_02` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14790-L14801) (lines 14790–14801) |
| Classification | `DaffodilMillisDateTimeFixture` (ICU4J/JVM millisecond-truncation fixture (DAFFODIL-3086)) |
| AI-DFDL Registry | [`upstream_defects.rs:L768-L776`](../../src/tdml/upstream_defects.rs#L768-L776) |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §13.11** and **XSD 1.0 Part 2 §3.2.7 / §3.2.8** allow and preserve full fractional-second precision on `xs:dateTime` and `xs:time` (up to nanoseconds, with no mandatory truncation to 3 digits). Systematic truncation to milliseconds in Apache Daffodil comes from the JVM/ICU4J `XMLGregorianCalendar` class (**`DAFFODIL-3086`**).

## 2. What Our Implementation Does Today

By default, AI-DFDL preserves up to 9 fractional digits (XSD 1.0 / GFD.240 §13.11 compliant). For opt-in JVM/ICU4J compatibility, the explicit `truncate_datetime_to_millis` tunable is exposed in [`crates/dfdl-schema/src/compiler.rs`](../../../dfdl-schema/src/compiler.rs#L677-L686) and [`crates/dfdl-expression/src/context/mod.rs`](../../../dfdl-expression/src/context/mod.rs#L307). The TDML runner ([`crates/dfdl-tests/src/tdml/runner.rs`](../../src/tdml/runner.rs#L1276) and [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L707)) executes this case with the tunable enabled and transparently accounts for it as `xfailed`.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Recorded rationale: Upstream DAFFODIL-3086 twoPass fixture expects millisecond-truncated output against '.000003' expected XML. The XML expectation relies on ICU4J/`DAFFODIL-3086` silently dropping sub-millisecond fractional digits rather than a normative DFDL 1.0 rule.

**Verdict:** Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable.

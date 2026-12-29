# `millisecondAccuracy5` (`section05/simple_types/SimpleTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `millisecondAccuracy5` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/SimpleTypes.tdml`](../../tests/daffodil/section05/simple_types/SimpleTypes.tdml#L7253-L7263) (lines 7253–7263) |
| Classification | `DaffodilMillisDateTimeFixture` (ICU4J/JVM millisecond-truncation fixture (DAFFODIL-3086)) |
| AI-DFDL Registry | [`upstream_defects.rs:L804-L812`](../../src/tdml/upstream_defects.rs#L804-L812) |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="millisecondAccuracy5" root="time29"
    model="dateTimeSchema" description="Section 13 Simple Types - at least millisecond accuracy - DFDL-13-152R"
    roundTrip="twoPass">

    <tdml:document><![CDATA[3:30:38.002345276]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <time29>03:30:38.002000</time29>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11** and **XSD 1.0 Part 2 §3.2.7 / §3.2.8** allow and preserve full fractional-second precision on `xs:dateTime` and `xs:time` (up to nanoseconds, with no mandatory truncation to 3 digits). Systematic truncation to milliseconds in Apache Daffodil comes from the JVM/ICU4J `XMLGregorianCalendar` class (**`DAFFODIL-3086`**).

## 2. What Our Implementation Does Today

By default, AI-DFDL preserves up to 9 fractional digits (XSD 1.0 / GFD.240 §13.11 compliant). For opt-in JVM/ICU4J compatibility, the explicit `truncate_datetime_to_millis` tunable is exposed in [`crates/dfdl-schema/src/compiler.rs`](../../../dfdl-schema/src/compiler.rs#L677-L686) and [`crates/dfdl-expression/src/context/mod.rs`](../../../dfdl-expression/src/context/mod.rs#L307). The TDML runner ([`crates/dfdl-tests/src/tdml/runner.rs`](../../src/tdml/runner.rs#L1276) and [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L707)) executes this case with the tunable enabled and transparently accounts for it as `xfailed`.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Recorded rationale: Upstream SimpleTypes.tdml xs:time fixture expects ICU4J 3-digit millisecond truncation ('.002000' from '.002345276'). The XML expectation relies on ICU4J/`DAFFODIL-3086` silently dropping sub-millisecond fractional digits rather than a normative DFDL 1.0 rule.

**Verdict:** Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable.

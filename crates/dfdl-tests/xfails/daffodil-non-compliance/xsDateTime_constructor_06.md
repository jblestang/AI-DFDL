# `xsDateTime_constructor_06` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `xsDateTime_constructor_06` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L8804-L8818) (lines 8804–8818) |
| Classification | `DaffodilMillisDateTimeFixture` (ICU4J/JVM millisecond-truncation fixture (DAFFODIL-3086)) |
| AI-DFDL Registry | [`upstream_defects.rs:L464-L472`](../../src/tdml/upstream_defects.rs#L464-L472) |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="xsDateTime_constructor_06" root="dateTime05" model="constructorSchema"
    description="Section 23 - Constructor Functions - xs:dateTime()  - DFDL-23-074R">

    <tdml:document>
      <tdml:documentPart type="text">1998-03-04T12:30:34.123456+00:00</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <dateTime05>
          <string>1998-03-04T12:30:34.123456+00:00</string>
          <dateTime>1998-03-04T12:30:34.123000+00:00</dateTime>
        </dateTime05>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.11** and **XSD 1.0 Part 2 §3.2.7 / §3.2.8** allow and preserve full fractional-second precision on `xs:dateTime` and `xs:time` (up to nanoseconds, with no mandatory truncation to 3 digits). Systematic truncation to milliseconds in Apache Daffodil comes from the JVM/ICU4J `XMLGregorianCalendar` class (**`DAFFODIL-3086`**).

## 2. What Our Implementation Does Today

By default, AI-DFDL preserves up to 9 fractional digits (XSD 1.0 / GFD.240 §13.11 compliant). For opt-in JVM/ICU4J compatibility, the explicit `truncate_datetime_to_millis` tunable is exposed in [`crates/dfdl-schema/src/compiler.rs`](../../../dfdl-schema/src/compiler.rs#L677-L686) and [`crates/dfdl-expression/src/context/mod.rs`](../../../dfdl-expression/src/context/mod.rs#L307). The TDML runner ([`crates/dfdl-tests/src/tdml/runner.rs`](../../src/tdml/runner.rs#L1276) and [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L707)) executes this case with the tunable enabled and transparently accounts for it as `xfailed`.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Recorded rationale: Expects JVM/ICU4J 3-digit millisecond truncation of xs:dateTime('1998-03-04T12:30:34.123456+00:00'). The XML expectation relies on ICU4J/`DAFFODIL-3086` silently dropping sub-millisecond fractional digits rather than a normative DFDL 1.0 rule.

**Verdict:** Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable.

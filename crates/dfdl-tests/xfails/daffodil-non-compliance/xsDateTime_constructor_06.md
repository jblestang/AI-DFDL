# `xsDateTime_constructor_06` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `xsDateTime_constructor_06` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L8804-L8818) (lines 8804–8818) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L6876-L6876) & [`dateTime05`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L6932-L6939) |
| Classification | `DaffodilMillisDateTimeFixture` (ICU4J/JVM millisecond-truncation fixture (DAFFODIL-3086)) |
| AI-DFDL Registry | [`upstream_defects.rs:L464-L472`](../../src/tdml/upstream_defects.rs#L464-L472) |

## Upstream TDML Excerpt

### Schema definition (`constructorSchema` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 6876–6876 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="dateTime05"> lines 6932–6939 -->
    <xs:element name="dateTime05">
      <xs:complexType>
        <xs:sequence dfdl:separator=",">
          <xs:element name="string" type="xs:string" dfdl:lengthKind="delimited"/>
          <xs:element name="dateTime" type="xs:string" dfdl:inputValueCalc="{ xs:string(xs:dateTime(../ex:string)) }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 8804–8818)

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

**OGF GFD.240 (DFDL 1.0) §13.11** and **XSD 1.0 Part 2 §3.2.7 / §3.2.8** preserve arbitrary fractional-second precision on `xs:dateTime` and `xs:time` (no normative cap at 3 digits). Apache Daffodil's systematic truncation to milliseconds originates from JVM/ICU4J `XMLGregorianCalendar` (**`DAFFODIL-3086`**).

| Field | Fixture Input / Pattern | Full XSD 1.0 Precision | ICU4J / Daffodil Expectation | Cause |
| :--- | :--- | :--- | :--- | :--- |
| `dateTime05` | `1998-03-04T12:30:34.123456+00:00` | `.123456` (6 digits) | `.123000` (3 digits truncated) | JVM ICU4J `XMLGregorianCalendar` drops digits 4–6 |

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
| Fractional digits | `.123000` (3 digits truncated) | `.123456` (6 digits) |
| Standard basis | JVM `XMLGregorianCalendar` limit (`DAFFODIL-3086`) | XSD 1.0 §3.2.7/§3.2.8 (arbitrary precision) |

Users needing exact Apache Daffodil/ICU4J truncation can opt into `with_truncate_datetime_to_millis(true)`.

**Verdict:** Apache Daffodil JVM/ICU4J truncation artifact (`DAFFODIL-3086`), gated by opt-in tunable.

# `xsDateTime_constructor_03` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `xsDateTime_constructor_03` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L8739-L8753) (lines 8739–8753) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L6876-L6876) & [`dateTime04`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L6924-L6931) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L453-L461`](../../src/tdml/upstream_defects.rs#L453-L461) |
| XML Override (verified) | `<dateTime04><string>1998-03-04T12:30:34.123456+00:00</string><dateTime>1998-03-04T12:30:34.123456+00:00</dateTime></dateTime04>` |

## Upstream TDML Excerpt

### Schema definition (`constructorSchema` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 6876–6876 -->
    <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="dateTime04"> lines 6924–6931 -->
    <xs:element name="dateTime04">
      <xs:complexType>
        <xs:sequence dfdl:separator=",">
          <xs:element name="string" type="xs:string" dfdl:lengthKind="delimited"/>
          <xs:element name="dateTime" type="xs:dateTime" dfdl:inputValueCalc="{ xs:dateTime(../ex:string) }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 8739–8753)

```xml
  <tdml:parserTestCase name="xsDateTime_constructor_03" root="dateTime04" model="constructorSchema"
    description="Section 23 - Constructor Functions - xs:dateTime()  - DFDL-23-074R">

    <tdml:document>
      <tdml:documentPart type="text">1998-03-04T12:30:34.123456+00:00</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <dateTime04>
          <string>1998-03-04T12:30:34.123456</string>
          <dateTime>1998-03-04T12:30:34.123456</dateTime>
        </dateTime04>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 §13.11** and **XSD 1.0 §3.2.7**: an undelimited `xs:string` consumes the entire input including `+00:00`, and `xs:dateTime(...)` retains both `+00:00` and full `.123456` precision.

| Field | Raw Input | Normative Value | Upstream Expected |
| :--- | :--- | :--- | :--- |
| `<string>` | `1998-03-04T12:30:34.123456+00:00` | `1998-03-04T12:30:34.123456+00:00` | Drops `+00:00` |
| `<dateTime>` | `xs:dateTime(../string)` | `1998-03-04T12:30:34.123456+00:00` | Drops `+00:00` + truncates to ms |

## 2. What Our Implementation Does Today

AI-DFDL preserves both `+00:00` and `.123456`, verified via `override_expected_xml` in [`roundtrip.rs:L547-L552`](../../src/tdml/roundtrip.rs#L547-L552).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Parse undelimited `<string>` | `1998-03-04T12:30:34.123456+00:00` |
| 2 | Evaluate `xs:dateTime(../string)` | `1998-03-04T12:30:34.123456+00:00` (`AUD-H19`) |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream Expected | Actual Input / Normative |
| :--- | :--- | :--- |
| Timezone `+00:00` | Stripped from `<string>` and `<dateTime>` | Literally present in input document |
| Sub-ms `.123456` | Truncated (ICU4J) | Preserved per XSD 1.0 §3.2.7 |

**Verdict:** Stale upstream expected infoset (drops `+00:00` present in input).

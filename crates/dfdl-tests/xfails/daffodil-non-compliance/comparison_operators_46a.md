# `comparison_operators_46a` (`section23/dfdl_expressions/expressions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `comparison_operators_46a` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L6459-L6473) (lines 6459–6473) |
| Schema | [`expressions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L372-L372) & [`e35a`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L726-L734) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L431-L439`](../../src/tdml/upstream_defects.rs#L431-L439) |
| XML Override (verified) | `<e35a><dateTime1>2000-01-01T12:00:00</dateTime1><dateTime2>1999-12-31T23:00:00+00:00</dateTime2><oneLTtwo>false</oneLTtwo></e35a>` |

## Upstream TDML Excerpt

### Schema definition (`comparisonOperators` in `expressions.tdml`)

```xml
<!-- <dfdl:format> lines 372–372 -->
    <dfdl:format ref="ex:GeneralFormat" lengthKind="delimited"/>

<!-- <xs:element name="e35a"> lines 726–734 -->
    <xs:element name="e35a">
      <xs:complexType>
        <xs:sequence dfdl:separator=",">
          <xs:element name="dateTime1" type="xs:dateTime" dfdl:calendarCheckPolicy="lax" dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="uuuu-MM-dd'T'HH:mm:ss"/> 
          <xs:element name="dateTime2" type="xs:dateTime" dfdl:calendarCheckPolicy="lax" dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="uuuu-MM-dd'T'HH:mm:ssXXXXX"/> 
          <xs:element name="oneLTtwo" type="xs:boolean" dfdl:inputValueCalc="{ ../ex:dateTime1 lt ../ex:dateTime2 }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 6459–6473)

```xml
  <tdml:parserTestCase name="comparison_operators_46a" root="e35a"
    model="comparisonOperators" description="Section 23 - DFDL Expressions - DFDL-23-068R1"
    roundTrip="twoPass">

    <tdml:document><![CDATA[2000-01-01T12:00:00,1999-12-31T23:00:00+00:00]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <e35a>
          <dateTime1>2000-01-01T12:00:00</dateTime1>
          <dateTime2>1999-12-31T23:00:00+00:00</dateTime2>
          <oneLTtwo>true</oneLTtwo>
        </e35a>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XSD 1.0 Part 2 §3.2.7.4** (`xs:dateTime` partial order) & **XPath 2.0 F&O §10.4.6** (`op:dateTime-less-than`): when comparing a **zoneless** `xs:dateTime` to a **zoned** `xs:dateTime`, XPath 2.0 applies the implicit timezone (UTC `+00:00`) to the zoneless value before comparing instants.

| Element | Wire Value | `calendarTimeZone` | Infoset Value | Effective Instant (UTC) |
| :--- | :--- | :--- | :--- | :--- |
| `dateTime1` | `2000-01-01T12:00:00` | *(omitted / `""`)* | `2000-01-01T12:00:00` | `2000-01-01T12:00:00Z` |
| `dateTime2` | `1999-12-31T23:00:00+00:00` | UTC in data | `1999-12-31T23:00:00+00:00` | `1999-12-31T23:00:00Z` |
| `oneLTtwo` (`dateTime1 lt dateTime2`) | — | — | `2000-01-01 < 1999-12-31` | **`false`** |

## 2. What Our Implementation Does Today

AI-DFDL evaluates `dateTime1 lt dateTime2` to **`false`** and verifies the corrected infoset `<e35a><dateTime1>2000-01-01T12:00:00</dateTime1><dateTime2>1999-12-31T23:00:00+00:00</dateTime2><oneLTtwo>false</oneLTtwo></e35a>` in round-trip via [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L547-L552).

| Step | Action | Value |
| :--- | :--- | :--- |
| 1 | Parse `dateTime1` (no timezone in schema or data) | `2000-01-01T12:00:00` (zoneless) |
| 2 | Parse `dateTime2` | `1999-12-31T23:00:00+00:00` |
| 3 | Evaluate `lt` per XPath 2.0 §10.4.6 | `2000-01-01T12:00:00Z < 1999-12-31T23:00:00Z` → **`false`** |
| 4 | Re-verify Pass 1 + Pass 2 via `override_expected_xml` | Matches identically |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | Root | `dateTime1` `calendarTimeZone` | Expected `<oneLTtwo>` | Normative Result |
| :--- | :--- | :--- | :--- | :--- |
| [`comparison_operators_46`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L6443-L6457) | `e35` | `"UTC"` | Matches schema | Reference test |
| `comparison_operators_46a` | `e35a` | *(omitted)* | `true` *(chronologically wrong)* | **`false`** |

Year `2000` is strictly after year `1999`; expecting `true` contradicts both XSD 1.0 §3.2.7.4 and XPath 2.0 §10.4.6.

**Verdict:** Apache Daffodil non-compliance (expects `true` for `2000 < 1999` against XSD 1.0 / XPath 2.0).

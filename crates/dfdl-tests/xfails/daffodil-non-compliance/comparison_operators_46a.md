# `comparison_operators_46a` (`section23/dfdl_expressions/expressions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `comparison_operators_46a` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L6459-L6473) (lines 6459–6473) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L431-L439`](../../src/tdml/upstream_defects.rs#L431-L439) |
| XML Override (verified) | `<e35a><dateTime1>2000-01-01T12:00:00</dateTime1><dateTime2>1999-12-31T23:00:00+00:00</dateTime2><oneLTtwo>false</oneLTtwo></e35a>` |

## Upstream TDML Excerpt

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

**XSD 1.0 Part 2 §3.2.7.4** (`xs:dateTime` partial order) and **XPath 2.0 F&O §10.4.6**: comparing a zoneless `xs:dateTime` (`2000-01-01T12:00:00`) against a UTC-zoned `xs:dateTime` (`1999-12-31T23:00:00+00:00`) is indeterminate in XSD and resolves using the UTC implicit timezone in XPath 2.0: `2000-01-01T12:00:00Z < 1999-12-31T23:00:00Z` is **`false`**.

## 2. What Our Implementation Does Today

AI-DFDL evaluates `<oneLTtwo>false</oneLTtwo>` per XPath 2.0 §10.4.6 with the UTC implicit timezone. The corrected `override_expected_xml` is re-verified in round-trip by [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L547-L552).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Unlike the preceding `comparison_operators_46` (`e35`), which sets `dfdl:calendarTimeZone="UTC"`, `e35a` omits `calendarTimeZone`. Yet Daffodil expects `<oneLTtwo>true</oneLTtwo>`, which contradicts XSD 1.0 §3.2.7.4 and XPath 2.0 §10.4.6 (year 2000 is not earlier than year 1999).

**Verdict:** Apache Daffodil non-compliance (expects `true` for `2000 < 1999` against XSD 1.0 / XPath 2.0).

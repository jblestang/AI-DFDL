# `exactly_one_01` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `exactly_one_01` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L10998-L11014) (lines 10998–11014) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L475-L483`](../../src/tdml/upstream_defects.rs#L475-L483) |
| XML Override (verified) | `<exactly-one01><seq><item>1</item></seq><exactly-one>true</exactly-one></exactly-one01>` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="exactly_one_01" root="exactly-one01"
    model="XPathFunctions" description="Section 23 - Functions - fn:exactly-one - DFDL-23-123R">

    <tdml:document>
      <tdml:documentPart type="text">1</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <exactly-one01>
          <seq>
            <item>1</item>
          </seq>
          <exactly-one>1</exactly-one>
        </exactly-one01>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 §17.1** (`dfdl:inputValueCalc`) and **XSD 1.0 §3.2.2** (`xs:boolean`): the result of `dfdl:inputValueCalc` is coerced into the target element's declared XSD type. The canonical lexical representation of truthy `xs:boolean` is `true`.

## 2. What Our Implementation Does Today

AI-DFDL coerces the `Int(1)` result of `fn:exactly-one(...)` to `xs:boolean` (`true`) and emits `<exactly-one>true</exactly-one>`, re-verified in round-trip via [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L547-L552).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

In `Functions.tdml`, element `exactly-one` is explicitly declared `type="xs:boolean"`, and the TDML comment even states *"the function returns true"*. The expected infoset mistakenly wrote literal `1` instead of `true`.

**Verdict:** Confirmed upstream test defect (writes `1` instead of `true` for `xs:boolean`).

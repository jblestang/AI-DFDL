# `exactly_one_01` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `exactly_one_01` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L10998-L11014) (lines 10998–11014) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L4369-L4369) & [`exactly-one01`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L4963-L4976) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L475-L483`](../../src/tdml/upstream_defects.rs#L475-L483) |
| XML Override (verified) | `<exactly-one01><seq><item>1</item></seq><exactly-one>true</exactly-one></exactly-one01>` |

## Upstream TDML Excerpt

### Schema definition (`XPathFunctions` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 4369–4369 -->
    <dfdl:format ref="ex:GeneralFormat"/>

<!-- <xs:element name="exactly-one01"> lines 4963–4976 -->
    <xs:element name="exactly-one01">
      <xs:complexType>
        <xs:sequence dfdl:separator="|">
          <xs:element name="seq">
            <xs:complexType>
              <xs:sequence dfdl:separator=",">
                <xs:element name="item" type="xs:int" minOccurs="0" maxOccurs="3" dfdl:lengthKind="delimited"/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
          <xs:element name="exactly-one" type="xs:boolean" dfdl:inputValueCalc="{ fn:exactly-one(../ex:seq/ex:item) }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 10998–11014)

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

**OGF GFD.240 §17.1** (`dfdl:inputValueCalc`) and **XSD 1.0 §3.2.2** (`xs:boolean`): the result of `inputValueCalc` is coerced to the target element's declared XSD type. Canonical lexical `xs:boolean` is `true` / `false` (not `1` / `0`).

| Element | Declared Type | IVC Expression Result | Canonical Infoset Value |
| :--- | :--- | :--- | :--- |
| `exactly-one` | `xs:boolean` | `Int(1)` | **`true`** |

## 2. What Our Implementation Does Today

AI-DFDL coerces `Int(1)` to `Boolean(true)` and verifies `<exactly-one>true</exactly-one>` in round-trip via [`roundtrip.rs:L547-L552`](../../src/tdml/roundtrip.rs#L547-L552).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Evaluate `fn:exactly-one(../ex:seq/ex:item)` | `1` |
| 2 | Coerce to `xs:boolean` | `true` |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | TDML Schema / Comment | TDML `<tdml:infoset>` |
| :--- | :--- | :--- |
| `type` attribute | `xs:boolean` | `<exactly-one>1</exactly-one>` *(non-canonical)* |
| TDML comment | *"the function returns true"* | Contradicts literal `1` |

**Verdict:** Confirmed upstream test defect (writes `1` instead of `true` for `xs:boolean`).

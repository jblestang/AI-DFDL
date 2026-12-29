# `xPathFunc_round_15` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `xPathFunc_round_15` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L6339-L6353) (lines 6339–6353) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L4369-L4369) & [`round04`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L4611-L4618) |
| Classification | `UpstreamNegativeZeroRoundFixture` (Negative zero `-0.0` mandated by XPath 2.0) |
| AI-DFDL Registry | [`upstream_defects.rs:L1073-L1081`](../../src/tdml/upstream_defects.rs#L1073-L1081) |

## Upstream TDML Excerpt

### Schema definition (`XPathFunctions` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 4369–4369 -->
    <dfdl:format ref="ex:GeneralFormat"/>

<!-- <xs:element name="round04"> lines 4611–4618 -->
    <xs:element name="round04">
      <xs:complexType>
        <xs:sequence>
          <xs:element name="val" type="xs:string" dfdl:lengthKind="delimited"/>
          <xs:element xmlns:tst="http://www.w3.org/2005/xpath-functions" name="roundval" type="xs:double" dfdl:inputValueCalc="{ tst:round(xs:double(../ex:val)) }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 6339–6353)

```xml
  <tdml:parserTestCase name="xPathFunc_round_15" root="round04"
    model="XPathFunctions" description="Section 23.5.2 - Standard XPath Functions - round - DFDL-23-097R">

    <tdml:document>
      <tdml:documentPart type="text">-0.0</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <round04>
          <val>-0.0</val>
          <roundval>0.0</roundval>
        </round04>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XPath 2.0 / F&O §6.4.4 (`fn:round`)** mandates preserving the sign bit of IEEE 754 negative zero.

| Call | IEEE 754 / XPath 2.0 §6.4.4 | Upstream TDML Expected |
| :--- | :--- | :--- |
| `fn:round(-0.0)` | **`-0.0`** | `0.0` *(missing sign)* |

## 2. What Our Implementation Does Today

AI-DFDL implements `fn:round` in [`numeric.rs:L265-L285`](../../../dfdl-expression/src/functions/xpath/numeric.rs#L265-L285), returning `-0.0`. [`roundtrip.rs:L765`](../../src/tdml/roundtrip.rs#L765) relaxes only `-0.0` vs `0.0` equality on this field in Pass 1 and Pass 2.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Evaluate `fn:round(-0.0)` | `-0.0` (IEEE 754 negative zero) |
| 2 | Compare infoset with signed-zero tolerance | Pass 1 & Pass 2 match |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream Expectation | Normative XPath 2.0 §6.4.4 |
| :--- | :--- | :--- |
| Result of `fn:round(-0.0)` | `0.0` | **`-0.0`** |

**Minimal fix upstream:** expect `-0.0` in `<roundval>`.

**Verdict:** Confirmed upstream test defect (expects `0.0` instead of `-0.0` per XPath 2.0 §6.4.4).

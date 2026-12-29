# `xPathFunc_round_15` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `xPathFunc_round_15` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L6339-L6353) (lines 6339–6353) |
| Classification | `UpstreamNegativeZeroRoundFixture` (Negative zero `-0.0` mandated by XPath 2.0) |
| AI-DFDL Registry | [`upstream_defects.rs:L1073-L1081`](../../src/tdml/upstream_defects.rs#L1073-L1081) |

## Upstream TDML Excerpt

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

**XPath 2.0 / F&O §6.4.4 (`fn:round`)** explicitly mandates preserving the negative sign of IEEE 754 zero: `fn:round(-0.0)` **must** return **`-0.0`**.

## 2. What Our Implementation Does Today

AI-DFDL implements `fn:round` in [`crates/dfdl-expression/src/functions/xpath/numeric.rs`](../../../dfdl-expression/src/functions/xpath/numeric.rs#L265-L285), returning `-0.0` per XPath 2.0. The runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L765)) relaxes only `-0.0` vs `0.0` equality on this field in Pass 1 and Pass 2.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The upstream test expects unsigned `0.0` for `fn:round(-0.0)`, contradicting the normative IEEE 754 / XPath 2.0 §6.4.4 rule.

**Verdict:** Confirmed upstream test defect (expects `0.0` instead of `-0.0` per XPath 2.0 §6.4.4).

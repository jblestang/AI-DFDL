# `zoned_vpattern_05` (`section13/zoned/pv.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `zoned_vpattern_05` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/zoned/pv.tdml`](../../tests/daffodil/section13/zoned/pv.tdml#L390-L397) (lines 390–397) |
| Classification | `RequiresTwoPassRoundTrip` (One-pass round-trip mathematically impossible (twoPass required)) |
| AI-DFDL Registry | [`upstream_defects.rs:L942-L950`](../../src/tdml/upstream_defects.rs#L942-L950) |

## Upstream TDML Excerpt

```xml
  <parserTestCase name="zoned_vpattern_05" root="money2" model="zoned1">
    <document>99y</document>
    <infoset>
      <dfdlInfoset>
        <ex:money2>-9.99</ex:money2>
      </dfdlInfoset>
    </infoset>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.6** (`textNumberRep="zoned"`): pattern `0000000V00+` mandates **7 required leading integer `'0'` digits** before the virtual decimal point `V`, yielding a canonical unparse output (`000000999p`) wider than the short input `'99y'`.

## 2. What Our Implementation Does Today

AI-DFDL parses the input cleanly (Pass 1 matches) and unparses using the pattern's canonical width ([`crates/dfdl-unparser/src/element/text/mod.rs`](../../../dfdl-unparser/src/element/text/mod.rs#L116)). The runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L792)) downgrades `onePass` to `twoPass` and verifies infoset identity after re-parsing.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

A byte-identical `onePass` round-trip is mathematically impossible when the input (`'99y'`, 3 characters) is shorter than the fixed `'0'` count required by `0000000V00+`.

**Verdict:** Impossible `onePass` round-trip by construction (`twoPass` conforms to GFD.240 §13.6).

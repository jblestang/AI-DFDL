# `zoned_vpattern_04` (`section13/zoned/pv.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `zoned_vpattern_04` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/zoned/pv.tdml`](../../tests/daffodil/section13/zoned/pv.tdml#L381-L388) (lines 381–388) |
| Classification | `RequiresTwoPassRoundTrip` (One-pass round-trip mathematically impossible (twoPass required)) |
| AI-DFDL Registry | [`upstream_defects.rs:L931-L939`](../../src/tdml/upstream_defects.rs#L931-L939) |

## Upstream TDML Excerpt

```xml
  <parserTestCase name="zoned_vpattern_04" root="money" model="zoned1">
    <document>y99</document>
    <infoset>
      <dfdlInfoset>
        <ex:money>-9.99</ex:money>
      </dfdlInfoset>
    </infoset>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.6** (`textNumberRep="zoned"`): pattern `+0000000V00` mandates **7 required leading integer `'0'` digits** before the virtual decimal point `V`, yielding a canonical unparse output (`p000000999`) wider than the short input `'y99'`.

## 2. What Our Implementation Does Today

AI-DFDL parses the input cleanly (Pass 1 matches) and unparses using the pattern's canonical width ([`crates/dfdl-unparser/src/element/text/mod.rs`](../../../dfdl-unparser/src/element/text/mod.rs#L116)). The runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L792)) downgrades `onePass` to `twoPass` and verifies infoset identity after re-parsing.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

A byte-identical `onePass` round-trip is mathematically impossible when the input (`'y99'`, 3 characters) is shorter than the fixed `'0'` count required by `+0000000V00`.

**Verdict:** Impossible `onePass` round-trip by construction (`twoPass` conforms to GFD.240 §13.6).

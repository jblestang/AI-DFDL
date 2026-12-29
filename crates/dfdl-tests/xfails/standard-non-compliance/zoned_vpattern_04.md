# `zoned_vpattern_04` (`section13/zoned/pv.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `zoned_vpattern_04` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/zoned/pv.tdml`](../../tests/daffodil/section13/zoned/pv.tdml#L381-L388) (lines 381–388) |
| Schema | [`pv.tdml` (`dfdl:format`)](../../tests/daffodil/section13/zoned/pv.tdml#L320-L331) & [`money`](../../tests/daffodil/section13/zoned/pv.tdml#L333-L333) |
| Classification | `RequiresTwoPassRoundTrip` (One-pass round-trip mathematically impossible (twoPass required)) |
| AI-DFDL Registry | [`upstream_defects.rs:L931-L939`](../../src/tdml/upstream_defects.rs#L931-L939) |

## Upstream TDML Excerpt

### Schema definition (`zoned1` in `pv.tdml`)

```xml
<!-- <dfdl:format> lines 320–331 -->
    <dfdl:format
      ref="ex:GeneralFormat"
      representation="text"
      lengthKind="delimited"
      decimalSigned="yes"
      encoding="ISO-8859-1"
      textNumberCheckPolicy="lax"
      textNumberPadCharacter="0"
      textNumberJustification="right"
      textNumberRep="zoned"
      textZonedSignStyle="asciiStandard"
      lengthUnits="characters"/>

<!-- <xs:element name="money"> lines 333–333 -->
    <element name="money" type="xs:decimal" dfdl:textNumberPattern="+0000000V00"/>
```

### Test case (lines 381–388)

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

**OGF GFD.240 (DFDL 1.0) §13.6** (`textNumberRep="zoned"`): pattern `+0000000V00` mandates **7 required leading integer `'0'` digits** before the virtual decimal point `V` plus 2 fraction digits.

| Stage | Text Value | Length | Breakdown |
| :--- | :--- | ---: | :--- |
| Input | `y99` | 3 chars | Shorter than pattern's 7 mandatory `'0'` digits |
| Canonical unparse (`+0000000V00`) | `p000000999` | 10 chars | Sign + 7 integer digits + 2 fractional digits |

## 2. What Our Implementation Does Today

AI-DFDL parses `y99` cleanly (Pass 1) and unparses to canonical width via [`element/text/mod.rs:L116`](../../../dfdl-unparser/src/element/text/mod.rs#L116). [`roundtrip.rs:L792`](../../src/tdml/roundtrip.rs#L792) downgrades `onePass` to `twoPass`.

| Phase | Input / Output | Result |
| :--- | :--- | :--- |
| Pass 1 (parse) | `y99` | Matches expected infoset |
| Pass 1 (unparse) | `p000000999` | Canonical width required by `+0000000V00` |
| Pass 2 (re-parse) | `p000000999` | Identical infoset recovered |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Round-Trip Mode | Possible? | Reason |
| :--- | :--- | :--- |
| `onePass` (inherited) | **No** | Cannot shrink 7 mandatory `'0'` digits down to 3-char `y99` |
| `twoPass` | **Yes** | Canonical unparse re-parses to identical infoset |

**Minimal fix upstream:** add `roundTrip="twoPass"` on this test case.

**Verdict:** Impossible `onePass` round-trip by construction (`twoPass` conforms to GFD.240 §13.6).

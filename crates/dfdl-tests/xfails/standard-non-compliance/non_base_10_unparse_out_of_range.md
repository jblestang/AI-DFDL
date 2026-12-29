# `non_base_10_unparse_out_of_range` (`section13/text_number_props/TextStandardBase.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `non_base_10_unparse_out_of_range` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextStandardBase.tdml`](../../tests/daffodil/section13/text_number_props/TextStandardBase.tdml#L1288-L1297) (lines 1288–1297) |
| Classification | `UnparsableOutOfRangeFixture` (Unparser fixture intentionally outside XSD range) |
| AI-DFDL Registry | [`upstream_defects.rs:L1019-L1027`](../../src/tdml/upstream_defects.rs#L1019-L1027) |

## Upstream TDML Excerpt

```xml
  <tdml:unparserTestCase name="non_base_10_unparse_out_of_range" root="base16_byte" model="textStandardBase">
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <base16_byte>9223372036854775807</base16_byte>
      </tdml:dfdlInfoset>
    </tdml:infoset>
    <tdml:document>
      <tdml:documentPart type="text">7fffffffffffffff</tdml:documentPart>
    </tdml:document>
  </tdml:unparserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.6** (`textStandardBase="16"`): an `xs:byte` element has a normative domain of `[-128, 127]`. Serializing `i64::MAX` (`9223372036854775807`) as hexadecimal (`7fffffffffffffff`) cannot, by definition, re-parse as a valid `xs:byte`.

## 2. What Our Implementation Does Today

In Pass 1, AI-DFDL reproduces the expected hexadecimal output `'7fffffffffffffff'` bit-for-bit ([`crates/dfdl-unparser/src/element/text/mod.rs`](../../../dfdl-unparser/src/element/text/mod.rs#L804)). The runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L1028)) skips only the impossible re-parse step (`Pass 2`).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The test inherits `roundTrip="onePass"` while intentionally supplying `i64::MAX` for an `xs:byte` element to exercise non-base-10 hex unparsing.

**Verdict:** Intentionally out-of-range XSD fixture (Pass 1 conforms; Pass 2 is impossible by design).

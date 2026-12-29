# `pl_text_string_pl_txt_bytes` (`section12/lengthKind/PrefixedTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `pl_text_string_pl_txt_bytes` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L797-L810) (lines 797–810) |
| Classification | `RequiresTwoPassRoundTrip` (One-pass round-trip mathematically impossible (twoPass required)) |
| AI-DFDL Registry | [`upstream_defects.rs:L1008-L1016`](../../src/tdml/upstream_defects.rs#L1008-L1016) |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="pl_text_string_pl_txt_bytes"
    root="pl_text_string_pl_txt_bytes"
    model="lengthKindPrefixed-text.dfdl.xsd">
    <tdml:document>
      <tdml:documentPart type="text">002</tdml:documentPart>
      <tdml:documentPart type="text">06</tdml:documentPart>
      <tdml:documentPart type="text">ábcde</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <pl_text_string_pl_txt_bytes>ábcde</pl_text_string_pl_txt_bytes>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.2.1 / §13.6**: with `textNumberPadCharacter="%SP;"` and `textNumberPattern="#,##0.###"`, text numeric prefixes unparse with space padding rather than leading zeros.

## 2. What Our Implementation Does Today

AI-DFDL parses cleanly (Pass 1 matches) and unparses with the schema's space pad character (`'  16ábcde'`). The runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L792)) verifies round-trip equivalence in `twoPass` mode.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

This test inherits `onePass`, whereas sibling `pl_text_int_txt_bytes` (line 812) explicitly sets `roundTrip="twoPass"` for the exact same reason (`'00206ábcde'` vs `'  16ábcde'`).

**Verdict:** Incorrect `onePass` expectation (`twoPass` required as in sibling test).

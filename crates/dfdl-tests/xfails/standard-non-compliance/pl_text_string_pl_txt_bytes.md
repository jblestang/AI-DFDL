# `pl_text_string_pl_txt_bytes` (`section12/lengthKind/PrefixedTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `pl_text_string_pl_txt_bytes` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L797-L810) (lines 797–810) |
| Schema | [`PrefixedTests.tdml` (`dfdl:format`)](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L33-L41) & [`pl_text_string_pl_txt_bytes`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L187-L188) |
| Classification | `RequiresTwoPassRoundTrip` (One-pass round-trip mathematically impossible (twoPass required)) |
| AI-DFDL Registry | [`upstream_defects.rs:L1008-L1016`](../../src/tdml/upstream_defects.rs#L1008-L1016) |

## Upstream TDML Excerpt

### Schema definition (`lengthKindPrefixed-text.dfdl.xsd` in `PrefixedTests.tdml`)

```xml
<!-- <dfdl:format> lines 33–41 -->
    <dfdl:format ref="ex:GeneralFormat"
      representation="text"
      encoding="UTF-8"
      binaryDecimalVirtualPoint="2"
      nilKind="literalValue"
      nilValue="%WSP+;"
      textBooleanTrueRep="TRUE"
      textBooleanFalseRep="FALSE"
      prefixIncludesPrefixLength="no" />

<!-- <xs:element name="pl_text_string_pl_txt_bytes"> lines 187–188 -->
    <xs:element name="pl_text_string_pl_txt_bytes" type="xs:string" dfdl:lengthKind="prefixed"
      dfdl:prefixLengthType="ex:nByteTextInt" dfdl:lengthUnits="bytes" />
```

### Test case (lines 797–810)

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

**OGF GFD.240 (DFDL 1.0) §13.2.1 / §13.6**: `DFDLGeneralFormat` sets `textNumberPadCharacter="%SP;"` and `textNumberPattern="#,##0.###"`, so text numeric prefixes unparse with **space padding**, not zero padding.

| Component | Input Text | Canonical Unparse | Reason |
| :--- | :--- | :--- | :--- |
| Outer prefix | `"002"` | `"  16"` *(space-padded)* | `textNumberPadCharacter="%SP;"` |
| Inner prefix | `"06"` | `" 6"` *(space-padded)* | `textNumberPattern="#,##0.###"` |
| Payload | `"ábcde"` | `"ábcde"` (6 UTF-8 bytes: `á` = 2 B) | Identical |

## 2. What Our Implementation Does Today

AI-DFDL parses cleanly (Pass 1) and emits space-padded prefixes on unparse. [`roundtrip.rs:L792`](../../src/tdml/roundtrip.rs#L792) downgrades to `twoPass`.

| Phase | Wire | Result |
| :--- | :--- | :--- |
| Pass 1 (parse) | `002` + `06` + `ábcde` | `<pl_text_string_pl_txt_bytes>ábcde</pl_text_string_pl_txt_bytes>` |
| Pass 2 (`twoPass`) | Space-padded canonical output | Identical infoset recovered |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | `roundTrip` Attribute | Result |
| :--- | :--- | :--- |
| [`pl_text_int_txt_bytes`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L812-L824) | **`roundTrip="twoPass"`** | PASS |
| `pl_text_string_pl_txt_bytes` | *(inherits `onePass`)* | **Missing `twoPass` attribute** |

**Verdict:** Incorrect `onePass` expectation (`twoPass` required as in sibling test).

# `non_base_10_unparse_out_of_range` (`section13/text_number_props/TextStandardBase.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `non_base_10_unparse_out_of_range` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextStandardBase.tdml`](../../tests/daffodil/section13/text_number_props/TextStandardBase.tdml#L1288-L1297) (lines 1288–1297) |
| Schema | [`TextStandardBase.tdml` (`dfdl:format`)](../../tests/daffodil/section13/text_number_props/TextStandardBase.tdml#L33-L33) & [`base16_byte`](../../tests/daffodil/section13/text_number_props/TextStandardBase.tdml#L63-L63) |
| Classification | `UnparsableOutOfRangeFixture` (Unparser fixture intentionally outside XSD range) |
| AI-DFDL Registry | [`upstream_defects.rs:L1019-L1027`](../../src/tdml/upstream_defects.rs#L1019-L1027) |

## Upstream TDML Excerpt

### Schema definition (`textStandardBase` in `TextStandardBase.tdml`)

```xml
<!-- <dfdl:format> lines 33–33 -->
    <dfdl:format ref="ex:GeneralFormat" lengthKind="delimited" occursCountKind="implicit"/>

<!-- <xs:element name="base16_byte"> lines 63–63 -->
    <xs:element name="base16_byte" type="xs:byte" dfdl:textStandardBase="16" />
```

### Test case (lines 1288–1297)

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

**OGF GFD.240 (DFDL 1.0) §13.6** (`textStandardBase="16"`): `xs:byte` covers `[-128, 127]`. Value `9223372036854775807` (`i64::MAX`) formatted as hex `'7fffffffffffffff'` exceeds `xs:byte` by 56 bits and cannot re-parse as a valid `xs:byte`.

| Field | Declared Type | Input Infoset Value | Pass 1 Hex Output | Fits `xs:byte`? |
| :--- | :--- | :--- | :--- | :--- |
| `base16_byte` | `xs:byte` (`[-128, 127]`) | `9223372036854775807` (`i64::MAX`) | `7fffffffffffffff` | **No** |

## 2. What Our Implementation Does Today

AI-DFDL formats `'7fffffffffffffff'` bit-exactly in Pass 1 ([`element/text/mod.rs:L804`](../../../dfdl-unparser/src/element/text/mod.rs#L804)). [`roundtrip.rs:L1028`](../../src/tdml/roundtrip.rs#L1028) skips only the impossible Pass 2 re-parse.

| Phase | Action | Result |
| :--- | :--- | :--- |
| Pass 1 (unparse) | Formats `i64::MAX` in base 16 | **`7fffffffffffffff`** (bit-exact match) |
| Pass 2 (re-parse) | Would parse `7fffffffffffffff` into `xs:byte` | Skipped (`UnparsableOutOfRangeFixture`) |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Inherited Mode | Reality |
| :--- | :--- | :--- |
| `roundTrip` | `onePass` | Cannot re-parse `i64::MAX` as `xs:byte` |

**Minimal fix upstream:** set `roundTrip="none"` on this unparser test.

**Verdict:** Intentionally out-of-range XSD fixture (Pass 1 conforms; Pass 2 is impossible by design).

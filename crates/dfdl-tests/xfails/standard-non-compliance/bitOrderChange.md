# `bitOrderChange` (`section05/simple_types/BitOrder.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `bitOrderChange` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section05/simple_types/BitOrder.tdml`](../../tests/daffodil/section05/simple_types/BitOrder.tdml#L512-L529) (lines 512–529) |
| Schema | [`BitOrder.tdml` (`dfdl:format`)](../../tests/daffodil/section05/simple_types/BitOrder.tdml#L465-L467) & [`noBitOrder`](../../tests/daffodil/section05/simple_types/BitOrder.tdml#L469-L478) |
| Classification | `StaleExpectedInfoset` (Stale / inconsistent expected infoset) |
| AI-DFDL Registry | [`upstream_defects.rs:L409-L417`](../../src/tdml/upstream_defects.rs#L409-L417) |
| XML Override (verified) | `<noBitOrder><A>2</A><B>11</B><C>21</C><D>0</D></noBitOrder>` |

## Upstream TDML Excerpt

### Schema definition (`s6` in `BitOrder.tdml`)

```xml
<!-- <dfdl:format> lines 465–467 -->
    <dfdl:format ref="ex:GeneralFormat" representation="binary"
      lengthUnits="bits" lengthKind='explicit'
      alignmentUnits='bits' alignment='1' binaryNumberRep='binary'/>

<!-- <xs:element name="noBitOrder"> lines 469–478 -->
    <xs:element name="noBitOrder" dfdl:lengthKind='implicit'>
      <xs:complexType>
        <xs:sequence>
          <xs:element name="A" type="xs:unsignedInt" dfdl:length="3" />
          <xs:element name="B" type="xs:unsignedInt" dfdl:length="5" />
          <xs:element name="C" type="xs:unsignedInt" dfdl:length="6" />
          <xs:element name="D" type="xs:unsignedInt" dfdl:length="2" />
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 512–529)

```xml
 <tdml:parserTestCase name="bitOrderChange"
    root="noBitOrder" model="s6" description="Tests changing bitOrder when on a byte boundary.">
    <document xmlns="http://www.ibm.com/xmlns/dfdl/testData" bitOrder="LSBFirst">
      <documentPart type="bits" bitOrder="LSBFirst" >01001|011</documentPart>
      <documentPart type="bits" bitOrder="MSBFirst" >010101|00</documentPart>
    </document>
    <tdml:infoset>
      <tdml:dfdlInfoset xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns="http://example.com">
        <noBitOrder>
          <A>3</A>
          <B>9</B>
          <C>21</C>
          <D>0</D>
        </noBitOrder>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §11.1 / §12.1** & **TDML spec**: `@bitOrder` on `<tdml:document>` controls **only** how TDML packs `<tdml:documentPart>` into bytes. It **never** changes the schema's `dfdl:bitOrder` (`mostSignificantBitFirst` inherited from `GeneralFormat` in schema `s6`).

Input bytes: `01001\|011` (`0x4B`, LSBFirst part) + `010101\|00` (`0x54`, MSBFirst part)

| Field | Width | MSBF Bits (schema `s6`) | MSBF Value | Upstream Expected (LSBFirst) |
| :--- | ---: | :--- | ---: | ---: |
| `A` | 3 | `010` | **2** | 3 |
| `B` | 5 | `01011` | **11** | 9 |
| `C` | 6 | `010101` | **21** | 21 |
| `D` | 2 | `00` | **0** | 0 |

## 2. What Our Implementation Does Today

AI-DFDL decodes `noBitOrder` in `mostSignificantBitFirst` (per schema `s6`) and verifies `<noBitOrder><A>2</A><B>11</B><C>21</C><D>0</D></noBitOrder>` plus round-trip via [`roundtrip.rs:L547-L552`](../../src/tdml/roundtrip.rs#L547-L552).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Assemble TDML document bits/bytes | Uses TDML `@bitOrder` solely for fixture assembly |
| 2 | Parse with schema `s6` (`mostSignificantBitFirst`) | Extracts MSBF values shown above |
| 3 | Verify `override_expected_xml` + round-trip | Exact match |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream TDML Assumption (`DFDL-1001`) | Normative Rule |
| :--- | :--- | :--- |
| Source of parser `bitOrder` | `<tdml:document bitOrder="LSBFirst">` | Schema `dfdl:bitOrder` (`mostSignificantBitFirst`) |

**Minimal fix upstream:** declare `dfdl:bitOrder="leastSignificantBitFirst"` on schema `s6` (or update expected XML to MSBF values).

**Verdict:** Stale upstream expected infoset (`DFDL-1001`).

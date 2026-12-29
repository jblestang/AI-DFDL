# `alignmentOptionalElem03` (`section12/aligned_data/Aligned_Data.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `alignmentOptionalElem03` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml`](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L2527-L2540) (lines 2527–2540) |
| Schema | [`Aligned_Data.tdml` (`dfdl:format`)](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L61-L62) & [`e10b`](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L183-L213) |
| Classification | `UpstreamTypo` (Literal typo or truncated substring in upstream TDML expectation) |
| AI-DFDL Registry | [`upstream_defects.rs:L886-L894`](../../src/tdml/upstream_defects.rs#L886-L894) |
| Verified Substring | `Schema Definition Warning` |

## Upstream TDML Excerpt

### Schema definition (`alignmentSchema` in `Aligned_Data.tdml`)

```xml
<!-- <dfdl:format> lines 61–62 -->
    <dfdl:format ref="ex:GeneralFormat" representation="binary" encoding="utf-8" alignmentUnits="bits" alignment="4" leadingSkip="0"
      occursCountKind='parsed'/>

<!-- <xs:element name="e10b"> lines 183–213 -->
    <xs:element name="e10b">
      <xs:complexType>
        <xs:sequence>
          <xs:element name="varArr">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="e" type="xs:unsignedInt" dfdl:lengthKind="explicit" 
                  minOccurs="0" maxOccurs="5" dfdl:lengthUnits="bits" dfdl:length="8" dfdl:alignment="2"
                  dfdl:occursCountKind='implicit'/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
          <xs:element name="one" type="xs:unsignedInt" dfdl:lengthKind="explicit"
            minOccurs="0" maxOccurs="1" dfdl:lengthUnits="bits" dfdl:length="8" dfdl:alignment="1"
            dfdl:occursCountKind='implicit'/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
    
    <xs:element name="e10c">
      <xs:complexType>
        <xs:sequence>
          <xs:element name="one" type="xs:unsignedInt" dfdl:lengthKind="explicit"
            minOccurs="0" maxOccurs="1" dfdl:lengthUnits="bits" dfdl:length="8" dfdl:alignment="1"
            dfdl:occursCountKind='implicit'/>
          <xs:element name="two" type="xs:unsignedInt" dfdl:lengthKind="explicit"
            dfdl:length="8" dfdl:lengthUnits="bits" dfdl:alignment="2"/>
          <xs:element name="three" type="xs:unsignedInt" dfdl:lengthKind="explicit"
            dfdl:length="3" dfdl:lengthUnits="bits" dfdl:alignment="4"/>
        </xs:sequence>
<!-- truncated; full element spans lines 183–213 -->
```

### Test case (lines 2527–2540)

```xml
  <tdml:parserTestCase name="alignmentOptionalElem03" root="e10b"
    model="alignmentSchema" description="Section 12.1 Aligned Data - Avoid Ambiguity when parsing - DFDL-12-011R">

  <tdml:document>
    <tdml:documentPart type="bits">00001011 00000100 00001110 00001001 00001011 00001011</tdml:documentPart>
  </tdml:document>
  <tdml:infoset>
    <tdml:dfdlInfoset><e10b><varArr><e>11</e><e>4</e><e>14</e><e>9</e><e>11</e></varArr><one>11</one></e10b>
  </tdml:dfdlInfoset>
  </tdml:infoset>
  <tdml:warnings>
    <tdml:warning>Schema Definition Warning Palceholder</tdml:warning>
  </tdml:warnings>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.1**: aligning an optional element or variable-length array emits a *Schema Definition Warning*.

| Aspect | Expected by Spec | Upstream `<tdml:warning>` |
| :--- | :--- | :--- |
| Diagnostic | `Schema Definition Warning` | `Schema Definition Warning Palceholder` *(typo)* |

## 2. What Our Implementation Does Today

AI-DFDL parses the infoset cleanly and emits a `Schema Definition Warning`, verified by [`runner.rs:L384`](../../src/tdml/runner.rs#L384).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Compile optional/variable-array alignment | Emits `Schema Definition Warning` |
| 2 | Parse input | Matches expected infoset `<e10b>…</e10b>` |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Source | Text |
| :--- | :--- |
| English word | `Placeholder` |
| Upstream `<tdml:warning>` | **`Palceholder`** *(transposed `l`/`a`)* |

**Verdict:** Confirmed literal typo in upstream TDML expectation (`Palceholder`).

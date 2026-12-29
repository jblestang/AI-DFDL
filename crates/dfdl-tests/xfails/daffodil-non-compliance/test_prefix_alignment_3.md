# `test_prefix_alignment_3` (`section12/aligned_data/Aligned_Data.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `test_prefix_alignment_3` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml`](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L4464-L4484) (lines 4464–4484) |
| Schema | [`Aligned_Data.tdml` (`dfdl:format`)](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L753-L761) & [`prefixed_element_nested`](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L843-L873) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L1267-L1275`](../../src/tdml/upstream_defects.rs#L1267-L1275) |

## Upstream TDML Excerpt

### Schema definition (`s3` in `Aligned_Data.tdml`)

```xml
<!-- <dfdl:format> lines 753–761 -->
    <dfdl:format
        ref="ex:GeneralFormat"
        representation="text"
        lengthKind="delimited"
        separatorPosition="infix"
        lengthUnits="bytes"
        alignmentUnits="bytes"
        encoding="US-ASCII"
    />

<!-- <xs:element name="prefixed_element_nested"> lines 843–873 -->
    <xs:element name="prefixed_element_nested">
      <xs:complexType>
        <xs:sequence>
          <xs:element name="e1" dfdl:lengthKind="implicit"
                      dfdl:fillByte="E">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="c" type="xs:string"
                            dfdl:length="2"
                            dfdl:lengthKind="explicit"
                            dfdl:alignment="2"
                            dfdl:fillByte="C"/>
                <xs:element name="a" type="xs:string"
                            dfdl:lengthUnits="bits"
                            dfdl:prefixLengthType="ex:deep_prefixed_outer"
                            dfdl:prefixIncludesPrefixLength="no"
                            dfdl:lengthKind="prefixed"
                            dfdl:alignment="2"
                            dfdl:fillByte="A"/>
                <xs:element name="b" type="xs:string"
                            dfdl:length="2"
                            dfdl:lengthKind="explicit"
                            dfdl:alignment="2"
                            dfdl:fillByte="B"/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
<!-- truncated; full element spans lines 843–873 -->
```

### Test case (lines 4464–4484)

```xml
  <tdml:unparserTestCase name="test_prefix_alignment_3" root="prefixed_element_nested" model="s3" roundTrip="onePass">
    <tdml:document>cc16aabb</tdml:document>

    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:prefixed_element_nested xmlns:ex="http://example.com">
          <e1>
            <c>cc</c>
            <a>aa</a>
            <b>bb</b>
          </e1>
        </ex:prefixed_element_nested>
      </tdml:dfdlInfoset>
    </tdml:infoset>

    <tdml:errors>
      <tdml:error>Nested</tdml:error>
      <tdml:error>prefixed</tdml:error>
      <tdml:error>not supported</tdml:error>
    </tdml:errors>
  </tdml:unparserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.4** allows nested `dfdl:lengthKind="prefixed"` during both parsing and unparsing, applying alignment and framing to every prefix layer in order.

| Layer | Value | Wire Size | Notes |
| :--- | :--- | ---: | :--- |
| Outer prefix / literal | `'cc'` | 16 bits (2 B) | Leading framing before nested prefix |
| Inner `prefixType_bits` | `'2 '` | 16 bits (2 B) | **Omitted** in upstream stub document `'cc16aabb'` |
| Payload length + data | `'16aabb'` | 48 bits | Framed payload |
| **Total emitted** | **`'cc2 16aabb'`** | **80 bits** | Losslessly round-trips to expected infoset |

## 2. What Our Implementation Does Today

AI-DFDL implements nested prefix unparsing up to depth 8 in [`crates/dfdl-unparser/src/framing/prefix/mod.rs`](../../../dfdl-unparser/src/framing/prefix/mod.rs#L880).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Measure payload & inner prefix | Computes exact nested prefix values and alignment padding |
| 2 | Emit outer + inner prefixes + payload | Produces the full normatively framed bitstream above |
| 3 | Re-parse verification | Round-trips losslessly back to the exact expected `<tdml:infoset>` |

The TDML runner ([`upstream_defects.rs:L1267-L1275`](../../src/tdml/upstream_defects.rs#L1267-L1275)) strictly checks suite suffix `section12/aligned_data/Aligned_Data.tdml` and lossless round-trip verification so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil TDML Expectation | Normative GFD.240 §12.3.4 / AI-DFDL |
| :--- | :--- | :--- |
| Fixture document | Stub: `'cc16aabb'` (missing 2-byte `prefixType_bits`) | Full nested framing emitted normatively |
| Outcome | NYI error: *"Nested prefixed not supported"* | Unparse succeeds + lossless round-trip |

Update the upstream fixture document with the missing outer/inner prefix bytes and remove the NYI `<tdml:errors>` block.

**Verdict:** Apache Daffodil NYI stub (stub fixture omits nested prefix bytes).

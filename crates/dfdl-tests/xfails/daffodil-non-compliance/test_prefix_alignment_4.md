# `test_prefix_alignment_4` (`section12/aligned_data/Aligned_Data.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `test_prefix_alignment_4` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml`](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L4486-L4503) (lines 4486–4503) |
| Schema | [`Aligned_Data.tdml` (`dfdl:format`)](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L924-L931) & [`elem4`](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L1031-L1035) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L1276-L1284`](../../src/tdml/upstream_defects.rs#L1276-L1284) |

## Upstream TDML Excerpt

### Schema definition (`s5` in `Aligned_Data.tdml`)

```xml
<!-- <dfdl:format> lines 924–931 -->
  <dfdl:format
      ref="ex:GeneralFormat"
      representation="text"
      lengthKind="explicit"
      lengthUnits="bytes"
      alignmentUnits="bytes"
      encoding="US-ASCII"
  />

<!-- <xs:element name="elem4"> lines 1031–1035 -->
    <xs:element name="elem4" type="xs:int"
      dfdl:representation="binary" dfdl:lengthKind="prefixed"
      dfdl:prefixLengthType="ex:outerPrefixType"
      dfdl:prefixIncludesPrefixLength="no"
      dfdl:initiator="FOO:" dfdl:encoding="US-ASCII" />
```

### Test case (lines 4486–4503)

```xml
  <tdml:unparserTestCase name="test_prefix_alignment_4" root="elem4" model="s5" roundTrip="onePass">
    <tdml:document>
      <tdml:documentPart type="text">FOO:</tdml:documentPart>
      <tdml:documentPart type="byte">040000FFFF</tdml:documentPart>
    </tdml:document>

    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:elem4 xmlns:ex="http://example.com">65535</ex:elem4>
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
| Literal prefix | `'FOO:'` | 32 bits (4 B) | Framing literal |
| `outerPrefixType` | `0x00000004` | 32 bits (4 B) | **Omitted** in upstream stub document |
| Inner prefix + payload | `0x040000FFFF` (40 bits) | 40 bits | Framed payload |
| **Total emitted** | **`'FOO:' + 0x04000000040000FFFF`** | **104 bits** | Losslessly round-trips to expected infoset |

## 2. What Our Implementation Does Today

AI-DFDL implements nested prefix unparsing up to depth 8 in [`crates/dfdl-unparser/src/framing/prefix/mod.rs`](../../../dfdl-unparser/src/framing/prefix/mod.rs#L880).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Measure payload & inner prefix | Computes exact nested prefix values and alignment padding |
| 2 | Emit outer + inner prefixes + payload | Produces the full normatively framed bitstream above |
| 3 | Re-parse verification | Round-trips losslessly back to the exact expected `<tdml:infoset>` |

The TDML runner ([`upstream_defects.rs:L1276-L1284`](../../src/tdml/upstream_defects.rs#L1276-L1284)) strictly checks suite suffix `section12/aligned_data/Aligned_Data.tdml` and lossless round-trip verification so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil TDML Expectation | Normative GFD.240 §12.3.4 / AI-DFDL |
| :--- | :--- | :--- |
| Fixture document | Stub: `'FOO:' + 0x040000FFFF` (missing 4-byte `outerPrefixType`) | Full nested framing emitted normatively |
| Outcome | NYI error: *"Nested prefixed not supported"* | Unparse succeeds + lossless round-trip |

Update the upstream fixture document with the missing outer/inner prefix bytes and remove the NYI `<tdml:errors>` block.

**Verdict:** Apache Daffodil NYI stub (stub fixture omits nested prefix bytes).

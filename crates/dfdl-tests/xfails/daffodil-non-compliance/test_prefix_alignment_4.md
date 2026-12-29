# `test_prefix_alignment_4` (`section12/aligned_data/Aligned_Data.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `test_prefix_alignment_4` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml`](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L4486-L4503) (lines 4486–4503) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L1276-L1284`](../../src/tdml/upstream_defects.rs#L1276-L1284) |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §12.3.4** permits nested `dfdl:lengthKind="prefixed"` (a `prefixLengthType` may itself have a prefixed length), with framing and alignment applied to each prefix layer.

## 2. What Our Implementation Does Today

AI-DFDL supports nested prefix chains up to a bounded depth of 8 with cycle detection ([`crates/dfdl-unparser/src/framing/prefix/mod.rs`](../../../dfdl-unparser/src/framing/prefix/mod.rs#L880)). On unparse, AI-DFDL normatively emits `'FOO:' + 0x04000000040000FFFF` (104 bits, including the 4-byte `outerPrefixType` prefix `0x00000004`) and losslessly round-trips back to the expected infoset.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The upstream test expected Apache Daffodil's *NYI* error (*"Nested prefixed not supported"*), and its stub `<tdml:document>` deliberately omits the nested prefix bytes.

**Verdict:** Apache Daffodil NYI stub (stub fixture omits nested prefix bytes).

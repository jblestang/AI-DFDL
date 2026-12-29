# `test_prefix_alignment_3` (`section12/aligned_data/Aligned_Data.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `test_prefix_alignment_3` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml`](../../tests/daffodil/section12/aligned_data/Aligned_Data.tdml#L4464-L4484) (lines 4464–4484) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L1267-L1275`](../../src/tdml/upstream_defects.rs#L1267-L1275) |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §12.3.4** permits nested `dfdl:lengthKind="prefixed"` (a `prefixLengthType` may itself have a prefixed length), with framing and alignment applied to each prefix layer.

## 2. What Our Implementation Does Today

AI-DFDL supports nested prefix chains up to a bounded depth of 8 with cycle detection ([`crates/dfdl-unparser/src/framing/prefix/mod.rs`](../../../dfdl-unparser/src/framing/prefix/mod.rs#L880)). On unparse, AI-DFDL normatively emits `'cc2 16aabb'` (80 bits, including the 2-byte `prefixType_bits` inner prefix) and losslessly round-trips back to the expected infoset.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The upstream test expected Apache Daffodil's *NYI* error (*"Nested prefixed not supported"*), and its stub `<tdml:document>` deliberately omits the nested prefix bytes.

**Verdict:** Apache Daffodil NYI stub (stub fixture omits nested prefix bytes).

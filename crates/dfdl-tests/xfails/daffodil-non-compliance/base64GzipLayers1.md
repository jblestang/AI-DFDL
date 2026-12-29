# `base64GzipLayers1` (`layers/TestGzipFoldB64.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `base64GzipLayers1` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestGzipFoldB64.tdml`](../../tests/daffodil/layers/TestGzipFoldB64.tdml#L108-L157) (lines 108–157) |
| Classification | `NonDeterministicCodecOutput` (Non-deterministic DEFLATE compressed output (RFC 1951/1952)) |
| AI-DFDL Registry | [`upstream_defects.rs:L364-L372`](../../src/tdml/upstream_defects.rs#L364-L372) |

## Upstream TDML Excerpt

```xml
  <tdml:unparserTestCase name="base64GzipLayers1" root="file" model="exampleGzipLayer2.dfdl.xsd" roundTrip="true">
    <tdml:document>
      <!--
      This data is gzipped, then base64 encoded:

  last,first,middle,DOB
  smith,robert,brandon,1988-03-24
  johnson,john,henry,1986-01-23
  jones,arya,cat,1986-02-19

  We gzip that, and then we must prepend that with the length (as a binary 4-byte int) before we base64 encode.
    -->
      <tdml:documentPart type="text" replaceDFDLEntities="true"><![CDATA[AAAAcx+LCAAAAAAAAP8tyUEKgCAQheG94E1mIDWittG+M0xpaNQIo5tuX0Kb98P7LioVjiTf3sn7%CR;%LF;K8CyzlqVO9UIkrcgFTYh9pnBTOOInUPba3XmyOX7WiEGlqfxgJ1B6xpzKEDyEOxUf7JoJq1e/RI4%CR;%LF;wXIAAAA=--END--]]></tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:file>
          <gzLength>115</gzLength>
          <data>
            <contents>
              <header>
                <title>last</title>
                <title>first</title>
                <title>middle</title>
                <title>DOB</title>
              </header>
              <record>
                <item>smith</item>
                <item>robert</item>
                <item>brandon</item>
                <item>1988-03-24</item>
              </record>
              <record>
                <item>johnson</item>
                <item>john</item>
                <item>henry</item>
                <item>1986-01-23</item>
              </record>
              <record>
                <item>jones</item>
                <item>arya</item>
                <item>cat</item>
                <item>1986-02-19</item>
              </record>
            </contents>
```

> *Excerpt truncated at 45 lines — see the full block in [`crates/dfdl-tests/tests/daffodil/layers/TestGzipFoldB64.tdml`](../../tests/daffodil/layers/TestGzipFoldB64.tdml#L108-L157).*

## 1. Our Understanding of the Standard

**RFC 1951 (DEFLATE)** and **RFC 1952 (GZIP)** permit multiple valid compressed byte streams for the same uncompressed payload (depending on LZ77/Huffman heuristics and header fields). Bit-for-bit identity across distinct DEFLATE encoders is not required by the standard.

## 2. What Our Implementation Does Today

AI-DFDL uses its pure-Rust GZIP layer ([`crates/dfdl-layers/src/gzip.rs`](../../../dfdl-layers/src/gzip.rs)) backed by `miniz_oxide`. The runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L796) and [`roundtrip.rs`](../../src/tdml/roundtrip.rs#L1000)) verifies that decompressing the emitted stream reproduces the exact same infoset (`twoPass`).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The test unparses directly and compares the compressed bytes against OpenJDK's fixture byte-for-byte. Bytes emitted by `miniz_oxide` legitimately differ from OpenJDK's `java.util.zip.GZIPOutputStream` while remaining valid, lossless GZIP streams.

**Verdict:** OpenJDK `GZIPOutputStream` byte-identity assumption (DEFLATE is non-deterministic; `twoPass` passes).

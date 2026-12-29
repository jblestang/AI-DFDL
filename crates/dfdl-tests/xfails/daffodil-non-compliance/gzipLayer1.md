# `gzipLayer1` (`layers/TestGzipFoldB64.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `gzipLayer1` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestGzipFoldB64.tdml`](../../tests/daffodil/layers/TestGzipFoldB64.tdml#L24-L49) (lines 24–49) |
| Classification | `NonDeterministicCodecOutput` (Non-deterministic DEFLATE compressed output (RFC 1951/1952)) |
| AI-DFDL Registry | [`upstream_defects.rs:L920-L928`](../../src/tdml/upstream_defects.rs#L920-L928) |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="gzipLayer1" root="root" model="exampleGzipLayer.dfdl.xsd">
    <tdml:document>
      <tdml:documentPart type="byte"><![CDATA[
      000000D41F8B08000000000000FF4D904176C3200C44AF3207C8F33DBA6F0F40CCD8568391
      8B44D3DC3EC2C9A2EFB1013EF3357C6E6288F5DDCD61BA137BCA443FE0FC73F8967C5C4B75
      D6CC0C575C8984857714A93414ADEB848F25D800B794036045632A67C605E2B86B2F19553D
      805FBE889F2ECE70E2AA4DEA3AA2E3519EF065842E58D2AEDD02530F8DB640832A8F26F3B9
      4DF511CA712437BE27ADDE34F739F8598F20D7CD875566460BEBB4CB10CAD989C9846D684D
      F6A33CA2F9ED6CFEBF5DCC7168C4169ABDBEE46D139B9E8B9C8E093C010000616674657247
      7A6970]]>
      </tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:root>
          <len>212</len>
          <data>
            <contents>
              <text><![CDATA[This is just some made up text that is intended to be a few lines long. If this had been real text, it would not have been quite so boring to read. Use of famous quotes or song lyrics or anything like that introduces copyright notice issues, so it is easier to simply make up a few lines of pointless text like this.]]></text>
            </contents>
          </data>
          <after>afterGzip</after>
        </ex:root>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**RFC 1951 (DEFLATE)** and **RFC 1952 (GZIP)** permit multiple valid compressed byte streams for the same uncompressed payload (depending on LZ77/Huffman heuristics and header fields). Bit-for-bit identity across distinct DEFLATE encoders is not required by the standard.

## 2. What Our Implementation Does Today

AI-DFDL uses its pure-Rust GZIP layer ([`crates/dfdl-layers/src/gzip.rs`](../../../dfdl-layers/src/gzip.rs)) backed by `miniz_oxide`. The runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L796) and [`roundtrip.rs`](../../src/tdml/roundtrip.rs#L1000)) verifies that decompressing the emitted stream reproduces the exact same infoset (`twoPass`).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Pass 1 parsing succeeds verbatim; only re-compression on unparse differs byte-for-byte from OpenJDK's output. Bytes emitted by `miniz_oxide` legitimately differ from OpenJDK's `java.util.zip.GZIPOutputStream` while remaining valid, lossless GZIP streams.

**Verdict:** OpenJDK `GZIPOutputStream` byte-identity assumption (DEFLATE is non-deterministic; `twoPass` passes).

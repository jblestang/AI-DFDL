# `gzipLayer1` (`layers/TestGzipFoldB64.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `gzipLayer1` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestGzipFoldB64.tdml`](../../tests/daffodil/layers/TestGzipFoldB64.tdml#L24-L49) (lines 24–49) |
| Schema | [`exampleGzipLayer.dfdl.xsd` (`dfdl:format`)](../../tests/daffodil/layers/exampleGzipLayer.dfdl.xsd#L36-L36) & [`root`](../../tests/daffodil/layers/exampleGzipLayer.dfdl.xsd#L47-L77) |
| Classification | `NonDeterministicCodecOutput` (Non-deterministic DEFLATE compressed output (RFC 1951/1952)) |
| AI-DFDL Registry | [`upstream_defects.rs:L920-L928`](../../src/tdml/upstream_defects.rs#L920-L928) |

## Upstream TDML Excerpt

### Schema definition (`exampleGzipLayer.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 36–36 -->
      <dfdl:format ref="ex:GeneralFormat" />

<!-- <xs:element name="root"> lines 47–77 -->
  <element name="root">
    <complexType>
      <sequence>
        <!--
        TODO: When dfdl:lengthKind 'prefixed' is working again and fully supported, use that instead in this example.
        -->
        <element name="len" type="xs:int" dfdl:representation="binary"
                 dfdl:outputValueCalc='{ dfdl:contentLength(../data/contents, "bytes") }'/>

        <element name="data" dfdl:lengthKind="explicit" dfdl:length="{ ../len }">
          <complexType>
            <sequence>
              <element name="contents">
                <complexType>
                  <sequence dfdlx:layer="gz:gzip">
                    <annotation>
                      <documentation>
                        Level 9 (slowest) is used here only to improve the likelihood of
                        deterministic gzip output across different JVMs and zlib implementations
                        during testing. Real-world users should either omit this newVariableInstance
                        to use the default level (6) or choose a level appropriate for their needs.
                      </documentation>
                      <appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:newVariableInstance ref="gz:compressionLevel" defaultValue="9"/>
                      </appinfo>
                    </annotation>
                    <group ref="ex:compressedGroupContents"/>
                  </sequence>
                </complexType>
              </element>
<!-- truncated; full element spans lines 47–77 -->
```

### Test case (lines 24–49)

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

**RFC 1951 (DEFLATE)** and **RFC 1952 (GZIP)** define a decoding format, **not** a unique byte-level encoder output. Different LZ77/Huffman matchers and GZIP header bytes legitimately produce different valid compressed streams that decompress to the exact same payload.

| Encoder | Valid RFC 1951/1952? | Byte-Identical? | Decompresses to Same Payload? |
| :--- | :--- | :--- | :--- |
| OpenJDK `java.util.zip.GZIPOutputStream` | Yes | Reference fixture | **Yes** |
| Rust `miniz_oxide` (`dfdl-layers::gzip`) | Yes | **No** (expected) | **Yes** |

## 2. What Our Implementation Does Today

AI-DFDL uses its pure-Rust GZIP layer ([`crates/dfdl-layers/src/gzip.rs`](../../../dfdl-layers/src/gzip.rs)). The runner ([`roundtrip.rs:L796`](../../src/tdml/roundtrip.rs#L796) & [`L1000`](../../src/tdml/roundtrip.rs#L1000)) verifies lossless decompression.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Execution mode | Parser test with `roundTrip`: Pass 1 decompresses cleanly; re-compression diverges from OpenJDK bytes |
| 2 | Byte comparison vs JDK fixture | Differs (different valid DEFLATE bitstream) |
| 3 | `twoPass` re-parse verification | **Identical infoset recovered**; recorded as `xfailed` |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | OpenJDK-Pinned Fixture | RFC 1951/1952 / AI-DFDL |
| :--- | :--- | :--- |
| Round-trip invariant | Byte equality with `GZIPOutputStream` | **Semantic equality after decompression (`twoPass`)** |

Requiring byte-for-byte DEFLATE identity couples the test suite to one specific OpenJDK zlib build rather than RFC 1951/1952 or DFDL 1.0.

**Verdict:** OpenJDK `GZIPOutputStream` byte-identity assumption (DEFLATE is non-deterministic; `twoPass` passes).

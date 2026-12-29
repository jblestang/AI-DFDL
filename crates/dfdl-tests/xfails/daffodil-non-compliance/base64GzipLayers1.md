# `base64GzipLayers1` (`layers/TestGzipFoldB64.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `base64GzipLayers1` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestGzipFoldB64.tdml`](../../tests/daffodil/layers/TestGzipFoldB64.tdml#L108-L157) (lines 108–157) |
| Schema | [`exampleGzipLayer2.dfdl.xsd` (`dfdl:format`)](../../tests/daffodil/layers/exampleGzipLayer2.dfdl.xsd#L44-L47) & [`file`](../../tests/daffodil/layers/exampleGzipLayer2.dfdl.xsd#L63-L63) |
| Classification | `NonDeterministicCodecOutput` (Non-deterministic DEFLATE compressed output (RFC 1951/1952)) |
| AI-DFDL Registry | [`upstream_defects.rs:L364-L372`](../../src/tdml/upstream_defects.rs#L364-L372) |

## Upstream TDML Excerpt

### Schema definition (`exampleGzipLayer2.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 44–47 -->
        <dfdl:format
          ref="ex:GeneralFormat"
          lengthKind="delimited"
          outputNewLine="%CR;%LF;"/>

<!-- <xs:element name="file"> lines 63–63 -->
  <element name="file" type="ex:fileType" />
```

### Test case (lines 108–157)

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

**RFC 1951 (DEFLATE)** and **RFC 1952 (GZIP)** define a decoding format, **not** a unique byte-level encoder output. Different LZ77/Huffman matchers and GZIP header bytes legitimately produce different valid compressed streams that decompress to the exact same payload.

| Encoder | Valid RFC 1951/1952? | Byte-Identical? | Decompresses to Same Payload? |
| :--- | :--- | :--- | :--- |
| OpenJDK `java.util.zip.GZIPOutputStream` | Yes | Reference fixture | **Yes** |
| Rust `miniz_oxide` (`dfdl-layers::gzip`) | Yes | **No** (expected) | **Yes** |

## 2. What Our Implementation Does Today

AI-DFDL uses its pure-Rust GZIP layer ([`crates/dfdl-layers/src/gzip.rs`](../../../dfdl-layers/src/gzip.rs)). The runner ([`roundtrip.rs:L796`](../../src/tdml/roundtrip.rs#L796) & [`L1000`](../../src/tdml/roundtrip.rs#L1000)) verifies lossless decompression.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Execution mode | Unparser test: emits compressed GZIP + Base64 bytes directly and compares against OpenJDK bytes |
| 2 | Byte comparison vs JDK fixture | Differs (different valid DEFLATE bitstream) |
| 3 | `twoPass` re-parse verification | **Identical infoset recovered**; recorded as `xfailed` |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | OpenJDK-Pinned Fixture | RFC 1951/1952 / AI-DFDL |
| :--- | :--- | :--- |
| Round-trip invariant | Byte equality with `GZIPOutputStream` | **Semantic equality after decompression (`twoPass`)** |

Requiring byte-for-byte DEFLATE identity couples the test suite to one specific OpenJDK zlib build rather than RFC 1951/1952 or DFDL 1.0.

**Verdict:** OpenJDK `GZIPOutputStream` byte-identity assumption (DEFLATE is non-deterministic; `twoPass` passes).

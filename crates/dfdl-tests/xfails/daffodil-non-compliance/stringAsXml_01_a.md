# `stringAsXml_01_a` (`infoset/stringAsXML.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `stringAsXml_01_a` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/infoset/stringAsXML.tdml`](../../tests/daffodil/infoset/stringAsXML.tdml#L28-L37) (lines 28–37) |
| Schema | [`binMessage.dfdl.xsd` (`dfdl:format`)](../../tests/daffodil/infoset/stringAsXml/namespaced/xsd/binMessage.dfdl.xsd#L31-L33) & [`binMessage`](../../tests/daffodil/infoset/stringAsXml/namespaced/xsd/binMessage.dfdl.xsd#L51-L74) |
| Classification | `CustomSpiValidator` (Custom JVM validator SPI) |
| AI-DFDL Registry | [`upstream_defects.rs:L721-L729`](../../src/tdml/upstream_defects.rs#L721-L729) |

## Upstream TDML Excerpt

### Schema definition (`/org/apache/daffodil/infoset/stringAsXml/namespaced/xsd/binMessage.dfdl.xsd` in `binMessage.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 31–33 -->
      <dfdl:format ref="b:GeneralFormat"
        lengthKind="delimited"
        encoding="UTF-8"/>

<!-- <xs:element name="binMessage"> lines 51–74 -->
  <element name="binMessage" dfdl:terminator="%#r00;%#r0A;">
    <complexType>
      <sequence>
        <element name="record" maxOccurs="unbounded">
          <complexType>
            <sequence dfdl:separator="%NL;" dfdl:separatorPosition="postfix">
              <element name="id" type="xs:int" />
              <sequence dfdl:hiddenGroupRef="b:strLenHG" />
              <element name="xmlStr"
                dfdl:lengthKind="explicit" dfdl:length="{ ../strLen }"
                dfdlx:runtimeProperties="stringAsXml=true">
                <simpleType>
                  <restriction base="xs:string">
                    <maxLength value="0" />
                  </restriction>
                </simpleType>
              </element>
              <element name="priority" type="xs:int" />
            </sequence>
          </complexType>
        </element>
      </sequence>
    </complexType>
  </element>
```

### Test case (lines 28–37)

```xml
  <parserTestCase name="stringAsXml_01_a" root="binMessage"
                       model="/org/apache/daffodil/infoset/stringAsXml/namespaced/xsd/binMessage.dfdl.xsd"
                       validation="TestStringAsXmlValidator">
    <document>
      <documentPart type="file">stringAsXml/namespaced/binMessage_01.dat</documentPart>
    </document>
    <infoset>
      <dfdlInfoset type="file">stringAsXml/namespaced/binMessage_01.dat.xml</dfdlInfoset>
    </infoset>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

The TDML attribute `validation="TestStringAsXmlValidator"` invokes an external **Java validator SPI plugin** (`org.apache.daffodil.infoset.stringAsXml.TestStringAsXmlValidator`), outside DFDL/XSD and outside normative OGF GFD.240.

| Aspect | Source | Part of DFDL 1.0? |
| :--- | :--- | :--- |
| Well-formed XML payload inside `xs:string` | `stringAsXml` | **Yes** — strictly verified by AI-DFDL |
| `TestStringAsXmlValidator` plugin errors | JVM classpath class | **No** (external Java SPI) |

## 2. What Our Implementation Does Today

AI-DFDL parses and **strictly verifies** the full infoset including XML well-formedness via `dfdl_xml::validate_well_formed_xml_document` ([`crates/dfdl-xml/src/reader.rs`](../../../dfdl-xml/src/reader.rs#L1899)). Only the Java SPI error check is skipped in [`crates/dfdl-tests/src/tdml/runner.rs`](../../src/tdml/runner.rs#L508-L525).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Parse binary message + embedded XML | Succeeds cleanly |
| 2 | Verify infoset equality | **Strictly verified (PASS)** |
| 3 | `TestStringAsXmlValidator` hook | Marked `xfailed` (`CustomSpiValidator`) — JVM class absent in Rust |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil JVM Test | Pure-Rust AI-DFDL |
| :--- | :--- | :--- |
| Infoset correctness | Checked | **Strictly checked (identical)** |
| Custom validator plugin | Loads JVM `TestStringAsXmlValidator` | Not portable to `#![no_std]` Rust |

**Verdict:** Apache Daffodil JVM validator SPI (outside DFDL 1.0 scope; infoset strictly verified).

# `stringAsXml_01_a` (`infoset/stringAsXML.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `stringAsXml_01_a` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/infoset/stringAsXML.tdml`](../../tests/daffodil/infoset/stringAsXML.tdml#L28-L37) (lines 28–37) |
| Classification | `CustomSpiValidator` (Custom JVM validator SPI) |
| AI-DFDL Registry | [`upstream_defects.rs:L721-L729`](../../src/tdml/upstream_defects.rs#L721-L729) |

## Upstream TDML Excerpt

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

The setting `validation="TestStringAsXmlValidator"` invokes an external Apache Daffodil **Java validator SPI plugin** (`org.apache.daffodil.infoset.stringAsXml.TestStringAsXmlValidator`) outside the DFDL/XSD schema and outside normative OGF GFD.240.

## 2. What Our Implementation Does Today

AI-DFDL parses and **strictly verifies** the infoset (including XML well-formedness via `dfdl_xml::validate_well_formed_xml_document` in [`crates/dfdl-xml/src/reader.rs`](../../../dfdl-xml/src/reader.rs#L1899)). Only assertions on errors produced by the Java SPI plugin are bypassed by [`crates/dfdl-tests/src/tdml/runner.rs`](../../src/tdml/runner.rs#L508-L525) (`CustomSpiValidator`).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`stringAsXml_01_a` depends on a Java validator class compiled inside Daffodil's JVM test harness. The absence of that JVM plugin in Rust does not indicate a DFDL parsing defect.

**Verdict:** Apache Daffodil JVM validator SPI (outside DFDL 1.0 scope; infoset strictly verified).

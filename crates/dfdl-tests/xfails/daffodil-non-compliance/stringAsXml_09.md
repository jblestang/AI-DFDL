# `stringAsXml_09` (`infoset/stringAsXML.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `stringAsXml_09` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/infoset/stringAsXML.tdml`](../../tests/daffodil/infoset/stringAsXML.tdml#L62-L70) (lines 62–70) |
| Schema | [`binMessage.dfdl.xsd` (`dfdl:format`)](../../tests/daffodil/infoset/stringAsXml/namespaced/xsd/binMessage.dfdl.xsd#L31-L33) & [`binMessage`](../../tests/daffodil/infoset/stringAsXml/namespaced/xsd/binMessage.dfdl.xsd#L51-L74) |
| Classification | `ExpectedParseError` (Parse error (error class/message differs from upstream expectation)) |
| AI-DFDL Registry | [`upstream_defects.rs:L749-L757`](../../src/tdml/upstream_defects.rs#L749-L757) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `DOCTYPE is disallowed` |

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

### Test case (lines 62–70)

```xml
  <parserTestCase name="stringAsXml_09" root="binMessage"
                  model="/org/apache/daffodil/infoset/stringAsXml/namespaced/xsd/binMessage.dfdl.xsd">
    <document>
      <documentPart type="file">stringAsXml/namespaced/binMessage_08.dat</documentPart>
    </document>
    <errors>
      <error>Undeclared general entity "name"</error>
    </errors>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

**XML 1.0** syntactically allows internal DTD subsets (`<!DOCTYPE root [ <!ENTITY …> ]>`), but OWASP / anti-XXE hardening requires rejecting `<!DOCTYPE` declarations on untrusted embedded XML payloads.

| Payload Feature | Woodstox (Daffodil) | Hardened `dfdl-xml` (anti-XXE) |
| :--- | :--- | :--- |
| `<!DOCTYPE root [ <!ENTITY name "Entity"> ]>` | Accepted; fails later on undeclared entity | **Rejected immediately** (`DOCTYPE is disallowed`) |

## 2. What Our Implementation Does Today

AI-DFDL's Layer-0 XML validator ([`crates/dfdl-xml/src/reader.rs`](../../../dfdl-xml/src/reader.rs#L1854-L1858)) unconditionally forbids `<!DOCTYPE` declarations.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Parse `binMessage_08.dat` string payload | Reaches embedded XML containing `<!DOCTYPE root [...]>` |
| 2 | `dfdl_xml::validate_well_formed_xml_document` | Rejects with `DFDLErrorKind::Parse`: `DOCTYPE is disallowed` |

The TDML runner ([`upstream_defects.rs:L749-L757`](../../src/tdml/upstream_defects.rs#L749-L757)) strictly checks suite suffix `infoset/stringAsXML.tdml` and error kind `Some(DFDLErrorKind::Parse)`, exact diagnostic substring `DOCTYPE is disallowed` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream TDML Expectation | AI-DFDL Security Policy |
| :--- | :--- | :--- |
| Error class | `Parse Error` | `Parse Error` |
| Error text | Woodstox `Undeclared general entity "name"` | Anti-XXE `DOCTYPE is disallowed` |

Rejecting `<!DOCTYPE` upfront prevents XXE / billion-laughs classes of attack and is intentionally stricter than Woodstox.

**Verdict:** Daffodil/Woodstox DTD acceptance divergence vs intentional anti-XXE security rejection.

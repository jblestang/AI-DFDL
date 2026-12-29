# `stringAsXml_09` (`infoset/stringAsXML.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `stringAsXml_09` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/infoset/stringAsXML.tdml`](../../tests/daffodil/infoset/stringAsXML.tdml#L62-L70) (lines 62–70) |
| Classification | `ExpectedParseError` (Parse error (error class/message differs from upstream expectation)) |
| AI-DFDL Registry | [`upstream_defects.rs:L749-L757`](../../src/tdml/upstream_defects.rs#L749-L757) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `DOCTYPE is disallowed` |

## Upstream TDML Excerpt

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

**XML 1.0** syntactically permits an internal DTD subset, but OWASP / anti-XXE hardening guidelines (and modern security policy on untrusted XML payloads) require rejecting `<!DOCTYPE` declarations inside embedded XML documents.

## 2. What Our Implementation Does Today

The hardened Layer-0 XML reader ([`crates/dfdl-xml/src/reader.rs`](../../../dfdl-xml/src/reader.rs#L1854-L1858)) strictly prohibits all `<!DOCTYPE` declarations (anti-XXE). During `stringAsXml` parsing, `dfdl_xml::validate_well_formed_xml_document` therefore returns `DFDLErrorKind::Parse` with `DOCTYPE is disallowed`. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L749-L757)) strictly checks the suite suffix (`infoset/stringAsXML.tdml`), the error kind (`Some(DFDLErrorKind::Parse)`), and the exact diagnostic substring `DOCTYPE is disallowed` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`binMessage_08.dat` embeds `<!DOCTYPE root [ <!ENTITY name "Entity"> ]>` and expects Daffodil's Woodstox parser error *"Undeclared general entity \"name\""*, which only fires after accepting `<!DOCTYPE`. Our earlier anti-XXE rejection is an intentional, safer security decision.

**Verdict:** Daffodil/Woodstox DTD acceptance divergence vs intentional anti-XXE security rejection.

# `importWithOverlappingNSPrefixes2` (`section06/namespaces/multiFile.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `importWithOverlappingNSPrefixes2` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section06/namespaces/multiFile.tdml`](../../tests/daffodil/section06/namespaces/multiFile.tdml#L70-L79) (lines 70–79) |
| Classification | `UpstreamFixtureNamespaceMismatch` (Namespace URI mismatch in upstream fixture) |
| AI-DFDL Registry | [`upstream_defects.rs:L1041-L1049`](../../src/tdml/upstream_defects.rs#L1041-L1049) |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="importWithOverlappingNSPrefixes2" root="e1"
    model="test04sch1.dfdl.xsd"
    description="One schema imports another to get a named format from a different namespace. All the schemas use tns for their own (distinct) namespace.">
    <tdml:document><![CDATA[thisIsData]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <tns:e1>thisIsData</tns:e1>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**Namespaces in XML 1.0** and **DFDL 1.0 §4.1**: infoset QName identity is defined by the `(namespace_uri, local_name)` pair, not by the lexical prefix.

## 2. What Our Implementation Does Today

AI-DFDL parses `e1` with its true `targetNamespace` (`http://example.com`). In [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L752), only the root namespace URI check is relaxed for this fixture; all child elements and values are strictly verified.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`test04sch1.dfdl.xsd` declares `targetNamespace="http://example.com"` for `e1`, whereas `multiFile.tdml` binds `tns="http://www.example.org/example1/"` and expects `<tns:e1>`. This test passed upstream only when `checkNamespaces` was disabled.

**Verdict:** Namespace URI mismatch in upstream fixture.

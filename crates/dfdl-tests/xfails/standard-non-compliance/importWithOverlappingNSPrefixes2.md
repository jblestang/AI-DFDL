# `importWithOverlappingNSPrefixes2` (`section06/namespaces/multiFile.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `importWithOverlappingNSPrefixes2` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section06/namespaces/multiFile.tdml`](../../tests/daffodil/section06/namespaces/multiFile.tdml#L70-L79) (lines 70–79) |
| Schema | [`test04sch1.dfdl.xsd` (`dfdl:format`)](../../tests/daffodil/section06/namespaces/test04sch1.dfdl.xsd#L30-L30) & [`e1`](../../tests/daffodil/section06/namespaces/test04sch1.dfdl.xsd#L34-L34) |
| Classification | `UpstreamFixtureNamespaceMismatch` (Namespace URI mismatch in upstream fixture) |
| AI-DFDL Registry | [`upstream_defects.rs:L1041-L1049`](../../src/tdml/upstream_defects.rs#L1041-L1049) |

## Upstream TDML Excerpt

### Schema definition (`test04sch1.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 30–30 -->
      <dfdl:format ref="tns2:test04fmt1" />

<!-- <xs:element name="e1"> lines 34–34 -->
  <element name="e1" type="string" dfdl:lengthKind="delimited"/>
```

### Test case (lines 70–79)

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

**Namespaces in XML 1.0** & **DFDL 1.0 §4.1**: QName identity is `(namespace_uri, local_name)`, not prefix.

| Source | Prefix | Bound Namespace URI | Element |
| :--- | :--- | :--- | :--- |
| `test04sch1.dfdl.xsd` | `targetNamespace` | **`http://example.com`** | `e1` |
| `multiFile.tdml` infoset | `tns:` | **`http://www.example.org/example1/`** *(mismatch!)* | `<tns:e1>` |

## 2. What Our Implementation Does Today

AI-DFDL parses `e1` with its true `targetNamespace` (`http://example.com`). Only the root namespace URI check is relaxed in [`roundtrip.rs:L752`](../../src/tdml/roundtrip.rs#L752); all children and values remain strictly verified.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Parse input | Produces `{http://example.com}e1` |
| 2 | Compare against `{http://www.example.org/example1/}e1` | Root URI mismatch relaxed solely for this fixture |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream Behavior | Normative Behavior |
| :--- | :--- | :--- |
| Namespace check | Passed only with `checkNamespaces` off | Detects URI mismatch |

**Minimal fix upstream:** bind the infoset prefix to `http://example.com`.

**Verdict:** Namespace URI mismatch in upstream fixture.

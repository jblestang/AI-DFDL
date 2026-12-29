# `infosetFileMustNotHaveDocType` (`section00/general/disallowDocTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `infosetFileMustNotHaveDocType` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/disallowDocTypes.tdml`](../../tests/daffodil/section00/general/disallowDocTypes.tdml#L75-L81) (lines 75–81) |
| Schema | [`disallowDocTypes.tdml` (`dfdl:format`)](../../tests/daffodil/section00/general/disallowDocTypes.tdml#L32-L32) & [`root`](../../tests/daffodil/section00/general/disallowDocTypes.tdml#L33-L33) |
| Classification | `ExpectedInfosetXmlError` (Anti-XXE self-test without `<tdml:errors>` (Scala intercept)) |
| AI-DFDL Registry | [`upstream_defects.rs:L375-L383`](../../src/tdml/upstream_defects.rs#L375-L383) |
| Verified Substring | `DOCTYPE` |

## Upstream TDML Excerpt

### Schema definition (`s1` in `disallowDocTypes.tdml`)

```xml
<!-- <dfdl:format> lines 32–32 -->
    <dfdl:format ref="ex:GeneralFormat" lengthKind="delimited"/>

<!-- <xs:element name="root"> lines 33–33 -->
    <xs:element name="root" type="xs:string"/>
```

### Test case (lines 75–81)

```xml
  <tdml:parserTestCase name="infosetFileMustNotHaveDocType" root="root"
                       model="s1">
    <tdml:document/>
    <tdml:infoset>
      <tdml:dfdlInfoset type="file">hasDocType-infoset.xml</tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

Security test checking that TDML XML loading rejects `<!DOCTYPE` declarations (anti-XXE) inside external infoset files.

| Component | Declared in TDML? | Behavior |
| :--- | :--- | :--- |
| External infoset XML with `<!DOCTYPE` | Yes | Must be rejected by XML parser |
| `<tdml:errors>` block | **No (omitted)** | Scala driver wraps `runOneTest` in `intercept[TDMLException]` |

## 2. What Our Implementation Does Today

[`crates/dfdl-xml/src/reader.rs`](../../../dfdl-xml/src/reader.rs#L1854-L1858) rejects the `<!DOCTYPE` declaration immediately. [`roundtrip.rs:L729`](../../src/tdml/roundtrip.rs#L729) asserts the error message contains `DOCTYPE` before recording `xfailed`.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Parse test data | Parses cleanly |
| 2 | Parse external expected infoset XML | Rejected with `DOCTYPE is disallowed` |
| 3 | Match `ExpectedInfosetXmlError` | Verifies `DOCTYPE` substring; records `xfailed` |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Standalone TDML Semantics | Daffodil Scala Driver |
| :--- | :--- | :--- |
| Expected outcome | Missing `<tdml:errors>` ⇒ test fails | `intercept[TDMLException]` catches rejection |

**Minimal fix upstream:** declare an explicit `<tdml:errors>` or handle anti-XXE rejection in a dedicated runner self-test.

**Verdict:** Apache Daffodil Scala harness artifact (`intercept[TDMLException]` omitted from TDML).

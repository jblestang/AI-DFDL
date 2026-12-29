# `infosetFileMustNotHaveDocType` (`section00/general/disallowDocTypes.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `infosetFileMustNotHaveDocType` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/disallowDocTypes.tdml`](../../tests/daffodil/section00/general/disallowDocTypes.tdml#L75-L81) (lines 75–81) |
| Classification | `ExpectedInfosetXmlError` (Anti-XXE self-test without `<tdml:errors>` (Scala intercept)) |
| AI-DFDL Registry | [`upstream_defects.rs:L375-L383`](../../src/tdml/upstream_defects.rs#L375-L383) |
| Verified Substring | `DOCTYPE` |

## Upstream TDML Excerpt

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

Like `stringAsXml_09`, this test validates the anti-XXE policy prohibiting `<!DOCTYPE` inside external infoset XML files.

## 2. What Our Implementation Does Today

Our XML parser ([`crates/dfdl-xml/src/reader.rs`](../../../dfdl-xml/src/reader.rs#L1854-L1858)) properly rejects the `<!DOCTYPE` declaration. [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../src/tdml/roundtrip.rs#L729) explicitly verifies that the returned XML error contains `DOCTYPE`.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`disallowDocTypes.tdml` **omits `<tdml:errors>`**: it relies on Daffodil's Scala driver `TestDisallowDocTypes.scala` wrapping `runOneTest` in `intercept[TDMLException]`. Executed standalone under standard TDML semantics, the test artificially fails even though the expected rejection occurs.

**Verdict:** Apache Daffodil Scala harness artifact (`intercept[TDMLException]` omitted from TDML).

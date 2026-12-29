# `pl_complexContentLengthCharacters_utf8_1` (`section12/lengthKind/PrefixedTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `pl_complexContentLengthCharacters_utf8_1` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L2612-L2635) (lines 2612–2635) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L1244-L1252`](../../src/tdml/upstream_defects.rs#L1244-L1252) |
| XML Override (verified) | `<ex:root10 xmlns:ex="http://example.com"><s>ABC</s><e>3</e></ex:root10>` |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="pl_complexContentLengthCharacters_utf8_1"
                       model="lengthKindPrefixed-3"
                       root="root10">
    <tdml:document>
      <tdml:documentPart type="byte">00 00 00 03</tdml:documentPart>
      <tdml:documentPart type="text" encoding="utf-8">ABC</tdml:documentPart>
    </tdml:document>
    <!--
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:root10>
          <s>ABC</s>
          <e>3</e>
        </ex:root10>
      </tdml:dfdlInfoset>
    </tdml:infoset> -->
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
      <tdml:error>Unparsing</tdml:error>
      <tdml:error>dfdl:lengthKind='prefixed'</tdml:error>
      <tdml:error>dfdl:lengthUnits='characters'</tdml:error>
      <tdml:error>variable-width encoding</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.4** allows combining `dfdl:lengthKind="prefixed"` with `dfdl:lengthUnits="characters"` on a complex element in a variable-width encoding (UTF-8).

## 2. What Our Implementation Does Today

AI-DFDL implements UTF-8 character counting for complex prefixed lengths ([`crates/dfdl-parser/src/element/checks/prefix.rs`](../../../dfdl-parser/src/element/checks/prefix.rs#L502-L510)) and produces `<ex:root10 xmlns:ex="http://example.com"><s>ABC</s><e>3</e></ex:root10>`, verified against `override_expected_xml`.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`PrefixedTests.tdml:2612` expected Apache Daffodil's *NYI* SDE for this combination. Notably, the commented-out infoset in the TDML file matches AI-DFDL's conformant output **character for character**.

**Verdict:** Apache Daffodil NYI stub (AI-DFDL matches the commented-out conformant infoset).

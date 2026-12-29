# `pl_complexContentLengthCharacters_utf8_1` (`section12/lengthKind/PrefixedTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `pl_complexContentLengthCharacters_utf8_1` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L2612-L2635) (lines 2612–2635) |
| Schema | [`PrefixedTests.tdml` (`dfdl:format`)](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L2522-L2525) & [`root10`](../../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L2563-L2578) |
| Classification | `UpstreamDisabledPositive` (Disabled upstream positive test / Daffodil NYI stub) |
| AI-DFDL Registry | [`upstream_defects.rs:L1244-L1252`](../../src/tdml/upstream_defects.rs#L1244-L1252) |
| XML Override (verified) | `<ex:root10 xmlns:ex="http://example.com"><s>ABC</s><e>3</e></ex:root10>` |

## Upstream TDML Excerpt

### Schema definition (`lengthKindPrefixed-3` in `PrefixedTests.tdml`)

```xml
<!-- <dfdl:format> lines 2522–2525 -->
    <dfdl:format ref="ex:GeneralFormat"
                 representation="binary"
                 lengthKind="implicit"
                 prefixIncludesPrefixLength="no"/>

<!-- <xs:element name="root10"> lines 2563–2578 -->
    <xs:element name="root10" dfdl:lengthKind="prefixed"
                dfdl:prefixLengthType="ex:prefixType"
                dfdl:lengthUnits="characters"
                dfdl:encoding="utf-8">
      <xs:complexType>
        <xs:sequence>
          <xs:element name="s" type="xs:string"
                      dfdl:lengthKind="delimited"
                      dfdl:encoding="utf-8"/>
          <xs:element name="e" type="xs:int" dfdl:inputValueCalc='{ dfdl:contentLength(.., "bytes") }'>
          </xs:element>
        </xs:sequence>
      </xs:complexType>
    </xs:element>

  </tdml:defineSchema>
```

### Test case (lines 2612–2635)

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

**OGF GFD.240 (DFDL 1.0) §12.3.4** allows `dfdl:lengthKind="prefixed"` with `dfdl:lengthUnits="characters"` on complex elements in variable-width encodings (UTF-8). The prefix specifies the number of decoded **characters** (code points), not raw bytes.

| Component | Property / Rule | Size / Value | Notes |
| :--- | :--- | :--- | :--- |
| Length prefix | `prefixLengthType` | `3` characters | Governs bounded UTF-8 character count of complex body |
| Child `s` | `xs:string` | `"ABC"` (3 chars, 3 bytes in UTF-8) | Consumes all 3 character units of the prefix window |
| Child `e` | `xs:int` (expression/IVC) | `3` | Matches the character count |
| Expected infoset | Commented out in TDML | `<ex:root10 xmlns:ex="http://example.com"><s>ABC</s><e>3</e></ex:root10>` | Identical to AI-DFDL output |

## 2. What Our Implementation Does Today

AI-DFDL implements UTF-8 character-unit bounding for complex prefixed lengths in [`crates/dfdl-parser/src/element/checks/prefix.rs`](../../../dfdl-parser/src/element/checks/prefix.rs#L502-L510).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Reads prefix value (`3`) in `characters` | Computes exact byte span matching 3 UTF-8 characters |
| 2 | Parses complex body inside bounded slice | Emits `<s>ABC</s>` and `<e>3</e>` |
| 3 | Verifies `override_expected_xml` | Matches commented-out TDML infoset character for character |

The TDML runner ([`upstream_defects.rs:L1244-L1252`](../../src/tdml/upstream_defects.rs#L1244-L1252)) strictly checks suite suffix `section12/lengthKind/PrefixedTests.tdml` and verifies `override_expected_xml` verbatim so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil TDML Expectation | Normative GFD.240 §12.3.4 / AI-DFDL |
| :--- | :--- | :--- |
| Result | NYI `SchemaDefinition` error | Valid parse producing `<ex:root10><s>ABC</s><e>3</e></ex:root10>` |
| Clue in TDML | Conformant `<tdml:infoset>` already present in XML comments (`L2612+`) | Verified verbatim against `override_expected_xml` |

**Minimal fix upstream:** uncomment the `<tdml:infoset>` block and remove the NYI `<tdml:errors>` stub.

**Verdict:** Apache Daffodil NYI stub (AI-DFDL matches the commented-out conformant infoset).

# `indexOutOfBounds_01` (`section06/namespaces/namespaces.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `indexOutOfBounds_01` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml`](../../tests/daffodil/section06/namespaces/namespaces.tdml#L1261-L1273) (lines 1261–1273) |
| Schema | [`multi_base_09.dfdl.xsd` (`dfdl:format`)](../../tests/daffodil/section06/namespaces/multi_base_09.dfdl.xsd#L24-L24) & [`base4`](../../tests/daffodil/section06/namespaces/multi_base_09.dfdl.xsd#L57-L64) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L875-L883`](../../src/tdml/upstream_defects.rs#L875-L883) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `terminating delimiter does not have the same encoding as the content preceding it` |

## Upstream TDML Excerpt

### Schema definition (`multi_base_09.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 24–24 -->
      <dfdl:format ref="base:GeneralFormat" alignment="1" alignmentUnits="bytes" encoding="US-ASCII" ignoreCase="no" initiatedContent="no" initiator="" leadingSkip="0" lengthKind="delimited" representation="text" separator="" separatorPosition="infix" terminator="" textNumberRep="standard" textTrimKind="none" trailingSkip="0" utf16Width="fixed"/>

<!-- <xs:element name="base4"> lines 57–64 -->
  <xs:element name="base4">
    <xs:complexType>
      <xs:sequence>
        <xs:element dfdl:encoding="utf-8" dfdl:lengthKind="delimited" name="baseElem" type="xs:string"/>
        <xs:element dfdl:encoding="utf-16be" dfdl:lengthKind="delimited" name="baseElem2" type="xs:string"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
```

### Test case (lines 1261–1273)

```xml
   <tdml:parserTestCase name="indexOutOfBounds_01"
    root="base4" model="multi_base_09.dfdl.xsd" description="import a schema - DFDL-6-007R">
    <tdml:document>
      <tdml:documentPart type="byte">35 35</tdml:documentPart>              <!-- UTF-8 for "55," -->
      <tdml:documentPart type="byte">00 41 00 3A 00 6F 00 6E 00 65 00 3A 00 41</tdml:documentPart>  <!-- UTF-16BE for "A:one:A" -->
    </tdml:document>
    <tdml:errors>
    <tdml:error>Processing Error</tdml:error>
    <tdml:error>Not enough data</tdml:error>
    <tdml:error>6</tdml:error><!-- start location -->
    <tdml:error>A:one:A</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.1** requires compatible character encodings across delimited fields sharing a terminating delimiter. `multi_base_09.dfdl.xsd` (encoded in UTF-16BE) declares `base4` mixing `utf-8` (`baseElem`) and `utf-16be` (`baseElem2`) in the same delimited sequence.

| Element in `base4` | `dfdl:encoding` | `dfdl:lengthKind` | Conflict |
| :--- | :--- | :--- | :--- |
| `baseElem` | `utf-8` | `delimited` | Content is UTF-8 |
| `baseElem2` | `utf-16be` | `delimited` | **Incompatible delimiter encoding in same sequence** |

## 2. What Our Implementation Does Today

Schema lowering ([`dfdl-schema/src/compiler/lower/groups.rs:L2495-L2505`](../../../dfdl-schema/src/compiler/lower/groups.rs#L2495-L2505)) enforces §12.3.1 delimiter-encoding consistency.

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Load `multi_base_09.dfdl.xsd` (UTF-16BE) | Resolves `root="base4"` | Mixed `utf-8` / `utf-16be` detected |
| 2 | SDE emission | Raises `DFDLErrorKind::SchemaDefinition` | `terminating delimiter does not have the same encoding as the content preceding it` |

The TDML runner ([`upstream_defects.rs:L875-L883`](../../src/tdml/upstream_defects.rs#L875-L883)) strictly checks suite suffix `section06/namespaces/namespaces.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `terminating delimiter does not have the same encoding as the content preceding it` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | Schema & Root | Expected Outcome | Status |
| :--- | :--- | :--- | :--- |
| [`multi_encoding_04`](../../tests/daffodil/section06/namespaces/namespaces.tdml#L1222-L1232) | `multi_base_09.dfdl.xsd`, `root="base4"` | **SDE** | PASS |
| `indexOutOfBounds_01` | `multi_base_09.dfdl.xsd`, `root="base4"` | Parse error on `A:one:A` | **`root="base4"` copy-pasted by mistake** |

**Minimal fix upstream:** point `indexOutOfBounds_01` at the intended `A:…:A` delimited root element instead of `base4`.

**Verdict:** Confirmed upstream test defect (`root="base4"` copy-pasted by mistake).

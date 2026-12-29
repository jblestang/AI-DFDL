# `floatingYes` (`section00/general/tunables.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `floatingYes` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/tunables.tdml`](../../tests/daffodil/section00/general/tunables.tdml#L661-L675) (lines 661–675) |
| Schema | [`tunables.tdml` (`dfdl:format`)](../../tests/daffodil/section00/general/tunables.tdml#L646-L650) & [`root`](../../tests/daffodil/section00/general/tunables.tdml#L652-L658) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L1233-L1241`](../../src/tdml/upstream_defects.rs#L1233-L1241) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `Optional or array floating elements must have dfdl:occursCountKind='parsed'` |

## Upstream TDML Excerpt

### Schema definition (`floatingYes` in `tunables.tdml`)

```xml
<!-- <dfdl:format> lines 646–650 -->
    <dfdl:format lengthKind="implicit" leadingSkip="0" sequenceKind="ordered" representation="text"
      trailingSkip="0" encoding="US-ASCII" alignment="1" alignmentUnits="bytes" initiator=""
      terminator="" separator="" ignoreCase="no" occursCountKind="implicit" lengthUnits="bytes"
      initiatedContent="no" textPadKind="none" truncateSpecifiedLengthString="no" textTrimKind="none"
      escapeSchemeRef="" encodingErrorPolicy="replace" textBidi="no" floating="yes"/>

<!-- <xs:element name="root"> lines 652–658 -->
		<xs:element name="root">
			<xs:complexType>
				<xs:sequence>
					<xs:element name="char" type="xs:string" maxOccurs="unbounded" dfdl:lengthKind="explicit" dfdl:length="1" />
				</xs:sequence>
			</xs:complexType>
		</xs:element>
```

### Test case (lines 661–675)

```xml
	<tdml:parserTestCase
		name="floatingYes" root="root"
		model="floatingYes" description="Tunables - maxOccursBounds"
		config="cfg_requireFloatingPropertyFalse">

		<tdml:document>
			<tdml:documentPart type="text">1234</tdml:documentPart>
		</tdml:document>

    <tdml:errors>
      <tdml:error>floating='yes'</tdml:error>
      <tdml:error>is not supported</tdml:error>
    </tdml:errors>

  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §14.4** (`dfdl:floating="yes"`) allows an element to occur out of sequence order. Because its position is not fixed, any **optional or array** floating element must declare `dfdl:occursCountKind="parsed"`.

| Property on Floating Element | Declared Value | GFD.240 §14.4 Requirement | Status |
| :--- | :--- | :--- | :--- |
| `dfdl:floating` | `"yes"` | Allowed in unordered/floating sequences | OK |
| `maxOccurs` | `"unbounded"` | Triggers array rule | Array |
| `dfdl:occursCountKind` | `"implicit"` *(inherited)* | Must be `"parsed"` | **Violation** |

## 2. What Our Implementation Does Today

AI-DFDL implements `floating="yes"` and validates §14.4 during group lowering in [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../../dfdl-schema/src/compiler/lower/groups.rs#L1950-L1960).

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Group lowering | Inspects floating element's cardinality & `occursCountKind` | Sees `maxOccurs="unbounded"` + `occursCountKind="implicit"` |
| 2 | SDE emission | Returns `DFDLErrorKind::SchemaDefinition` | *"Optional or array floating elements must have dfdl:occursCountKind='parsed'"* |
| 3 | Strict note | Under `TDML_STRICT_PROPS=1` | Fails even earlier on missing `dfdl:bitOrder` (see `STRICT_PROPERTIES_NON_COMPLIANCE.md`) |

The TDML runner ([`upstream_defects.rs:L1233-L1241`](../../src/tdml/upstream_defects.rs#L1233-L1241)) strictly checks suite suffix `section00/general/tunables.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `Optional or array floating elements must have dfdl:occursCountKind='parsed'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil TDML Expectation | Normative GFD.240 §14.4 / AI-DFDL |
| :--- | :--- | :--- |
| Error class | `SchemaDefinition` (NYI) | `SchemaDefinition` (normative §14.4) |
| Error text | *"floating='yes' is not supported"* | *"Optional or array floating elements must have dfdl:occursCountKind='parsed'"* |
| Resolution | Update TDML `<tdml:error>` | Test already verifies SDE; only Daffodil's NYI message is obsolete |

**Verdict:** Apache Daffodil NYI stub (AI-DFDL implements §14.4 and emits normative SDE).

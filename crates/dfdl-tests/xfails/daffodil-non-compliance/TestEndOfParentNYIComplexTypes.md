# `TestEndOfParentNYIComplexTypes` (`section12/lengthKind/EndOfParentTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `TestEndOfParentNYIComplexTypes` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/EndOfParentTests.tdml`](../../tests/daffodil/section12/lengthKind/EndOfParentTests.tdml#L72-L83) (lines 72–83) |
| Schema | [`EndOfParentTests.tdml` (`dfdl:format`)](../../tests/daffodil/section12/lengthKind/EndOfParentTests.tdml#L28-L33) & [`parentCT`](../../tests/daffodil/section12/lengthKind/EndOfParentTests.tdml#L39-L69) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L1129-L1137`](../../src/tdml/upstream_defects.rs#L1129-L1137) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `endOfParent` |

## Upstream TDML Excerpt

### Schema definition (`endOfParent-Embedded.dfdl.xsd` in `EndOfParentTests.tdml`)

```xml
<!-- <dfdl:format> lines 28–33 -->
    <dfdl:format ref="ex:GeneralFormat" lengthKind="delimited"
			separator="" leadingSkip='0' encoding="US-ASCII" ignoreCase='no'
			initiator="" terminator="" initiatedContent="no" textNumberRep="standard"
			separatorSuppressionPolicy="anyEmpty" separatorPosition="infix"
			documentFinalTerminatorCanBeMissing='yes' byteOrder="bigEndian"
			binaryNumberRep='binary' />

<!-- <xs:element name="parentCT"> lines 39–69 -->
		<xs:element name="parentCT" dfdl:representation="text"
			dfdl:initiator="{{" dfdl:terminator="}">
			<xs:complexType>
				<xs:sequence dfdl:separator="," dfdl:separatorPosition="infix">
					<xs:element name="child" maxOccurs="unbounded"
						dfdl:lengthKind="endOfParent" dfdl:representation="text"
						dfdl:occursCountKind="parsed">
						<xs:complexType>
							<xs:sequence>
								<xs:element name="X" type="xs:integer"
									dfdl:initiator="X" dfdl:terminator="." />
								<xs:element name="Y" type="xs:integer"
									dfdl:initiator="Y" dfdl:terminator="." />
							</xs:sequence>
						</xs:complexType>
					</xs:element>
				</xs:sequence>
			</xs:complexType>
		</xs:element>

		<xs:element name="parentST" dfdl:representation="text"
			dfdl:initiator="{{" dfdl:terminator="}">
			<xs:complexType>
				<xs:sequence dfdl:separator="," dfdl:separatorPosition="infix">
					<xs:element name="child" type="xs:string" maxOccurs="unbounded"
						dfdl:lengthKind="endOfParent" dfdl:representation="text"
						dfdl:occursCountKind="parsed" />
				</xs:sequence>
			</xs:complexType>
		</xs:element>
<!-- truncated; full element spans lines 39–69 -->
```

### Test case (lines 72–83)

```xml
	<tdml:parserTestCase name="TestEndOfParentNYIComplexTypes"
		root="parentCT" model="endOfParent-Embedded.dfdl.xsd" description="lengthKind is endOfParent">
		<tdml:document><![CDATA[{X1.Y1.,X2.Y2.,X3.Y3.}]]></tdml:document>
		<tdml:errors>
			<tdml:error>Schema Definition Error</tdml:error>
			<tdml:error>not</tdml:error>
			<tdml:error>implemented</tdml:error>
			<tdml:error>endOfParent</tdml:error>
			<tdml:error>complex</tdml:error>
			<tdml:error>type</tdml:error>
		</tdml:errors>
	</tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.7** (`dfdl:lengthKind="endOfParent"`) specifies that an element using `lengthKind="endOfParent"` takes its length from the remaining content of its enclosing parent. Normatively, `endOfParent` is **forbidden** on array elements (`maxOccurs="unbounded"` / `> 1`) and inside parents whose `lengthKind` is `delimited`.

| Schema Component | Declared Value | GFD.240 §12.3.7 Constraint | Status |
| :--- | :--- | :--- | :--- |
| Parent `parentCT` | `dfdl:lengthKind="delimited"`, `initiator="{"` `terminator="}`"` | Parent must have deterministic/bounded length (not `delimited`) | **Violation** |
| Child `child` (complex element (`<X>` + `<Y>`)) | `maxOccurs="unbounded"`, `occursCountKind="parsed"`, `lengthKind="endOfParent"` | `endOfParent` disallowed on arrays | **Violation** |
| Sequence | `dfdl:separator=","`, `separatorPosition="infix"` | Ambiguous with unbounded `endOfParent` children | **Violation** |

## 2. What Our Implementation Does Today

AI-DFDL implements `lengthKind="endOfParent"` and validates GFD.240 §12.3.7 in [`crates/dfdl-hir/src/ir/validation.rs`](../../../dfdl-hir/src/ir/validation.rs#L574-L650).

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | HIR validation | `validate_end_of_parent_constraints` inspects `child` | Detects `maxOccurs="unbounded"` array with `lengthKind="endOfParent"` |
| 2 | SDE emission | Returns `DFDLErrorKind::SchemaDefinition` | Emits normative §12.3.7 SDE containing `endOfParent` |
| 3 | Parsing | Never reached | Rejected cleanly at schema compile time |

The TDML runner ([`upstream_defects.rs:L1129-L1137`](../../src/tdml/upstream_defects.rs#L1129-L1137)) strictly checks suite suffix `section12/lengthKind/EndOfParentTests.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `endOfParent` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil TDML Expectation | Normative GFD.240 §12.3.7 / AI-DFDL |
| :--- | :--- | :--- |
| Error class | `SchemaDefinition` (NYI stub) | `SchemaDefinition` (normative rule) |
| Error text | *"not implemented"* | `lengthKind='endOfParent' cannot be used on array element 'child' (GFD.240 §12.3.7)` |
| Root cause | Feature unimplemented in Daffodil | Feature implemented; schema rejected for real spec violation |

No schema change is needed for the negative outcome — only the upstream `<tdml:error>` expectation must replace Daffodil's NYI stub wording with the normative §12.3.7 error.

**Verdict:** Apache Daffodil NYI stub (AI-DFDL enforces normative GFD.240 §12.3.7 SDE).

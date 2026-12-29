# `TestEndOfParentNYIComplexTypes` (`section12/lengthKind/EndOfParentTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `TestEndOfParentNYIComplexTypes` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/EndOfParentTests.tdml`](../../tests/daffodil/section12/lengthKind/EndOfParentTests.tdml#L72-L83) (lines 72–83) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L1129-L1137`](../../src/tdml/upstream_defects.rs#L1129-L1137) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `endOfParent` |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §12.3.7** (`dfdl:lengthKind="endOfParent"`) forbids using `endOfParent` on an array element (`maxOccurs="unbounded"` / array) or inside a parent element whose `lengthKind` is `delimited`.

## 2. What Our Implementation Does Today

AI-DFDL implements `lengthKind="endOfParent"` and enforces the normative GFD.240 §12.3.7 constraints in [`crates/dfdl-hir/src/ir/validation.rs`](../../../dfdl-hir/src/ir/validation.rs#L574-L650). Compilation rejects this schema with `DFDLErrorKind::SchemaDefinition` citing §12.3.7 rather than a *"not implemented"* stub message. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L1129-L1137)) strictly checks the suite suffix (`section12/lengthKind/EndOfParentTests.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `endOfParent` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

The upstream test expected Apache Daffodil's *NYI* stub message (*"not implemented"*). Because AI-DFDL implements the feature, it raises the real normative GFD.240 §12.3.7 SDE instead.

**Verdict:** Apache Daffodil NYI stub (AI-DFDL enforces normative GFD.240 §12.3.7 SDE).

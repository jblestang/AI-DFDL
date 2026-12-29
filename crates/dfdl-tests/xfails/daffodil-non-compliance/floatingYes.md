# `floatingYes` (`section00/general/tunables.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `floatingYes` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/tunables.tdml`](../../tests/daffodil/section00/general/tunables.tdml#L661-L675) (lines 661–675) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L1233-L1241`](../../src/tdml/upstream_defects.rs#L1233-L1241) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `Optional or array floating elements must have dfdl:occursCountKind='parsed'` |

## Upstream TDML Excerpt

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

**OGF GFD.240 (DFDL 1.0) §14.4** (`dfdl:floating="yes"`) requires every optional or array floating element (`maxOccurs > 1` or `unbounded`) to declare `dfdl:occursCountKind="parsed"`.

## 2. What Our Implementation Does Today

AI-DFDL implements `floating="yes"` and enforces the normative constraint in [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../../dfdl-schema/src/compiler/lower/groups.rs#L1950-L1960), raising `DFDLErrorKind::SchemaDefinition`: *"Optional or array floating elements must have dfdl:occursCountKind='parsed'"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L1233-L1241)) strictly checks the suite suffix (`section00/general/tunables.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `Optional or array floating elements must have dfdl:occursCountKind='parsed'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`tunables.tdml::floatingYes` declares `floating="yes"`, `maxOccurs="unbounded"`, and `occursCountKind="implicit"` while expecting Apache Daffodil's NYI message (*"floating='yes' is not supported"*). AI-DFDL emits the real normative §14.4 SDE instead.

**Verdict:** Apache Daffodil NYI stub (AI-DFDL implements §14.4 and emits normative SDE).

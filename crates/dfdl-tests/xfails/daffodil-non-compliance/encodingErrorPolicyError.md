# `encodingErrorPolicyError` (`section00/general/tunables.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `encodingErrorPolicyError` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/tunables.tdml`](../../tests/daffodil/section00/general/tunables.tdml#L695-L723) (lines 695–723) |
| Classification | `InvalidExpectedInfoset` (Invalid expected infoset contradicting the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L1149-L1157`](../../src/tdml/upstream_defects.rs#L1149-L1157) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Left over data. Consumed 32 bit(s) with 8 bit(s) remaining` |

## Upstream TDML Excerpt

```xml
	<tdml:parserTestCase
		name="encodingErrorPolicyError" root="root"
		model="encodingErrorPolicyError" description="Tunables - maxOccursBounds"
		config="cfg_requireEncodingErrorPolicyPropertyFalse">

		<tdml:document>
			<tdml:documentPart type="text">1234</tdml:documentPart>
			<tdml:documentPart type="byte">80</tdml:documentPart> <!-- invalid in US-ASCII -->
		</tdml:document>

    <tdml:warnings>
      <tdml:warning>dfdl:encodingErrorPolicy="error"</tdml:warning>
      <tdml:warning>is not yet implemented</tdml:warning>
      <tdml:warning>'replace' value will be used</tdml:warning>
    </tdml:warnings>

		<tdml:infoset>
			<tdml:dfdlInfoset>
        <ex:root>
          <ex:char>1</ex:char>
          <ex:char>2</ex:char>
          <ex:char>3</ex:char>
          <ex:char>4</ex:char>
          <ex:char>&#xFFFD;</ex:char> <!-- unicode replacement character -->
        </ex:root>
      </tdml:dfdlInfoset>
    </tdml:infoset>

  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §11.1** (`dfdl:encodingErrorPolicy="error"`) requires any invalid byte sequence in the active encoding (here `0x80` in strict `US-ASCII`) to raise a *Processing Error*, **not** silently substitute `U+FFFD`.

## 2. What Our Implementation Does Today

AI-DFDL strictly implements `encodingErrorPolicy="error"` ([`crates/dfdl-parser/src/element/occurrence/complex.rs`](../../../dfdl-parser/src/element/occurrence/complex.rs#L250-L258) and [`crates/dfdl-hir/src/properties/resolution/framing.rs`](../../../dfdl-hir/src/properties/resolution/framing.rs#L398-L403)). The unbounded array stops before `0x80`, raising `DFDLErrorKind::Parse`: *"Left over data. Consumed 32 bit(s) with 8 bit(s) remaining"*. The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L1149-L1157)) strictly checks the suite suffix (`section00/general/tunables.tdml`), the error kind (`Some(DFDLErrorKind::Parse)`), and the exact diagnostic substring `Left over data. Consumed 32 bit(s) with 8 bit(s) remaining` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`tunables.tdml:684` expects both a Daffodil-specific unimplemented-feature warning (*"encodingErrorPolicy='error' is not yet implemented, replace value will be used"*) and a `U+FFFD` replacement character. AI-DFDL implements normative §11.1 and rejects invalid byte `0x80`.

**Verdict:** Apache Daffodil NYI fallback (AI-DFDL enforces normative GFD.240 §11.1).

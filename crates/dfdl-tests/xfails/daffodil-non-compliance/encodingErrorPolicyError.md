# `encodingErrorPolicyError` (`section00/general/tunables.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `encodingErrorPolicyError` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/tunables.tdml`](../../tests/daffodil/section00/general/tunables.tdml#L695-L723) (lines 695–723) |
| Schema | [`tunables.tdml` (`dfdl:format`)](../../tests/daffodil/section00/general/tunables.tdml#L680-L684) & [`root`](../../tests/daffodil/section00/general/tunables.tdml#L686-L692) |
| Classification | `InvalidExpectedInfoset` (Invalid expected infoset contradicting the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L1149-L1157`](../../src/tdml/upstream_defects.rs#L1149-L1157) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Left over data. Consumed 32 bit(s) with 8 bit(s) remaining` |

## Upstream TDML Excerpt

### Schema definition (`encodingErrorPolicyError` in `tunables.tdml`)

```xml
<!-- <dfdl:format> lines 680–684 -->
    <dfdl:format lengthKind="implicit" leadingSkip="0" sequenceKind="ordered" representation="text"
      trailingSkip="0" encoding="US-ASCII" alignment="1" alignmentUnits="bytes" initiator=""
      terminator="" separator="" ignoreCase="no" occursCountKind="implicit" lengthUnits="bytes"
      initiatedContent="no" textPadKind="none" truncateSpecifiedLengthString="no" textTrimKind="none"
      escapeSchemeRef="" encodingErrorPolicy="error" textBidi="no" fillByte="%NUL;" />

<!-- <xs:element name="root"> lines 686–692 -->
		<xs:element name="root">
			<xs:complexType>
				<xs:sequence>
					<xs:element name="char" type="xs:string" maxOccurs="unbounded" dfdl:lengthKind="explicit" dfdl:length="1" />
				</xs:sequence>
			</xs:complexType>
		</xs:element>
```

### Test case (lines 695–723)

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

**OGF GFD.240 (DFDL 1.0) §11.1** (`dfdl:encodingErrorPolicy="error"`) mandates that any byte sequence invalid in the declared encoding (`US-ASCII`, valid bytes `0x00..=0x7F`) must trigger a ***Processing Error*** — never a silent replacement with Unicode `U+FFFD`.

| Byte Offset | Hex Value | Bit Range | Valid `US-ASCII`? | Normative §11.1 Action |
| :--- | :--- | :--- | :--- | :--- |
| Bytes `0..4` | 4 ASCII chars (`< 0x80`) | Bits `0..32` | Yes | Parse 4 `char` occurrences |
| Byte `4` | `0x80` (MSB `1`) | Bits `32..40` | **No** (`> 0x7F`) | Raise `Processing Error`; stop unbounded array |
| EOF check | 8 bits remaining | Bits `32..40` | Unconsumed | Fail with `Left over data` (32 consumed / 8 remaining) |

## 2. What Our Implementation Does Today

AI-DFDL enforces `encodingErrorPolicy="error"` strictly during character decoding ([`crates/dfdl-hir/src/properties/resolution/framing.rs`](../../../dfdl-hir/src/properties/resolution/framing.rs#L398-L403) and [`crates/dfdl-parser/src/element/occurrence/complex.rs`](../../../dfdl-parser/src/element/occurrence/complex.rs#L250-L258)).

| Step | Cursor | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | `0 → 32` | Parses 4 valid 1-byte `US-ASCII` `char` elements | 4 occurrences committed |
| 2 | `32 → 32` | Speculative 5th `char` reads `0x80` | `encodingErrorPolicy='error'` rejects invalid byte; PoU rolls back to bit `32` |
| 3 | `32 / 40` | `check_eof_leftover` runs at document end | `DFDLErrorKind::Parse`: `Left over data. Consumed 32 bit(s) with 8 bit(s) remaining` |

The TDML runner ([`upstream_defects.rs:L1149-L1157`](../../src/tdml/upstream_defects.rs#L1149-L1157)) strictly checks suite suffix `section00/general/tunables.tdml` and error kind `Some(DFDLErrorKind::Parse)`, exact diagnostic substring `Left over data. Consumed 32 bit(s) with 8 bit(s) remaining` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil TDML Expectation | Normative GFD.240 §11.1 / AI-DFDL |
| :--- | :--- | :--- |
| Warning | `encodingErrorPolicy='error' is not yet implemented, replace value will be used` | None (implemented normatively) |
| 5th char (`0x80`) | Silently decoded as `U+FFFD` | Rejected as Processing Error |
| Outcome | Infoset with `&#xFFFD;` | `Parse Error` (32 bits consumed, 8 remaining) |

Note: Under `TDML_STRICT_PROPS=1`, this schema fails even earlier on missing `dfdl:bitOrder` (§10).

**Verdict:** Apache Daffodil NYI fallback (AI-DFDL enforces normative GFD.240 §11.1).

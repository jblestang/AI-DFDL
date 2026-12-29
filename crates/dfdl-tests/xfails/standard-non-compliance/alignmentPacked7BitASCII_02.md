# `alignmentPacked7BitASCII_02` (`section11/content_framing_properties/ContentFramingProps.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `alignmentPacked7BitASCII_02` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml`](../../tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml#L737-L747) (lines 737–747) |
| Schema | [`ContentFramingProps.tdml` (`packed7BitASCII`)](../../tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml#L262-L267) & [`e7`](../../tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml#L336-L337) |
| Classification | `TruncatedTestInput` (Truncated test input or missing required final terminator) |
| AI-DFDL Registry | [`upstream_defects.rs:L353-L361`](../../src/tdml/upstream_defects.rs#L353-L361) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Consumed 13 bit(s)` |

## Upstream TDML Excerpt

### Schema definition (`packed7BitASCII`, lines 262–267 & 336–337)

```xml
  <tdml:defineSchema name="packed7BitASCII">

    <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
    <dfdl:format ref="ex:GeneralFormat" encoding="X-DFDL-US-ASCII-7-BIT-PACKED"
      lengthUnits="characters" bitOrder="leastSignificantBitFirst" byteOrder="littleEndian" />
    ...
    <xs:element name="e7" type="xs:string" dfdl:lengthKind="delimited"
      dfdl:terminator="" dfdl:alignmentUnits="bits" dfdl:alignment="6" dfdl:leadingSkip="5"/>
```

### Test case (lines 737–747)

```xml
  <tdml:parserTestCase name="alignmentPacked7BitASCII_02" root="e7"
    model="packed7BitASCII" roundTrip="true">
    <tdml:document bitOrder="LSBFirst">
      <tdml:documentPart type="bits" byteOrder="RTL">  0110010 0110100 01010</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <e7>42</e7>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

### 1.1 Role of `" "` (space characters) in `<tdml:documentPart type="bits">`

In TDML `type="bits"` parts ([`crates/dfdl-tests/src/tdml/document.rs`](../../src/tdml/document.rs#L510-L526)), **whitespace (`' '`, tabs, newlines) and `'|'` are strictly visual group separators** — they are stripped before packing bits into the stream.

In `"  0110010 0110100 01010"`:
- The **two leading spaces** (`"  "`) carry **0 bits** (they do **not** represent ASCII space `0x20` or padding bits).
- The **two inter-group spaces** carry **0 bits** (they only separate the three binary groups for readability).

### 1.2 Exact bit breakdown supplied by the TDML document (`LSBFirst` + `byteOrder="RTL"`)

With `bitOrder="LSBFirst"` and `byteOrder="RTL"`, the concatenated bit string is written like a binary number (most significant bit on the left) and consumed **right-to-left (least significant bit first)** ([`document.rs:L515-L525`](../../src/tdml/document.rs#L515-L525)):

| Written Group (L→R) | Length | Stream Bit Positions (R→L) | Meaning |
| :--- | ---: | :--- | :--- |
| `01010` *(rightmost)* | **5 bits** | Bits `0..5` | Intended prefix / skip bits |
| `0110100` *(middle)* | **7 bits** | Bits `5..12` | `0x34` = ASCII `'4'` (expected 1st char) |
| `0110010` *(leftmost)* | **7 bits** | Bits `12..19` | `0x32` = ASCII `'2'` (expected 2nd char) |
| **Total supplied** | **19 bits** | Bits `0..19` | `5 + 7 + 7 = 19` bits |

### 1.3 DFDL 1.0 §9.2 / §12.1 framing component & length breakdown for `e7`

| Component | Schema Property | Calculation | Required Bits | Cursor Position |
| :--- | :--- | :--- | ---: | :--- |
| `LeadingSkip` | `dfdl:leadingSkip="5"`, `alignmentUnits="bits"` | Skip 5 bits unconditionally | **5 bits** | `0 → 5` |
| `AlignmentFill` | `dfdl:alignment="6"`, `alignmentUnits="bits"` | Next multiple of `6` ≥ `5` is `6` ⇒ `6 - 5 = 1` | **1 bit** | `5 → 6` |
| `Initiator` | *(empty)* | — | **0 bits** | `6 → 6` |
| `SimpleContent` | `encoding="X-DFDL-US-ASCII-7-BIT-PACKED"` (7 bits/char), expected `"42"` | `2 chars × 7 bits/char` | **14 bits** | `6 → 20` |
| `Terminator` | `dfdl:terminator=""` | — | **0 bits** | `20 → 20` |
| `TrailingSkip` | *(default `0`)* | — | **0 bits** | `20 → 20` |
| **Total required** | | `5 + 1 + 14` | **20 bits** | **`0 → 20`** |

*(Note: Per GFD.240 §12.1, `LeadingSkip` always runs **before** `AlignmentFill`, so after skipping 5 bits the cursor is at bit `5`, which is **not** a multiple of `6` — 1 extra alignment fill bit is mandatory to reach bit `6`.)*

## 2. What Our Implementation Does Today

1. Left framing is executed by [`apply_term_left_framing`](../../../dfdl-parser/src/lib.rs#L2091-L2097) → [`apply_left_framing_plan_at`](../../../dfdl-kernel/src/shared/framing.rs#L192-L214), applying `leading_skip_bits = 5` followed by `alignment_bits = 6` (`+1` fill bit).
2. Delimited sub-byte text decoding reads fixed 7-bit units ([`crates/dfdl-parser/src/delimiters/scanning.rs`](../../../dfdl-parser/src/delimiters/scanning.rs#L285)).
3. Full-input consumption is enforced by [`check_eof_leftover`](../../../dfdl-parser/src/lib.rs#L482-L496).

Step-by-step trace on the **19-bit** fixture (`0110010 0110100 01010`, consumed right-to-left):

| Step | Bits Consumed | Cursor | Data | Result |
| :--- | ---: | :--- | :--- | :--- |
| `LeadingSkip` | 5 | `0 → 5` | `01010` | Skipped as specified |
| `AlignmentFill` | 1 | `5 → 6` | `0` *(LSB of `0110100` = `'4'`)* | Consumes the first bit of `'4'`, shifting the entire payload left by 1 bit |
| 1st 7-bit char | 7 | `6 → 13` | `0` *(LSB of `'2'`)* + `011010` *(upper 6 bits of `'4'`)* = `0011010` (`0x1A`) | Decoded as 1 complete character (corrupted) |
| 2nd 7-bit char | 0 | `13` | `011001` *(only 6 bits left)* | `6 < 7`: cannot form a second 7-bit character; delimited scan stops |
| EOF check | — | `13 / 19` | **6 leftover bits** | Fails with `DFDLErrorKind::Parse`: `Consumed 13 bit(s)` with 6 bit(s) remaining |

The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L353-L361)) strictly checks the suite suffix (`section11/content_framing_properties/ContentFramingProps.tdml`), the error kind (`Some(DFDLErrorKind::Parse)`), and the exact diagnostic substring `Consumed 13 bit(s)` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

Compare `alignmentPacked7BitASCII_02` (`e7`) side-by-side with its **passing** sibling test **`alignmentPacked7BitASCII_04`** (`e9`, [`ContentFramingProps.tdml:L342-L343`](../../tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml#L342-L343) & [`L775-L785`](../../tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml#L775-L785)):

| Test | Root | `leadingSkip` | `alignment` | `AlignmentFill` | Required Prefix Bits | Payload `"42"` / `"24"` | Total Required | Fixture Bits (spaces stripped) | Total Supplied | Outcome |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | :--- | ---: | :--- |
| `alignmentPacked7BitASCII_04` | `e9` | 1 | 2 | `2 - 1 = 1` | **2 bits** | 14 bits | **16 bits** | `0110100 0110010 11` (`11` = 2 prefix bits) | **16 bits** | **PASS** |
| `alignmentPacked7BitASCII_02` | `e7` | 5 | 6 | `6 - 5 = 1` | **6 bits** | 14 bits | **20 bits** | `  0110010 0110100 01010` (`01010` = 5 prefix bits) | **19 bits** | **Truncated (-1 bit)** |

The fixture author provided only the **5** `leadingSkip` bits (`01010`) and forgot the **1** `AlignmentFill` bit required to advance from bit `5` to the `alignment="6"` boundary (unlike `alignmentPacked7BitASCII_04`, which correctly includes both the 1 skip bit and the 1 fill bit as `11`). A minimal corrected fixture supplies **6 prefix bits + 14 payload bits = 20 bits**, e.g.:

```xml
<tdml:documentPart type="bits" byteOrder="RTL">0110010 0110100 001010</tdml:documentPart>
```

**Verdict:** Truncated upstream input fixture — 19 bits supplied (spaces carry 0 bits) vs 20 bits required (`5` `LeadingSkip` + `1` `AlignmentFill` + `14` payload).

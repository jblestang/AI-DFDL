# `delims_ignorecase_02` (`section12/delimiter_properties/DelimiterProperties.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `delims_ignorecase_02` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml`](../../tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml#L864-L875) (lines 864–875) |
| Schema | [`DelimiterProperties.tdml` (`dfdl:format`)](../../tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml#L824-L824) & [`e2`](../../tests/daffodil/section12/delimiter_properties/DelimiterProperties.tdml#L836-L846) |
| Classification | `RequiresTwoPassRoundTrip` (One-pass round-trip mathematically impossible (twoPass required)) |
| AI-DFDL Registry | [`upstream_defects.rs:L964-L972`](../../src/tdml/upstream_defects.rs#L964-L972) |

## Upstream TDML Excerpt

### Schema definition (`ignoreCase` in `DelimiterProperties.tdml`)

```xml
<!-- <dfdl:format> lines 824–824 -->
    <dfdl:format separatorPosition="infix" ref="ex:GeneralFormat" ignoreCase="yes" />

<!-- <xs:element name="e2"> lines 836–846 -->
    <xs:element name="e2" dfdl:initiator="II" dfdl:terminator="TT">
      <xs:complexType>
        <xs:sequence dfdl:separator="SS" dfdl:initiator="XX" dfdl:terminator="YY" dfdl:ignoreCase="no">
          <xs:element name="s1" type="xs:string"
            dfdl:initiator="AA" dfdl:lengthKind="delimited"
            dfdl:occursCountKind="parsed" maxOccurs="unbounded" />
        </xs:sequence>
      </xs:complexType>
    </xs:element>

  </tdml:defineSchema>
```

### Test case (lines 864–875)

```xml
  <tdml:parserTestCase name="delims_ignorecase_02" root="e2"
    model="ignoreCase" description="delimiters with ignore case">
    <tdml:document><![CDATA[iiXXaa1ssaa2SSaa3ssaa4YYtt]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <e2> 
          <s1>1ssaa2</s1>
          <s1>3ssaa4</s1>
        </e2>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3** (`dfdl:ignoreCase="yes"`): case-insensitive matching applies on **parse** only. On **unparse**, the processor must emit the **canonical literal delimiters** declared in the schema.

| Delimiter Role | Input (lowercase) | Schema Literal (uppercase) |
| :--- | :--- | :--- |
| Initiators / Terminators / Separators | `ii`, `xx`, `aa`, `ss`, `yy`, `tt` | **`II`, `XX`, `AA`, `SS`, `YY`, `TT`** |

## 2. What Our Implementation Does Today

AI-DFDL accepts lowercase delimiters on parse and emits canonical uppercase literals on unparse. [`roundtrip.rs:L792`](../../src/tdml/roundtrip.rs#L792) runs `twoPass` verification.

| Phase | Wire Delimiters | Result |
| :--- | :--- | :--- |
| Pass 1 (parse) | lowercase (`ii…tt`) | Matches expected infoset |
| Pass 1 (unparse) | uppercase (`II…TT`) | Canonical schema literals per §12.3 |
| Pass 2 (re-parse) | uppercase (`II…TT`) | Identical infoset recovered |

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Round-Trip Mode | Possible? | Reason |
| :--- | :--- | :--- |
| `onePass` (`roundTrip="true"`) | **No** | Canonical unparse cannot remember input casing |
| `twoPass` | **Yes** | Passes cleanly |

**Minimal fix upstream:** set `roundTrip="twoPass"`.

**Verdict:** Impossible `onePass` round-trip (`twoPass` required by GFD.240 §12.3).

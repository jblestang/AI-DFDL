# `infnanCaseInsensitive` (`section13/text_number_props/TextNumberProps.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `infnanCaseInsensitive` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml`](../../tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L4050-L4068) (lines 4050–4068) |
| Schema | [`TextNumberProps.tdml` (`dfdl:format`)](../../tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L3420-L3425) & [`infnanCaseInsensitive`](../../tests/daffodil/section13/text_number_props/TextNumberProps.tdml#L3511-L3519) |
| Classification | `InvalidExpectedInfoset` (Invalid expected infoset contradicting the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L953-L961`](../../src/tdml/upstream_defects.rs#L953-L961) |
| Required Error Kind | `Some(DFDLErrorKind::Parse)` |
| Verified Substring | `Unable to parse xs:double from text: 'Infinity'` |

## Upstream TDML Excerpt

### Schema definition (`textprops` in `TextNumberProps.tdml`)

```xml
<!-- <dfdl:format> lines 3420–3425 -->
    <dfdl:format ref="ex:GeneralFormat" initiator=""
      terminator="" separator="" separatorSuppressionPolicy="anyEmpty"
      separatorPosition="infix" documentFinalTerminatorCanBeMissing="yes"
      encoding="ASCII" representation="text" occursCountKind="parsed"
      textNumberRep="standard" ignoreCase="no" lengthKind="delimited" textNumberCheckPolicy="strict" 
	  textNumberPattern="#,##0.###;-#,##0.###" />

<!-- <xs:element name="infnanCaseInsensitive"> lines 3511–3519 -->
    <xs:element name="infnanCaseInsensitive" dfdl:lengthKind="implicit" dfdl:ignoreCase="yes">
      <xs:complexType>
        <xs:sequence dfdl:separator="|" dfdl:terminator="]">
          <xs:element name="posinf" type="xsd:double" dfdl:textStandardInfinityRep="INFINITY" />
          <xs:element name="neginf" type="xsd:double" dfdl:textStandardInfinityRep="INFINITY" />
          <xs:element name="nan" type="xsd:double" dfdl:textStandardNaNRep="NOTANUMBER" />
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 4050–4068)

```xml
  <tdml:parserTestCase name="infnanCaseInsensitive" root="infnanCaseInsensitive"
    model="textprops"
    description="Read infinity and not a number, ignoring case">

    <tdml:document>
      <tdml:documentPart type="text"><![CDATA[Infinity|-iNfInItY|NOTaNumber]]]></tdml:documentPart>
    </tdml:document>

    <tdml:infoset>
      <tdml:dfdlInfoset>
        <infnanCaseInsensitive>
          <posinf>INF</posinf>
          <neginf>-INF</neginf>
          <nan>NaN</nan>
        </infnanCaseInsensitive>
      </tdml:dfdlInfoset>
    </tdml:infoset>

  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §8.1** (lexical property scoping): local properties placed directly on a complex parent element apply **only to that element** — they do **not** inherit to child simple elements.

| Scope Level | `dfdl:ignoreCase` Value | Applies to Child `posinf`? |
| :--- | :--- | :--- |
| Schema `<dfdl:format>` | `"no"` | **Yes** (lexical default) |
| Parent `<xs:element name="infnanCaseInsensitive">` | `"yes"` *(local)* | **No** (blocked by §8.1) |
| Child `posinf` (`xs:double`, text `'Infinity'`) | Effective: **`"no"`** | Case-sensitive match fails |

## 2. What Our Implementation Does Today

AI-DFDL resolves `ignoreCase="no"` on `posinf`/`neginf`/`nan` ([`parse_scalar.rs:L222`](../../../dfdl-parser/src/text/parse_scalar.rs#L222)).

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Property resolution on child `posinf` | Inherits `ignoreCase="no"` from `<dfdl:format>` (ignores parent local attr) |
| 2 | Match `'Infinity'` against `textStandardInfinityRep` | Fails case-sensitively with `DFDLErrorKind::Parse` |

The TDML runner ([`upstream_defects.rs:L953-L961`](../../src/tdml/upstream_defects.rs#L953-L961)) strictly checks suite suffix `section13/text_number_props/TextNumberProps.tdml` and error kind `Some(DFDLErrorKind::Parse)`, exact diagnostic substring `Unable to parse xs:double from text: 'Infinity'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream Schema | Normative §8.1 Fix |
| :--- | :--- | :--- |
| Placement of `ignoreCase="yes"` | Local on parent complex element | Inside `<dfdl:format ignoreCase="yes"/>` or on each child element |

**Verdict:** Confirmed upstream test defect (violates GFD.240 §8.1 lexical scoping).

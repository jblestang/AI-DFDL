# `more_count_2` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `more_count_2` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L3360-L3381) (lines 3360–3381) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L31-L38) & [`defineEscapeScheme`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L325-L329) & [`more_count2`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L195-L208) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L531-L539`](../../src/tdml/upstream_defects.rs#L531-L539) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `fn:count must be an array` |

## Upstream TDML Excerpt

### Schema definition (`Functions.dfdl.xsd` in `Functions.tdml`)

```xml
<!-- <dfdl:format> lines 31–38 -->
    <dfdl:format ref="ex:GeneralFormat" initiator=""
      separator="," terminator="" leadingSkip="0" trailingSkip="0"
      textBidi="no" floating="no" byteOrder="bigEndian"
      alignment="1" alignmentUnits="bytes" fillByte="f" occursCountKind="implicit"
      truncateSpecifiedLengthString="no" ignoreCase="no" representation="text"
      lengthKind="delimited" nilValueDelimiterPolicy="both"
      emptyValueDelimiterPolicy="none" documentFinalTerminatorCanBeMissing="yes"
      initiatedContent="no" separatorSuppressionPolicy="trailingEmpty" separatorPosition="infix" />

<!-- <dfdl:defineEscapeScheme> lines 325–329 -->
    <dfdl:defineEscapeScheme name="es1">
      <dfdl:escapeScheme escapeCharacter='*'
        escapeKind="escapeCharacter" escapeEscapeCharacter="!"
        extraEscapedCharacters="?" generateEscapeBlock="whenNeeded" />
    </dfdl:defineEscapeScheme>

<!-- <xs:element name="more_count2"> lines 195–208 -->
    <xs:element name="more_count2">
      <xs:complexType>
        <xs:sequence dfdl:separator=",">
          <xs:element name="array">
            <xs:complexType>
              <xs:sequence dfdl:separator=",">
                <xs:element name="i1" type="xs:int" dfdl:initiator="#:" minOccurs="1" maxOccurs="10"/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
          <xs:element name="occurs" type="xs:int" dfdl:inputValueCalc="{ fn:count(/ex:more_count2/ex:array) }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 3360–3381)

```xml
  <tdml:parserTestCase name="more_count_2" root="more_count2"
    model="Functions.dfdl.xsd" description="Section 23 ">

    <tdml:document>
      <tdml:documentPart type="text"><![CDATA[#:1,#:2,#:3,#:4,#:5]]></tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
        <more_count2>
          <array>
            <i1>1</i1>
            <i1>2</i1>
            <i1>3</i1>
            <i1>4</i1>
            <i1>5</i1>
          </array>
          <occurs>5</occurs>
        </more_count2>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §23.5.3** (`fn:count`) and **§5.3.1** (array definition: `maxOccurs > 1` or `unbounded`) mandate that the argument to `fn:count(...)` statically resolves to an **array**. Passing a scalar element is a compile-time *Schema Definition Error*.

| Component | Declared Value | Normative §23.5.3 Requirement | Status |
| :--- | :--- | :--- | :--- |
| `fn:count(...)` target | `/ex:more_count2/ex:array` | Must be an array (`maxOccurs > 1` or `unbounded`) | **child `ex:array` declared `maxOccurs="1"` (scalar!) (SDE)** |

## 2. What Our Implementation Does Today

Static HIR path validation ([`target_resolution.rs:L260-L410`](../../../dfdl-hir/src/ir/path_validation/target_resolution.rs#L260-L410)) checks declared cardinality before runtime.

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Path resolution | Resolves `/ex:more_count2/ex:array` | Sees scalar cardinality (`maxOccurs == 1`) |
| 2 | SDE emission | Rejects `fn:count` call | `DFDLErrorKind::SchemaDefinition`: `The argument to fn:count must be an array` |

The TDML runner ([`upstream_defects.rs:L531-L539`](../../src/tdml/upstream_defects.rs#L531-L539)) strictly checks suite suffix `section23/dfdl_functions/Functions.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `fn:count must be an array` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | `root` | Expected Outcome | Consistency |
| :--- | :--- | :--- | :--- |
| [`count_03`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L11227-L11238) | `count02` | **SDE** | PASS (normative) |
| [`more_count_1b`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L3320-L3331) | `more_count1b` | **SDE** | PASS (normative) |
| `more_count_2` | `more_count2` | Positive infoset (`<array>…</array><occurs>5</occurs>`) | **Contradicts §23.5.3 & passing sibling tests** |

**Minimal fix upstream:** expect a compile-time SDE (or change `maxOccurs` to `> 1` if testing runtime counts).

**Verdict:** Confirmed upstream test defect (contradicts GFD.240 §23.5.3 and passing sibling tests).

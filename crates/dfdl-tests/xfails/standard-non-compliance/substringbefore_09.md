# `substringbefore_09` (`section23/dfdl_functions/Functions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `substringbefore_09` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L2069-L2078) (lines 2069–2078) |
| Schema | [`Functions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L31-L38) & [`defineEscapeScheme`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L325-L329) & *(root `e_substringbefore8` **not found** in `Functions.tdml`)* |
| Classification | `MissingRootElement` (Root element missing from referenced schema) |
| AI-DFDL Registry | [`upstream_defects.rs:L587-L595`](../../src/tdml/upstream_defects.rs#L587-L595) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `No global element found matching root 'e_substringbefore8'` |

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

<!-- Root element 'e_substringbefore8' does not exist in crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml -->
```

### Test case (lines 2069–2078)

```xml
  <tdml:parserTestCase name="substringbefore_09" root="e_substringbefore8"
    model="Functions.dfdl.xsd" description="Section 23 - Functions - fn:substring-before - DFDL-23-107R">

    <tdml:document/>
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
      <tdml:error>fn:substring-before</tdml:error>
      <tdml:error>requires 2 argument(s)</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §5.2**: the schema compiler must resolve the requested global root element and raise a *Schema Definition Error* when it does not exist (no silent fallback).

| Attribute | Declared Value | Available Roots in Schema | Exists? |
| :--- | :--- | :--- | :--- |
| `root` | **`e_substringbefore8`** | `e_substringbefore1..6` in `Functions.dfdl.xsd` | **No** |

## 2. What Our Implementation Does Today

The compiler ([`lower/mod.rs:L976-L980`](../../../dfdl-schema/src/compiler/lower/mod.rs#L976-L980)) rejects the missing root before expression/parse checks run.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Lookup global element `e_substringbefore8` | Not found |
| 2 | SDE emission | `No global element found matching root 'e_substringbefore8'` |

The TDML runner ([`upstream_defects.rs:L587-L595`](../../src/tdml/upstream_defects.rs#L587-L595)) strictly checks suite suffix `section23/dfdl_functions/Functions.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `No global element found matching root 'e_substringbefore8'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | `root` | Status |
| :--- | :--- | :--- |
| [`substringbefore_07`](../../tests/daffodil/section23/dfdl_functions/Functions.tdml#L2051-L2060) | Valid root | PASS |
| `substringbefore_09` | **`e_substringbefore8`** *(non-existent)* | **Compilation stops legitimately at missing-root SDE** |

**Verdict:** Confirmed upstream test defect (non-existent global root element `e_substringbefore8`).

# `scenario2_14_req_term` (`section07/escapeScheme/escapeScenarios.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `scenario2_14_req_term` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section07/escapeScheme/escapeScenarios.tdml`](../../tests/daffodil/section07/escapeScheme/escapeScenarios.tdml#L410-L417) (lines 410–417) |
| Schema | [`escapeScenarios.tdml` (`dfdl:format`)](../../tests/daffodil/section07/escapeScheme/escapeScenarios.tdml#L372-L372) & [`defineEscapeScheme`](../../tests/daffodil/section07/escapeScheme/escapeScenarios.tdml#L374-L377) & [`e`](../../tests/daffodil/section07/escapeScheme/escapeScenarios.tdml#L379-L386) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L1170-L1178`](../../src/tdml/upstream_defects.rs#L1170-L1178) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `dfdl:terminator and dfdl:separator may not begin with` |

## Upstream TDML Excerpt

### Schema definition (`es2-2` in `escapeScenarios.tdml`)

```xml
<!-- <dfdl:format> lines 372–372 -->
    <dfdl:format ref="tns:GeneralFormat" lengthKind="delimited" documentFinalTerminatorCanBeMissing="no"/>

<!-- <dfdl:defineEscapeScheme> lines 374–377 -->
    <dfdl:defineEscapeScheme name="scenario2">
      <dfdl:escapeScheme escapeCharacter='/'
        escapeKind="escapeCharacter" escapeEscapeCharacter="$" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" />
    </dfdl:defineEscapeScheme>

<!-- <xs:element name="e"> lines 379–386 -->
    <xs:element name="e">
      <xs:complexType>
        <xs:sequence dfdl:separator="">
          <xs:element name="x" type="xs:string" dfdl:escapeSchemeRef="tns:scenario2" dfdl:terminator="$;"/>
          <xs:element name="y" type="xs:string" minOccurs="0" dfdl:escapeSchemeRef="tns:scenario2" dfdl:terminator="$;" />
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 410–417)

```xml
  <parserTestCase name="scenario2_14_req_term" model="es2-2"
    description="Section 13 - escapeCharacter - DFDL-13-029R" root="e">
    <document>foo$$$//$;</document>
    <errors>
      <error>Parse Error</error>
      <error>Terminator '$;' not found</error>
    </errors>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §13.2.1** (`DFDL-13-029R`) prohibits any `dfdl:initiator`, `dfdl:terminator`, or `dfdl:separator` from beginning with the active escape scheme's `escapeCharacter`, `escapeBlockStart`, or `escapeEscapeCharacter` (ambiguous lexer boundary).

| Property | Declared Value | First Character | Conflict |
| :--- | :--- | :--- | :--- |
| Escape scheme (`es2-2`) | `escapeEscapeCharacter="$"` | `'$'` | Escaping trigger |
| Element `x` / `y` `dfdl:terminator` | `"$;"` | `'$'` | **Starts with `'$'` (SDE per §13.2.1)** |

## 2. What Our Implementation Does Today

Escape-scheme validation ([`escape_scheme.rs:L395-L405`](../../../dfdl-schema/src/compiler/annotations/escape_scheme.rs#L395-L405)) applies `DFDL-13-029R` uniformly to `initiator`, `terminator`, and `separator`.

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Escape validation | Checks terminator `"$;"` against `escapeEscapeCharacter="$"` | Prefix match on `'$'` |
| 2 | SDE emission | Raises `DFDLErrorKind::SchemaDefinition` | `dfdl:initiator, dfdl:terminator and dfdl:separator may not begin with …` |

The TDML runner ([`upstream_defects.rs:L1170-L1178`](../../src/tdml/upstream_defects.rs#L1170-L1178)) strictly checks suite suffix `section07/escapeScheme/escapeScenarios.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `dfdl:terminator and dfdl:separator may not begin with` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | Delimiter Checked | First Char Conflict | Expected Outcome | Status |
| :--- | :--- | :--- | :--- | :--- |
| [`scenario2_1`](../../tests/daffodil/section07/escapeScheme/escapeScenarios.tdml#L390-L399) | `dfdl:separator` | Matches escape char | **SDE** | PASS |
| `scenario2_14_req_term` | `dfdl:terminator` (`"$;"`) | `'$'` | Positive/parse | **Violates §13.2.1** |

**Minimal fix upstream:** choose a terminator that does not begin with the active escape / escape-escape character.

**Verdict:** Confirmed upstream test defect (violates GFD.240 §13.2.1 / `DFDL-13-029R`).

# `predicate_02` (`section23/dfdl_expressions/expressions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `predicate_02` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L4374-L4389) (lines 4374–4389) |
| Schema | [`expressions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L4268-L4268) & [`e2`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L4280-L4294) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L342-L350`](../../src/tdml/upstream_defects.rs#L342-L350) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `General comparison operator '=' is not supported` |

## Upstream TDML Excerpt

### Schema definition (`predicates` in `expressions.tdml`)

```xml
<!-- <dfdl:format> lines 4268–4268 -->
    <dfdl:format ref="ex:GeneralFormat" lengthKind="delimited" />

<!-- <xs:element name="e2"> lines 4280–4294 -->
    <xs:element name="e2">
      <xs:complexType>
        <xs:sequence dfdl:separator=";">
          <xs:element name="item" minOccurs="0" maxOccurs="10" >
            <xs:complexType>
              <xs:sequence dfdl:separator=",">
                <xs:element name="a" type="xs:string"/>
                <xs:element name="b" type="xs:string"/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
          <xs:element name="p" type="xs:string" dfdl:inputValueCalc="{ /ex:e2/ex:item[ b='four' ]/ex:a }"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 4374–4389)

```xml
  <tdml:parserTestCase name="predicate_02" root="e2"
    model="predicates" description="Section 23 - DFDL Expressions - DFDL-23-067R">

    <tdml:document>one,two;three,four;five,six</tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:e4>
          <ex:item>one</ex:item>
          <ex:item>two</ex:item>
          <ex:item>three</ex:item>
          <ex:p>one</ex:p>
        </ex:e4>
      </tdml:dfdlInfoset>
    </tdml:infoset>

  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §23.2 / §23.4** (`DFDL-23-067R`) forbids XPath general comparison operators (`=`, `!=`, `<`, `<=`, `>`, `>=`) in DFDL expressions — only value comparisons (`eq`, `ne`, `lt`, `le`, `gt`, `ge`) are allowed — and mandates that path predicates evaluate to integer positions.

| Expression Element | Test Value | Normative Rule | Status |
| :--- | :--- | :--- | :--- |
| Operator | `=` *(general comparison)* | Only `eq` / `ne` / `lt` / `le` / `gt` / `ge` allowed | **Forbidden (SDE)** |
| Root element | `e2` | Expected infoset root must match `root="e2"` | Expected `<ex:e4>` (**mismatch**) |

## 2. What Our Implementation Does Today

AI-DFDL's expression parser ([`crates/dfdl-core/src/expr/parser.rs`](../../../dfdl-core/src/expr/parser.rs#L350-L365)) rejects `=` during compilation.

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Expression parse | Encounters `=` inside predicate on `e2` | Raises `DFDLErrorKind::SchemaDefinition` |
| 2 | Diagnostic | Emits exact error text | `General comparison operator '=' is not supported in DFDL expressions; use value comparison operator ('eq' or 'ne') instead` |

The TDML runner ([`upstream_defects.rs:L342-L350`](../../src/tdml/upstream_defects.rs#L342-L350)) strictly checks suite suffix `section23/dfdl_expressions/expressions.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `General comparison operator '=' is not supported` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Test | `root` | Expected Outcome | Actual Schema Validity |
| :--- | :--- | :--- | :--- |
| [`predicate_03`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L4398-L4407) | `e3` | **`<tdml:errors>` (SDE)** | Invalid operator (reference test) |
| [`predicate_04`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L4416-L4430) | `e4` | `<ex:e4>…</ex:e4>` | Valid positive test |
| `predicate_02` | `e2` | `<ex:e4>…</ex:e4>` *(copy-pasted from `predicate_04`!)* | **Invalid — must emit SDE** |

**Minimal fix upstream:** replace the copy-pasted `<tdml:infoset>` with `<tdml:errors>` matching `predicate_03`.

**Verdict:** Confirmed upstream test defect (copy-pasted `<tdml:infoset>` on a negative SDE case).

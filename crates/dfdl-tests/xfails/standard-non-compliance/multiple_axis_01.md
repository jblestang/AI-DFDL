# `multiple_axis_01` (`section23/dfdl_expressions/expressions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `multiple_axis_01` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L5800-L5816) (lines 5800–5816) |
| Schema | [`expressions.tdml` (`dfdl:format`)](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L5347-L5347) & [`e14`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L5510-L5525) |
| Classification | `ExpectedSchemaError` (Schema Definition Error (SDE) required by the standard) |
| AI-DFDL Registry | [`upstream_defects.rs:L1052-L1060`](../../src/tdml/upstream_defects.rs#L1052-L1060) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `parent::ex:d1 does not match parent element 'c2'` |

## Upstream TDML Excerpt

### Schema definition (`axes` in `expressions.tdml`)

```xml
<!-- <dfdl:format> lines 5347–5347 -->
    <dfdl:format ref="ex:GeneralFormat" lengthKind="delimited" />

<!-- <xs:element name="e14"> lines 5510–5525 -->
    <xs:element name="e14">
      <xs:complexType>
        <xs:sequence dfdl:separator=",">
          <xs:element name="c1" type="xs:string" />
          <xs:element name="c2">
            <xs:complexType>
              <xs:sequence dfdl:separator="/" >
                <xs:element name="d1" type="xs:string" dfdl:inputValueCalc="{ self::ex:d1/parent::ex:c2/parent::ex:e14/child::ex:c1 }"/>
                <xs:element name="d2" type="xs:string" dfdl:inputValueCalc="{ parent::ex:d1 }" />
              </xs:sequence>
            </xs:complexType>
          </xs:element>
          <xs:element name="c3" type="xs:string" dfdl:inputValueCalc="{ parent::ex:e14/ex:c2/child::ex:d2}" />
        </xs:sequence>
      </xs:complexType>
    </xs:element>
```

### Test case (lines 5800–5816)

```xml
  <tdml:parserTestCase name="multiple_axis_01" root="e14"
    model="axes" description="Section 23 - DFDL Expressions - DFDL-23-067R">

    <tdml:document>abc</tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:e14>
          <ex:c1>abc</ex:c1>
          <ex:c2>
            <ex:d1>abc</ex:d1>
            <ex:d2>abc</ex:d2>
          </ex:c2>
          <ex:c3>abc</ex:c3>
        </ex:e14>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**XPath 2.0 §3.2.1.1** and **GFD.240 §23.2**: the `parent::QName` axis selects the context node's unique parent **only if it matches `QName`**. It never selects a sibling.

| Tree Path | Relation to `d2` | Matches `parent::ex:d1`? |
| :--- | :--- | :--- |
| `e14/c2` | **Parent** of `d2` | **No** (`c2 ≠ d1`) |
| `e14/c2/d1` | **Sibling** of `d2` | Not on `parent::` axis |

## 2. What Our Implementation Does Today

Static HIR path validation ([`target_resolution.rs:L440`](../../../dfdl-hir/src/ir/path_validation/target_resolution.rs#L440)) verifies the parent element QName.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Resolve `parent::ex:d1` from `d2` | Actual parent is `c2` |
| 2 | Name check `c2 == d1` | Fails with `DFDLErrorKind::SchemaDefinition`: `parent::ex:d1 does not match parent element 'c2'` |

The TDML runner ([`upstream_defects.rs:L1052-L1060`](../../src/tdml/upstream_defects.rs#L1052-L1060)) strictly checks suite suffix `section23/dfdl_expressions/expressions.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `parent::ex:d1 does not match parent element 'c2'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Upstream Expression | Normative XPath 2.0 Meaning |
| :--- | :--- | :--- |
| Written in test | `{ parent::ex:d1 }` | Parent must be named `ex:d1` (**SDE**) |
| Intended sibling lookup | `{ ../ex:d1 }` or `{ parent::ex:c2/ex:d1 }` | Selects sibling `d1` inside parent `c2` |

**Verdict:** Confirmed upstream test defect (misuse of `parent::` axis to address a sibling).

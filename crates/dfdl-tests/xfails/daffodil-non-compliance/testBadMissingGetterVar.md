# `testBadMissingGetterVar` (`layers/TestLayers.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `testBadMissingGetterVar` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestLayers.tdml`](../../tests/daffodil/layers/TestLayers.tdml#L204-L220) (lines 204–220) |
| Schema | [`useSimpleTestLayers.dfdl.xsd` (`dfdl:format`)](../../tests/daffodil/layers/useSimpleTestLayers.dfdl.xsd#L44-L48) & [`rootBadMissingGetterVar`](../../tests/daffodil/layers/useSimpleTestLayers.dfdl.xsd#L317-L347) |
| Classification | `JavaSpiLayer` (Non-portable JVM layer SPI) |
| AI-DFDL Registry | [`upstream_defects.rs:L690-L698`](../../src/tdml/upstream_defects.rs#L690-L698) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `Unsupported layer transform 'tl2:stlBadMissingGetterVar'` |

## Upstream TDML Excerpt

### Schema definition (`useSimpleTestLayers.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 44–48 -->
        <dfdl:format
          ref="ex:GeneralFormat"
          representation="text"
          lengthKind="delimited"
          encoding="iso-8859-1"/>

<!-- <xs:element name="rootBadMissingGetterVar"> lines 317–347 -->
  <element name="rootBadMissingGetterVar">
    <complexType>
      <sequence>
        <group ref="ex:inVars"/>
        <sequence>
          <annotation>
            <appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:newVariableInstance ref="tl2:intVar" defaultValue="{ intVarIn }"/>
              <!-- <dfdl:newVariableInstance ref="tl:stringVar" defaultValue="{ stringVarIn }"/>-->
              <!-- <dfdl:newVariableInstance ref="tl:intVar"/>-->
              <!-- <dfdl:newVariableInstance ref="tl:stringVar"/> -->
            </appinfo>
          </annotation>
          <sequence dfdlx:layer='tl2:stlBadMissingGetterVar'>
            <element name="data" type="xs:string"/>
          </sequence>
            <element name="intVarOut" type="xs:int"
                     dfdl:inputValueCalc='{ $tl2:intVar }'/>
            <element name="stringVarOut" type="xs:string"
                     dfdl:inputValueCalc='{ "forty two" }'/>
      </sequence>
      </sequence>
    </complexType>
  </element>

  <element name="rootBadMissingDefaultConstructor">
    <complexType>
      <sequence>
        <group ref="ex:inVars"/>
        <sequence>
<!-- truncated; full element spans lines 317–347 -->
```

### Test case (lines 204–220)

```xml
  <parserTestCase name="testBadMissingGetterVar" root="rootBadMissingGetterVar" model="useSimpleTestLayers.dfdl.xsd">
    <document/>
    <errors>
      <!--
      TODO: This could be improved. This doesn't mention that there is a getter
       named getLayerVariableResult_stringVar() of type string, but no corresponding
       DFDL variable named 'stringVar' of that type.
       -->
      <error>Schema Definition Error</error>
      <error>STL_BadMissingGetterVar</error>
      <error>does not have a setter</error>
      <error>setLayerVariableParameters</error>
      <error>intVar</error>
      <error>getter for remaining layer variables</error>
      <error>getLayerVariableResult_</error>
    </errors>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

**Java reflection**, `java.util.ServiceLoader` (`META-INF/services`), zero-arg constructors, and `setLayerVariableParameters` / `getLayerVariableResult_*` belong exclusively to **Apache Daffodil's JVM SPI** — outside the normative OGF GFD.240 specification.

| Layer Transform QName | JVM SPI Condition Tested | Part of DFDL 1.0? |
| :--- | :--- | :--- |
| `tl2:stlBadMissingGetterVar` | Unmatched `getLayerVariableResult_stringVar()` getter for remaining variables | **No** (JVM reflection only) |

## 2. What Our Implementation Does Today

AI-DFDL implements built-in layers in pure `#![no_std] + alloc` Rust under `crates/dfdl-layers/`. Unknown external transforms are rejected during group lowering in [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../../dfdl-schema/src/compiler/lower/groups.rs#L625-L632).

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Layer lookup | Queries Rust `LayerRegistry` for `tl2:stlBadMissingGetterVar` | Not found (test-only Java class) |
| 2 | SDE emission | Returns `DFDLErrorKind::SchemaDefinition` | `Unsupported layer transform tl2:stlBadMissingGetterVar` |

The TDML runner ([`upstream_defects.rs:L690-L698`](../../src/tdml/upstream_defects.rs#L690-L698)) strictly checks suite suffix `layers/TestLayers.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `Unsupported layer transform 'tl2:stlBadMissingGetterVar'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil JVM Test | Pure-Rust AI-DFDL |
| :--- | :--- | :--- |
| Runtime mechanism | Java `ServiceLoader` + reflection on `tl2:stlBadMissingGetterVar` | Static/trait Rust `LayerRegistry` (no JVM) |
| Expected diagnostic | JVM reflection mismatch wording | `Unsupported layer transform` SDE |

There is no DFDL 1.0 defect here — external JVM plugin introspection tests are inherently non-portable.

**Verdict:** Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope).

# `testBadMissingSetterVar` (`layers/TestLayers.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `testBadMissingSetterVar` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestLayers.tdml`](../../tests/daffodil/layers/TestLayers.tdml#L193-L202) (lines 193–202) |
| Schema | [`useSimpleTestLayers.dfdl.xsd` (`dfdl:format`)](../../tests/daffodil/layers/useSimpleTestLayers.dfdl.xsd#L44-L48) & [`rootBadMissingSetterVar`](../../tests/daffodil/layers/useSimpleTestLayers.dfdl.xsd#L292-L322) |
| Classification | `JavaSpiLayer` (Non-portable JVM layer SPI) |
| AI-DFDL Registry | [`upstream_defects.rs:L680-L688`](../../src/tdml/upstream_defects.rs#L680-L688) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `Unsupported layer transform 'tl1:stlBadMissingSetterVar'` |

## Upstream TDML Excerpt

### Schema definition (`useSimpleTestLayers.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 44–48 -->
        <dfdl:format
          ref="ex:GeneralFormat"
          representation="text"
          lengthKind="delimited"
          encoding="iso-8859-1"/>

<!-- <xs:element name="rootBadMissingSetterVar"> lines 292–322 -->
  <element name="rootBadMissingSetterVar">
    <complexType>
      <sequence>
        <group ref="ex:inVars"/>
        <sequence>
          <annotation>
            <appinfo source="http://www.ogf.org/dfdl/">
              <!-- <dfdl:newVariableInstance ref="tl:intVar" defaultValue="{ intVarIn }"/> -->
              <!-- <dfdl:newVariableInstance ref="tl:stringVar" defaultValue="{ stringVarIn }"/>-->
              <!-- <dfdl:newVariableInstance ref="tl:intVar"/>-->
              <dfdl:newVariableInstance ref="tl1:stringVar"/>
            </appinfo>
          </annotation>
          <sequence dfdlx:layer='tl1:stlBadMissingSetterVar'>
            <element name="data" type="xs:string"/>
          </sequence>
            <element name="intVarOut" type="xs:int"
                     dfdl:inputValueCalc='{ 42 }'/>
            <element name="stringVarOut" type="xs:string"
                     dfdl:inputValueCalc='{ $tl1:stringVar }'/>
      </sequence>
      </sequence>
    </complexType>
  </element>

  <element name="rootBadMissingGetterVar">
    <complexType>
      <sequence>
        <group ref="ex:inVars"/>
        <sequence>
<!-- truncated; full element spans lines 292–322 -->
```

### Test case (lines 193–202)

```xml
  <parserTestCase name="testBadMissingSetterVar" root="rootBadMissingSetterVar" model="useSimpleTestLayers.dfdl.xsd">
    <document/>
    <errors>
      <error>Schema Definition Error</error>
      <error>No layer DFDL variable</error>
      <error>namespace</error>
      <error>urn:STL1</error>
      <error>intVar</error>
    </errors>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

**Java reflection**, `java.util.ServiceLoader` (`META-INF/services`), zero-arg constructors, and `setLayerVariableParameters` / `getLayerVariableResult_*` belong exclusively to **Apache Daffodil's JVM SPI** — outside the normative OGF GFD.240 specification.

| Layer Transform QName | JVM SPI Condition Tested | Part of DFDL 1.0? |
| :--- | :--- | :--- |
| `tl1:stlBadMissingSetterVar` | Missing setter binding for DFDL variable `intVar` | **No** (JVM reflection only) |

## 2. What Our Implementation Does Today

AI-DFDL implements built-in layers in pure `#![no_std] + alloc` Rust under `crates/dfdl-layers/`. Unknown external transforms are rejected during group lowering in [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../../dfdl-schema/src/compiler/lower/groups.rs#L625-L632).

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Layer lookup | Queries Rust `LayerRegistry` for `tl1:stlBadMissingSetterVar` | Not found (test-only Java class) |
| 2 | SDE emission | Returns `DFDLErrorKind::SchemaDefinition` | `Unsupported layer transform tl1:stlBadMissingSetterVar` |

The TDML runner ([`upstream_defects.rs:L680-L688`](../../src/tdml/upstream_defects.rs#L680-L688)) strictly checks suite suffix `layers/TestLayers.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `Unsupported layer transform 'tl1:stlBadMissingSetterVar'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil JVM Test | Pure-Rust AI-DFDL |
| :--- | :--- | :--- |
| Runtime mechanism | Java `ServiceLoader` + reflection on `tl1:stlBadMissingSetterVar` | Static/trait Rust `LayerRegistry` (no JVM) |
| Expected diagnostic | JVM reflection mismatch wording | `Unsupported layer transform` SDE |

There is no DFDL 1.0 defect here — external JVM plugin introspection tests are inherently non-portable.

**Verdict:** Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope).

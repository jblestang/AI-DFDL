# `testBadNotInMETAINFServices` (`layers/TestLayers.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `testBadNotInMETAINFServices` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestLayers.tdml`](../../tests/daffodil/layers/TestLayers.tdml#L141-L149) (lines 141–149) |
| Schema | [`useSimpleTestLayers.dfdl.xsd` (`dfdl:format`)](../../tests/daffodil/layers/useSimpleTestLayers.dfdl.xsd#L44-L48) & [`rootBadNotInMETAINFServices`](../../tests/daffodil/layers/useSimpleTestLayers.dfdl.xsd#L204-L224) |
| Classification | `JavaSpiLayer` (Non-portable JVM layer SPI) |
| AI-DFDL Registry | [`upstream_defects.rs:L640-L648`](../../src/tdml/upstream_defects.rs#L640-L648) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `Unsupported layer transform 'tl:stlBadNotInMETAINFServices'` |

## Upstream TDML Excerpt

### Schema definition (`useSimpleTestLayers.dfdl.xsd`)

```xml
<!-- <dfdl:format> lines 44–48 -->
        <dfdl:format
          ref="ex:GeneralFormat"
          representation="text"
          lengthKind="delimited"
          encoding="iso-8859-1"/>

<!-- <xs:element name="rootBadNotInMETAINFServices"> lines 204–224 -->
  <element name="rootBadNotInMETAINFServices">
    <complexType>
      <sequence>
        <group ref="ex:inVars"/>
        <sequence>
          <annotation>
            <appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:newVariableInstance ref="tl:intVar" defaultValue="{ intVarIn }"/>
              <!-- <dfdl:newVariableInstance ref="tl:stringVar" defaultValue="{ stringVarIn }"/>-->
              <!-- <dfdl:newVariableInstance ref="tl:intVar"/>-->
              <dfdl:newVariableInstance ref="tl:stringVar"/>
            </appinfo>
          </annotation>
          <sequence dfdlx:layer='tl:stlBadNotInMETAINFServices'>
            <element name="data" type="xs:string"/>
          </sequence>
          <group ref="ex:outVars"/>
        </sequence>
      </sequence>
    </complexType>
  </element>
```

### Test case (lines 141–149)

```xml
  <parserTestCase name="testBadNotInMETAINFServices" root="rootBadNotInMETAINFServices" model="useSimpleTestLayers.dfdl.xsd">
    <document/>
    <errors>
      <error>Schema Definition Error</error>
      <error>dfdlx:layer</error>
      <error>{urn:STL}stlBadNotInMETAINFServices</error>
      <error>not found</error>
    </errors>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

**Java reflection**, `java.util.ServiceLoader` (`META-INF/services`), zero-arg constructors, and `setLayerVariableParameters` / `getLayerVariableResult_*` belong exclusively to **Apache Daffodil's JVM SPI** — outside the normative OGF GFD.240 specification.

| Layer Transform QName | JVM SPI Condition Tested | Part of DFDL 1.0? |
| :--- | :--- | :--- |
| `tl:stlBadNotInMETAINFServices` | Class omitted from JVM `META-INF/services` `ServiceLoader` file | **No** (JVM reflection only) |

## 2. What Our Implementation Does Today

AI-DFDL implements built-in layers in pure `#![no_std] + alloc` Rust under `crates/dfdl-layers/`. Unknown external transforms are rejected during group lowering in [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../../dfdl-schema/src/compiler/lower/groups.rs#L625-L632).

| Step | Stage | Action | Result |
| :--- | :--- | :--- | :--- |
| 1 | Layer lookup | Queries Rust `LayerRegistry` for `tl:stlBadNotInMETAINFServices` | Not found (test-only Java class) |
| 2 | SDE emission | Returns `DFDLErrorKind::SchemaDefinition` | `Unsupported layer transform tl:stlBadNotInMETAINFServices` |

The TDML runner ([`upstream_defects.rs:L640-L648`](../../src/tdml/upstream_defects.rs#L640-L648)) strictly checks suite suffix `layers/TestLayers.tdml` and error kind `Some(DFDLErrorKind::SchemaDefinition)`, exact diagnostic substring `Unsupported layer transform 'tl:stlBadNotInMETAINFServices'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil JVM Test | Pure-Rust AI-DFDL |
| :--- | :--- | :--- |
| Runtime mechanism | Java `ServiceLoader` + reflection on `tl:stlBadNotInMETAINFServices` | Static/trait Rust `LayerRegistry` (no JVM) |
| Expected diagnostic | JVM reflection mismatch wording | `Unsupported layer transform` SDE |

There is no DFDL 1.0 defect here — external JVM plugin introspection tests are inherently non-portable.

**Verdict:** Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope).

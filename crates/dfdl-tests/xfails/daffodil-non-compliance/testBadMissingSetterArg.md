# `testBadMissingSetterArg` (`layers/TestLayers.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `testBadMissingSetterArg` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestLayers.tdml`](../../tests/daffodil/layers/TestLayers.tdml#L165-L177) (lines 165–177) |
| Classification | `JavaSpiLayer` (Non-portable JVM layer SPI) |
| AI-DFDL Registry | [`upstream_defects.rs:L660-L668`](../../src/tdml/upstream_defects.rs#L660-L668) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `Unsupported layer transform 'tl:stlBadMissingSetterArg'` |

## Upstream TDML Excerpt

```xml
  <parserTestCase name="testBadMissingSetterArg" root="rootBadMissingSetterArg" model="useSimpleTestLayers.dfdl.xsd">
    <document/>
    <errors>
      <error>Schema Definition Error</error>
      <error>STL_BadMissingSetterArg</error>
      <error>does not have a setter</error>
      <error>setLayerVariableParameters</error>
      <error>intVar</error>
      <error>stringVar</error>
      <error>getter for remaining layer variables</error>
      <error>getLayerVariableResult_</error>
    </errors>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

**Java reflection**, `java.util.ServiceLoader` (`META-INF/services`), zero-argument Java constructors, and `setLayerVariableParameters` / `getLayerVariableResult_*` method signatures belong strictly to **Apache Daffodil's JVM SPI**, not to the normative OGF GFD.240 specification.

## 2. What Our Implementation Does Today

AI-DFDL implements layers natively in pure Rust (`#![no_std] + alloc`, no JVM) under `crates/dfdl-layers/`. Any unknown external JVM transform is cleanly rejected at compile time in [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../../dfdl-schema/src/compiler/lower/groups.rs#L625-L632) with `DFDLErrorKind::SchemaDefinition` (`Unsupported layer transform '…'`). The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L660-L668)) strictly checks the suite suffix (`layers/TestLayers.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `Unsupported layer transform 'tl:stlBadMissingSetterArg'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`testBadMissingSetterArg` asserts a JVM introspection diagnostic against an external Java test class that cannot exist in a standalone Rust engine. The `Unsupported layer transform` SDE is the correct and expected behavior outside the JVM.

**Verdict:** Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope).

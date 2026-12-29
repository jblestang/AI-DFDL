# `testBadMissingGetterVar` (`layers/TestLayers.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `testBadMissingGetterVar` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestLayers.tdml`](../../tests/daffodil/layers/TestLayers.tdml#L204-L220) (lines 204–220) |
| Classification | `JavaSpiLayer` (Non-portable JVM layer SPI) |
| AI-DFDL Registry | [`upstream_defects.rs:L690-L698`](../../src/tdml/upstream_defects.rs#L690-L698) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `Unsupported layer transform 'tl2:stlBadMissingGetterVar'` |

## Upstream TDML Excerpt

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

**Java reflection**, `java.util.ServiceLoader` (`META-INF/services`), zero-argument Java constructors, and `setLayerVariableParameters` / `getLayerVariableResult_*` method signatures belong strictly to **Apache Daffodil's JVM SPI**, not to the normative OGF GFD.240 specification.

## 2. What Our Implementation Does Today

AI-DFDL implements layers natively in pure Rust (`#![no_std] + alloc`, no JVM) under `crates/dfdl-layers/`. Any unknown external JVM transform is cleanly rejected at compile time in [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../../dfdl-schema/src/compiler/lower/groups.rs#L625-L632) with `DFDLErrorKind::SchemaDefinition` (`Unsupported layer transform '…'`). The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L690-L698)) strictly checks the suite suffix (`layers/TestLayers.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `Unsupported layer transform 'tl2:stlBadMissingGetterVar'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`testBadMissingGetterVar` asserts a JVM introspection diagnostic against an external Java test class that cannot exist in a standalone Rust engine. The `Unsupported layer transform` SDE is the correct and expected behavior outside the JVM.

**Verdict:** Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope).

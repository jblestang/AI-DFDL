# `testBadTypeInLayerCode1` (`layers/TestLayers.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `testBadTypeInLayerCode1` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestLayers.tdml`](../../tests/daffodil/layers/TestLayers.tdml#L119-L128) (lines 119–128) |
| Classification | `JavaSpiLayer` (Non-portable JVM layer SPI) |
| AI-DFDL Registry | [`upstream_defects.rs:L620-L628`](../../src/tdml/upstream_defects.rs#L620-L628) |
| Required Error Kind | `Some(DFDLErrorKind::SchemaDefinition)` |
| Verified Substring | `Unsupported layer transform 'tl:stlBadTypeInLayerCode1'` |

## Upstream TDML Excerpt

```xml
  <parserTestCase name="testBadTypeInLayerCode1" root="rootBadTypeInLayerCode1" model="useSimpleTestLayers.dfdl.xsd">
    <document/>
    <errors>
      <error>Schema Definition Error</error>
      <error>intVar</error>
      <error>differing types</error>
      <error>java.lang.String</error>
      <error>java.lang.Integer</error>
    </errors>
  </parserTestCase>
```

## 1. Our Understanding of the Standard

**Java reflection**, `java.util.ServiceLoader` (`META-INF/services`), zero-argument Java constructors, and `setLayerVariableParameters` / `getLayerVariableResult_*` method signatures belong strictly to **Apache Daffodil's JVM SPI**, not to the normative OGF GFD.240 specification.

## 2. What Our Implementation Does Today

AI-DFDL implements layers natively in pure Rust (`#![no_std] + alloc`, no JVM) under `crates/dfdl-layers/`. Any unknown external JVM transform is cleanly rejected at compile time in [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../../dfdl-schema/src/compiler/lower/groups.rs#L625-L632) with `DFDLErrorKind::SchemaDefinition` (`Unsupported layer transform '…'`). The TDML runner ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../../src/tdml/upstream_defects.rs#L620-L628)) strictly checks the suite suffix (`layers/TestLayers.tdml`), the error kind (`Some(DFDLErrorKind::SchemaDefinition)`), and the exact diagnostic substring `Unsupported layer transform 'tl:stlBadTypeInLayerCode1'` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`testBadTypeInLayerCode1` asserts a JVM introspection diagnostic against an external Java test class that cannot exist in a standalone Rust engine. The `Unsupported layer transform` SDE is the correct and expected behavior outside the JVM.

**Verdict:** Apache Daffodil JVM-only layer SPI (outside DFDL 1.0 scope).

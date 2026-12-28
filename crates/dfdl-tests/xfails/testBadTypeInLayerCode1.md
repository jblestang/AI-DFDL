# `testBadTypeInLayerCode1` (`layers/TestLayers.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `testBadTypeInLayerCode1` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestLayers.tdml`](../tests/daffodil/layers/TestLayers.tdml#L119-L128) (lignes 119–128) |
| Classification | `JavaSpiLayer` (SPI de layer JVM non portable) |
| Registre AI-DFDL | [`upstream_defects.rs:L620-L628`](../src/tdml/upstream_defects.rs#L620-L628) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `Unsupported layer transform 'tl:stlBadTypeInLayerCode1'` |

## Extrait TDML amont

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

## 1. Notre compréhension du standard

Les mécanismes **Java reflection**, `java.util.ServiceLoader` (`META-INF/services`), constructeurs Java sans argument et signatures `setLayerVariableParameters` / `getLayerVariableResult_*` relèvent exclusivement de l'**API SPI JVM d'Apache Daffodil**, et non de la spécification normative OGF GFD.240.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL implémente ses layers nativement en Rust pur (`#![no_std] + alloc`, sans JVM) dans `crates/dfdl-layers/`. Tout transform externe JVM inconnu est rejeté proprement à la compilation par [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../dfdl-schema/src/compiler/lower/groups.rs#L625-L632) avec `DFDLErrorKind::SchemaDefinition` (`Unsupported layer transform '…'`). Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L620-L628)) vérifie strictement la suite (`layers/TestLayers.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `Unsupported layer transform 'tl:stlBadTypeInLayerCode1'` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`testBadTypeInLayerCode1` vérifie un diagnostic d'introspection JVM sur une classe de test Java externe qui ne peut pas exister dans un moteur Rust autonome. La SDE `Unsupported layer transform` est le comportement correct et attendu hors JVM.

**Verdict :** Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0).

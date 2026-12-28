# `substringbefore_09` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `substringbefore_09` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L2069-L2078) (lignes 2069–2078) |
| Classification | `MissingRootElement` (Élément racine absent du schéma référencé) |
| Registre AI-DFDL | [`upstream_defects.rs:L587-L595`](../src/tdml/upstream_defects.rs#L587-L595) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `No global element found matching root 'e_substringbefore8'` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="substringbefore_09" root="e_substringbefore8"
    model="Functions.dfdl.xsd" description="Section 23 - Functions - fn:substring-before - DFDL-23-107R">

    <tdml:document/>
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
      <tdml:error>fn:substring-before</tdml:error>
      <tdml:error>requires 2 argument(s)</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §5.2** : le compilateur doit résoudre la racine globale demandée dans le schéma avant toute validation des expressions.

## 2. Ce que notre implémentation fait aujourd'hui

Le compilateur ([`crates/dfdl-schema/src/compiler/lower/mod.rs`](../../dfdl-schema/src/compiler/lower/mod.rs#L976-L980)) émet `DFDLErrorKind::SchemaDefinition` : *« No global element found matching root 'e_substringbefore8' »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L587-L595)) vérifie strictement la suite (`section23/dfdl_functions/Functions.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `No global element found matching root 'e_substringbefore8'` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test demande `root="e_substringbefore8"`, élément inexistant dans `Functions.dfdl.xsd` (seuls `e_substringbefore1..6` existent). La compilation s'arrête donc légitimement avant d'atteindre l'erreur d'arité `fn:substring-before`.

**Verdict :** Défaut avéré du test amont (racine globale inexistante).

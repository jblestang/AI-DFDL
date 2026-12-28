# `more_count_1b_2` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `more_count_1b_2` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L3341-L3351) (lignes 3341–3351) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L520-L528`](../src/tdml/upstream_defects.rs#L520-L528) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `fn:count must be an array` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="more_count_1b_2" root="more_count1b"
    model="Functions.dfdl.xsd" description="Section 23 ">

    <tdml:document>
      <tdml:documentPart type="text"><![CDATA[#:1,#:2]]></tdml:documentPart>
    </tdml:document>
    <tdml:errors>
      <tdml:error>Assertion failed</tdml:error>
      <tdml:error>dfdl:more_count( /ex:more_count ) eq 1</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §23.5.3** (`fn:count`) et **§5.3.1** (définition normative d'un tableau : `maxOccurs > 1` ou `unbounded`) exigent que l'argument de `fn:count(...)` désigne un tableau. Passer un élément scalaire est une *Schema Definition Error* statique.

## 2. Ce que notre implémentation fait aujourd'hui

La validation statique des chemins HIR ([`crates/dfdl-hir/src/ir/path_validation/target_resolution.rs`](../../dfdl-hir/src/ir/path_validation/target_resolution.rs#L260-L410)) contrôle la cardinalité déclarée de la cible de `fn:count(...)` et rejette tout chemin scalaire avec `DFDLErrorKind::SchemaDefinition` : *« The argument to fn:count must be an array »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L520-L528)) vérifie strictement la suite (`section23/dfdl_functions/Functions.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `fn:count must be an array` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Partage **exactement** le même `root="more_count1b"` et le même `model="Functions.dfdl.xsd"` que le test compagnon **passant** `more_count_1b` (qui attend une SDE à la compilation), tout en espérant ici une *Assertion failed* au runtime. Ce test contredit directement les tests officiels passants `count_03` et `more_count_1b` du même fichier `Functions.tdml`, qui vérifient précisément cette SDE statique.

**Verdict :** Défaut avéré du test amont (contradiction avec GFD.240 §23.5.3 et les tests compagnons passants).

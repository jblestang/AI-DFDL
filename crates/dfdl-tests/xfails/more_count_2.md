# `more_count_2` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `more_count_2` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L3360-L3381) (lignes 3360–3381) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L531-L539`](../src/tdml/upstream_defects.rs#L531-L539) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `fn:count must be an array` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="more_count_2" root="more_count2"
    model="Functions.dfdl.xsd" description="Section 23 ">

    <tdml:document>
      <tdml:documentPart type="text"><![CDATA[#:1,#:2,#:3,#:4,#:5]]></tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
        <more_count2>
          <array>
            <i1>1</i1>
            <i1>2</i1>
            <i1>3</i1>
            <i1>4</i1>
            <i1>5</i1>
          </array>
          <occurs>5</occurs>
        </more_count2>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §23.5.3** (`fn:count`) et **§5.3.1** (définition normative d'un tableau : `maxOccurs > 1` ou `unbounded`) exigent que l'argument de `fn:count(...)` désigne un tableau. Passer un élément scalaire est une *Schema Definition Error* statique.

## 2. Ce que notre implémentation fait aujourd'hui

La validation statique des chemins HIR ([`crates/dfdl-hir/src/ir/path_validation/target_resolution.rs`](../../dfdl-hir/src/ir/path_validation/target_resolution.rs#L260-L410)) contrôle la cardinalité déclarée de la cible de `fn:count(...)` et rejette tout chemin scalaire avec `DFDLErrorKind::SchemaDefinition` : *« The argument to fn:count must be an array »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L531-L539)) vérifie strictement la suite (`section23/dfdl_functions/Functions.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `fn:count must be an array` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Évalue `fn:count(/ex:more_count2/ex:array)` alors que l'élément enfant `ex:array` est déclaré avec `maxOccurs="1"` (donc scalaire en DFDL). Ce test contredit directement les tests officiels passants `count_03` et `more_count_1b` du même fichier `Functions.tdml`, qui vérifient précisément cette SDE statique.

**Verdict :** Défaut avéré du test amont (contradiction avec GFD.240 §23.5.3 et les tests compagnons passants).

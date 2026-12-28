# `multiple_axis_01` (`section23/dfdl_expressions/expressions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `multiple_axis_01` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L5800-L5816) (lignes 5800–5816) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L1052-L1060`](../src/tdml/upstream_defects.rs#L1052-L1060) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `parent::ex:d1 does not match parent element 'c2'` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="multiple_axis_01" root="e14"
    model="axes" description="Section 23 - DFDL Expressions - DFDL-23-067R">

    <tdml:document>abc</tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:e14>
          <ex:c1>abc</ex:c1>
          <ex:c2>
            <ex:d1>abc</ex:d1>
            <ex:d2>abc</ex:d2>
          </ex:c2>
          <ex:c3>abc</ex:c3>
        </ex:e14>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**XPath 2.0 §3.2.1.1** et **GFD.240 §23.2** définissent l'axe `parent::QName` comme sélectionnant l'unique nœud parent du nœud contexte *seulement s'il porte le nom `QName`*. Il ne sélectionne jamais un élément frère.

## 2. Ce que notre implémentation fait aujourd'hui

La résolution statique des chemins HIR ([`crates/dfdl-hir/src/ir/path_validation/target_resolution.rs`](../../dfdl-hir/src/ir/path_validation/target_resolution.rs#L440)) vérifie le nom du parent réel (`c2`) contre `parent::ex:d1` et rejette le chemin avec `DFDLErrorKind::SchemaDefinition` : *« parent::ex:d1 does not match parent element 'c2' »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L1052-L1060)) vérifie strictement la suite (`section23/dfdl_expressions/expressions.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `parent::ex:d1 does not match parent element 'c2'` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Dans `expressions.tdml` (`e14/c2/d2`), `d2` évalue `dfdl:inputValueCalc="{ parent::ex:d1 }"` alors que `c2` est son parent et `d1` est un frère de `d2`. L'expression devrait être `../ex:d1` (ou `parent::ex:c2/ex:d1`).

**Verdict :** Défaut avéré du test amont (usage erroné de l'axe `parent::` sur un frère).

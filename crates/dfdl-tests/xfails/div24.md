# `div24` (`section23/dfdl_expressions/expressions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `div24` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L7577-L7586) (lignes 7577–7586) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L986-L994`](../src/tdml/upstream_defects.rs#L986-L994) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `The expression result type 'Decimal' must be manually cast to 'Float'` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="div24" root="div24" model="XPathMath" description="Section 23 - DFDL Expressions - div"
    config="cfg_errorOnResultCoercion">
    <tdml:document></tdml:document>
      <tdml:errors>
        <tdml:error>result type</tdml:error>
        <tdml:error>Double</tdml:error>
        <tdml:error>must be manually cast</tdml:error>
        <tdml:error>Float</tdml:error>
      </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**XPath 2.0 / F&O §6.2.4 (`op:numeric-divide`)** stipule explicitement que la division `div` entre deux opérandes `xs:integer` ou `xs:decimal` retourne **`xs:decimal`** (et non `xs:double`). Seule la présence d'un opérande `xs:float` ou `xs:double` élargit le type de résultat.

## 2. Ce que notre implémentation fait aujourd'hui

Le vérificateur statique des types ([`crates/dfdl-hir/src/ir/path_validation/ast_checks.rs`](../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L628-L641) et [`crates/dfdl-hir/src/ir/path_validation/ast_checks.rs`](../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L680-L690)) infère `Decimal` conformément à XPath 2.0, puis exige un cast explicite (ou des branches de types compatibles) et émet `DFDLErrorKind::SchemaDefinition`. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L986-L994)) vérifie strictement la suite (`section23/dfdl_expressions/expressions.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `The expression result type 'Decimal' must be manually cast to 'Float'` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`xs:int(5) div xs:int(3)` donne `xs:decimal` selon XPath 2.0 F&O §6.2.4. Le test amont attend le type `Double` propre à Apache Daffodil (`DAFFODIL-2192`) alors que la coercition implicite `Decimal -> Float` est désactivée. Il s'agit d'un écart connu entre Apache Daffodil (`DAFFODIL-2192`) et la norme XPath 2.0 ; AI-DFDL suit la norme.

**Verdict :** Défaut avéré du test amont (dépendance au type non conforme `Double` de `DAFFODIL-2192`).

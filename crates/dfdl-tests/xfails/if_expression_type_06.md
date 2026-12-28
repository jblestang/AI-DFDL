# `if_expression_type_06` (`section23/dfdl_expressions/expressions2.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `if_expression_type_06` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions2.tdml`](../tests/daffodil/section23/dfdl_expressions/expressions2.tdml#L214-L224) (lignes 214–224) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L997-L1005`](../src/tdml/upstream_defects.rs#L997-L1005) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `If-expression branches must have similar types: Decimal vs String` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="if_expression_type_06" root="e5" model="s1"
    description="convert then and else parts of if expression.">
    <tdml:document>
      <tdml:documentPart type="bits">10</tdml:documentPart></tdml:document>
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
      <tdml:error>If-expression branches must have similar types</tdml:error>
      <tdml:error>Double</tdml:error>
      <tdml:error>String</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**XPath 2.0 / F&O §6.2.4 (`op:numeric-divide`)** stipule explicitement que la division `div` entre deux opérandes `xs:integer` ou `xs:decimal` retourne **`xs:decimal`** (et non `xs:double`). Seule la présence d'un opérande `xs:float` ou `xs:double` élargit le type de résultat.

## 2. Ce que notre implémentation fait aujourd'hui

Le vérificateur statique des types ([`crates/dfdl-hir/src/ir/path_validation/ast_checks.rs`](../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L628-L641) et [`crates/dfdl-hir/src/ir/path_validation/ast_checks.rs`](../../dfdl-hir/src/ir/path_validation/ast_checks.rs#L680-L690)) infère `Decimal` conformément à XPath 2.0, puis exige un cast explicite (ou des branches de types compatibles) et émet `DFDLErrorKind::SchemaDefinition`. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L997-L1005)) vérifie strictement la suite (`section23/dfdl_expressions/expressions2.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `If-expression branches must have similar types: Decimal vs String` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

L'expression `../count div 0.75` (`xs:unsignedByte div xs:decimal`) donne `xs:decimal` selon XPath 2.0 F&O §6.2.4, entrant en conflit de type avec l'autre branche `xs:string` du `if (...) then ... else ...`. Le test amont s'appuie sur le comportement non conforme `Double` d'Apache Daffodil (`DAFFODIL-2192`). Il s'agit d'un écart connu entre Apache Daffodil (`DAFFODIL-2192`) et la norme XPath 2.0 ; AI-DFDL suit la norme.

**Verdict :** Défaut avéré du test amont (dépendance au type non conforme `Double` de `DAFFODIL-2192`).

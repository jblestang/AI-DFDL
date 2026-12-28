# `predicate_02` (`section23/dfdl_expressions/expressions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `predicate_02` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L4374-L4389) (lignes 4374–4389) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L342-L350`](../src/tdml/upstream_defects.rs#L342-L350) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `General comparison operator '=' is not supported` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="predicate_02" root="e2"
    model="predicates" description="Section 23 - DFDL Expressions - DFDL-23-067R">

    <tdml:document>one,two;three,four;five,six</tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:e4>
          <ex:item>one</ex:item>
          <ex:item>two</ex:item>
          <ex:item>three</ex:item>
          <ex:p>one</ex:p>
        </ex:e4>
      </tdml:dfdlInfoset>
    </tdml:infoset>

  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §23.2 / §23.4** (`DFDL-23-067R`) interdit les opérateurs de comparaison générale XPath (`=`, `!=`, `<`, `<=`, `>`, `>=`) dans les expressions DFDL (seuls les opérateurs de comparaison de valeur `eq`, `ne`, `lt`, `le`, `gt`, `ge` sont autorisés) et impose que tout prédicat de chemin soit une expression entière.

## 2. Ce que notre implémentation fait aujourd'hui

Le parseur d'expressions ([`crates/dfdl-core/src/expr/parser.rs`](../../dfdl-core/src/expr/parser.rs#L350-L365)) rejette dès la compilation tout opérateur de comparaison générale (`=` ici) avec une erreur `DFDLErrorKind::SchemaDefinition` : *« General comparison operator '=' is not supported in DFDL expressions; use value comparison operator ('eq' or 'ne') instead »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L342-L350)) vérifie strictement la suite (`section23/dfdl_expressions/expressions.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `General comparison operator '=' is not supported` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test compagnon `predicate_03` dans la même suite `expressions.tdml` attend explicitement une *Schema Definition Error* sur ce même motif. En revanche, `predicate_02` (sur `root="e2"`) embarque un `<tdml:infoset><ex:e4>…</ex:e4></tdml:infoset>` copié-collé depuis `predicate_04` (le nom de racine ne correspond même pas au `root` déclaré).

**Verdict :** Défaut avéré du test amont (copier-coller de `<tdml:infoset>` sur un cas négatif SDE).

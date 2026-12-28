# `indexLimit` (`section23/dfdl_expressions/expressions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `indexLimit` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L3604-L3621) (lignes 3604–3621) |
| Classification | `MissingFixture` (Fichier de schéma ou de données absent du dépôt amont) |
| Registre AI-DFDL | [`upstream_defects.rs:L330-L338`](../src/tdml/upstream_defects.rs#L330-L338) |
| Sous-chaîne vérifiée | `Schema file 'csv_mod_hidden.dfdl.xsd' was not found` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="indexLimit" model="csv_mod_hidden.dfdl.xsd" root="file"
    description="Section 23 - Uses of Expression Language - DFDL-23-003R">
    <tdml:document>
      <tdml:documentPart type="file">csv_1.6m</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <file>
          <header>
            <title>last</title>
            <title>first</title>
            <title>sigil</title>
          </header>
          <scoop>lannister</scoop>
        </file>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

Test de limite d'indexation sur un fichier CSV de 1,6 Mo (`expressions.tdml:3604`).

## 2. Ce que notre implémentation fait aujourd'hui

Le compilateur échoue proprement à l'ouverture de la ressource manquante (`Schema file 'csv_mod_hidden.dfdl.xsd' was not found`). Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L330-L338)) vérifie strictement la suite (`section23/dfdl_expressions/expressions.tdml`), le type d'erreur (`None`) et la sous-chaîne exacte `Schema file 'csv_mod_hidden.dfdl.xsd' was not found` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le schéma externe `csv_mod_hidden.dfdl.xsd` et le jeu de données `csv_1.6m` sont **absents** du dépôt de tests amont copié dans ce repository.

**Verdict :** Fixture externe manquante dans le dépôt amont.

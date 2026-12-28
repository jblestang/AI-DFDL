# `exactly_one_05` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `exactly_one_05` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L11081-L11099) (lignes 11081–11099) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L542-L550`](../src/tdml/upstream_defects.rs#L542-L550) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `cannot have the dfdl:inputValueCalc property` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="exactly_one_05" root="exactly-one03"
    model="XPathFunctions" description="Section 23 - Functions - fn:exactly-one - DFDL-23-123R">

    <tdml:document>
      <tdml:documentPart type="text">name:Larry|</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <exactly-one03>
          <seq>
            <name>Larry</name>
          </seq>
          <choice>
            <notEnough>not enough info</notEnough>
          </choice>
        </exactly-one03>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §15.1** interdit explicitement de placer `dfdl:inputValueCalc` directement sur un élément branche d'un `<xs:choice>` (une branche de choix doit pouvoir consommer ou déterminer une représentation dans le flux).

## 2. Ce que notre implémentation fait aujourd'hui

Le compilateur de groupes ([`crates/dfdl-schema/src/compiler/groups.rs`](../../dfdl-schema/src/compiler/groups.rs#L1098-L1106)) rejette toute branche directe de `<xs:choice>` portant `dfdl:inputValueCalc` avec `DFDLErrorKind::SchemaDefinition` : *« Branch of choice '…' cannot have the dfdl:inputValueCalc property (DFDL §15.1) »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L542-L550)) vérifie strictement la suite (`section23/dfdl_functions/Functions.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `cannot have the dfdl:inputValueCalc property` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`exactly_one_05` utilise la racine `exactly-one03` de `Functions.tdml`, qui place `dfdl:inputValueCalc` directement sur la branche `notEnough` du `<xs:choice>`. Le test officiel passant `choice_with_inputvaluecalc` dans `choice.tdml` valide explicitement que ce schéma doit lever une SDE.

**Verdict :** Défaut avéré du test amont (schéma invalide selon DFDL §15.1).

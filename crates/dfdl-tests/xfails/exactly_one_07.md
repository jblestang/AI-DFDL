# `exactly_one_07` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `exactly_one_07` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L11136-L11155) (lignes 11136–11155) |
| Classification | `InvalidExpectedInfoset` (Infoset attendu invalide / contraire au standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L575-L583`](../src/tdml/upstream_defects.rs#L575-L583) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `does not have a simple value` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="exactly_one_07" root="exactly-one04"
    model="XPathFunctions" description="Section 23 - Functions - fn:exactly-one - DFDL-23-123R">

    <tdml:document>
      <tdml:documentPart type="text">first:Larry,last:Smith|</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <exactly-one03>
          <seq>
            <name>Larry</name>
            <name>Smith</name>
          </seq>
          <choice>
            <enough>enough</enough>
          </choice>
        </exactly-one03>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §23.2 / XPath 2.0** interdit d'extraire une valeur scalaire (atomisation dans un `dfdl:inputValueCalc` scalaire via `fn:exactly-one(...)`) à partir d'un élément complexe qui ne possède pas de valeur simple.

## 2. Ce que notre implémentation fait aujourd'hui

Lors de l'évaluation de l'expression ([`crates/dfdl-expression/src/lib.rs`](../../dfdl-expression/src/lib.rs#L1130-L1137) et [`crates/dfdl-expression/src/navigation/mod.rs`](../../dfdl-expression/src/navigation/mod.rs#L755-L820)), AI-DFDL rejette la tentative de lecture simple sur l'élément complexe `ex:seq` avec `DFDLErrorKind::SchemaDefinition` (*« Complex element '…' does not have a simple value »*). Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L575-L583)) vérifie strictement la suite (`section23/dfdl_functions/Functions.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `does not have a simple value` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`exactly_one_07` cible `root="exactly-one04"` (dont l'IVC appelle `fn:exactly-one` sur l'élément complexe `ex:seq`), mais attend un `<tdml:infoset><ex:exactly-one03><seq><name>Larry</name>…</seq></ex:exactly-one03>` copié-collé depuis un autre test : ni le nom de racine (`exactly-one03` ≠ `exactly-one04`), ni les noms des éléments enfants (`first`/`last`) ne correspondent au schéma.

**Verdict :** Défaut avéré du test amont (fixture TDML copiée-collée et IVC invalide).

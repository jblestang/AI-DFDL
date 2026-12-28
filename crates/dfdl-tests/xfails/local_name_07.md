# `local_name_07` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `local_name_07` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L12013-L12033) (lignes 12013–12033) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L564-L572`](../src/tdml/upstream_defects.rs#L564-L572) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `hiddenGroupRef as its model group` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="local_name_07" root="local-name07"
    model="XPathFunctions" description="Section 23 - Functions - fn:local-name - DFDL-23-125R">

    <tdml:document>
      <tdml:documentPart type="text">Dan,ssn:313-42-1999|dob:04/14/195|pw:Pa55w0rd</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <local-name07>
          <info>
            <name>Dan</name>
            <data/>
          </info>
          <provided1>password</provided1>
          <provided2>dob</provided2>
          <provided3>ssn</provided3>
        </local-name07>
      </tdml:dfdlInfoset>
    </tdml:infoset>

  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §14.2** interdit qu'un `<xs:complexType>` utilise directement une séquence `<xs:sequence dfdl:hiddenGroupRef="…"/>` comme unique groupe de modèle (la référence cachée doit être un membre à l'intérieur d'une séquence parente).

## 2. Ce que notre implémentation fait aujourd'hui

L'abaissement des types complexes ([`crates/dfdl-schema/src/compiler/lower/element/complex_type.rs`](../../dfdl-schema/src/compiler/lower/element/complex_type.rs#L125-L132)) rejette ce motif avec `DFDLErrorKind::SchemaDefinition` : *« A complex type cannot have a sequence with a hiddenGroupRef as its model group »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L564-L572)) vérifie strictement la suite (`section23/dfdl_functions/Functions.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `hiddenGroupRef as its model group` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

L'élément `local-name07` de `Functions.tdml` déclare `<xs:complexType><xs:sequence dfdl:hiddenGroupRef="ex:hiddenData"/></xs:complexType>`. Le test officiel passant `ComplexTypeWithHiddenGroupRefSequence1` dans `HiddenSequences.tdml` exige exactement cette même SDE.

**Verdict :** Défaut avéré du test amont (contradiction avec `HiddenSequences.tdml`).

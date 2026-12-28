# `indexOutOfBounds_01` (`section06/namespaces/namespaces.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `indexOutOfBounds_01` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml`](../tests/daffodil/section06/namespaces/namespaces.tdml#L1261-L1273) (lignes 1261–1273) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L875-L883`](../src/tdml/upstream_defects.rs#L875-L883) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `terminating delimiter does not have the same encoding as the content preceding it` |

## Extrait TDML amont

```xml
   <tdml:parserTestCase name="indexOutOfBounds_01"
    root="base4" model="multi_base_09.dfdl.xsd" description="import a schema - DFDL-6-007R">
    <tdml:document>
      <tdml:documentPart type="byte">35 35</tdml:documentPart>              <!-- UTF-8 for "55," -->
      <tdml:documentPart type="byte">00 41 00 3A 00 6F 00 6E 00 65 00 3A 00 41</tdml:documentPart>  <!-- UTF-16BE for "A:one:A" -->
    </tdml:document>
    <tdml:errors>
    <tdml:error>Processing Error</tdml:error>
    <tdml:error>Not enough data</tdml:error>
    <tdml:error>6</tdml:error><!-- start location -->
    <tdml:error>A:one:A</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.1** impose qu'un délimiteur terminateur / séparateur et le contenu textuel délimité qui le précède partagent un encodage compatible (aucun mélange silencieux `utf-8` / `utf-16be`).

## 2. Ce que notre implémentation fait aujourd'hui

La validation de schéma ([`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../dfdl-schema/src/compiler/lower/groups.rs#L2495-L2505)) détecte le mélange d'encodages sur `base4` et lève `DFDLErrorKind::SchemaDefinition` : *« terminating delimiter does not have the same encoding as the content preceding it »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L875-L883)) vérifie strictement la suite (`section06/namespaces/namespaces.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `terminating delimiter does not have the same encoding as the content preceding it` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`indexOutOfBounds_01` référence `model="multi_base_09.dfdl.xsd" root="base4"`, exactement la même racine que le test compagnon **passant** `multi_encoding_04` (qui exige une SDE à la compilation). Le commentaire et les données (`A:one:A`) visaient un autre élément racine : `root="base4"` a été copié-collé par erreur.

**Verdict :** Défaut avéré du test amont (`root="base4"` copié-collé par erreur).

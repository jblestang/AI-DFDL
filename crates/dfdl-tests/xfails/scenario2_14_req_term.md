# `scenario2_14_req_term` (`section07/escapeScheme/escapeScenarios.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `scenario2_14_req_term` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section07/escapeScheme/escapeScenarios.tdml`](../tests/daffodil/section07/escapeScheme/escapeScenarios.tdml#L410-L417) (lignes 410–417) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L1170-L1178`](../src/tdml/upstream_defects.rs#L1170-L1178) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `dfdl:terminator and dfdl:separator may not begin with` |

## Extrait TDML amont

```xml
  <parserTestCase name="scenario2_14_req_term" model="es2-2"
    description="Section 13 - escapeCharacter - DFDL-13-029R" root="e">
    <document>foo$$$//$;</document>
    <errors>
      <error>Parse Error</error>
      <error>Terminator '$;' not found</error>
    </errors>
  </parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.2.1** (`DFDL-13-029R`) interdit qu'un `dfdl:initiator`, `dfdl:terminator` ou `dfdl:separator` commence par le `dfdl:escapeCharacter`, `dfdl:escapeBlockStart` ou `dfdl:escapeEscapeCharacter` du schéma d'échappement actif (ambiguïté lexicale entre échappement et délimiteur de fin).

## 2. Ce que notre implémentation fait aujourd'hui

La validation d'escapeScheme ([`crates/dfdl-schema/src/compiler/annotations/escape_scheme.rs`](../../dfdl-schema/src/compiler/annotations/escape_scheme.rs#L395-L405)) contrôle systématiquement `initiator`, `terminator` et `separator` et lève `DFDLErrorKind::SchemaDefinition` : *« dfdl:initiator, dfdl:terminator and dfdl:separator may not begin with the dfdl:escapeCharacter, dfdl:escapeBlockStart or dfdl:escapeEscapeCharacter »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L1170-L1178)) vérifie strictement la suite (`section07/escapeScheme/escapeScenarios.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `dfdl:terminator and dfdl:separator may not begin with` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Ce test utilise une paire invalide : `dfdl:terminator="$;"` commence par `dfdl:escapeEscapeCharacter="$"` (schéma `es2-2`). Le test compagnon `scenario2_1` dans le même fichier `escapeScenarios.tdml` vérifie déjà que cette règle déclenche une SDE lorsqu'elle touche `separator` ; la spécification l'applique de manière identique à `terminator`.

**Verdict :** Défaut avéré du test amont (violation de GFD.240 §13.2.1 / `DFDL-13-029R`).

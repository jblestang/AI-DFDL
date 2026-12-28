# `dfdlULong_constructor_11` (`section23/dfdl_functions/Functions.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `dfdlULong_constructor_11` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml#L14626-L14636) (lignes 14626–14636) |
| Classification | `UpstreamTypo` (Faute de frappe ou troncature dans l'attente TDML) |
| Registre AI-DFDL | [`upstream_defects.rs:L864-L872`](../src/tdml/upstream_defects.rs#L864-L872) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `Cannot convert to type unsignedLong: For input string: "FFFFFFFFFFFFFFFG"` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="dfdlULong_constructor_11" root="dfdlULong11" model="constructorSchema"
    description="Section 23 - Constructor Functions - dfdl:unsignedLong()  - DFDL-23-077R">

    <tdml:document>
      <tdml:documentPart type="text"></tdml:documentPart>
    </tdml:document>
    <tdml:errors>
    	<tdml:error>Schema Definition Error</tdml:error>
    	<tdml:error>Cannot convert to type unsignedLong: For input string: "FFFFFFG"</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**XPath 2.0 / XSD 1.0 §3.3.21** (`xs:unsignedLong`) : la chaîne hexadécimale invalide `"FFFFFFFFFFFFFFFG"` (caractère `G` hors base 16) doit être rejetée par une erreur de conversion.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL lève `DFDLErrorKind::SchemaDefinition` avec la chaîne complète et exacte présente dans le schéma : *« Cannot convert to type unsignedLong: For input string: "FFFFFFFFFFFFFFFG" »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L864-L872)) vérifie strictement la suite (`section23/dfdl_functions/Functions.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `Cannot convert to type unsignedLong: For input string: "FFFFFFFFFFFFFFFG"` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le schéma `Functions.tdml:7149` passe littéralement `'xFFFFFFFFFFFFFFFG'` (15 `F` + `G`), tandis que le `<tdml:error>` tronque la chaîne à `'FFFFFFG'` (9 `F` manquants).

**Verdict :** Attente TDML tronquée (la chaîne exacte du schéma est `FFFFFFFFFFFFFFFG`).

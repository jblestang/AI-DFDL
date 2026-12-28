# `pl_nest_err` (`section12/lengthKind/PrefixedTests.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `pl_nest_err` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L2140-L2162) (lignes 2140–2162) |
| Classification | `ExpectedParseError` (Erreur de parsing (classe/message différent de l'attente amont)) |
| Registre AI-DFDL | [`upstream_defects.rs:L1255-L1263`](../src/tdml/upstream_defects.rs#L1255-L1263) |
| Type d'erreur exigé | `Some(DFDLErrorKind::Parse)` |
| Sous-chaîne vérifiée | `Insufficient bits in data. Needed 16 bit(s) but found only 0 available` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="pl_nest_err"
    root="pl_nest"
    model="lengthKindPrefixed-sde.dfdl.xsd">
    <tdml:document>
      <tdml:documentPart type="text"></tdml:documentPart>
    </tdml:document>
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
<!--
      <tdml:error>dfdl:prefixLengthType</tdml:error>
      <tdml:error>Nesting level</tdml:error>
      <tdml:error>prefixLengthNest1</tdml:error>
      <tdml:error>prefixLengthNest2</tdml:error>
      <tdml:error>prefixLengthNest3</tdml:error>

      The above errors should be correct due to excessive nesting
      when support for nested suspensions is implemented,
-->
      <tdml:error>Nested</tdml:error>
      <tdml:error>dfdl:lengthKind="prefixed"</tdml:error>
      <tdml:error>not supported</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.4** autorise les préfixes imbriqués ; en l'absence de limite normative basse (depth 3), une entrée vide `''` pour un préfixe binaire de 16 bits est une *Processing Error* (EOF / données insuffisantes).

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL compile la chaîne de préfixes de profondeur 3 (la limite de sécurité implémentée est 8, [`crates/dfdl-unparser/src/framing/prefix/mod.rs`](../../dfdl-unparser/src/framing/prefix/mod.rs#L880)), puis retourne au parsing une erreur `DFDLErrorKind::Parse` : *« Insufficient bits in data. Needed 16 bit(s) but found only 0 available »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L1255-L1263)) vérifie strictement la suite (`section12/lengthKind/PrefixedTests.tdml`), le type d'erreur (`Some(DFDLErrorKind::Parse)`) et la sous-chaîne exacte `Insufficient bits in data. Needed 16 bit(s) but found only 0 available` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`PrefixedTests.tdml:2140` fournit une entrée vide `''` en attendant le message *NYI* d'Apache Daffodil (*« Nested dfdl:lengthKind="prefixed" not supported »*). Notre moteur supportant l'imbrication bornée (≤ 8), l'erreur EOF est le résultat normatif correct.

**Verdict :** Obsolète face à une implémentation conforme Niveau 3 (attente d'un message NYI Daffodil).

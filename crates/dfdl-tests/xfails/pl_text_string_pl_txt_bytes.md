# `pl_text_string_pl_txt_bytes` (`section12/lengthKind/PrefixedTests.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `pl_text_string_pl_txt_bytes` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L797-L810) (lignes 797–810) |
| Classification | `RequiresTwoPassRoundTrip` (Aller-retour 1-pass mathématiquement impossible (twoPass requis)) |
| Registre AI-DFDL | [`upstream_defects.rs:L1008-L1016`](../src/tdml/upstream_defects.rs#L1008-L1016) |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="pl_text_string_pl_txt_bytes"
    root="pl_text_string_pl_txt_bytes"
    model="lengthKindPrefixed-text.dfdl.xsd">
    <tdml:document>
      <tdml:documentPart type="text">002</tdml:documentPart>
      <tdml:documentPart type="text">06</tdml:documentPart>
      <tdml:documentPart type="text">ábcde</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <pl_text_string_pl_txt_bytes>ábcde</pl_text_string_pl_txt_bytes>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.2.1 / §13.6** : avec `textNumberPadCharacter="%SP;"` et `textNumberPattern="#,##0.###"`, les préfixes numériques texte s'unparsent avec remplissage espace et non avec zéros non significatifs.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL parse correctement (Pass 1 conforme) et unparse avec le caractère de padding du schéma (`'  16ábcde'`). Le runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L792)) vérifie l'aller-retour en mode `twoPass`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test hérite de `onePass` alors que son test frère `pl_text_int_txt_bytes` (ligne 812) déclare explicitement `roundTrip="twoPass"` pour cette même raison (`'00206ábcde'` vs `'  16ábcde'`).

**Verdict :** Attente `onePass` erronée (`twoPass` requis comme sur le test compagnon).

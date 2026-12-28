# `zoned_vpattern_04` (`section13/zoned/pv.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `zoned_vpattern_04` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section13/zoned/pv.tdml`](../tests/daffodil/section13/zoned/pv.tdml#L381-L388) (lignes 381–388) |
| Classification | `RequiresTwoPassRoundTrip` (Aller-retour 1-pass mathématiquement impossible (twoPass requis)) |
| Registre AI-DFDL | [`upstream_defects.rs:L931-L939`](../src/tdml/upstream_defects.rs#L931-L939) |

## Extrait TDML amont

```xml
  <parserTestCase name="zoned_vpattern_04" root="money" model="zoned1">
    <document>y99</document>
    <infoset>
      <dfdlInfoset>
        <ex:money>-9.99</ex:money>
      </dfdlInfoset>
    </infoset>
  </parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §13.6** (`textNumberRep="zoned"`) : le motif `+0000000V00` impose **7 chiffres entiers obligatoires `0`** avant la virgule virtuelle `V`, donc une forme canonique à l'unparse (`p000000999`) plus large que l'entrée courte `'y99'`.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL parse correctement l'entrée (Pass 1 conforme) et unparse selon la largeur canonique du motif ([`crates/dfdl-unparser/src/element/text/mod.rs`](../../dfdl-unparser/src/element/text/mod.rs#L116)). Le runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L792)) rétrograde `onePass` en `twoPass` et vérifie l'identité de l'infoset après re-parsing.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Un aller-retour octet-à-octet `onePass` est mathématiquement impossible lorsque l'entrée (`'y99'`, 3 caractères) est plus courte que le nombre minimal de `'0'` imposés par `+0000000V00`.

**Verdict :** Aller-retour `onePass` impossible par construction (`twoPass` conforme à GFD.240 §13.6).

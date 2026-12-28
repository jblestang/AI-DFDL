# `test_sep_evdp_1` (`usertests/SepTests.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `test_sep_evdp_1` |
| Suite | [`crates/dfdl-tests/tests/daffodil/usertests/SepTests.tdml`](../tests/daffodil/usertests/SepTests.tdml#L637-L657) (lignes 637–657) |
| Classification | `RequiresTwoPassRoundTrip` (Aller-retour 1-pass mathématiquement impossible (twoPass requis)), `DaffodilLimitationWarning` (Avertissement de limitation propre à Apache Daffodil) |
| Registre AI-DFDL | [`upstream_defects.rs:L1095-L1103`](../src/tdml/upstream_defects.rs#L1095-L1103), [`upstream_defects.rs:L1106-L1114`](../src/tdml/upstream_defects.rs#L1106-L1114) |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="test_sep_evdp_1" root="input" model="s7"
    implementations="daffodil" roundTrip="onePass">
    <tdml:document>
      <tdml:documentPart type="text" replaceDFDLEntities="true">John,(),Doe</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <input>
          <FirstName>John</FirstName>
          <MiddleName></MiddleName>
          <LastName>Doe</LastName>
        </input>
      </tdml:dfdlInfoset>
    </tdml:infoset>
    <tdml:warnings>
      <tdml:warning>emptyValueDelimiterPolicyWarning</tdml:warning>
      <tdml:warning>none</tdml:warning>
      <tdml:warning>ignored</tdml:warning>
      <tdml:warning>both</tdml:warning>
    </tdml:warnings>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.1** (`dfdl:emptyValueDelimiterPolicy="none"`) stipule que lorsqu'un élément simple possède une représentation vide et que sa politique vaut `none`, **ni l'initiateur ni le terminateur ne sont émis** à l'unparse (`'John,,Doe'`).

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL implémente `emptyValueDelimiterPolicy="none"` conformément à §12.3.1 dans [`crates/dfdl-unparser/src/lib.rs`](../../dfdl-unparser/src/lib.rs#L3426) et n'émet **pas** le faux avertissement de limitation propre à Daffodil (`AUD-F07`). Le runner enregistre **deux entrées** pour ce cas : `RequiresTwoPassRoundTrip` ([`roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L792)) et `DaffodilLimitationWarning` ([`runner.rs`](../../dfdl-tests/src/tdml/runner.rs#L430)).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`SepTests.tdml:637-652` s'appuie explicitement sur le bug documenté d'Apache Daffodil (`emptyValueDelimiterPolicyWarning : 'none' ignored, 'both' used`), attendant à la fois cet avertissement et la sortie non conforme `'John,(),Doe'`. AI-DFDL émet `'John,,Doe'` et le round-trip `twoPass` retrouve exactement `<MiddleName/>`.

**Verdict :** Test amont dépendant d'une limitation non conforme d'Apache Daffodil (`AUD-F07`).

# `NumSeq_10` (`section12/lengthKind/DelimitedTests.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `NumSeq_10` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/DelimitedTests.tdml`](../tests/daffodil/section12/lengthKind/DelimitedTests.tdml#L710-L726) (lignes 710–726) |
| Classification | `TruncatedTestInput` (Donnée d'entrée tronquée ou terminateur final manquant) |
| Registre AI-DFDL | [`upstream_defects.rs:L975-L983`](../src/tdml/upstream_defects.rs#L975-L983) |
| Type d'erreur exigé | `Some(DFDLErrorKind::Parse)` |
| Sous-chaîne vérifiée | `Delimiter not found! Was looking for (%NL;) but found "end of input"` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="NumSeq_10" root="NS_10"
    model="lengthKindDelimited-Embedded.dfdl.xsd" description="Section 12 lengthKind-delimited - DFDL-12-038R">
    <tdml:document><![CDATA[1,2,3,4,5,6]]></tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
        <NS_10>
          <num>1</num>
          <num>2</num>
          <num>3</num>
          <num>4</num>
          <num>5</num>
          <num>6</num>
        </NS_10>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.2** (`dfdl:documentFinalTerminatorCanBeMissing="no"`) impose que le terminateur final (`%NL;`) soit présent à la fin du flux lorsque cette propriété vaut `no`.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL contrôle `can_omit_document_final_terminator_sir` ([`crates/dfdl-parser/src/lib.rs`](../../dfdl-parser/src/lib.rs#L2434-L2438)) et rejette l'entrée en `DFDLErrorKind::Parse` : *« Delimiter not found! Was looking for (%NL;) but found "end of input" »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L975-L983)) vérifie strictement la suite (`section12/lengthKind/DelimitedTests.tdml`), le type d'erreur (`Some(DFDLErrorKind::Parse)`) et la sous-chaîne exacte `Delimiter not found! Was looking for (%NL;) but found "end of input"` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`DelimitedTests.tdml` hérite de `documentFinalTerminatorCanBeMissing="no"` depuis `DFDLGeneralFormatBase.dfdl.xsd`, mais la donnée `'1,2,3,4,5,6'` omet le `%NL;` final obligatoire.

**Verdict :** Donnée d'entrée incomplète (terminateur `%NL;` final manquant selon GFD.240 §12.3.2).

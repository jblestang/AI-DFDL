# `pl_complexContentLengthCharacters_utf8_1` (`section12/lengthKind/PrefixedTests.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `pl_complexContentLengthCharacters_utf8_1` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml`](../tests/daffodil/section12/lengthKind/PrefixedTests.tdml#L2612-L2635) (lignes 2612–2635) |
| Classification | `UpstreamDisabledPositive` (Test positif désactivé / stub NYI amont) |
| Registre AI-DFDL | [`upstream_defects.rs:L1244-L1252`](../src/tdml/upstream_defects.rs#L1244-L1252) |
| Override XML (vérifié) | `<ex:root10 xmlns:ex="http://example.com"><s>ABC</s><e>3</e></ex:root10>` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="pl_complexContentLengthCharacters_utf8_1"
                       model="lengthKindPrefixed-3"
                       root="root10">
    <tdml:document>
      <tdml:documentPart type="byte">00 00 00 03</tdml:documentPart>
      <tdml:documentPart type="text" encoding="utf-8">ABC</tdml:documentPart>
    </tdml:document>
    <!--
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:root10>
          <s>ABC</s>
          <e>3</e>
        </ex:root10>
      </tdml:dfdlInfoset>
    </tdml:infoset> -->
    <tdml:errors>
      <tdml:error>Schema Definition Error</tdml:error>
      <tdml:error>Unparsing</tdml:error>
      <tdml:error>dfdl:lengthKind='prefixed'</tdml:error>
      <tdml:error>dfdl:lengthUnits='characters'</tdml:error>
      <tdml:error>variable-width encoding</tdml:error>
    </tdml:errors>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.4** autorise `dfdl:lengthKind="prefixed"` combiné à `dfdl:lengthUnits="characters"` sur un élément complexe en encodage à largeur variable (UTF-8).

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL implémente le comptage de caractères UTF-8 sur préfixe complexe ([`crates/dfdl-parser/src/element/checks/prefix.rs`](../../dfdl-parser/src/element/checks/prefix.rs#L502-L510)) et produit `<ex:root10 xmlns:ex="http://example.com"><s>ABC</s><e>3</e></ex:root10>`, vérifié par `override_expected_xml`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test amont `PrefixedTests.tdml:2612` attendait la SDE *NYI* propre à Apache Daffodil pour cette combinaison. Fait révélateur : l'infoset commenté dans le fichier TDML correspond **caractère pour caractère** à la sortie conforme d'AI-DFDL.

**Verdict :** Obsolète face à une implémentation conforme Niveau 3 (infoset conforme déjà commenté dans le TDML).

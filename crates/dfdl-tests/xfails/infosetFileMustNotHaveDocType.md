# `infosetFileMustNotHaveDocType` (`section00/general/disallowDocTypes.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `infosetFileMustNotHaveDocType` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/disallowDocTypes.tdml`](../tests/daffodil/section00/general/disallowDocTypes.tdml#L75-L81) (lignes 75–81) |
| Classification | `ExpectedInfosetXmlError` (Auto-test anti-XXE sans `<tdml:errors>` (intercept Scala)) |
| Registre AI-DFDL | [`upstream_defects.rs:L375-L383`](../src/tdml/upstream_defects.rs#L375-L383) |
| Sous-chaîne vérifiée | `DOCTYPE` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="infosetFileMustNotHaveDocType" root="root"
                       model="s1">
    <tdml:document/>
    <tdml:infoset>
      <tdml:dfdlInfoset type="file">hasDocType-infoset.xml</tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

Comme `stringAsXml_09`, ce test valide la politique anti-XXE interdisant `<!DOCTYPE` dans les fichiers XML d'infoset externes.

## 2. Ce que notre implémentation fait aujourd'hui

Notre parseur XML ([`crates/dfdl-xml/src/reader.rs`](../../dfdl-xml/src/reader.rs#L1854-L1858)) rejette correctement la déclaration `<!DOCTYPE`. Le module [`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L729) vérifie explicitement la présence de `DOCTYPE` dans l'erreur XML retournée.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le fichier `disallowDocTypes.tdml` **ne déclare aucun `<tdml:errors>`** : il repose sur le pilote Scala `TestDisallowDocTypes.scala` qui entoure `runOneTest` d'un `intercept[TDMLException]`. Exécuté seul selon la sémantique TDML standard, le test échoue artificiellement alors que le rejet attendu a bien lieu.

**Verdict :** Artifice du harnais Scala amont (`intercept[TDMLException]` absent du TDML).

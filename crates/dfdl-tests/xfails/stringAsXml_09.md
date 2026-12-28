# `stringAsXml_09` (`infoset/stringAsXML.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `stringAsXml_09` |
| Suite | [`crates/dfdl-tests/tests/daffodil/infoset/stringAsXML.tdml`](../tests/daffodil/infoset/stringAsXML.tdml#L62-L70) (lignes 62–70) |
| Classification | `ExpectedParseError` (Erreur de parsing (classe/message différent de l'attente amont)) |
| Registre AI-DFDL | [`upstream_defects.rs:L749-L757`](../src/tdml/upstream_defects.rs#L749-L757) |
| Type d'erreur exigé | `Some(DFDLErrorKind::Parse)` |
| Sous-chaîne vérifiée | `DOCTYPE is disallowed` |

## Extrait TDML amont

```xml
  <parserTestCase name="stringAsXml_09" root="binMessage"
                  model="/org/apache/daffodil/infoset/stringAsXml/namespaced/xsd/binMessage.dfdl.xsd">
    <document>
      <documentPart type="file">stringAsXml/namespaced/binMessage_08.dat</documentPart>
    </document>
    <errors>
      <error>Undeclared general entity "name"</error>
    </errors>
  </parserTestCase>
```

## 1. Notre compréhension du standard

**XML 1.0** permet syntaxiquement une sous-DTD interne, mais les recommandations de sécurité OWASP / anti-XXE (ainsi que la politique de durcissement Daffodil moderne sur les documents XML non fiables) imposent de refuser `<!DOCTYPE` dans les payloads XML embarqués.

## 2. Ce que notre implémentation fait aujourd'hui

Le lecteur XML durci de couche 0 ([`crates/dfdl-xml/src/reader.rs`](../../dfdl-xml/src/reader.rs#L1854-L1858)) interdit strictement toute déclaration `<!DOCTYPE` (anti-XXE). Lors du parsing `stringAsXml`, `dfdl_xml::validate_well_formed_xml_document` retourne donc `DFDLErrorKind::Parse` avec le message `DOCTYPE is disallowed`. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L749-L757)) vérifie strictement la suite (`infoset/stringAsXML.tdml`), le type d'erreur (`Some(DFDLErrorKind::Parse)`) et la sous-chaîne exacte `DOCTYPE is disallowed` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`binMessage_08.dat` embarque `<!DOCTYPE root [ <!ENTITY name "Entity"> ]>` et le test attend l'erreur Woodstox *« Undeclared general entity "name" »* émise uniquement après avoir accepté la déclaration `<!DOCTYPE`. Notre rejet anticipé anti-XXE est un choix de sécurité délibéré et plus sûr.

**Verdict :** Rejet sécuritaire anti-XXE intentionnel (divergence assumée avec Woodstox).

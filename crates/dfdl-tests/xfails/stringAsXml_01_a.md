# `stringAsXml_01_a` (`infoset/stringAsXML.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `stringAsXml_01_a` |
| Suite | [`crates/dfdl-tests/tests/daffodil/infoset/stringAsXML.tdml`](../tests/daffodil/infoset/stringAsXML.tdml#L28-L37) (lignes 28–37) |
| Classification | `CustomSpiValidator` (Validateur SPI JVM personnalisé) |
| Registre AI-DFDL | [`upstream_defects.rs:L721-L729`](../src/tdml/upstream_defects.rs#L721-L729) |

## Extrait TDML amont

```xml
  <parserTestCase name="stringAsXml_01_a" root="binMessage"
                       model="/org/apache/daffodil/infoset/stringAsXml/namespaced/xsd/binMessage.dfdl.xsd"
                       validation="TestStringAsXmlValidator">
    <document>
      <documentPart type="file">stringAsXml/namespaced/binMessage_01.dat</documentPart>
    </document>
    <infoset>
      <dfdlInfoset type="file">stringAsXml/namespaced/binMessage_01.dat.xml</dfdlInfoset>
    </infoset>
  </parserTestCase>
```

## 1. Notre compréhension du standard

La validation `validation="TestStringAsXmlValidator"` invoque un **plugin validateur SPI Java** d'Apache Daffodil (`org.apache.daffodil.infoset.stringAsXml.TestStringAsXmlValidator`) externe au schéma DFDL/XSD et hors de la norme OGF GFD.240.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL parse et vérifie **strictement** l'infoset (y compris la bonne formation XML via `dfdl_xml::validate_well_formed_xml_document` dans [`crates/dfdl-xml/src/reader.rs`](../../dfdl-xml/src/reader.rs#L1899)). Seule la vérification des erreurs issues du plugin SPI Java est ignorée par [`crates/dfdl-tests/src/tdml/runner.rs`](../../dfdl-tests/src/tdml/runner.rs#L508-L525) (`CustomSpiValidator`).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`stringAsXml_01_a` dépend d'une classe de validation Java compilée dans les tests JVM de Daffodil. L'absence de cette classe en Rust ne traduit pas un défaut de parsing DFDL.

**Verdict :** Non applicable (validateur SPI Java hors périmètre DFDL 1.0 ; infoset vérifié strictement).

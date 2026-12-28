# `gzipLayer1` (`layers/TestGzipFoldB64.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `gzipLayer1` |
| Suite | [`crates/dfdl-tests/tests/daffodil/layers/TestGzipFoldB64.tdml`](../tests/daffodil/layers/TestGzipFoldB64.tdml#L24-L49) (lignes 24–49) |
| Classification | `NonDeterministicCodecOutput` (Sortie compressée DEFLATE non déterministe (RFC 1951/1952)) |
| Registre AI-DFDL | [`upstream_defects.rs:L920-L928`](../src/tdml/upstream_defects.rs#L920-L928) |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="gzipLayer1" root="root" model="exampleGzipLayer.dfdl.xsd">
    <tdml:document>
      <tdml:documentPart type="byte"><![CDATA[
      000000D41F8B08000000000000FF4D904176C3200C44AF3207C8F33DBA6F0F40CCD8568391
      8B44D3DC3EC2C9A2EFB1013EF3357C6E6288F5DDCD61BA137BCA443FE0FC73F8967C5C4B75
      D6CC0C575C8984857714A93414ADEB848F25D800B794036045632A67C605E2B86B2F19553D
      805FBE889F2ECE70E2AA4DEA3AA2E3519EF065842E58D2AEDD02530F8DB640832A8F26F3B9
      4DF511CA712437BE27ADDE34F739F8598F20D7CD875566460BEBB4CB10CAD989C9846D684D
      F6A33CA2F9ED6CFEBF5DCC7168C4169ABDBEE46D139B9E8B9C8E093C010000616674657247
      7A6970]]>
      </tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <ex:root>
          <len>212</len>
          <data>
            <contents>
              <text><![CDATA[This is just some made up text that is intended to be a few lines long. If this had been real text, it would not have been quite so boring to read. Use of famous quotes or song lyrics or anything like that introduces copyright notice issues, so it is easier to simply make up a few lines of pointless text like this.]]></text>
            </contents>
          </data>
          <after>afterGzip</after>
        </ex:root>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**RFC 1951 (DEFLATE)** et **RFC 1952 (GZIP)** autorisent plusieurs flux binaires compressés valides pour la même donnée non compressée (selon les heuristiques LZ77/Huffman et l'en-tête OS). L'identité bit-à-bit entre deux implémentations DEFLATE distinctes n'est pas requise par le standard.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL utilise son layer GZIP Rust pur ([`crates/dfdl-layers/src/gzip.rs`](../../dfdl-layers/src/gzip.rs)) basé sur `miniz_oxide`. Le runner ([`crates/dfdl-tests/src/tdml/roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L796) et [`roundtrip.rs`](../../dfdl-tests/src/tdml/roundtrip.rs#L1000)) vérifie que la re-décompression du flux émis reproduit strictement le même infoset (`twoPass`).

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le parsing (Pass 1) réussit intégralement ; seul l'unparse de re-compression diverge octet-à-octet de la sortie OpenJDK. Les octets produits par `miniz_oxide` diffèrent légitimement de ceux de `java.util.zip.GZIPOutputStream` (JDK) tout en étant des flux GZIP valides et sans perte.

**Verdict :** Non-déterminisme légitime de DEFLATE (vérification `twoPass` d'infoset réussie).

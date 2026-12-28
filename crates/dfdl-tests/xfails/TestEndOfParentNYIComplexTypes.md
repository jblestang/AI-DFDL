# `TestEndOfParentNYIComplexTypes` (`section12/lengthKind/EndOfParentTests.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `TestEndOfParentNYIComplexTypes` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section12/lengthKind/EndOfParentTests.tdml`](../tests/daffodil/section12/lengthKind/EndOfParentTests.tdml#L72-L83) (lignes 72–83) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L1129-L1137`](../src/tdml/upstream_defects.rs#L1129-L1137) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `endOfParent` |

## Extrait TDML amont

```xml
	<tdml:parserTestCase name="TestEndOfParentNYIComplexTypes"
		root="parentCT" model="endOfParent-Embedded.dfdl.xsd" description="lengthKind is endOfParent">
		<tdml:document><![CDATA[{X1.Y1.,X2.Y2.,X3.Y3.}]]></tdml:document>
		<tdml:errors>
			<tdml:error>Schema Definition Error</tdml:error>
			<tdml:error>not</tdml:error>
			<tdml:error>implemented</tdml:error>
			<tdml:error>endOfParent</tdml:error>
			<tdml:error>complex</tdml:error>
			<tdml:error>type</tdml:error>
		</tdml:errors>
	</tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §12.3.7** (`dfdl:lengthKind="endOfParent"`) interdit d'utiliser `endOfParent` sur un élément tableau (`maxOccurs="unbounded"` / tableau) ainsi qu'à l'intérieur d'un élément parent dont le `lengthKind` est `delimited`.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL implémente `lengthKind="endOfParent"` et applique les contraintes normatives de GFD.240 §12.3.7 dans [`crates/dfdl-hir/src/ir/validation.rs`](../../dfdl-hir/src/ir/validation.rs#L574-L650). La compilation rejette ce schéma avec `DFDLErrorKind::SchemaDefinition` en citant la violation §12.3.7 et non un message *« not implemented »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L1129-L1137)) vérifie strictement la suite (`section12/lengthKind/EndOfParentTests.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `endOfParent` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

Le test amont attendait le message stub *NYI* propre à Apache Daffodil (*« not implemented »*). AI-DFDL implémentant la fonctionnalité, il émet la véritable SDE normative GFD.240 §12.3.7.

**Verdict :** Obsolète face à une implémentation conforme (attente d'un message NYI Daffodil).

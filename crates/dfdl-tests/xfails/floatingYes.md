# `floatingYes` (`section00/general/tunables.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `floatingYes` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/tunables.tdml`](../tests/daffodil/section00/general/tunables.tdml#L661-L675) (lignes 661–675) |
| Classification | `ExpectedSchemaError` (Erreur de schéma (SDE) exigée par le standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L1233-L1241`](../src/tdml/upstream_defects.rs#L1233-L1241) |
| Type d'erreur exigé | `Some(DFDLErrorKind::SchemaDefinition)` |
| Sous-chaîne vérifiée | `Optional or array floating elements must have dfdl:occursCountKind='parsed'` |

## Extrait TDML amont

```xml
	<tdml:parserTestCase
		name="floatingYes" root="root"
		model="floatingYes" description="Tunables - maxOccursBounds"
		config="cfg_requireFloatingPropertyFalse">

		<tdml:document>
			<tdml:documentPart type="text">1234</tdml:documentPart>
		</tdml:document>

    <tdml:errors>
      <tdml:error>floating='yes'</tdml:error>
      <tdml:error>is not supported</tdml:error>
    </tdml:errors>

  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §14.4** (`dfdl:floating="yes"`) impose que tout élément flottant optionnel ou tableau (`maxOccurs > 1` ou `unbounded`) déclare `dfdl:occursCountKind="parsed"`.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL implémente `floating="yes"` et vérifie la contrainte normative dans [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../dfdl-schema/src/compiler/lower/groups.rs#L1950-L1960), émettant `DFDLErrorKind::SchemaDefinition` : *« Optional or array floating elements must have dfdl:occursCountKind='parsed' »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L1233-L1241)) vérifie strictement la suite (`section00/general/tunables.tdml`), le type d'erreur (`Some(DFDLErrorKind::SchemaDefinition)`) et la sous-chaîne exacte `Optional or array floating elements must have dfdl:occursCountKind='parsed'` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`tunables.tdml::floatingYes` déclare `floating="yes"`, `maxOccurs="unbounded"` et `occursCountKind="implicit"` en attendant le message NYI d'Apache Daffodil (*« floating='yes' is not supported »*). Notre moteur émet à la place la vraie SDE normative §14.4.

**Verdict :** Obsolète face à une implémentation conforme (attente d'un message NYI Daffodil).

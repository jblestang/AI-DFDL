# `encodingErrorPolicyError` (`section00/general/tunables.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `encodingErrorPolicyError` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section00/general/tunables.tdml`](../tests/daffodil/section00/general/tunables.tdml#L695-L723) (lignes 695–723) |
| Classification | `InvalidExpectedInfoset` (Infoset attendu invalide / contraire au standard) |
| Registre AI-DFDL | [`upstream_defects.rs:L1149-L1157`](../src/tdml/upstream_defects.rs#L1149-L1157) |
| Type d'erreur exigé | `Some(DFDLErrorKind::Parse)` |
| Sous-chaîne vérifiée | `Left over data. Consumed 32 bit(s) with 8 bit(s) remaining` |

## Extrait TDML amont

```xml
	<tdml:parserTestCase
		name="encodingErrorPolicyError" root="root"
		model="encodingErrorPolicyError" description="Tunables - maxOccursBounds"
		config="cfg_requireEncodingErrorPolicyPropertyFalse">

		<tdml:document>
			<tdml:documentPart type="text">1234</tdml:documentPart>
			<tdml:documentPart type="byte">80</tdml:documentPart> <!-- invalid in US-ASCII -->
		</tdml:document>

    <tdml:warnings>
      <tdml:warning>dfdl:encodingErrorPolicy="error"</tdml:warning>
      <tdml:warning>is not yet implemented</tdml:warning>
      <tdml:warning>'replace' value will be used</tdml:warning>
    </tdml:warnings>

		<tdml:infoset>
			<tdml:dfdlInfoset>
        <ex:root>
          <ex:char>1</ex:char>
          <ex:char>2</ex:char>
          <ex:char>3</ex:char>
          <ex:char>4</ex:char>
          <ex:char>&#xFFFD;</ex:char> <!-- unicode replacement character -->
        </ex:root>
      </tdml:dfdlInfoset>
    </tdml:infoset>

  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

**OGF GFD.240 (DFDL 1.0) §11.1** (`dfdl:encodingErrorPolicy="error"`) exige que tout octet invalide dans l'encodage actif (ici `0x80` en `US-ASCII` strict) déclenche une *Processing Error*, et **non** une substitution silencieuse par `U+FFFD`.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL implémente strictement `encodingErrorPolicy="error"` ([`crates/dfdl-parser/src/element/occurrence/complex.rs`](../../dfdl-parser/src/element/occurrence/complex.rs#L250-L258) et [`crates/dfdl-hir/src/properties/resolution/framing.rs`](../../dfdl-hir/src/properties/resolution/framing.rs#L398-L403)). Le tableau non borné s'arrête avant `0x80`, produisant `DFDLErrorKind::Parse` : *« Left over data. Consumed 32 bit(s) with 8 bit(s) remaining »*. Le runner TDML ([`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs#L1149-L1157)) vérifie strictement la suite (`section00/general/tunables.tdml`), le type d'erreur (`Some(DFDLErrorKind::Parse)`) et la sous-chaîne exacte `Left over data. Consumed 32 bit(s) with 8 bit(s) remaining` afin qu'aucune régression non liée ne puisse se masquer derrière ce `xfailed`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`tunables.tdml:684` attend à la fois un avertissement propre à Daffodil (*« encodingErrorPolicy='error' is not yet implemented, replace value will be used »*) et un caractère `U+FFFD`. AI-DFDL implémentant la norme §11.1, il rejette correctement l'octet invalide `0x80`.

**Verdict :** Obsolète face à une implémentation conforme (attente du fallback NYI Daffodil).

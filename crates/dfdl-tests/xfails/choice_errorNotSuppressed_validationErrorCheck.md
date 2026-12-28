# `choice_errorNotSuppressed_validationErrorCheck` (`section02/validation_errors/Validation.tdml`)

| Champ | Valeur |
| :--- | :--- |
| Test TDML | `choice_errorNotSuppressed_validationErrorCheck` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section02/validation_errors/Validation.tdml`](../tests/daffodil/section02/validation_errors/Validation.tdml#L1965-L1994) (lignes 1965–1994) |
| Classification | `ExpectedRunnerSelfTestFailure` (Auto-test négatif du runner Scala (`DUMMYERROR`)) |
| Registre AI-DFDL | [`upstream_defects.rs:L1030-L1038`](../src/tdml/upstream_defects.rs#L1030-L1038) |
| Sous-chaîne vérifiée | `DUMMYERROR` |

## Extrait TDML amont

```xml
  <tdml:parserTestCase name="choice_errorNotSuppressed_validationErrorCheck"
    root="root4b" model="choiceValidation" description="Section 02 - Validation errors cannot be suppressed by points of uncertainty - DFDL-2-027R"
    validation="on">

    <tdml:document>20</tdml:document>
    <tdml:errors>

      <!-- Final Error -->
      <tdml:error>Parse Error</tdml:error>
      <tdml:error>All choice alternatives failed</tdml:error>
      
      <!-- Failure for branch1:e2  -->
      <tdml:error>Parse Error</tdml:error>
      <tdml:error>xs:nonNegativeInteger</tdml:error>
      <tdml:error>Unable to parse</tdml:error>
      <tdml:error>empty string</tdml:error>

      <!-- Failure for branch2  -->
      <tdml:error>Parse Error</tdml:error>
      <tdml:error>Alternative failed. Reason(s): List(Parse Error: Init('C') - branch2: Delimiter not found!</tdml:error>
      <tdml:error>Was looking for (C) but found "2" instead</tdml:error>
    </tdml:errors>

    <tdml:validationErrors>
        
		  <tdml:error>DUMMYERROR</tdml:error>

		</tdml:validationErrors>

  </tdml:parserTestCase>
```

## 1. Notre compréhension du standard

Ce test est un **auto-test du runner TDML Apache Daffodil** et non un test de conformité au langage DFDL 1.0.

## 2. Ce que notre implémentation fait aujourd'hui

AI-DFDL produit l'erreur d'exécution attendue dans `<tdml:errors>` ; [`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs) vérifie via `is_runner_self_test_failure` que la sentinelle `DUMMYERROR` figure bien dans `<tdml:validationErrors>`.

## 3. Pourquoi nous pensons que le test n'est pas correct (ou non applicable)

`Validation.tdml` exige volontairement un `<tdml:validationErrors><tdml:error>DUMMYERROR</tdml:error>` inexistant afin de tester en Scala que `TestValidation.scala` capture bien une `TDMLException`. Le cas est conçu pour échouer dans tout runner TDML conforme.

**Verdict :** Auto-test négatif du harnais Scala amont (non applicable comme test DFDL).

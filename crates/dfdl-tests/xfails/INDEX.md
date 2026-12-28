# Index des fiches d'analyse XFailed TDML (90 cas uniques / 91 entrées)

Source de vérité exécutable : [`crates/dfdl-tests/src/tdml/upstream_defects.rs`](../src/tdml/upstream_defects.rs)  
Synthèse transverse : [`crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md`](../UPSTREAM_TDML_DEFECTS.md)

- **Cas officiels Apache Daffodil TDML (`xfailed`)** : **88** (sur 4 689 cas exécutés ; 4 601 passés, **0 échec**)
- **Cas externes DFDLSchemas (`Syslog`)** : **2** (`syslog_5424_example_02` dans `testsSolarwinds.tdml` et `testsSyslog.tdml`)
- **Total des entrées `UPSTREAM_TDML_DEFECTS`** : **91** (`usertests/SepTests.tdml::test_sep_evdp_1` porte 2 entrées combinées en une seule fiche : `RequiresTwoPassRoundTrip` + `DaffodilLimitationWarning`).
- **Fichiers `.tdml` malformés ignorés avant exécution (2)** : voir [`UPSTREAM_TDML_DEFECTS.md`](../UPSTREAM_TDML_DEFECTS.md) (`hasDocType.tdml` anti-XXE et `escapeScheme.tdml` attribut dupliqué XML 1.0, dont les 23 scénarios valides sont couverts par [`escape_scheme_conformance.rs`](../tests/escape_scheme_conformance.rs)).


## 1. Violations normatives — SDE attendue par le standard (21)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`predicate_02`](predicate_02.md) | `section23/dfdl_expressions/expressions.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (copier-coller de `<tdml:infoset>` sur un cas négatif SDE). |
| [`more_count_0`](more_count_0.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (contradiction avec GFD.240 §23.5.3 et les tests compagnons passants). |
| [`more_count_1`](more_count_1.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (contradiction avec GFD.240 §23.5.3 et les tests compagnons passants). |
| [`more_count_1b_2`](more_count_1b_2.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (contradiction avec GFD.240 §23.5.3 et les tests compagnons passants). |
| [`more_count_2`](more_count_2.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (contradiction avec GFD.240 §23.5.3 et les tests compagnons passants). |
| [`exactly_one_05`](exactly_one_05.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (schéma invalide selon DFDL §15.1). |
| [`exactly_one_06`](exactly_one_06.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (schéma invalide selon DFDL §15.1). |
| [`local_name_07`](local_name_07.md) | `section23/dfdl_functions/Functions.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (contradiction avec `HiddenSequences.tdml`). |
| [`indexOutOfBounds_01`](indexOutOfBounds_01.md) | `section06/namespaces/namespaces.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (`root="base4"` copié-collé par erreur). |
| [`div24`](div24.md) | `section23/dfdl_expressions/expressions.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (dépendance au type non conforme `Double` de `DAFFODIL-2192`). |
| [`if_expression_type_06`](if_expression_type_06.md) | `section23/dfdl_expressions/expressions2.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (dépendance au type non conforme `Double` de `DAFFODIL-2192`). |
| [`multiple_axis_01`](multiple_axis_01.md) | `section23/dfdl_expressions/expressions.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (usage erroné de l'axe `parent::` sur un frère). |
| [`TestEndOfParentNYIComplexTypes`](TestEndOfParentNYIComplexTypes.md) | `section12/lengthKind/EndOfParentTests.tdml` | `ExpectedSchemaError` | Obsolète face à une implémentation conforme (attente d'un message NYI Daffodil). |
| [`TestEndOfParentNYISimpleTypes`](TestEndOfParentNYISimpleTypes.md) | `section12/lengthKind/EndOfParentTests.tdml` | `ExpectedSchemaError` | Obsolète face à une implémentation conforme (attente d'un message NYI Daffodil). |
| [`scenario2_11_req_term`](scenario2_11_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (violation de GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`scenario2_14_req_term`](scenario2_14_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (violation de GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`scenario4_7_req_term`](scenario4_7_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (violation de GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`scenario4_9_req_term`](scenario4_9_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (violation de GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`scenario4_10_req_term`](scenario4_10_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (violation de GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`scenario4_12_req_term`](scenario4_12_req_term.md) | `section07/escapeScheme/escapeScenarios.tdml` | `ExpectedSchemaError` | Défaut avéré du test amont (violation de GFD.240 §13.2.1 / `DFDL-13-029R`). |
| [`floatingYes`](floatingYes.md) | `section00/general/tunables.tdml` | `ExpectedSchemaError` | Obsolète face à une implémentation conforme (attente d'un message NYI Daffodil). |

## 2. Infosets attendus invalides ou contraires au standard (3)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`exactly_one_07`](exactly_one_07.md) | `section23/dfdl_functions/Functions.tdml` | `InvalidExpectedInfoset` | Défaut avéré du test amont (fixture TDML copiée-collée et IVC invalide). |
| [`infnanCaseInsensitive`](infnanCaseInsensitive.md) | `section13/text_number_props/TextNumberProps.tdml` | `InvalidExpectedInfoset` | Défaut avéré du test amont (violation de la portée lexicale GFD.240 §8.1). |
| [`encodingErrorPolicyError`](encodingErrorPolicyError.md) | `section00/general/tunables.tdml` | `InvalidExpectedInfoset` | Obsolète face à une implémentation conforme (attente du fallback NYI Daffodil). |

## 3. Infosets attendus obsolètes (substitués et revérifiés) (9)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`dateTimePattern02`](dateTimePattern02.md) | `section05/simple_types/SimpleTypes.tdml` | `StaleExpectedInfoset` | Infoset attendu obsolète amont (`DAFFODIL-521`, commenté dans Daffodil). |
| [`bitOrderDocument`](bitOrderDocument.md) | `section05/simple_types/BitOrder.tdml` | `StaleExpectedInfoset` | Infoset attendu obsolète amont (`DFDL-1001`). |
| [`bitOrderChange`](bitOrderChange.md) | `section05/simple_types/BitOrder.tdml` | `StaleExpectedInfoset` | Infoset attendu obsolète amont (`DFDL-1001`). |
| [`bitOrderTypeByte`](bitOrderTypeByte.md) | `section05/simple_types/BitOrder.tdml` | `StaleExpectedInfoset` | Infoset attendu obsolète amont (`DFDL-1001`). |
| [`comparison_operators_46a`](comparison_operators_46a.md) | `section23/dfdl_expressions/expressions.tdml` | `StaleExpectedInfoset` | Infoset attendu incohérent (contradiction avec XSD 1.0 §3.2.7.4 et XPath 2.0 §10.4.6). |
| [`date_constructor_02a`](date_constructor_02a.md) | `section23/dfdl_functions/Functions.tdml` | `StaleExpectedInfoset` | Défaut avéré du test amont (contradiction directe avec `date_constructor_02`). |
| [`xsDateTime_constructor_03`](xsDateTime_constructor_03.md) | `section23/dfdl_functions/Functions.tdml` | `StaleExpectedInfoset` | Infoset attendu obsolète amont (perte du `+00:00` présent dans l'entrée). |
| [`exactly_one_01`](exactly_one_01.md) | `section23/dfdl_functions/Functions.tdml` | `StaleExpectedInfoset` | Défaut avéré du test amont (`1` écrit au lieu de `true` pour `xs:boolean`). |
| [`dateCalendarCenturyStart`](dateCalendarCenturyStart.md) | `section05/simple_types/SimpleTypes.tdml` | `StaleExpectedInfoset` | Infoset attendu obsolète (fenêtre glissante GFD.240 §13.11 dépendante de l'année d'exécution). |

## 4. Tests positifs désactivés ou stubs NYI Daffodil (Niveau 3) (6)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`nonNeg_constructor_02a`](nonNeg_constructor_02a.md) | `section23/dfdl_functions/Functions.tdml` | `UpstreamDisabledPositive` | Défaut avéré du test amont (contradiction directe avec `nonNeg_constructor_02`). |
| [`InputValueCalc_global_elem`](InputValueCalc_global_elem.md) | `section17/calc_value_properties/inputValueCalc.tdml` | `UpstreamDisabledPositive` | Test amont désactivé / stub inachevé (`Placeholder`). |
| [`pl_complexContentLengthCharacters_utf8_1`](pl_complexContentLengthCharacters_utf8_1.md) | `section12/lengthKind/PrefixedTests.tdml` | `UpstreamDisabledPositive` | Obsolète face à une implémentation conforme Niveau 3 (infoset conforme déjà commenté dans le TDML). |
| [`test_prefix_alignment_3`](test_prefix_alignment_3.md) | `section12/aligned_data/Aligned_Data.tdml` | `UpstreamDisabledPositive` | Obsolète face à une implémentation conforme Niveau 3 (fixture stub + attente NYI Daffodil). |
| [`test_prefix_alignment_4`](test_prefix_alignment_4.md) | `section12/aligned_data/Aligned_Data.tdml` | `UpstreamDisabledPositive` | Obsolète face à une implémentation conforme Niveau 3 (fixture stub + attente NYI Daffodil). |
| [`variableWidthComplexType`](variableWidthComplexType.md) | `section00/general/testUnparserGeneral.tdml` | `UpstreamDisabledPositive` | Obsolète face à une implémentation conforme Niveau 3 (attente d'une RSDE NYI Daffodil). |

## 5. Divergences de classe/message d'erreur de parsing (4)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`stringAsXml_09`](stringAsXml_09.md) | `infoset/stringAsXML.tdml` | `ExpectedParseError` | Rejet sécuritaire anti-XXE intentionnel (divergence assumée avec Woodstox). |
| [`whiteSpaceDuringLengthExceededShort`](whiteSpaceDuringLengthExceededShort.md) | `section05/simple_types/SimpleTypes.tdml` | `ExpectedParseError` | Défaut avéré du test amont (sous-chaîne `Left over data` copiée-collée). |
| [`pl_check_prefix_facets_before_use5`](pl_check_prefix_facets_before_use5.md) | `section12/lengthKind/PrefixedTests.tdml` | `ExpectedParseError` | Divergence de classification Daffodil vs GFD.240 §12.3.4 Table 20 (Processing Error normative). |
| [`pl_nest_err`](pl_nest_err.md) | `section12/lengthKind/PrefixedTests.tdml` | `ExpectedParseError` | Obsolète face à une implémentation conforme Niveau 3 (attente d'un message NYI Daffodil). |

## 6. Fautes de frappe / sous-chaînes tronquées dans le TDML amont (5)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`dateEpochFillIn2`](dateEpochFillIn2.md) | `section05/simple_types/SimpleTypes.tdml` | `UpstreamTypo` | Faute de frappe avérée dans l'attente TDML (`calendarPatttern`). |
| [`epochFillIn2`](epochFillIn2.md) | `section05/simple_types/SimpleTypes.tdml` | `UpstreamTypo` | Faute de frappe avérée dans l'attente TDML (`calendarPatttern`). |
| [`epochFillIn3`](epochFillIn3.md) | `section05/simple_types/SimpleTypes.tdml` | `UpstreamTypo` | Faute de frappe avérée dans l'attente TDML (`calendarPatttern`). |
| [`dfdlULong_constructor_11`](dfdlULong_constructor_11.md) | `section23/dfdl_functions/Functions.tdml` | `UpstreamTypo` | Attente TDML tronquée (la chaîne exacte du schéma est `FFFFFFFFFFFFFFFG`). |
| [`alignmentOptionalElem03`](alignmentOptionalElem03.md) | `section12/aligned_data/Aligned_Data.tdml` | `UpstreamTypo` | Faute de frappe avérée dans l'attente TDML (`Palceholder`). |

## 7. Fixtures manquantes, tronquées ou mal câblées (6)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`indexLimit`](indexLimit.md) | `section23/dfdl_expressions/expressions.tdml` | `MissingFixture` | Fixture externe manquante dans le dépôt amont. |
| [`alignmentPacked7BitASCII_02`](alignmentPacked7BitASCII_02.md) | `section11/content_framing_properties/ContentFramingProps.tdml` | `TruncatedTestInput` | Donnée d'entrée tronquée dans la fixture amont (19 bits fournis pour 20 requis). |
| [`substringbefore_09`](substringbefore_09.md) | `section23/dfdl_functions/Functions.tdml` | `MissingRootElement` | Défaut avéré du test amont (racine globale inexistante). |
| [`textNumberPattern_negativeIgnored01b`](textNumberPattern_negativeIgnored01b.md) | `section13/text_number_props/TextNumberProps.tdml` | `MissingRootElement` | Défaut avéré du test amont (racine globale `tnp04b` inexistante). |
| [`multifile_choice_02b`](multifile_choice_02b.md) | `section06/namespaces/namespaces.tdml` | `EmptyExpectedInfoset` | Fixture TDML incomplète (infoset attendu vide). |
| [`NumSeq_10`](NumSeq_10.md) | `section12/lengthKind/DelimitedTests.tdml` | `TruncatedTestInput` | Donnée d'entrée incomplète (terminateur `%NL;` final manquant selon GFD.240 §12.3.2). |

## 8. Incohérences de fixture (namespace, zéro signé, encodage délimiteur) (4)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`importWithOverlappingNSPrefixes2`](importWithOverlappingNSPrefixes2.md) | `section06/namespaces/multiFile.tdml` | `UpstreamFixtureNamespaceMismatch` | Incohérence de namespace dans la fixture amont. |
| [`xPathFunc_round_14`](xPathFunc_round_14.md) | `section23/dfdl_functions/Functions.tdml` | `UpstreamNegativeZeroRoundFixture` | Défaut avéré du test amont (attente `0.0` au lieu de `-0.0` selon XPath 2.0 §6.4.4). |
| [`xPathFunc_round_15`](xPathFunc_round_15.md) | `section23/dfdl_functions/Functions.tdml` | `UpstreamNegativeZeroRoundFixture` | Défaut avéré du test amont (attente `0.0` au lieu de `-0.0` selon XPath 2.0 §6.4.4). |
| [`unparseRuntimeCalendarLanguageOVCCacheCheck`](unparseRuntimeCalendarLanguageOVCCacheCheck.md) | `section05/simple_types/RuntimeCalendarLanguage.tdml` | `UpstreamDelimiterEncodingMismatch` | Schéma amont non conforme à GFD.240 §12.3.1 (contradiction avec `multi_encoding_05`). |

## 9. Aller-retours `onePass` impossibles / sorties non déterministes (8)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`base64GzipLayers1`](base64GzipLayers1.md) | `layers/TestGzipFoldB64.tdml` | `NonDeterministicCodecOutput` | Non-déterminisme légitime de DEFLATE (vérification `twoPass` d'infoset réussie). |
| [`gzipLayer1`](gzipLayer1.md) | `layers/TestGzipFoldB64.tdml` | `NonDeterministicCodecOutput` | Non-déterminisme légitime de DEFLATE (vérification `twoPass` d'infoset réussie). |
| [`zoned_vpattern_04`](zoned_vpattern_04.md) | `section13/zoned/pv.tdml` | `RequiresTwoPassRoundTrip` | Aller-retour `onePass` impossible par construction (`twoPass` conforme à GFD.240 §13.6). |
| [`zoned_vpattern_05`](zoned_vpattern_05.md) | `section13/zoned/pv.tdml` | `RequiresTwoPassRoundTrip` | Aller-retour `onePass` impossible par construction (`twoPass` conforme à GFD.240 §13.6). |
| [`delims_ignorecase_02`](delims_ignorecase_02.md) | `section12/delimiter_properties/DelimiterProperties.tdml` | `RequiresTwoPassRoundTrip` | Aller-retour `onePass` impossible (`twoPass` requis par GFD.240 §12.3). |
| [`pl_text_string_pl_txt_bytes`](pl_text_string_pl_txt_bytes.md) | `section12/lengthKind/PrefixedTests.tdml` | `RequiresTwoPassRoundTrip` | Attente `onePass` erronée (`twoPass` requis comme sur le test compagnon). |
| [`non_base_10_unparse_out_of_range`](non_base_10_unparse_out_of_range.md) | `section13/text_number_props/TextStandardBase.tdml` | `UnparsableOutOfRangeFixture` | Fixture volontairement hors bornes XSD (Pass 1 conforme, Pass 2 impossible par design). |
| [`test_sep_evdp_1`](test_sep_evdp_1.md) | `usertests/SepTests.tdml` | `RequiresTwoPassRoundTrip` + `DaffodilLimitationWarning` | Test amont dépendant d'une limitation non conforme d'Apache Daffodil (`AUD-F07`). |

## 10. Troncature milliseconde JVM/ICU4J (`DAFFODIL-3086`) (9)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`xsDateTime_constructor_06`](xsDateTime_constructor_06.md) | `section23/dfdl_functions/Functions.tdml` | `DaffodilMillisDateTimeFixture` | Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in. |
| [`datetimemicroseconds_01`](datetimemicroseconds_01.md) | `section23/dfdl_functions/Functions.tdml` | `DaffodilMillisDateTimeFixture` | Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in. |
| [`datetimemicroseconds_02`](datetimemicroseconds_02.md) | `section23/dfdl_functions/Functions.tdml` | `DaffodilMillisDateTimeFixture` | Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in. |
| [`timeBinBCD2`](timeBinBCD2.md) | `section05/simple_types/SimpleTypes.tdml` | `DaffodilMillisDateTimeFixture` | Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in. |
| [`timeFractionalSeconds01`](timeFractionalSeconds01.md) | `section05/simple_types/SimpleTypes.tdml` | `DaffodilMillisDateTimeFixture` | Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in. |
| [`millisecondAccuracy2`](millisecondAccuracy2.md) | `section05/simple_types/SimpleTypes.tdml` | `DaffodilMillisDateTimeFixture` | Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in. |
| [`millisecondAccuracy5`](millisecondAccuracy5.md) | `section05/simple_types/SimpleTypes.tdml` | `DaffodilMillisDateTimeFixture` | Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in. |
| [`syslog_5424_example_02`](syslog_5424_example_02__testsSolarwinds.md) | `Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml` | `DaffodilMillisDateTimeFixture` | Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in. |
| [`syslog_5424_example_02`](syslog_5424_example_02__testsSyslog.md) | `Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml` | `DaffodilMillisDateTimeFixture` | Artifact de troncature JVM/ICU4J (`DAFFODIL-3086`), couvert par un tunable opt-in. |

## 11. Mécanismes SPI JVM & auto-tests du runner Scala (15)

| Test | Suite | Catégorie (`UpstreamDefectKind`) | Verdict |
| :--- | :--- | :--- | :--- |
| [`infosetFileMustNotHaveDocType`](infosetFileMustNotHaveDocType.md) | `section00/general/disallowDocTypes.tdml` | `ExpectedInfosetXmlError` | Artifice du harnais Scala amont (`intercept[TDMLException]` absent du TDML). |
| [`testBadTypeInLayerCode1`](testBadTypeInLayerCode1.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0). |
| [`testBadTypeInLayerCode2`](testBadTypeInLayerCode2.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0). |
| [`testBadNotInMETAINFServices`](testBadNotInMETAINFServices.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0). |
| [`testBadMissingSetter`](testBadMissingSetter.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0). |
| [`testBadMissingSetterArg`](testBadMissingSetterArg.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0). |
| [`testBadMissingGetter`](testBadMissingGetter.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0). |
| [`testBadMissingSetterVar`](testBadMissingSetterVar.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0). |
| [`testBadMissingGetterVar`](testBadMissingGetterVar.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0). |
| [`testBadMissingDefaultConstructor`](testBadMissingDefaultConstructor.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0). |
| [`testBadNotALayer`](testBadNotALayer.md) | `layers/TestLayers.tdml` | `JavaSpiLayer` | Non applicable (test SPI exclusivement JVM hors périmètre DFDL 1.0). |
| [`stringAsXml_01_a`](stringAsXml_01_a.md) | `infoset/stringAsXML.tdml` | `CustomSpiValidator` | Non applicable (validateur SPI Java hors périmètre DFDL 1.0 ; infoset vérifié strictement). |
| [`stringAsXml_10`](stringAsXml_10.md) | `infoset/stringAsXML.tdml` | `CustomSpiValidator` | Non applicable (validateur SPI Java hors périmètre DFDL 1.0 ; infoset vérifié strictement). |
| [`stringAsXml_11`](stringAsXml_11.md) | `infoset/stringAsXML.tdml` | `CustomSpiValidator` | Non applicable (validateur SPI Java hors périmètre DFDL 1.0 ; infoset vérifié strictement). |
| [`choice_errorNotSuppressed_validationErrorCheck`](choice_errorNotSuppressed_validationErrorCheck.md) | `section02/validation_errors/Validation.tdml` | `ExpectedRunnerSelfTestFailure` | Auto-test négatif du harnais Scala amont (non applicable comme test DFDL). |

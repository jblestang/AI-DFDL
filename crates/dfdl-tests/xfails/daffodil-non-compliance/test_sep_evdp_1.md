# `test_sep_evdp_1` (`usertests/SepTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `test_sep_evdp_1` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/usertests/SepTests.tdml`](../../tests/daffodil/usertests/SepTests.tdml#L637-L657) (lines 637–657) |
| Classification | `RequiresTwoPassRoundTrip` (One-pass round-trip mathematically impossible (twoPass required)), `DaffodilLimitationWarning` (Apache Daffodil-specific limitation warning) |
| AI-DFDL Registry | [`upstream_defects.rs:L1095-L1103`](../../src/tdml/upstream_defects.rs#L1095-L1103), [`upstream_defects.rs:L1106-L1114`](../../src/tdml/upstream_defects.rs#L1106-L1114) |

## Upstream TDML Excerpt

```xml
  <tdml:parserTestCase name="test_sep_evdp_1" root="input" model="s7"
    implementations="daffodil" roundTrip="onePass">
    <tdml:document>
      <tdml:documentPart type="text" replaceDFDLEntities="true">John,(),Doe</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <input>
          <FirstName>John</FirstName>
          <MiddleName></MiddleName>
          <LastName>Doe</LastName>
        </input>
      </tdml:dfdlInfoset>
    </tdml:infoset>
    <tdml:warnings>
      <tdml:warning>emptyValueDelimiterPolicyWarning</tdml:warning>
      <tdml:warning>none</tdml:warning>
      <tdml:warning>ignored</tdml:warning>
      <tdml:warning>both</tdml:warning>
    </tdml:warnings>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

**OGF GFD.240 (DFDL 1.0) §12.3.1** (`dfdl:emptyValueDelimiterPolicy="none"`) states that when a simple element has an empty representation and policy `none`, **neither initiator nor terminator is emitted** on unparse (`'John,,Doe'`).

## 2. What Our Implementation Does Today

AI-DFDL implements `emptyValueDelimiterPolicy="none"` per §12.3.1 in [`crates/dfdl-unparser/src/lib.rs`](../../../dfdl-unparser/src/lib.rs#L3426) and does **not** emit Daffodil's false limitation warning (`AUD-F07`). The runner tracks **two entries** for this case: `RequiresTwoPassRoundTrip` ([`roundtrip.rs`](../../src/tdml/roundtrip.rs#L792)) and `DaffodilLimitationWarning` ([`runner.rs`](../../src/tdml/runner.rs#L430)).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

`SepTests.tdml:637-652` explicitly relies on Apache Daffodil's documented bug (`emptyValueDelimiterPolicyWarning: 'none' ignored, 'both' used`), expecting both that warning and the non-conformant output `'John,(),Doe'`. AI-DFDL emits `'John,,Doe'`, and `twoPass` round-trips cleanly back to `<MiddleName/>`.

**Verdict:** Apache Daffodil non-compliance (`emptyValueDelimiterPolicyWarning` ignores `'none'`, `AUD-F07`).

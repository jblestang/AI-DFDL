# `test_sep_evdp_1` (`usertests/SepTests.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `test_sep_evdp_1` |
| Bucket | `daffodil-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/usertests/SepTests.tdml`](../../tests/daffodil/usertests/SepTests.tdml#L637-L657) (lines 637–657) |
| Schema | [`SepTests.tdml` (`dfdl:format`)](../../tests/daffodil/usertests/SepTests.tdml#L606-L612) & [`input`](../../tests/daffodil/usertests/SepTests.tdml#L614-L635) |
| Classification | `RequiresTwoPassRoundTrip` (One-pass round-trip mathematically impossible (twoPass required)), `DaffodilLimitationWarning` (Apache Daffodil-specific limitation warning) |
| AI-DFDL Registry | [`upstream_defects.rs:L1095-L1103`](../../src/tdml/upstream_defects.rs#L1095-L1103), [`upstream_defects.rs:L1106-L1114`](../../src/tdml/upstream_defects.rs#L1106-L1114) |

## Upstream TDML Excerpt

### Schema definition (`s7` in `SepTests.tdml`)

```xml
<!-- <dfdl:format> lines 606–612 -->
    <dfdl:format
      ref="ex:GeneralFormat"
      emptyValueDelimiterPolicy="none"
      lengthKind="delimited"
      separatorPosition="infix"
      separatorSuppressionPolicy="trailingEmpty"
    />

<!-- <xs:element name="input"> lines 614–635 -->
    <xs:element name="input">
      <xs:complexType>
        <xs:sequence
          dfdl:separator=","
          dfdl:separatorPosition="infix"
          dfdl:separatorSuppressionPolicy="trailingEmpty">
          <xs:element
            name="FirstName"
            type="xs:string"/>
          <xs:element
            name="MiddleName"
            type="xs:string"
            dfdl:initiator="("
            dfdl:terminator=")"
            dfdl:emptyValueDelimiterPolicy="none"/>
          <xs:element
            name="LastName"
            type="xs:string"/>
        </xs:sequence>
      </xs:complexType>
    </xs:element>
  </tdml:defineSchema>
```

### Test case (lines 637–657)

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

**OGF GFD.240 (DFDL 1.0) §12.3.1** (`dfdl:emptyValueDelimiterPolicy`): when a simple element has an empty representation and `emptyValueDelimiterPolicy="none"`, **neither `initiator` nor `terminator` is emitted** on unparse.

| Field | Infoset Value | Delimiters | `emptyValueDelimiterPolicy` | Parse Input (`John,(),Doe`) | Canonical Unparse (§12.3.1) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `FirstName` | `"John"` | none | `none` | `John` | `John` |
| Separator | — | `,` (infix) | — | `,` | `,` |
| `MiddleName` | `""` *(empty)* | `(` / `)` | **`none`** | `()` *(accepted on parse)* | **`""`** *(omitted!)* |
| Separator | — | `,` (infix) | — | `,` | `,` |
| `LastName` | `"Doe"` | none | `none` | `Doe` | `Doe` |
| **Full wire** | — | — | — | **`John,(),Doe`** | **`John,,Doe`** |

## 2. What Our Implementation Does Today

AI-DFDL implements `emptyValueDelimiterPolicy="none"` normatively in [`crates/dfdl-unparser/src/lib.rs`](../../../dfdl-unparser/src/lib.rs#L3426) without emitting Daffodil's false warning (`AUD-F07`).

| Phase | Action | Result |
| :--- | :--- | :--- |
| Pass 1 (parse) | Parses `John,(),Doe` | `<input><FirstName>John</FirstName><MiddleName/><LastName>Doe</LastName></input>` |
| Pass 1 (unparse) | Emits `MiddleName` with `emptyValueDelimiterPolicy="none"` | **`John,,Doe`** *(differs from `John,(),Doe`)* |
| Pass 2 (re-parse) | Parses `John,,Doe` | Identical infoset (`<MiddleName/>`) |
| Warnings | Checks Daffodil limitation warning | **0 warnings emitted** |

Two entries track this case: `RequiresTwoPassRoundTrip` ([`upstream_defects.rs:L1095-L1103`](../../src/tdml/upstream_defects.rs#L1095-L1103) → [`roundtrip.rs:L792`](../../src/tdml/roundtrip.rs#L792)) and `DaffodilLimitationWarning` ([`upstream_defects.rs:L1106-L1114`](../../src/tdml/upstream_defects.rs#L1106-L1114) → [`runner.rs:L430`](../../src/tdml/runner.rs#L430)).

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Aspect | Apache Daffodil TDML Expectation | Normative GFD.240 §12.3.1 / AI-DFDL |
| :--- | :--- | :--- |
| Warning | `emptyValueDelimiterPolicyWarning: 'none' ignored, 'both' used` | None (implemented normatively) |
| Unparse output | `John,(),Doe` (`roundTrip="onePass"`) | **`John,,Doe`** (`roundTrip="twoPass"`) |

The upstream test literally asserts Daffodil's own bug warning; switching to `roundTrip="twoPass"` and removing `<tdml:warnings>` aligns it with GFD.240 §12.3.1.

**Verdict:** Apache Daffodil non-compliance (`emptyValueDelimiterPolicyWarning` ignores `'none'`, `AUD-F07`).

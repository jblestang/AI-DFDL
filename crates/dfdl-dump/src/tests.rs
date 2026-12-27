//! Unit, integration, and benchmark test suite for `dfdl-dump`.
//!
//! # Module Purpose
//! Verifies the full `dfdl-dump` pipeline from command-line argument parsing through
//! sandboxed DFDL schema compilation, binary bitstream decoding, infoset tree
//! post-processing, and XML Infoset serialization.
//!
//! # Architecture Role
//! Acts as the primary regression and behavioral test suite for `dfdl-dump` (`lib.rs`),
//! exercising interactions across `dfdl-schema`, `dfdl-core`, and `dfdl-layers`.
//!
//! # Key Invariants Tested
//! - **Panic-Free CLI Parsing**: Positional and flagged invocations (`--schema`, `--input`,
//!   `--root`, `-D`/`-V`/`--var`/`--variable`, `--allow-leftover-data`, `--help`) reject
//!   malformed or duplicate options with typed [`DumpError::Cli`] diagnostics.
//! - **Filesystem Containment**: [`FilesystemResolver`] restricts `xs:include`/`xs:import`
//!   resolution to the root schema's canonical directory tree, blocking `..` traversal,
//!   out-of-tree absolute paths, and symlink escapes while preserving built-in Daffodil
//!   classpath fallbacks.
//! - **DFDL Infoset & XML Fidelity**: Validates hidden-group stripping (`dfdl:hiddenGroupRef`),
//!   external variable overrides (`dfdl:defineVariable`), `xsi:nil="true"` namespace hoisting,
//!   sub-byte trailing zero-padding tolerances, XML 1.0 entity/CR escaping, floating-point
//!   `INF`/`-INF` literals, and DFDL Private Use Area (PUA) character remapping.
//!
//! # Execution Modes
//! - **Standard Tests**: `cargo test -p dfdl-dump` executes all CLI, resolver, XML, and
//!   end-to-end integration tests deterministically without external files.
//! - **Ignored Micro-Benchmarks**: `cargo test -p dfdl-dump -- --ignored --nocapture` runs
//!   [`test_benchmark_decode_speed`] and [`test_benchmark_pure_parse_unparse`], reporting
//!   per-stage latency percentiles (`p50`, `p90`, `p99`) and throughput (`msgs/sec`, `MB/sec`).
//!
//! # CLI Option Matrix Covered
//! ```text
//! Positional : <SCHEMA.dfdl.xsd> <INPUT.bin>
//! Flags      : -s/--schema <FILE>, -i/--input <FILE>, -r/--root <ELEMENT>
//! Variables  : -D<K>=<V>, -D <K>=<V>, -V<K>=<V>, -V <K>=<V>, --var(=)<K>=<V>, --variable(=)<K>=<V>
//! Leftover   : -l, --allow-leftover, --allow-leftover-data, --partial
//! Help       : -h, --help
//! ```
//!
//! # XML Escaping & DFDL PUA Mapping Covered
//! ```text
//! '&', '<', '>', '"', '\'' -> &amp;, &lt;, &gt;, &quot;, &apos;
//! '\r' (U+000D)            -> &#xD;
//! U+0000..=U+001F (excl. \t, \n, \r) -> U+E000 + codepoint
//! U+FFFE / U+FFFF          -> U+F0FE / U+F0FF
//! ```
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Infoset)
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (Infoset Information Items & PUA Mapping)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Syntax of DFDL Annotations & Schema Structure)
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (DFDL Processing Model)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::InfosetBuilderQueryExt;
use std::time::{SystemTime, UNIX_EPOCH};

/// Creates a unique temporary directory under the system temp root for an isolated test run.
///
/// Combines the caller-supplied `prefix`, the current OS process ID, and the nanosecond
/// UNIX epoch timestamp so concurrent test threads never collide on filesystem artifacts.
///
/// # Arguments
/// * `prefix` - Human-readable test identifier prepended to the generated directory name.
///
/// # Edge Cases
/// - Returns `(0.0, 0.0, 0.0, 0.0, 0.0, 0.0)` when `latencies` is empty, avoiding `0.0 / 0.0` NaN.
/// - Uses nearest-rank truncation `(count as f64 * q) as usize`; for `count == 1`, all percentiles
///   resolve to index `0`.
///
/// # Returns
/// A [`PathBuf`] pointing to the newly created, empty directory on disk.
///
/// # Panics
/// Panics if the system clock is earlier than `UNIX_EPOCH` or if `std::env::temp_dir()`
/// cannot be created (e.g., due to filesystem permissions).
///
/// # Cleanup
/// Callers are responsible for removing the returned directory (for example via
/// `fs::remove_dir_all`) once the test completes.
fn unique_temp_dir(prefix: &str) -> PathBuf {
    // Query high-resolution wall-clock nanoseconds since UNIX_EPOCH.
    // Combining PID + nanos prevents collisions even when `cargo test` runs tests concurrently in one process.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    // Assemble `<temp_dir>/<prefix>_<pid>_<nanos>` to avoid cross-process and cross-test races.
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
    // Materialize the full directory path before handing it back to the test.
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Verifies that [`parse_cli_args`] handles positional arguments, explicit flags, and help switches.
///
/// Exercises three canonical invocation styles:
/// 1. Positional `<SCHEMA> <INPUT>` with default `root_element`, empty `variables`, and strict
///    `allow_leftover_data = false`.
/// 2. Explicit `--schema`, `--input`, and `--root` flags selecting a distinguished root element.
/// 3. Long (`--help`) and short (`-h`) help flags short-circuiting to [`CliAction::ShowHelp`].
///
/// # Verified Defaults
/// When optional flags are omitted, `CliConfig` defaults to `root_element = None`,
/// `variables = []`, and `allow_leftover_data = false` (strict end-of-stream check).
///
/// # Errors
/// Panics if [`parse_cli_args`] fails to return the expected [`CliAction`] variant.
#[test]
fn test_parse_cli_args_positional_and_flags() {
    // Positional invocation: first bare token maps to schema_path, second maps to input_path.
    let act = parse_cli_args(["schema.dfdl.xsd", "payload.bin"]).unwrap();
    // Confirm default `root_element`, empty `variables`, and strict `allow_leftover_data = false`.
    assert_eq!(
        act,
        CliAction::Run(CliConfig {
            schema_path: PathBuf::from("schema.dfdl.xsd"),
            input_path: PathBuf::from("payload.bin"),
            root_element: None,
            variables: Vec::new(),
            allow_leftover_data: false,
        })
    );

    // Explicit flags with --root: validates named option parsing and root element capture.
    let act_flags = parse_cli_args([
        "--schema",
        "a.dfdl.xsd",
        "--input",
        "b.bin",
        "--root",
        "Packet",
    ])
    .unwrap();
    // Confirm `--root Packet` populates `root_element = Some("Packet")`.
    assert_eq!(
        act_flags,
        CliAction::Run(CliConfig {
            schema_path: PathBuf::from("a.dfdl.xsd"),
            input_path: PathBuf::from("b.bin"),
            root_element: Some(String::from("Packet")),
            variables: Vec::new(),
            allow_leftover_data: false,
        })
    );

    // Help flag: both `--help` and `-h` must immediately yield `CliAction::ShowHelp` without requiring paths.
    assert_eq!(parse_cli_args(["--help"]).unwrap(), CliAction::ShowHelp);
    assert_eq!(parse_cli_args(["-h"]).unwrap(), CliAction::ShowHelp);
}

/// Verifies that [`parse_cli_args`] rejects missing, duplicated, extra, or malformed CLI arguments.
///
/// Ensures [`DumpError::Cli`] is returned cleanly for:
/// - Empty argument list (missing both schema and input).
/// - Single positional argument (missing input binary path).
/// - Third positional argument (unexpected extra operand).
/// - Unknown option flags (`--unknown`).
/// - Dangling value flags (`--schema`, `--input`, `--root` at end of iterator).
/// - Duplicate `--schema` specification.
///
/// # Errors
/// Each invalid invocation must return `Err(DumpError::Cli(_))` rather than panicking or
/// silently dropping arguments.
#[test]
fn test_parse_cli_args_rejects_invalid_combinations() {
    // Missing both required positional paths (empty argv).
    assert!(parse_cli_args(Vec::<String>::new()).is_err());
    // Missing binary input path after a single positional schema argument.
    assert!(parse_cli_args(["only_schema.xsd"]).is_err());
    // Reject more than two positional arguments (`extra.bin` has no role).
    assert!(parse_cli_args(["a.xsd", "b.bin", "extra.bin"]).is_err());
    // Reject unrecognized long flags starting with `-` even when positional paths follow.
    assert!(parse_cli_args(["--unknown", "a.xsd", "b.bin"]).is_err());
    // Reject missing operand after `--schema` at end of argument stream.
    assert!(parse_cli_args(["--schema"]).is_err());
    // Reject duplicate schema path specification (`schema_path.is_some()` guard).
    assert!(parse_cli_args(["--schema", "a.xsd", "--schema", "b.xsd"]).is_err());
    // Reject missing operand after `--input` even when `--schema` was valid.
    assert!(parse_cli_args(["--schema", "a.xsd", "--input"]).is_err());
    // Reject missing element name after `--root` when both paths were already supplied.
    assert!(parse_cli_args(["a.xsd", "b.bin", "--root"]).is_err());
}

/// Verifies parsing and validation of external DFDL variable bindings across all supported CLI syntaxes.
///
/// Covers attached (`-Dname=val`, `-Vname=val`, `--var=name=val`, `--variable=name=val`) and
/// space-separated (`-D name=val`, `-V name=val`, `--var name=val`, `--variable name=val`)
/// forms, including prefixed QNames (`prefix:var1`), Clark-notation URIs
/// (`{http://example.com}var2`), values containing literal `=` characters (`val6=with=equals`),
/// and error rejection for missing operands, missing `=`, or empty variable names.
///
/// # Verified Forms
/// - Attached short flags: `-DbyteOrder=littleEndian`, `-Vprefix:var1=val1`
/// - Space-separated short flags: `-D count=42`, `-V {http://example.com}var2=val2`
/// - Space-separated and `=`-joined long flags: `--var`, `--var=`, `--variable`, `--variable=`
/// - Embedded `=` inside values: `var6=val6=with=equals` splits only on the first `=`
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (External Variables)
#[test]
fn test_parse_cli_args_variables() {
    // Test -D flag variants: attached (-Dvar=val) and separate (-D var=val), interleaved after positionals.
    let act1 = parse_cli_args([
        "schema.dfdl.xsd",
        "payload.bin",
        "-DbyteOrder=littleEndian",
        "-D",
        "count=42",
    ])
    .unwrap();
    // Verify insertion order and exact key/value pairs for `-D` bindings.
    assert_eq!(
        act1,
        CliAction::Run(CliConfig {
            schema_path: PathBuf::from("schema.dfdl.xsd"),
            input_path: PathBuf::from("payload.bin"),
            root_element: None,
            variables: vec![
                ("byteOrder".to_string(), "littleEndian".to_string()),
                ("count".to_string(), "42".to_string()),
            ],
            allow_leftover_data: false,
        })
    );

    // Test -V flag variants and --var / --variable flags with = and space before positional paths.
    // Confirms `split_once('=')` preserves subsequent `=` characters inside the value string.
    // Also verifies option flags may precede positional `<SCHEMA> <INPUT>` arguments in any order:
    // - `-Vprefix:var1=val1`: attached QName prefix variable
    // - `-V {http://example.com}var2=val2`: space-separated Clark-notation namespace URI variable
    // - `--var var3=val3` / `--var=var4=val4`: long flag in both space and `=` forms
    // - `--variable var5=val5` / `--variable=var6=val6=with=equals`: long alias preserving `=` in values
    let act2 = parse_cli_args([
        "-Vprefix:var1=val1",
        "-V",
        "{http://example.com}var2=val2",
        "--var",
        "var3=val3",
        "--var=var4=val4",
        "--variable",
        "var5=val5",
        "--variable=var6=val6=with=equals",
        "schema.dfdl.xsd",
        "payload.bin",
    ])
    .unwrap();
    // Assert QName prefixes, Clark-notation namespaces, and multi-equals values survive intact.
    assert_eq!(
        act2,
        CliAction::Run(CliConfig {
            schema_path: PathBuf::from("schema.dfdl.xsd"),
            input_path: PathBuf::from("payload.bin"),
            root_element: None,
            variables: vec![
                ("prefix:var1".to_string(), "val1".to_string()),
                ("{http://example.com}var2".to_string(), "val2".to_string()),
                ("var3".to_string(), "val3".to_string()),
                ("var4".to_string(), "val4".to_string()),
                ("var5".to_string(), "val5".to_string()),
                ("var6".to_string(), "val6=with=equals".to_string()),
            ],
            allow_leftover_data: false,
        })
    );

    // Invalid variable arguments: missing operand, missing `=`, or empty trimmed variable name.
    // Dangling `-D` with no following `<name>=<value>` token.
    assert!(parse_cli_args(["schema.xsd", "data.bin", "-D"]).is_err());
    // Missing `=` separator after `-D`.
    assert!(parse_cli_args(["schema.xsd", "data.bin", "-Dnoequals"]).is_err());
    // Empty variable name before `=` in `-D=emptyname`.
    assert!(parse_cli_args(["schema.xsd", "data.bin", "-D=emptyname"]).is_err());
    // Dangling `--var` with no following `<name>=<value>` token.
    assert!(parse_cli_args(["schema.xsd", "data.bin", "--var"]).is_err());
    // Empty `<name>=<value>` payload after `--var=`.
    assert!(parse_cli_args(["schema.xsd", "data.bin", "--var="]).is_err());
    // Missing `=` separator inside `--var=noequals`.
    assert!(parse_cli_args(["schema.xsd", "data.bin", "--var=noequals"]).is_err());
}

/// End-to-end integration test exercising file-based schema compilation, `xs:include`,
/// explicit root selection, hidden group stripping, and XML text escaping.
///
/// Writes a two-file DFDL schema (`types.dfdl.xsd` included by `protocol.dfdl.xsd`) and an
/// 8-byte binary frame (`Id = 0x0102`, hidden `Pad = 0xFF`, ASCII `Label = "A<B&C"`) into a
/// temporary directory, then invokes [`dump_files_to_xml`] with `root_element = Some("Frame")`.
/// Verifies that:
/// - `<xs:include schemaLocation="types.dfdl.xsd"/>` resolves the shared `BinFmt` format definition.
/// - `UnusedRoot` is ignored because `--root Frame` selects `Frame`.
/// - The 1-byte `HiddenPad` sequence referenced via `dfdl:hiddenGroupRef` is parsed from the
///   bitstream (`0xFF`) but stripped from the serialized XML Infoset.
/// - `<` and `&` inside `Label` are escaped as `&lt;` and `&amp;` per XML 1.0.
///
/// # Wire Layout (`frame.bin`, 8 bytes)
/// ```text
/// Offset  Len  Field           Representation      Value
/// [0..2]   2   Id              binary uint16 (BE)  0x0102 -> 258
/// [2..3]   1   HiddenPad/Pad   binary uint8        0xFF   -> stripped from XML
/// [3..8]   5   Label           ASCII text          "A<B&C" -> "A&lt;B&amp;C"
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Schema Annotations & Format Definitions)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing & Byte Order)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
#[test]
fn test_end_to_end_dump_files_with_include_and_root() {
    // Provision isolated temp workspace and file paths for base schema, root schema, and binary input.
    let dir = unique_temp_dir("dfdl_dump_e2e");
    let base_xsd = dir.join("types.dfdl.xsd");
    let main_xsd = dir.join("protocol.dfdl.xsd");
    let bin_file = dir.join("frame.bin");

    // Write reusable DFDL format definition `BinFmt` in `types.dfdl.xsd`.
    // Establishes big-endian byte order, MSB-first bit order, byte alignment, and binary default representation.
    fs::write(
        &base_xsd,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
<xs:annotation>
    <xs:appinfo source="http://www.dfdl.org/7793">
        <dfdl:defineFormat name="BinFmt">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bytes"
                         leadingSkip="0" trailingSkip="0"
                         initiator="" terminator="" separator=""
                         fillByte="%#r00;" floating="no"
                         sequenceKind="ordered" initiatedContent="no"
                         lengthKind="implicit" lengthUnits="bytes"
                         representation="binary"
                         binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                         encodingErrorPolicy="replace" ignoreCase="no"
                         outputNewLine="%LF;" textBidi="no"
                         textPadKind="none" textTrimKind="none"
                         truncateSpecifiedLengthString="no" escapeSchemeRef=""/>
        </dfdl:defineFormat>
    </xs:appinfo>
</xs:annotation>
</xs:schema>"#,
    )
    .unwrap();

    // Write `protocol.dfdl.xsd` including `types.dfdl.xsd`, defining `HiddenPad`, an unused global
    // element `UnusedRoot`, and the target root `Frame` mixing binary and ASCII text elements.
    // Schema exercises four DFDL features simultaneously:
    // 1. `<xs:include>` importing `BinFmt` from `types.dfdl.xsd`.
    // 2. `<xs:sequence dfdl:hiddenGroupRef="HiddenPad"/>` consuming 1 byte without infoset emission.
    // 3. Multiple global `<xs:element>` declarations (`UnusedRoot` vs `Frame`) requiring `--root`.
    // 4. Per-element override from binary default (`BinFmt`) to `representation="text"` (`ASCII`).
    fs::write(
        &main_xsd,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
<xs:include schemaLocation="types.dfdl.xsd"/>
<xs:annotation>
    <xs:appinfo source="http://www.dfdl.org/7793">
        <dfdl:format ref="BinFmt"/>
    </xs:appinfo>
</xs:annotation>
<xs:group name="HiddenPad">
    <xs:sequence>
        <xs:element name="Pad" type="xs:unsignedByte" default="255" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:sequence>
</xs:group>
<xs:element name="UnusedRoot" type="xs:unsignedShort" dfdl:lengthKind="explicit" dfdl:length="2"/>
<xs:element name="Frame">
    <xs:complexType>
        <xs:sequence>
            <xs:element name="Id" type="xs:unsignedShort" dfdl:lengthKind="explicit" dfdl:length="2"/>
            <xs:sequence dfdl:hiddenGroupRef="HiddenPad"/>
            <xs:element name="Label" type="xs:string" dfdl:representation="text"
                        dfdl:encoding="ASCII" dfdl:lengthKind="explicit" dfdl:length="5"/>
        </xs:sequence>
    </xs:complexType>
</xs:element>
</xs:schema>"#,
    )
    .unwrap();

    // Binary layout (8 bytes total): Id = 0x0102 (258), hidden Pad = 0xFF, Label = "A<B&C".
    // Exact byte length ensures strict EOF verification (`allow_leftover_data = false`) passes.
    fs::write(&bin_file, b"\x01\x02\xFFA<B&C").unwrap();

    // Configure CLI runner targeting `Frame` as the distinguished root element.
    // Without `root_element`, compiler would pick `UnusedRoot` or fail on multiple globals.
    let cfg = CliConfig {
        schema_path: main_xsd,
        input_path: bin_file,
        root_element: Some(String::from("Frame")),
        variables: Vec::new(),
        allow_leftover_data: false,
    };

    // Execute full file-to-XML dump and verify `Pad` is omitted and `Label` XML entities are escaped.
    let xml = dump_files_to_xml(&cfg).unwrap();
    // Expected XML uses 2-space indentation and UTF-8 declaration, with no `Pad` child element.
    let expected = "\
<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<Frame>
  <Id>258</Id>
  <Label>A&lt;B&amp;C</Label>
</Frame>
";
    assert_eq!(xml, expected);

    // Best-effort cleanup of temporary test directory.
    let _ = fs::remove_dir_all(&dir);
}

/// Verifies that parsing a nilled DFDL element hoists `xmlns:xsi` and emits `xsi:nil="true"`.
///
/// Compiles an inline schema declaring `NullableCode` with `nillable="true"`,
/// `dfdl:nilKind="literalValue"`, and `dfdl:nilValue="NULL"`, parses the 4-byte ASCII literal
/// `b"NULL"`, and asserts that [`infoset_to_xml`] declares the XML Schema Instance namespace
/// (`http://www.w3.org/2001/XMLSchema-instance`) and renders `<NullableCode ... xsi:nil="true"/>`.
///
/// # Serialization Behavior
/// [`infoset_to_xml`] scans the visible infoset tree via `contains_nil_element`; when any element
/// has `ElementState::Nil`, `xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"` is declared
/// on the root element and the nilled element serializes as an empty tag with `xsi:nil="true"`.
///
/// # Normative References
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xsi:nil` Attribute)
#[test]
fn test_nillable_element_emits_xsi_namespace() {
    // Define a 4-character ASCII element whose literal nil sentinel is `"NULL"`.
    // `nillable="true"` enables nil state emission; `dfdl:nilKind="literalValue"` matches exact
    // character representation against `dfdl:nilValue="NULL"` before attempting `xs:int` parsing.
    let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
<dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="ASCII"/>
<xs:element name="NullableCode" type="xs:int" nillable="true"
            dfdl:nilKind="literalValue" dfdl:nilValue="NULL"
            dfdl:lengthKind="explicit" dfdl:length="4"/>
</xs:schema>"#;
    // Compile schema in-memory and parse exact 4-byte nil literal payload.
    // Using `SchemaCompiler::compile_str` avoids temporary files when no `xs:include` is needed.
    let schema = SchemaCompiler::compat().compile_str(schema_xml).unwrap();
    let xml = parse_bytes_to_xml(&schema, b"NULL").unwrap();
    // Confirm root element receives `xmlns:xsi` declaration and self-closing `xsi:nil="true"`.
    // Note that `NullableCode` has no text children when `ElementState::Nil` is active.
    assert_eq!(
        xml,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <NullableCode xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:nil=\"true\"/>\n"
    );
}

/// Verifies panic-free error reporting for missing schema files and truncated binary payloads.
///
/// Exercises two common failure modes:
/// 1. [`compile_schema_file`] on a nonexistent path returns [`DumpError::Io`] containing `"I/O error"`.
/// 2. [`parse_bytes_to_xml`] on a 2-byte payload for a 4-byte `xs:unsignedInt` returns an `Err`
///    without panicking on unexpected end-of-stream.
///
/// # Failure Modes Covered
/// - **Missing File**: Nonexistent schema path triggers [`DumpError::Io`] before schema compilation.
/// - **Premature EOF**: 2-byte binary input (`b"\x01\x02"`) cannot satisfy a 4-byte explicit-length
///   `xs:unsignedInt`, returning [`DumpError::Dfdl`] cleanly without out-of-bounds panics.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parse Processing Errors)
#[test]
fn test_missing_file_and_malformed_payload_errors() {
    // Missing schema file must produce a structured `DumpError::Io` message.
    // Verifies `Display` formatting includes the `"I/O error"` prefix and failing path.
    let err = compile_schema_file(Path::new("/nonexistent/schema.dfdl.xsd"), None).unwrap_err();
    assert!(err.to_string().contains("I/O error"));

    // Compile a minimal schema expecting 4 binary bytes (`xs:unsignedInt`).
    // Explicit 4-byte length ensures a 2-byte input hits premature EOF in `BitReader`.
    let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
<dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes"/>
<xs:element name="Word" type="xs:unsignedInt" dfdl:lengthKind="explicit" dfdl:length="4"/>
</xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(schema_xml).unwrap();
    // Truncated 2-byte input for 4-byte element must fail cleanly without panicking.
    assert!(parse_bytes_to_xml(&schema, b"\x01\x02").is_err());
}

/// Verifies that [`FilesystemResolver`] falls back to built-in Apache Daffodil classpath schemas.
///
/// Writes a schema that includes `/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd` (not
/// present on the local filesystem) and inherits `ref="GeneralFormat"`, then parses `b"\x00\x2A"`
/// as a big-endian 2-byte `xs:unsignedShort` (`42`).
///
/// # Resolution Flow
/// [`FilesystemResolver::resolve_schema`] first checks the local directory tree (finding no match
/// for the leading-`/` Daffodil URI), then delegates to `dfdl_schema::resolver::resolve_builtin_schema`,
/// which embeds `DFDLGeneralFormat.dfdl.xsd` in the binary.
///
/// # Normative References
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Default Format Inheritance)
#[test]
fn test_daffodil_classpath_general_format_fallback() {
    // Create temporary directory containing only the user schema and binary input (no local GeneralFormat).
    let dir = unique_temp_dir("dfdl_dump_classpath");
    let xsd = dir.join("classpath_user.dfdl.xsd");
    let bin = dir.join("val.bin");

    // Reference Apache Daffodil's standard classpath format path and override binary framing defaults.
    // Uses the standard OGF DFDL 1.0 namespace (`http://www.ogf.org/dfdl/dfdl-1.0/`) and inherits
    // baseline defaults (such as `bitOrder` and `encoding`) from `GeneralFormat`.
    fs::write(
        &xsd,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
<xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
<xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format ref="GeneralFormat" representation="binary" byteOrder="bigEndian" lengthUnits="bytes"/>
    </xs:appinfo>
</xs:annotation>
<xs:element name="Count" type="xs:unsignedShort" dfdl:lengthKind="explicit" dfdl:length="2"/>
</xs:schema>"#,
    )
    .unwrap();
    // Big-endian 16-bit unsigned integer 0x002A = 42.
    fs::write(&bin, b"\x00\x2A").unwrap();

    // Run end-to-end dump and verify the resolved format decodes `<Count>42</Count>`.
    let xml = dump_files_to_xml(&CliConfig {
        schema_path: xsd,
        input_path: bin,
        root_element: None,
        variables: Vec::new(),
        allow_leftover_data: false,
    })
    .unwrap();
    assert_eq!(
        xml,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Count>42</Count>\n"
    );

    // Clean up temporary directory.
    let _ = fs::remove_dir_all(&dir);
}

/// Verifies external DFDL variable default evaluation and runtime CLI override behavior.
///
/// Uses a schema defining `<dfdl:defineVariable name="multiplier" type="xs:int" defaultValue="10" external="true"/>`
/// and a calculated element `Calculated` with `dfdl:inputValueCalc="{ $multiplier + 1 }"`:
/// 1. With no variable overrides, evaluates `10 + 1 = 11`.
/// 2. With `("multiplier", "99")`, overrides the default and evaluates `99 + 1 = 100`.
///
/// # Evaluation Semantics
/// Because `Calculated` uses `dfdl:inputValueCalc`, it has no physical representation in the binary
/// stream and succeeds against a 0-byte input file (`empty.bin`).
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (`dfdl:defineVariable`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
#[test]
fn test_dump_files_with_external_variable() {
    // Create temporary workspace for schema and empty binary payload.
    let dir = unique_temp_dir("dfdl_dump_vars");
    let xsd = dir.join("vars.dfdl.xsd");
    let bin = dir.join("empty.bin");

    // Schema with a defineVariable whose default is 10, overridden via CLI to 99.
    // `inputValueCalc` consumes 0 bits from the bitstream, so an empty input file is valid.
    fs::write(
        &xsd,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
       xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
       xmlns:ex="http://example.com/vars">
<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
<dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
             alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
             initiator="" terminator="" separator="" fillByte="%#r00;" floating="no"
             representation="binary" binaryNumberRep="binary" binaryNumberCheckPolicy="lax"/>
<dfdl:defineVariable name="multiplier" type="xs:int" defaultValue="10" external="true"/>
</xs:appinfo></xs:annotation>
<xs:element name="Calculated" type="xs:int" dfdl:inputValueCalc="{ $multiplier + 1 }"/>
</xs:schema>"#,
    )
    .unwrap();
    // Write 0-byte payload since `Calculated` is purely computed via `inputValueCalc`.
    fs::write(&bin, b"").unwrap();

    // 1. Without variable override: uses default value (10 + 1 = 11).
    // Empty `variables` slice leaves `multiplier` bound to `defaultValue="10"`.
    let cfg_default = CliConfig {
        schema_path: xsd.clone(),
        input_path: bin.clone(),
        root_element: None,
        variables: Vec::new(),
        allow_leftover_data: false,
    };
    let xml_default = dump_files_to_xml(&cfg_default).unwrap();
    // Confirm default calculation result `<Calculated>11</Calculated>`.
    assert_eq!(
        xml_default,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Calculated>11</Calculated>\n"
    );

    // 2. With variable override via local name: 99 + 1 = 100.
    // `ParserEngine::set_external_variable` overrides `multiplier` before root parsing starts.
    // Local name `"multiplier"` matches the target-less `defineVariable` in the schema.
    let cfg_override = CliConfig {
        schema_path: xsd.clone(),
        input_path: bin.clone(),
        root_element: None,
        variables: vec![("multiplier".to_string(), "99".to_string())],
        allow_leftover_data: false,
    };
    let xml_override = dump_files_to_xml(&cfg_override).unwrap();
    // Confirm overridden calculation result `<Calculated>100</Calculated>`.
    assert_eq!(
        xml_override,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Calculated>100</Calculated>\n"
    );

    // Remove temporary directory.
    let _ = fs::remove_dir_all(&dir);
}

/// Verifies strict vs. lenient sub-byte leftover trailing data handling via `allow_leftover_data`.
///
/// Parses a 12-bit big-endian `xs:unsignedShort` (`ShortVal`) against three payloads:
/// - `[0x01, 0x20]` (12 data bits `0x012 = 18` + 4 trailing zero bits): fails in strict mode
///   (`allow_leftover_data = false`), succeeds in lenient mode (`allow_leftover_data = true`).
/// - `[0x01, 0x21]` (12 data bits + 4 trailing non-zero bits `0b0001`): fails even when lenient.
/// - `[0x01, 0x20, 0x00]` (12 data bits + 12 trailing zero bits `>= 8` bits): fails even when
///   lenient because full-byte or multi-byte trailing data is never treated as sub-byte padding.
///
/// # Trailing Bit Policy
/// When `allow_leftover_data` is `true`, [`parse_bytes_to_xml_with_options`] checks
/// `rem = reader.remaining_bits()` after parsing the root element and permits termination only
/// when `rem < 8` and `reader.read_bits(rem) == Ok(0)`.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (End-of-Stream & Leftover Data)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Bit-Level `lengthUnits="bits"`)
#[test]
fn test_dump_files_with_allow_leftover_data() {
    // Provision temp files for the 12-bit schema and three distinct trailing-bit payloads.
    let dir = unique_temp_dir("dfdl_dump_leftover");
    let xsd = dir.join("fixed.dfdl.xsd");
    let bin_zero_pad = dir.join("data_with_zero_pad.bin");
    let bin_nonzero_pad = dir.join("data_with_nonzero_pad.bin");
    let bin_byte_leftover = dir.join("data_with_byte_leftover.bin");

    // Define a 12-bit unsigned integer so 2-byte inputs always leave 4 trailing bits.
    fs::write(
        &xsd,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
       xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
<dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
             alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
             initiator="" terminator="" separator="" fillByte="%#r00;" floating="no"
             representation="binary" binaryNumberRep="binary" binaryNumberCheckPolicy="lax"/>
</xs:appinfo></xs:annotation>
<xs:element name="ShortVal" type="xs:unsignedShort" dfdl:lengthKind="explicit" dfdl:lengthUnits="bits" dfdl:length="12"/>
</xs:schema>"#,
    )
    .unwrap();
    // 12 bits data (0x012 = 18), 4 trailing bits of zero: [0x01, 0x20]
    // Big-endian bit stream: `0000_0001_0010` (12 data bits = 18) | `0000` (4 zero pad bits).
    fs::write(&bin_zero_pad, b"\x01\x20").unwrap();
    // 12 bits data (0x012 = 18), 4 trailing bits with non-zero bit: [0x01, 0x21]
    // Big-endian bit stream: `0000_0001_0010` (12 data bits = 18) | `0001` (non-zero trailing bit).
    fs::write(&bin_nonzero_pad, b"\x01\x21").unwrap();
    // 12 bits data, 12 trailing zero bits (>= 8 bits remaining): [0x01, 0x20, 0x00]
    // Big-endian bit stream: `0000_0001_0010` (12 data bits = 18) | `0000_0000_0000` (12 trailing zero bits).
    fs::write(&bin_byte_leftover, b"\x01\x20\x00").unwrap();

    // 1. Without allow_leftover_data: fails even with 4 zero padding bits
    // Strict `parse_document()` requires `reader.is_eof()` at bit 16, whereas only 12 bits were read.
    let cfg_strict = CliConfig {
        schema_path: xsd.clone(),
        input_path: bin_zero_pad.clone(),
        root_element: None,
        variables: Vec::new(),
        allow_leftover_data: false,
    };
    assert!(dump_files_to_xml(&cfg_strict).is_err());

    // 2. With allow_leftover_data: succeeds for < 8 bits of zero padding
    // Remaining 4 bits are all 0 (`0x0`), which satisfies `rem < 8 && read_bits(rem) == Ok(0)`.
    let cfg_lenient = CliConfig {
        schema_path: xsd.clone(),
        input_path: bin_zero_pad.clone(),
        root_element: None,
        variables: Vec::new(),
        allow_leftover_data: true,
    };
    let xml = dump_files_to_xml(&cfg_lenient).unwrap();
    // Confirm big-endian 12-bit value 0x012 decodes to 18.
    assert_eq!(
        xml,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ShortVal>18</ShortVal>\n"
    );

    // 3. With allow_leftover_data: fails if remaining < 8 bits contain non-zero bit
    // Remaining 4 bits are `0b0001 != 0`, indicating unparsed payload rather than zero padding.
    let cfg_nonzero = CliConfig {
        schema_path: xsd.clone(),
        input_path: bin_nonzero_pad.clone(),
        root_element: None,
        variables: Vec::new(),
        allow_leftover_data: true,
    };
    assert!(dump_files_to_xml(&cfg_nonzero).is_err());

    // 4. With allow_leftover_data: fails if remaining bits >= 8 (even if all zeros)
    // Remaining 12 bits exceed the sub-byte (< 8 bit) tolerance threshold.
    let cfg_byte_leftover = CliConfig {
        schema_path: xsd.clone(),
        input_path: bin_byte_leftover.clone(),
        root_element: None,
        variables: Vec::new(),
        allow_leftover_data: true,
    };
    assert!(dump_files_to_xml(&cfg_byte_leftover).is_err());

    // Remove temporary directory.
    let _ = fs::remove_dir_all(&dir);
}

/// Computes summary latency statistics (in microseconds) over a mutable slice of samples.
///
/// Sorts `latencies` in-place using [`f64::total_cmp`] for deterministic ordering even if NaNs
/// were present, then extracts median (index `count / 2`), arithmetic mean, 90th percentile
/// (`floor(0.90 * count)`), 99th percentile (`floor(0.99 * count)`), minimum, and maximum.
///
/// # Arguments
/// * `latencies` - Mutable slice of per-iteration durations in microseconds (`µs`). Reordered in-place.
///
/// # Edge Cases
/// - Returns `(0.0, 0.0, 0.0, 0.0, 0.0, 0.0)` when `latencies` is empty, avoiding `0.0 / 0.0` NaN.
/// - Uses nearest-rank truncation `(count as f64 * q) as usize`; for `count == 1`, all percentiles
///   resolve to index `0`.
///
/// # Returns
/// Tuple `(median, mean, p90, p99, min, max)` in microseconds, or all `0.0` if `latencies` is empty.
fn summarize_latencies_us(latencies: &mut [f64]) -> (f64, f64, f64, f64, f64, f64) {
    // Sort ascending in-place using total IEEE-754 ordering.
    latencies.sort_by(|a, b| a.total_cmp(b));
    let count = latencies.len();
    // Guard against division-by-zero when no benchmark samples were recorded.
    if count == 0 {
        return (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    }
    // Compute median at midpoint index `count / 2` (upper median for even sample counts).
    let median = latencies.get(count / 2).copied().unwrap_or(0.0);
    // Compute arithmetic mean across all recorded samples.
    let mean = latencies.iter().sum::<f64>() / count as f64;
    // Compute 90th and 99th percentiles via nearest-rank index truncation.
    let p90 = latencies
        .get((count as f64 * 0.90) as usize)
        .copied()
        .unwrap_or(0.0);
    let p99 = latencies
        .get((count as f64 * 0.99) as usize)
        .copied()
        .unwrap_or(0.0);
    // Minimum and maximum reside at the first and last positions after ascending sort.
    let min = latencies.first().copied().unwrap_or(0.0);
    let max = latencies.last().copied().unwrap_or(0.0);
    (median, mean, p90, p99, min, max)
}

/// Ignored micro-benchmark measuring end-to-end DFDL decode + XML serialization latency and throughput.
///
/// Executes two workloads when run explicitly (`cargo test -p dfdl-dump -- --ignored --nocapture`):
/// 1. **Dataset 1 (Conditional External Link 16 J12.7)**: If `DFDL_BENCH_LINK16_XSD`
///    and `DFDL_BENCH_LINK16_BIN` environment variables point to existing files, compiles the 52k-line schema,
///    warms up 50 iterations, and benchmarks 2,000 iterations of a 29-byte (225-bit + 7-bit pad)
///    payload with a 5-stage hotpath breakdown (binary parse, infoset build, hidden-group strip,
///    XML serialization, engine setup).
/// 2. **Dataset 2 (Self-Contained Telemetry Packet)**: Generates a 32-byte multi-field binary
///    telemetry schema (`TelemetryPacket`) in a temp directory, warms up 100 iterations, and
///    benchmarks 10,000 iterations reporting latency percentiles (`p50`, `p90`, `p99`) and MB/s.
///
/// # Benchmark Structure
/// - **Dataset 1 (Link 16 J12.7)**: Exercises a 52k-line tactical schema with hidden groups,
///   namespaces, and external variable bindings (`word-padding-bits=5`). Runs only when the external
///   fixture volume is mounted.
/// - **Dataset 2 (TelemetryPacket)**: Self-contained 12-field fixed-length binary packet ensuring
///   reproducible throughput tracking in any environment without external test assets.
///
/// # Telemetry Packet Wire Layout (32 bytes, big-endian)
/// ```text
/// Offset   Bytes  Field       DFDL Type          Sample Value
/// [0..2]     2    sync        xs:unsignedShort   0xEB90
/// [2..3]     1    msgId       xs:unsignedByte    0x42
/// [3..7]     4    sequence    xs:unsignedInt     123456
/// [7..15]    8    timestamp   xs:unsignedLong    0x0000018C12345678
/// [15..19]   4    latitude    xs:int             0x02B67A10
/// [19..23]   4    longitude   xs:int             0xFD4985F0
/// [23..25]   2    altitude    xs:short           3000
/// [25..27]   2    velocity    xs:short           500
/// [27..29]   2    heading     xs:unsignedShort   180
/// [29..30]   1    status      xs:unsignedByte    1
/// [30..32]   2    checksum    xs:unsignedShort   0x1234
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parse Pipeline)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Group Stripping)
#[test]
#[ignore = "microbenchmark requiring optional external Link 16 fixtures; run with --ignored --release"]
fn test_benchmark_decode_speed() {
    use std::time::Instant;

    println!("\n================================================================================");
    println!("                         dfdl-dump Decoding Speed Benchmark                      ");
    println!("================================================================================");

    // 1. Benchmark with Link 16 (if configured via optional environment variables)
    // External Link 16 test fixtures are not bundled in the repository; skip gracefully when unset.
    let l16_xsd_env = std::env::var_os("DFDL_BENCH_LINK16_XSD");
    let l16_bin_env = std::env::var_os("DFDL_BENCH_LINK16_BIN");
    let l16_paths = l16_xsd_env
        .as_deref()
        .zip(l16_bin_env.as_deref())
        .map(|(x, b)| (Path::new(x), Path::new(b)))
        .filter(|(x, b)| x.exists() && b.exists());

    if let Some((l16_xsd, l16_bin)) = l16_paths {
        println!("\n--- [Dataset 1]: Link 16 J12.7 (52,187-line XSD, 3-Word Tactical Payload) ---");
        let raw_data = fs::read(l16_bin).unwrap();
        // Slice first 29 bytes (232 bits) holding the 225-bit 3-word J12.7 message plus 7 zero pad bits.
        let payload_29b = raw_data.get(..29).unwrap_or(&raw_data); // 225 bits + 7 bits sub-byte padding

        // Measure schema compilation latency; try namespace-prefixed root first, then unprefixed fallback.
        // Supports schemas compiled either with target-namespace qualification (`ms:`) or local root names.
        // Compilation includes XML parsing, `xs:include` resolution, and DFDL property inheritance.
        let t_compile_start = Instant::now();
        let schema = compile_schema_file(l16_xsd, Some("ms:Message_J12.7"))
            .or_else(|_| compile_schema_file(l16_xsd, Some("Message_J12.7")))
            .expect("Link16 compilation failed");
        let compile_time = t_compile_start.elapsed();
        // Print compilation time in milliseconds.
        println!(
            "  Schema Compilation Time   : {:.2} ms",
            compile_time.as_secs_f64() * 1000.0
        );

        // Link 16 schema expects `word-padding-bits=5` to align 75-bit words to 80-bit boundaries.
        let vars = vec![("word-padding-bits".to_string(), "5".to_string())];

        // Warmup: prime caches, lazy statics, and allocator pools before recording latency samples.
        // Enable `allow_leftover_data = true` so the 7 trailing padding bits in byte 29 are accepted.
        for _ in 0..50 {
            let _ = parse_bytes_to_xml_with_options(&schema, payload_29b, &vars, true).unwrap();
        }

        // Benchmark Decode + XML Serialization across 2,000 iterations with per-stage timing buffers.
        // Captures both end-to-end wall latency (`latencies_us`) and 4 inner pipeline stages.
        let iterations = 2_000;
        // Preallocate sample vectors to avoid heap reallocation noise inside the timed hotpath.
        // `parse_us`: BitIO + term parsing; `build_us`: tree construction; `strip_us`: hidden group removal; `xml_us`: XML formatting.
        let mut latencies_us = Vec::with_capacity(iterations);
        let mut parse_us = Vec::with_capacity(iterations);
        let mut build_us = Vec::with_capacity(iterations);
        let mut strip_us = Vec::with_capacity(iterations);
        let mut xml_us = Vec::with_capacity(iterations);
        let t_bench_start = Instant::now();

        // Extract root framing properties once outside the timed loop, matching `parse_bytes_to_xml_with_options`.
        let (bit_order, byte_order) = schema.root_term().map_or(
            (BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian),
            |term| (term.framing.bit_order, term.framing.byte_order),
        );

        for _ in 0..iterations {
            let t_iter = Instant::now();

            // Stage 0 (Setup): Construct zero-copy slice reader, parser engine, and bind external vars.
            let source = SliceByteSource::new(payload_29b);
            let mut reader = BitReader::new(source, bit_order, byte_order);
            let mut parser = ParserEngine::new(&schema, &mut reader);
            for (name, val) in &vars {
                parser.set_external_variable(name, val).unwrap();
            }

            // Stage 1 (Parse): Stream DFDL parse events for the root element into `InfosetBuilder`.
            let t1 = Instant::now();
            let mut builder = InfosetBuilder::new();
            builder.push_event(InfosetEvent::StartDocument).unwrap();
            parser
                .parse_term(schema.root_element_id(), &mut builder)
                .unwrap();
            builder.push_event(InfosetEvent::EndDocument).unwrap();
            let t2 = Instant::now();

            // Stage 2 (Build): Materialize the tree-structured `InfosetDocument` from recorded events.
            let doc = builder.build().unwrap();
            let t3 = Instant::now();

            // Stage 3 (Strip): Prune hidden DFDL groups (`dfdl:hiddenGroupRef`) per DFDL 1.0 §14.5.
            // Hidden elements remain available during Stage 1 expression evaluation and are dropped here.
            let stripped = doc.into_stripped_hidden();
            let t4 = Instant::now();

            // Stage 4 (Serialize): Format the stripped infoset into indented UTF-8 XML.
            // Escapes XML entities and remaps illegal XML 1.0 control chars to DFDL PUA codepoints.
            let _xml = infoset_to_xml(&stripped);
            let t5 = Instant::now();

            // Record total and per-stage elapsed durations in microseconds.
            latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
            parse_us.push(t2.duration_since(t1).as_nanos() as f64 / 1_000.0);
            build_us.push(t3.duration_since(t2).as_nanos() as f64 / 1_000.0);
            strip_us.push(t4.duration_since(t3).as_nanos() as f64 / 1_000.0);
            xml_us.push(t5.duration_since(t4).as_nanos() as f64 / 1_000.0);
        }

        // Aggregate wall-clock throughput and per-stage mean shares of total latency.
        let total_bench_time = t_bench_start.elapsed();
        let (median_us, mean_us, p90_us, p99_us, min_us, max_us) =
            summarize_latencies_us(&mut latencies_us);
        let msgs_per_sec = iterations as f64 / total_bench_time.as_secs_f64();

        // Derive residual setup cost by subtracting timed inner stages from end-to-end mean latency.
        let avg_parse = parse_us.iter().sum::<f64>() / iterations as f64;
        let avg_build = build_us.iter().sum::<f64>() / iterations as f64;
        let avg_strip = strip_us.iter().sum::<f64>() / iterations as f64;
        let avg_xml = xml_us.iter().sum::<f64>() / iterations as f64;
        let avg_setup = mean_us - (avg_parse + avg_build + avg_strip + avg_xml);

        // Print formatted latency percentiles (`p50`, `p90`, `p99`) and min/max bounds.
        // Each sub-stage percentage is normalized against `mean_us` (total iteration mean).
        println!("  Iterations Executed       : {}", iterations);
        println!(
            "  Total Decoding Time       : {:.2} ms",
            total_bench_time.as_secs_f64() * 1000.0
        );
        println!(
            "  Mean Latency              : {:.2} µs ({:.4} ms)",
            mean_us,
            mean_us / 1000.0
        );
        println!("  Median (p50) Latency      : {:.2} µs", median_us);
        println!("  p90 Latency               : {:.2} µs", p90_us);
        println!("  p99 Latency               : {:.2} µs", p99_us);
        println!(
            "  Min / Max Latency         : {:.2} µs / {:.2} µs",
            min_us, max_us
        );
        println!("  Throughput                : {:.0} msgs/sec", msgs_per_sec);
        println!("  --- Hotpath Latency Breakdown ---");
        println!(
            "  1. Binary Parsing & BitIO : {:>6.2} µs ({:>5.1}%)",
            avg_parse,
            avg_parse / mean_us * 100.0
        );
        println!(
            "  2. Infoset Tree Build     : {:>6.2} µs ({:>5.1}%)",
            avg_build,
            avg_build / mean_us * 100.0
        );
        println!(
            "  3. Strip Hidden Groups    : {:>6.2} µs ({:>5.1}%)",
            avg_strip,
            avg_strip / mean_us * 100.0
        );
        println!(
            "  4. XML Serialization      : {:>6.2} µs ({:>5.1}%)",
            avg_xml,
            avg_xml / mean_us * 100.0
        );
        println!(
            "  5. Engine Setup & Vars    : {:>6.2} µs ({:>5.1}%)",
            avg_setup,
            avg_setup / mean_us * 100.0
        );
    }

    // 2. Synthetic Multi-field Binary Protocol Benchmark (Standalone self-contained)
    // Always runs regardless of external volumes using a generated 32-byte telemetry schema.
    println!("\n--- [Dataset 2]: High-Throughput Binary Telemetry Packet (Self-Contained) ---");
    let dir = unique_temp_dir("bench_telemetry");
    let xsd_path = dir.join("telemetry.dfdl.xsd");
    // Write a 12-field big-endian fixed-length binary schema totaling 32 bytes.
    // All elements inherit `byteOrder="bigEndian"`, `alignment="1"`, `lengthUnits="bytes"`, and
    // `lengthKind="explicit"` from the top-level `<dfdl:format>` declaration.
    fs::write(
        &xsd_path,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
       xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
<dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
             lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
<xs:element name="TelemetryPacket">
    <xs:complexType>
        <xs:sequence>
            <xs:element name="sync" type="xs:unsignedShort" dfdl:length="2"/>
            <xs:element name="msgId" type="xs:unsignedByte" dfdl:length="1"/>
            <xs:element name="sequence" type="xs:unsignedInt" dfdl:length="4"/>
            <xs:element name="timestamp" type="xs:unsignedLong" dfdl:length="8"/>
            <xs:element name="latitude" type="xs:int" dfdl:length="4"/>
            <xs:element name="longitude" type="xs:int" dfdl:length="4"/>
            <xs:element name="altitude" type="xs:short" dfdl:length="2"/>
            <xs:element name="velocity" type="xs:short" dfdl:length="2"/>
            <xs:element name="heading" type="xs:unsignedShort" dfdl:length="2"/>
            <xs:element name="status" type="xs:unsignedByte" dfdl:length="1"/>
            <xs:element name="checksum" type="xs:unsignedShort" dfdl:length="2"/>
        </xs:sequence>
    </xs:complexType>
</xs:element>
</xs:schema>"#,
    )
    .unwrap();

    // 32-byte binary telemetry packet mixing signed and unsigned 8/16/32/64-bit integers.
    let payload: [u8; 32] = [
        0xEB, 0x90, // sync
        0x42, // msgId
        0x00, 0x01, 0xE2, 0x40, // sequence (123456)
        0x00, 0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78, // timestamp
        0x02, 0xB6, 0x7A, 0x10, // latitude
        0xFD, 0x49, 0x85, 0xF0, // longitude
        0x0B, 0xB8, // altitude (3000)
        0x01, 0xF4, // velocity (500)
        0x00, 0xB4, // heading (180)
        0x01, // status
        0x12, 0x34, // checksum
    ];

    // Compile the telemetry schema once and report compilation overhead.
    // `root_element = None` selects the sole global element `TelemetryPacket`.
    // Measures one-time `SchemaCompiler` cost separately from per-packet runtime decoding.
    let t_compile = Instant::now();
    let schema = compile_schema_file(&xsd_path, None).expect("telemetry compile failed");
    let compile_duration = t_compile.elapsed();
    println!(
        "  Schema Compilation Time   : {:.2} ms",
        compile_duration.as_secs_f64() * 1000.0
    );

    let iterations = 10_000;
    // Warmup: stabilize CPU frequency scaling and internal layer registries over 100 iterations.
    // Uses `allow_leftover_data = false` because `payload` is an exact 32-byte (256-bit) match.
    for _ in 0..100 {
        let _ = parse_bytes_to_xml_with_options(&schema, &payload, &[], false).unwrap();
    }

    // Measure full `parse_bytes_to_xml_with_options` latency over 10,000 strict iterations.
    // Includes BitReader setup, ParserEngine execution, hidden-group strip, and XML formatting.
    let mut latencies_us = Vec::with_capacity(iterations);
    let t_bench_start = Instant::now();
    for _ in 0..iterations {
        let t_iter = Instant::now();
        let _ = parse_bytes_to_xml_with_options(&schema, &payload, &[], false).unwrap();
        latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
    }
    let total_time = t_bench_start.elapsed();

    // Compute latency distribution and convert byte throughput to MiB/s (`1024 * 1024`).
    let (median_us, mean_us, p90_us, p99_us, min_us, max_us) =
        summarize_latencies_us(&mut latencies_us);
    // Derive message rate and effective payload bandwidth from total elapsed wall-clock seconds.
    let msgs_per_sec = iterations as f64 / total_time.as_secs_f64();
    let mb_per_sec =
        (iterations as f64 * payload.len() as f64) / (1024.0 * 1024.0 * total_time.as_secs_f64());

    // Print summary statistics for Dataset 2.
    // Reports 10,000-iteration latency percentiles alongside message and payload byte throughput.
    println!("  Iterations Executed       : {}", iterations);
    println!(
        "  Total Decoding Time       : {:.2} ms",
        total_time.as_secs_f64() * 1000.0
    );
    println!(
        "  Mean Latency              : {:.2} µs ({:.4} ms)",
        mean_us,
        mean_us / 1000.0
    );
    println!("  Median (p50) Latency      : {:.2} µs", median_us);
    println!("  p90 Latency               : {:.2} µs", p90_us);
    println!("  p99 Latency               : {:.2} µs", p99_us);
    println!(
        "  Min / Max Latency         : {:.2} µs / {:.2} µs",
        min_us, max_us
    );
    println!(
        "  Throughput                : {:.0} msgs/sec ({:.2} MB/sec payload)",
        msgs_per_sec, mb_per_sec
    );
    println!("================================================================================\n");

    // Clean up temporary benchmark directory.
    let _ = fs::remove_dir_all(&dir);
}

/// Ignored micro-benchmark isolating pure binary parse and unparse engine throughput (without XML).
///
/// Benchmarks [`ParserEngine::parse_document`] and `UnparserEngine::unparse_document` directly
/// using [`BitReader`], `BitWriter`, [`SliceByteSource`], and `VecByteSink` across:
/// 1. **Dataset 1 (Conditional External Link 16 J12.7)**: Enforces an exact 225-bit stream limit
///    (`3 * 75` bits) via `reader.set_bit_limit(Some(225))`, profiles 2,000 pure parses, breaks
///    down setup vs. core term parse vs. infoset finalize/strip, further isolates raw `BitReader`
///    bit slicing, `InfosetBuilder` event pushing, and DFDL discriminator expression evaluation
///    (`ms:WordFormat_1550-001 eq 0 ...`, `. eq 0`), and optionally benchmarks unparsing if
///    supported by the schema.
/// 2. **Dataset 2 (Self-Contained 256-Bit Telemetry Packet)**: Verifies bit-for-bit roundtrip
///    fidelity (`unparse(parse(payload)) == payload`) and measures 10,000 iterations of pure parse,
///    pure unparse, and combined roundtrip throughput.
///
/// # Micro-Benchmark Methodology
/// - **Bit Limit Enforcement**: `reader.set_bit_limit(Some(exact_bits))` truncates the virtual
///   EOF boundary to 225 bits so `parse_document()` does not fail on the 7 trailing padding bits.
/// - **Residual Attribution**: `remainder` and `avg_dispatch` clamp to `0.0` with `.max(0.0)`
///   because independent synthetic micro-benchmarks can slightly exceed `avg_engine` due to
///   timer resolution or branch-predictor differences.
///
/// # Normative References
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Discriminators)
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing & Unparsing Model)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Evaluation)
#[test]
#[ignore = "microbenchmark; run with --ignored --release"]
fn test_benchmark_pure_parse_unparse() {
    use dfdl_core::io::bitstream::BitWriter;
    use dfdl_core::io::sink::VecByteSink;
    use dfdl_unparser::UnparserEngine;
    use std::time::Instant;

    println!("\n================================================================================");
    println!("             dfdl-dump Pure Parse & Unparse Benchmark (No XML Dumping)           ");
    println!("================================================================================");

    // 1. Link 16 J12.7 Benchmark (Exact 225 bits = 3 words * 75 bits)
    // Skip Dataset 1 cleanly unless `DFDL_BENCH_LINK16_XSD` and `DFDL_BENCH_LINK16_BIN` exist.
    let l16_xsd_env = std::env::var_os("DFDL_BENCH_LINK16_XSD");
    let l16_bin_env = std::env::var_os("DFDL_BENCH_LINK16_BIN");
    let l16_paths = l16_xsd_env
        .as_deref()
        .zip(l16_bin_env.as_deref())
        .map(|(x, b)| (Path::new(x), Path::new(b)))
        .filter(|(x, b)| x.exists() && b.exists());

    if let Some((l16_xsd, l16_bin)) = l16_paths {
        println!("\n--- [Dataset 1]: Link 16 J12.7 (52,187-line XSD, Exact 225 Bits Stream) ---");
        let raw_data = fs::read(l16_bin).unwrap();
        // Truncate to 29 bytes (232 bits) holding the 225-bit message.
        let payload_29b = raw_data.get(..29).unwrap_or(&raw_data); // contains the 225 bits

        // Compile Link 16 schema targeting `Message_J12.7`.
        // Try `ms:`-prefixed QName first for namespace-qualified schemas, falling back to local name.
        let schema = compile_schema_file(l16_xsd, Some("ms:Message_J12.7"))
            .or_else(|_| compile_schema_file(l16_xsd, Some("Message_J12.7")))
            .expect("Link16 compilation failed");

        // Configure `word-padding-bits=5` and restrict the bit reader to exact 225-bit payload length.
        let vars = vec![("word-padding-bits".to_string(), "5".to_string())];
        let exact_bits = 225usize;

        // Read framing defaults from schema root term for `BitReader`/`BitWriter` initialization.
        // Defaults to MSB-first / big-endian when no explicit root term framing override is present.
        let (bit_order, byte_order) = schema.root_term().map_or(
            (BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian),
            |term| (term.framing.bit_order, term.framing.byte_order),
        );

        // Warmup parse: capture a sample `InfosetDocument` for structural inspection and unparse tests.
        // Running 50 iterations warms schema lookup paths and allocator state before measurement.
        let mut sample_doc = None;
        for _ in 0..50 {
            let source = SliceByteSource::new(payload_29b);
            let mut reader = BitReader::new(source, bit_order, byte_order);
            // Restrict virtual stream EOF to 225 bits (3 * 75-bit Link 16 words).
            reader.set_bit_limit(Some(exact_bits));
            let mut parser = ParserEngine::new(&schema, &mut reader);
            for (name, val) in &vars {
                parser.set_external_variable(name, val).unwrap();
            }
            let doc = parser.parse_document().unwrap();
            sample_doc = Some(doc);
        }

        // Print parsed node counts and top-level word/section breakdown from the warmup infoset.
        // Expects 3 top-level words (initial, extension, continuation) under `Message_J12.7`.
        let doc = sample_doc.unwrap();
        println!("    Parsed Nodes Count      : {}", doc.total_nodes);
        if let Some(ref r) = doc.root {
            println!("    Root Element            : {}", r.name.local_name);
            for c in &r.children {
                let InfosetNode::Element(ref child) = c;
                println!(
                    "      Word/Section: {} (children: {})",
                    child.name.local_name,
                    child.children.len()
                );
            }
        }

        // Benchmark Pure Parse (`ParserEngine::parse_document` without XML formatting).
        // Isolates binary decoding and infoset tree construction from XML string formatting.
        let iterations = 2_000;
        let mut parse_latencies_us = Vec::with_capacity(iterations);
        let t_parse_start = Instant::now();

        for _ in 0..iterations {
            let t_iter = Instant::now();
            let source = SliceByteSource::new(payload_29b);
            let mut reader = BitReader::new(source, bit_order, byte_order);
            // Enforce 225-bit boundary so trailing 7 padding bits do not trigger leftover-data error.
            reader.set_bit_limit(Some(exact_bits));
            let mut parser = ParserEngine::new(&schema, &mut reader);
            for (name, val) in &vars {
                parser.set_external_variable(name, val).unwrap();
            }
            let _parsed = parser.parse_document().unwrap();
            parse_latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
        }

        // Compute and display pure-parse latency distribution and throughput.
        // `p_mean_us` also serves as the denominator for the sub-phase percentages below.
        let total_parse_time = t_parse_start.elapsed();
        let (p_median_us, p_mean_us, p_p90_us, p_p99_us, p_min_us, p_max_us) =
            summarize_latencies_us(&mut parse_latencies_us);
        let p_msgs_per_sec = iterations as f64 / total_parse_time.as_secs_f64();

        // Print pure-parse latency distribution (`p50`, `p90`, `p99`) and message rate.
        // Mean (`p_mean_us`) and median (`p_median_us`) reveal tail-skew from OS scheduling or allocations.
        println!("  [Pure Parse]");
        println!("    Iterations Executed     : {}", iterations);
        println!("    Exact Input Bits        : {} bits", exact_bits);
        println!(
            "    Total Parse Time        : {:.2} ms",
            total_parse_time.as_secs_f64() * 1000.0
        );
        println!(
            "    Mean Latency            : {:.2} µs ({:.4} ms)",
            p_mean_us,
            p_mean_us / 1000.0
        );
        println!("    Median (p50) Latency    : {:.2} µs", p_median_us);
        println!("    p90 Latency             : {:.2} µs", p_p90_us);
        println!("    p99 Latency             : {:.2} µs", p_p99_us);
        println!(
            "    Min / Max Latency       : {:.2} µs / {:.2} µs",
            p_min_us, p_max_us
        );
        println!(
            "    Throughput              : {:.0} msgs/sec",
            p_msgs_per_sec
        );

        // Granular micro-breakdown of Link 16 parse hotpath into setup, engine parse, and finalize.
        // Manually drives `InfosetBuilder` (`StartDocument` -> `parse_term` -> `EndDocument`) to
        // measure the exact phases that `ParserEngine::parse_document()` executes internally.
        let mut setup_times = Vec::with_capacity(iterations);
        let mut doc_build_times = Vec::with_capacity(iterations);
        let mut engine_parse_times = Vec::with_capacity(iterations);

        for _ in 0..iterations {
            // Sub-phase 1: BitReader construction + ParserEngine initialization + variable binding.
            let t_start = Instant::now();
            let source = SliceByteSource::new(payload_29b);
            let mut reader = BitReader::new(source, bit_order, byte_order);
            reader.set_bit_limit(Some(exact_bits));
            let mut parser = ParserEngine::new(&schema, &mut reader);
            for (name, val) in &vars {
                parser.set_external_variable(name, val).unwrap();
            }
            let t_setup = Instant::now();

            // Sub-phase 2: Recursive term dispatch, bitstream reads, discriminators, and event emission.
            // Measures `parse_term` event production before tree materialization or hidden stripping.
            let mut builder = InfosetBuilder::new();
            builder.push_event(InfosetEvent::StartDocument).unwrap();
            parser
                .parse_term(schema.root_element_id(), &mut builder)
                .unwrap();
            builder.push_event(InfosetEvent::EndDocument).unwrap();
            let t_engine = Instant::now();

            // Sub-phase 3: Document tree materialization and hidden-group pruning.
            // Converts flat event buffer into `InfosetDocument` and drops `dfdl:hiddenGroupRef` subtrees.
            let _doc = builder.build().unwrap().into_stripped_hidden();
            let t_build = Instant::now();

            // Store per-phase durations converted from nanoseconds to microseconds.
            setup_times.push(t_setup.duration_since(t_start).as_nanos() as f64 / 1_000.0);
            engine_parse_times.push(t_engine.duration_since(t_setup).as_nanos() as f64 / 1_000.0);
            doc_build_times.push(t_build.duration_since(t_engine).as_nanos() as f64 / 1_000.0);
        }

        // Average each sub-phase over `iterations` and report percentage of `p_mean_us`.
        // Note: `avg_setup + avg_engine + avg_build` excludes `Instant::now()` instrumentation delta vs `p_mean_us`.
        let avg_setup = setup_times.iter().sum::<f64>() / iterations as f64;
        let avg_engine = engine_parse_times.iter().sum::<f64>() / iterations as f64;
        let avg_build = doc_build_times.iter().sum::<f64>() / iterations as f64;

        // Print 3-phase hotpath split to show setup, core parsing, and infoset finalization shares.
        println!("  --- Pure Parse Hotpath Sub-Phases ---");
        println!(
            "    1. Engine Setup & Variables   : {:>5.2} µs ({:>4.1}%)",
            avg_setup,
            avg_setup / p_mean_us * 100.0
        );
        println!(
            "    2. Core Engine Term Parse     : {:>5.2} µs ({:>4.1}%)",
            avg_engine,
            avg_engine / p_mean_us * 100.0
        );
        println!(
            "    3. Infoset Finalize & Strip   : {:>5.2} µs ({:>4.1}%)",
            avg_build,
            avg_build / p_mean_us * 100.0
        );

        // Detailed Micro-Breakdown of Core Engine Term Parse (~7.71 µs reference baseline)
        // Decomposes `avg_engine` into four orthogonal cost buckets:
        // (a) raw `BitReader` bit slicing, (b) `InfosetBuilder` event pushing,
        // (c) XPath discriminator expression evaluation, and (d) residual term dispatch/looping.
        {
            use dfdl_core::infoset::DfdlValue;
            use dfdl_core::types::QName;

            // Measure A: Raw BitReader Bit Decoding (reading ~39 6-bit slices across 225 bits)
            // Models the baseline bit-extraction floor independent of schema dispatch or infoset allocation.
            let mut raw_bits_times = Vec::with_capacity(iterations);
            for _ in 0..iterations {
                let t_start = Instant::now();
                let source = SliceByteSource::new(payload_29b);
                let mut reader = BitReader::new(source, bit_order, byte_order);
                reader.set_bit_limit(Some(exact_bits));
                // Drain all 225 bits in chunks of up to 6 bits until EOF.
                while !reader.is_eof() {
                    let bits = 6.min(reader.remaining_bits());
                    if bits == 0 {
                        break;
                    }
                    let _ = reader.read_bits(bits);
                }
                raw_bits_times.push(t_start.elapsed().as_nanos() as f64 / 1_000.0);
            }
            let avg_raw_bits = raw_bits_times.iter().sum::<f64>() / iterations as f64;

            // Measure B: Infoset Event Pushing (43 nodes: 39 SimpleValue, 4 Start/End document+element)
            // Isolates `InfosetBuilder` vector growth and QName cloning overhead.
            let mut builder_event_times = Vec::with_capacity(iterations);
            let q_word = QName::local("Word");
            let q_field = QName::local("Field");
            for _ in 0..iterations {
                let t_start = Instant::now();
                let mut b = InfosetBuilder::new();
                b.push_event(InfosetEvent::StartDocument).unwrap();
                b.push_event_with_hidden(
                    InfosetEvent::StartElement {
                        name: q_word.clone(),
                        is_nil: false,
                    },
                    false,
                )
                .unwrap();
                // Push 39 representative scalar fields matching the Link 16 J12.7 field count.
                for _ in 0..39 {
                    b.push_event_with_hidden(
                        InfosetEvent::SimpleValue {
                            name: q_field.clone(),
                            value: DfdlValue::UnsignedInt(42),
                        },
                        false,
                    )
                    .unwrap();
                }
                b.push_event_with_hidden(
                    InfosetEvent::EndElement {
                        name: q_word.clone(),
                    },
                    false,
                )
                .unwrap();
                b.push_event(InfosetEvent::EndDocument).unwrap();
                builder_event_times.push(t_start.elapsed().as_nanos() as f64 / 1_000.0);
            }
            let avg_builder_events = builder_event_times.iter().sum::<f64>() / iterations as f64;
            // Clamp non-IO/non-builder residual time to zero to guard against timer jitter.
            let remainder = (avg_engine - (avg_raw_bits + avg_builder_events)).max(0.0);

            // Measure C1: Discriminator Evaluations (evaluating Link 16 discriminators against sample doc)
            // Pre-parse the three DFDL XPath expressions once to isolate runtime evaluation cost.
            // `ns_map` binds the Link 16 `ms` prefix so prefixed path steps resolve in `ExprContext`.
            // - `disc_ast1`: Initial word (WordFormat=0), J-series label 12, sublabel 7.
            // - `disc_ast2`: Continuation word (WordFormat=2).
            // - `disc_ast3`: Relative self-axis predicate (`. eq 0`) on leaf field.
            let mut disc_times = Vec::with_capacity(iterations);
            let disc_ast1 = dfdl_core::expr::parse_expr("ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7").unwrap();
            let disc_ast2 = dfdl_core::expr::parse_expr("ms:WordFormat_1550-001 eq 2").unwrap();
            let disc_ast3 = dfdl_core::expr::parse_expr(". eq 0").unwrap();
            let ns_map = vec![("ms".to_string(), "urn:nato:tdl:link16ed6:dfdl".to_string())];

            for _ in 0..iterations {
                let t_start = Instant::now();
                // Populate synthetic builder state matching J12.7I discriminator path lookups.
                let mut b = InfosetBuilder::new();
                b.push_event(InfosetEvent::StartDocument).unwrap();
                b.push_event_with_hidden(
                    InfosetEvent::StartElement {
                        name: QName::local("Word_J12.7I"),
                        is_nil: false,
                    },
                    false,
                )
                .unwrap();
                b.push_event_with_hidden(
                    InfosetEvent::SimpleValue {
                        name: QName::local("WordFormat_1550-001"),
                        value: DfdlValue::UnsignedInt(0),
                    },
                    false,
                )
                .unwrap();
                b.push_event_with_hidden(
                    InfosetEvent::SimpleValue {
                        name: QName::local("LabelJSeries_270-004"),
                        value: DfdlValue::UnsignedInt(12),
                    },
                    false,
                )
                .unwrap();
                b.push_event_with_hidden(
                    InfosetEvent::SimpleValue {
                        name: QName::local("SublabelJSeries_271-005"),
                        value: DfdlValue::UnsignedInt(7),
                    },
                    false,
                )
                .unwrap();

                // Evaluate Disc 1 (compound J12.7I label/sublabel predicate).
                // Context path sits on `Word_J12.7I` so child steps resolve sibling scalar elements.
                let cur_p1 = b.try_current_path().unwrap();
                let mut ctx1 =
                    dfdl_expression::ExprContext::with_variable_map(None, &cur_p1, &[], None)
                        .with_builder(&b)
                        .with_schema(&schema)
                        .with_namespaces(&ns_map);
                let _ = dfdl_expression::eval_expr(&disc_ast1, &mut ctx1);

                // Evaluate Disc 2 (continuation word format check).
                // Reuses `cur_p1` context on `Word_J12.7I`; evaluates to `false` since `WordFormat` is 0.
                let mut ctx2 =
                    dfdl_expression::ExprContext::with_variable_map(None, &cur_p1, &[], None)
                        .with_builder(&b)
                        .with_schema(&schema)
                        .with_namespaces(&ns_map);
                let _ = dfdl_expression::eval_expr(&disc_ast2, &mut ctx2);

                // Evaluate Disc 3 (`. eq 0` relative context step on leaf element).
                // Explicitly push leaf element name onto path to mirror post-parse element assertion context.
                b.push_event_with_hidden(
                    InfosetEvent::SimpleValue {
                        name: QName::local("ExerciseIndicator_385-003"),
                        value: DfdlValue::UnsignedInt(0),
                    },
                    false,
                )
                .unwrap();
                let mut cur_p3 = b.try_current_path().unwrap();
                let _ = cur_p3.try_push("ExerciseIndicator_385-003");
                let mut ctx3 =
                    dfdl_expression::ExprContext::with_variable_map(None, &cur_p3, &[], None)
                        .with_builder(&b)
                        .with_schema(&schema)
                        .with_namespaces(&ns_map);
                let _ = dfdl_expression::eval_expr(&disc_ast3, &mut ctx3);

                disc_times.push(t_start.elapsed().as_nanos() as f64 / 1_000.0);
            }
            // Attribute remaining engine time to sequence/choice dispatch and loop overhead.
            // Uses `.max(0.0)` so synthetic measurement variance never produces negative percentages.
            let avg_disc = disc_times.iter().sum::<f64>() / iterations as f64;
            let avg_dispatch = (remainder - avg_disc).max(0.0);

            // Print micro-breakdown percentages normalized to `avg_engine`.
            // Helps pinpoint whether bottlenecks sit in BitIO, InfosetBuilder, XPath eval, or dispatch.
            println!(
                "  --- Core Term Parse Internal Hotpath (out of {:.2} µs) ---",
                avg_engine
            );
            println!(
                "    a. Raw Bitstream Decoding (39 reads)   : {:>5.2} µs ({:>4.1}%)",
                avg_raw_bits,
                avg_raw_bits / avg_engine * 100.0
            );
            println!(
                "    b. Infoset Event Pushing (43 events)   : {:>5.2} µs ({:>4.1}%)",
                avg_builder_events,
                avg_builder_events / avg_engine * 100.0
            );
            println!(
                "    c. Discriminator Evaluations (4 exprs) : {:>5.2} µs ({:>4.1}%)",
                avg_disc,
                avg_disc / avg_engine * 100.0
            );
            println!(
                "    d. Sequence/Term Dispatch & Iteration  : {:>5.2} µs ({:>4.1}%)",
                avg_dispatch,
                avg_dispatch / avg_engine * 100.0
            );
        }

        // Test unparse capability: probe whether `UnparserEngine` supports all constructs in Link 16.
        // Complex schemas using unsupported unparse features fall back gracefully without failing the benchmark.
        let mut unparse_supported = false;
        {
            let sink = VecByteSink::new();
            let mut writer = BitWriter::new(sink, bit_order, byte_order);
            let mut unparser = UnparserEngine::new(&schema, &mut writer);
            // Bind external variables before unparsing so outputValueCalc / length expressions resolve.
            for (name, val) in &vars {
                let _ = unparser.set_external_variable(name, val);
            }
            // Attempt unparsing the warmup `InfosetDocument` into an in-memory `VecByteSink`.
            // Only proceed to unparse latency measurements if all Link 16 constructs unparse cleanly.
            match unparser.unparse_document(&doc) {
                Ok(()) => {
                    let out = writer.into_sink().into_vec();
                    println!(
                        "    Unparse Verification    : Success (generated {} bytes)",
                        out.len()
                    );
                    unparse_supported = true;
                }
                Err(e) => {
                    println!(
                        "    Unparse Verification    : Not supported for this schema ({})",
                        e
                    );
                }
            }
        }

        // Run Link 16 pure-unparse and combined roundtrip benchmark when unparsing succeeded.
        if unparse_supported {
            let mut unparse_latencies_us = Vec::with_capacity(iterations);
            let t_unparse_start = Instant::now();

            for _ in 0..iterations {
                let t_iter = Instant::now();
                let sink = VecByteSink::new();
                let mut writer = BitWriter::new(sink, bit_order, byte_order);
                let mut unparser = UnparserEngine::new(&schema, &mut writer);
                for (name, val) in &vars {
                    let _ = unparser.set_external_variable(name, val);
                }
                unparser.unparse_document(&doc).unwrap();
                unparse_latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
            }

            // Compute pure-unparse summary statistics and combined parse+unparse roundtrip rate.
            // `1_000_000.0 / (p_mean_us + u_mean_us)` converts combined microsecond latency to msgs/sec.
            let total_unparse_time = t_unparse_start.elapsed();
            let (u_median_us, u_mean_us, u_p90_us, u_p99_us, u_min_us, u_max_us) =
                summarize_latencies_us(&mut unparse_latencies_us);
            let u_msgs_per_sec = iterations as f64 / total_unparse_time.as_secs_f64();

            println!("  [Pure Unparse]");
            println!("    Iterations Executed     : {}", iterations);
            println!(
                "    Total Unparse Time      : {:.2} ms",
                total_unparse_time.as_secs_f64() * 1000.0
            );
            println!(
                "    Mean Latency            : {:.2} µs ({:.4} ms)",
                u_mean_us,
                u_mean_us / 1000.0
            );
            println!("    Median (p50) Latency    : {:.2} µs", u_median_us);
            println!("    p90 Latency             : {:.2} µs", u_p90_us);
            println!("    p99 Latency             : {:.2} µs", u_p99_us);
            println!(
                "    Min / Max Latency       : {:.2} µs / {:.2} µs",
                u_min_us, u_max_us
            );
            println!(
                "    Throughput              : {:.0} msgs/sec",
                u_msgs_per_sec
            );
            println!("  [Roundtrip Parse + Unparse]");
            println!(
                "    Combined Mean Latency   : {:.2} µs",
                p_mean_us + u_mean_us
            );
            println!(
                "    Roundtrip Throughput    : {:.0} msgs/sec",
                1_000_000.0 / (p_mean_us + u_mean_us)
            );
        }
    }

    // 2. Synthetic Multi-field Binary Protocol Benchmark (Exact 256 bits = 32 bytes)
    // Self-contained roundtrip benchmark guaranteed to execute in any environment.
    // Writes the same 12-field `TelemetryPacket` schema used in `test_benchmark_decode_speed`
    // so XML-overhead vs. pure binary parse/unparse throughput can be directly compared.
    println!(
        "\n--- [Dataset 2]: High-Throughput Binary Telemetry Packet (Exact 256 Bits Stream) ---"
    );
    let dir = unique_temp_dir("bench_telemetry_pure");
    let xsd_path = dir.join("telemetry.dfdl.xsd");
    fs::write(
        &xsd_path,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
       xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
<dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
             lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
<xs:element name="TelemetryPacket">
    <xs:complexType>
        <xs:sequence>
            <xs:element name="sync" type="xs:unsignedShort" dfdl:length="2"/>
            <xs:element name="msgId" type="xs:unsignedByte" dfdl:length="1"/>
            <xs:element name="sequence" type="xs:unsignedInt" dfdl:length="4"/>
            <xs:element name="timestamp" type="xs:unsignedLong" dfdl:length="8"/>
            <xs:element name="latitude" type="xs:int" dfdl:length="4"/>
            <xs:element name="longitude" type="xs:int" dfdl:length="4"/>
            <xs:element name="altitude" type="xs:short" dfdl:length="2"/>
            <xs:element name="velocity" type="xs:short" dfdl:length="2"/>
            <xs:element name="heading" type="xs:unsignedShort" dfdl:length="2"/>
            <xs:element name="status" type="xs:unsignedByte" dfdl:length="1"/>
            <xs:element name="checksum" type="xs:unsignedShort" dfdl:length="2"/>
        </xs:sequence>
    </xs:complexType>
</xs:element>
</xs:schema>"#,
    )
    .unwrap();

    // Fixed 32-byte telemetry packet used for both parse and unparse bit-for-bit verification.
    let payload: [u8; 32] = [
        0xEB, 0x90, // sync
        0x42, // msgId
        0x00, 0x01, 0xE2, 0x40, // sequence (123456)
        0x00, 0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78, // timestamp
        0x02, 0xB6, 0x7A, 0x10, // latitude
        0xFD, 0x49, 0x85, 0xF0, // longitude
        0x0B, 0xB8, // altitude (3000)
        0x01, 0xF4, // velocity (500)
        0x00, 0xB4, // heading (180)
        0x01, // status
        0x12, 0x34, // checksum
    ];

    // Compile telemetry schema and configure exact 256-bit stream length.
    // `exact_bits = 256` corresponds to the 32-byte telemetry packet with zero trailing bits.
    let schema = compile_schema_file(&xsd_path, None).expect("telemetry compile failed");
    let exact_bits = 256usize;

    // Warmup parse: produce a reusable `InfosetDocument` for unparse roundtrip benchmarking.
    // Runs 100 warmup iterations to prime schema and bit-reader paths before timing.
    let mut sample_doc = None;
    for _ in 0..100 {
        let source = SliceByteSource::new(&payload);
        let mut reader = BitReader::new(
            source,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        reader.set_bit_limit(Some(exact_bits));
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();
        sample_doc = Some(doc);
    }

    // Extract the parsed telemetry `InfosetDocument` as input for unparse verification and timing.
    let doc = sample_doc.unwrap();

    // Warmup unparse and verify bit-for-bit roundtrip equality against original `payload`.
    // Asserts that unparsing `doc` produces the exact 32-byte input stream before timing.
    // Confirms `UnparserEngine` preserves MSB-first bit ordering and big-endian integer encoding.
    {
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser
            .unparse_document(&doc)
            .expect("telemetry unparse failed");
        let out = writer.into_sink().into_vec();
        assert_eq!(
            out.as_slice(),
            &payload,
            "Unparsed bytes must match original payload bit-for-bit"
        );
    }

    // Benchmark 10,000 pure parse iterations on the 256-bit telemetry packet.
    // Allocates fresh `BitReader` and `ParserEngine` per iteration to reflect per-packet cold engine setup.
    // Uses MSB-first bit order and big-endian byte order matching `telemetry.dfdl.xsd`.
    let iterations = 10_000;
    let mut parse_latencies_us = Vec::with_capacity(iterations);
    let t_parse_start = Instant::now();

    for _ in 0..iterations {
        let t_iter = Instant::now();
        let source = SliceByteSource::new(&payload);
        let mut reader = BitReader::new(
            source,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        reader.set_bit_limit(Some(exact_bits));
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let _parsed = parser.parse_document().unwrap();
        parse_latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
    }

    // Summarize pure-parse timing metrics.
    // Convert total bytes processed (`10_000 * 32 = 320,000` bytes) into MiB/s.
    let total_parse_time = t_parse_start.elapsed();
    let (p_median_us, p_mean_us, p_p90_us, p_p99_us, p_min_us, p_max_us) =
        summarize_latencies_us(&mut parse_latencies_us);
    let p_msgs_per_sec = iterations as f64 / total_parse_time.as_secs_f64();
    let p_mb_per_sec = (iterations as f64 * payload.len() as f64)
        / (1024.0 * 1024.0 * total_parse_time.as_secs_f64());

    // Print pure-parse telemetry metrics (`p50`, `p90`, `p99`, min/max, msgs/sec, MB/sec).
    println!("  [Pure Parse]");
    println!("    Iterations Executed     : {}", iterations);
    println!("    Exact Input Bits        : {} bits", exact_bits);
    println!(
        "    Total Parse Time        : {:.2} ms",
        total_parse_time.as_secs_f64() * 1000.0
    );
    println!(
        "    Mean Latency            : {:.2} µs ({:.4} ms)",
        p_mean_us,
        p_mean_us / 1000.0
    );
    println!("    Median (p50) Latency    : {:.2} µs", p_median_us);
    println!("    p90 Latency             : {:.2} µs", p_p90_us);
    println!("    p99 Latency             : {:.2} µs", p_p99_us);
    println!(
        "    Min / Max Latency       : {:.2} µs / {:.2} µs",
        p_min_us, p_max_us
    );
    println!(
        "    Throughput              : {:.0} msgs/sec ({:.2} MB/sec payload)",
        p_msgs_per_sec, p_mb_per_sec
    );

    // Benchmark Pure Unparse across 10,000 iterations into a fresh `VecByteSink`.
    // Mirrors the parse benchmark structure so parse vs. unparse latencies are directly comparable.
    let mut unparse_latencies_us = Vec::with_capacity(iterations);
    let t_unparse_start = Instant::now();

    for _ in 0..iterations {
        let t_iter = Instant::now();
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();
        unparse_latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
    }

    // Summarize pure-unparse timing metrics and combined roundtrip throughput.
    // Roundtrip throughput equals `1_000_000 µs/sec / (p_mean_us + u_mean_us)`.
    let total_unparse_time = t_unparse_start.elapsed();
    let (u_median_us, u_mean_us, u_p90_us, u_p99_us, u_min_us, u_max_us) =
        summarize_latencies_us(&mut unparse_latencies_us);
    let u_msgs_per_sec = iterations as f64 / total_unparse_time.as_secs_f64();
    let u_mb_per_sec = (iterations as f64 * payload.len() as f64)
        / (1024.0 * 1024.0 * total_unparse_time.as_secs_f64());

    // Print pure-unparse latency percentiles and payload bandwidth.
    println!("  [Pure Unparse]");
    println!("    Iterations Executed     : {}", iterations);
    println!("    Roundtrip Bit-for-Bit   : Verified Identical");
    println!(
        "    Total Unparse Time      : {:.2} ms",
        total_unparse_time.as_secs_f64() * 1000.0
    );
    println!(
        "    Mean Latency            : {:.2} µs ({:.4} ms)",
        u_mean_us,
        u_mean_us / 1000.0
    );
    println!("    Median (p50) Latency    : {:.2} µs", u_median_us);
    println!("    p90 Latency             : {:.2} µs", u_p90_us);
    println!("    p99 Latency             : {:.2} µs", u_p99_us);
    println!(
        "    Min / Max Latency       : {:.2} µs / {:.2} µs",
        u_min_us, u_max_us
    );
    println!(
        "    Throughput              : {:.0} msgs/sec ({:.2} MB/sec payload)",
        u_msgs_per_sec, u_mb_per_sec
    );

    // Print combined parse + unparse roundtrip latency and sustained roundtrips/sec.
    println!("  [Roundtrip Parse + Unparse]");
    println!(
        "    Combined Mean Latency   : {:.2} µs ({:.4} ms)",
        p_mean_us + u_mean_us,
        (p_mean_us + u_mean_us) / 1000.0
    );
    println!(
        "    Roundtrip Throughput    : {:.0} roundtrips/sec",
        1_000_000.0 / (p_mean_us + u_mean_us)
    );
    println!("================================================================================\n");

    // Clean up temporary benchmark directory.
    let _ = fs::remove_dir_all(&dir);
}

/// Verifies that [`FilesystemResolver`] enforces canonical root containment against path traversal.
///
/// Builds a nested temporary directory layout containing `schemas/root.dfdl.xsd`, an allowed
/// subdirectory schema `schemas/sub/common.xsd`, and a sibling file `outside.xsd` above the
/// schema root, then asserts that [`SchemaResolver::resolve_schema`]:
/// - Resolves relative paths contained inside `schemas/` (`sub/common.xsd`).
/// - Rejects `..` parent traversal (`../outside.xsd`).
/// - Rejects absolute filesystem paths pointing outside `schemas/`.
/// - Rejects Unix symbolic links inside `schemas/` whose canonical target escapes `schemas/`.
/// - Continues to resolve built-in Daffodil classpath URIs (`/org/apache/daffodil/xsd/...`).
///
/// # Security Threat Model
/// Untrusted `xs:include` / `xs:import` `schemaLocation` attributes in a DFDL schema could
/// attempt arbitrary file reads via `../` segments, absolute filesystem paths, or symlinks
/// pointing outside the schema directory. [`FilesystemResolver`] prevents this in two layers:
/// 1. Rejects absolute paths and `Component::ParentDir` (`..`) before touching the filesystem.
/// 2. Calls `fs::canonicalize` and checks `canonical.starts_with(canonical_root)` so resolved
///    symlinks cannot escape the sandboxed schema root.
///
/// # Normative References
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Schema `xs:include` / `xs:import`)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`schemaLocation` Resolution)
#[test]
fn test_filesystem_resolver_blocks_path_traversal() {
    // Create root directory with an inner `schemas/sub` subtree and an out-of-bounds `outside.xsd`.
    let dir = unique_temp_dir("dfdl_dump_traversal");
    let schema_dir = dir.join("schemas");
    fs::create_dir_all(schema_dir.join("sub")).unwrap();

    // Populate an outside file, a legitimate nested include, and the root schema anchor.
    let outside_secret = dir.join("outside.xsd");
    fs::write(&outside_secret, "<xs:schema/>").unwrap();
    let inside_common = schema_dir.join("sub/common.xsd");
    fs::write(&inside_common, "<xs:schema id=\"ok\"/>").unwrap();
    let root_schema = schema_dir.join("root.dfdl.xsd");
    fs::write(&root_schema, "<xs:schema/>").unwrap();

    // Anchor resolver to `schemas/root.dfdl.xsd` (canonical root = `schemas/`).
    // All tests pass `base_uri = None` to exercise direct resolution relative to `root_dir`.
    let mut resolver = FilesystemResolver::for_schema_file(&root_schema);

    // Relative subpath inside `schemas/` must resolve; `..` traversal and external absolute path must not.
    // Allowed: `schemas/sub/common.xsd` canonicalizes inside `schemas/`.
    assert!(resolver.resolve_schema("sub/common.xsd", None).is_some());
    // Blocked: `Component::ParentDir` triggers immediate rejection before path joining.
    assert!(resolver.resolve_schema("../outside.xsd", None).is_none());
    // Blocked: `Path::is_absolute()` bypasses filesystem resolution and finds no built-in schema.
    assert!(resolver
        .resolve_schema(outside_secret.to_string_lossy().as_ref(), None)
        .is_none());

    // On Unix, verify canonicalization blocks symlinks inside `schemas/` pointing to `outside.xsd`.
    // Even though `escape.xsd` is a relative name inside `schemas/`, `fs::canonicalize` resolves the link target.
    // Gated to `cfg(unix)` so non-Unix targets still run the portable traversal assertions above.
    #[cfg(unix)]
    {
        let link_path = schema_dir.join("escape.xsd");
        let _ = std::os::unix::fs::symlink(&outside_secret, &link_path);
        assert!(resolver.resolve_schema("escape.xsd", None).is_none());
    }

    // Built-in Daffodil classpath URIs remain accessible even though they start with `/`.
    // `resolve_builtin_schema` serves embedded XSDs independently of `canonical_root_dir`.
    assert!(resolver
        .resolve_schema("/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd", None)
        .is_some());

    // Remove temporary directory tree.
    let _ = fs::remove_dir_all(&dir);
}

/// Verifies [`infoset_to_xml`] namespace scoping, XML Schema infinity literals, CR escaping,
/// and DFDL Private Use Area (PUA) character remapping.
///
/// Constructs a synthetic [`InfosetDocument`] covering five XML serialization edge cases:
/// 1. Prefixed root namespace declaration (`<r:root xmlns:r="urn:root">`) inherited by child
///    `<r:same>` without re-emitting `xmlns:r`.
/// 2. Default namespace binding (`<d xmlns="urn:default">`) for unprefixed namespaced elements.
/// 3. Default namespace undeclaration (`<plain xmlns="">`) for a no-namespace child inside a
///    default-namespaced parent (`<wrap xmlns="urn:default">`).
/// 4. XML Schema floating-point `INF` and `-INF` lexical representations (`f64::INFINITY`,
///    `f32::NEG_INFINITY`).
/// 5. Carriage return (`\r` -> `&#xD;`) and illegal XML 1.0 character remapping into the DFDL
///    Private Use Area (`\x00` -> `U+E000`, `U+FFFE` -> `U+F0FE`, `U+FFFF` -> `U+F0FF`).
///
/// # Synthetic Infoset Tree
/// ```text
/// r:root (urn:root)
/// ├── r:same (urn:root)      = f64::INFINITY   -> "INF"
/// ├── d (urn:default)        = f32::NEG_INFINITY -> "-INF"
/// └── wrap (urn:default)
///     └── plain (no ns)      = "a\x00b\rc\u{FFFE}\u{FFFF}"
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (XML Information Set & PUA Remapping)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Valid `Char` Range & Whitespace Normalization)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:float` / `xs:double` `INF` / `-INF`)
#[test]
fn test_infoset_to_xml_namespaces_pua_cr_and_inf() {
    use dfdl_core::infoset::value::DfdlValue;
    use dfdl_core::infoset::{ElementState, InfosetDocument, InfosetElement, InfosetNode};
    use dfdl_core::types::QName;

    // Build synthetic infoset tree exercising prefixed, default, and local namespace scopes.
    // Root declares `r` -> `urn:root`.
    let mut root = InfosetElement::complex(QName::with_namespace("urn:root", "root", Some("r")));
    // Child shares `r` -> `urn:root` and holds `+inf` (`f64::INFINITY` -> `"INF"`).
    let child_same = InfosetElement::simple(
        QName::with_namespace("urn:root", "same", Some("r")),
        ElementState::Value(DfdlValue::Double(f64::INFINITY)),
    );
    // Child introduces unprefixed default namespace `urn:default` and holds `-inf` (`f32::NEG_INFINITY` -> `"-INF"`).
    let child_neg_inf = InfosetElement::simple(
        QName::with_namespace("urn:default", "d", None),
        ElementState::Value(DfdlValue::Float(f32::NEG_INFINITY)),
    );
    // Sibling complex container binds its own default namespace `urn:default` (outside `<d>`'s scope).
    let mut default_parent =
        InfosetElement::complex(QName::with_namespace("urn:default", "wrap", None));
    // Include NUL (`\x00`), CR (`\r`), `U+FFFE`, and `U+FFFF` to exercise XML 1.0 / DFDL PUA rules.
    // Because `plain` has no namespace (`None`), it must explicitly emit `xmlns=""` to shadow `urn:default`.
    let local_child = InfosetElement::simple(
        QName::local("plain"),
        ElementState::Value(DfdlValue::String(String::from("a\x00b\rc\u{FFFE}\u{FFFF}"))),
    );
    // Wire parent-child hierarchy into the root element (`total_nodes` includes all 5 elements).
    default_parent
        .children
        .push(InfosetNode::Element(local_child));
    root.children.push(InfosetNode::Element(child_same));
    root.children.push(InfosetNode::Element(child_neg_inf));
    root.children.push(InfosetNode::Element(default_parent));

    // Serialize the constructed infoset to indented XML.
    // `total_nodes = 5` counts `root`, `same`, `d`, `wrap`, and `plain`.
    let doc = InfosetDocument {
        root: Some(root),
        total_nodes: 5,
    };
    let xml = infoset_to_xml(&doc);
    // Assert prefixed root binding and inherited child prefix without duplicate `xmlns:r`.
    assert!(xml.contains("<r:root xmlns:r=\"urn:root\">"));
    // Confirm IEEE-754 `f64::INFINITY` serializes as XSD lexical `"INF"`.
    assert!(xml.contains("<r:same>INF</r:same>"));
    // Assert default namespace declaration and `-INF` lexical form.
    assert!(xml.contains("<d xmlns=\"urn:default\">-INF</d>"));
    // Assert `<wrap>` binds `urn:default` and `<plain>` resets `xmlns=""` with escaped/PUA text.
    assert!(xml.contains("<wrap xmlns=\"urn:default\">"));
    // Verify NUL->U+E000, CR->&#xD;, U+FFFE->U+F0FE, and U+FFFF->U+F0FF in serialized output.
    assert!(xml.contains("<plain xmlns=\"\">a\u{E000}b&#xD;c\u{F0FE}\u{F0FF}</plain>"));
}

/// Verifies `AUD-03`: `read_file_bounded` rejects inputs exceeding `max_bytes` with
/// `ImplementationLimit` and accepts inputs at or below the cap.
#[test]
fn test_aud03_read_file_bounded_enforces_limit() {
    let dir = unique_temp_dir("aud03_bounded");
    let path = dir.join("sample.bin");
    fs::write(&path, [1u8, 2, 3, 4, 5]).unwrap();

    assert_eq!(
        read_file_bounded(&path, 5, "Test").unwrap(),
        vec![1, 2, 3, 4, 5]
    );
    let err = read_file_bounded(&path, 4, "Test").unwrap_err();
    assert!(
        matches!(
            err,
            DumpError::Dfdl(ref dfdl_err) if dfdl_err.kind == DFDLErrorKind::ImplementationLimit
        ),
        "Expected ImplementationLimit, got {err:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// `AUD-H20`: `FilesystemResolver::read_if_contained` rejects oversized includes and path escapes.
#[test]
fn test_aud_h20_filesystem_resolver_bounded_and_contained() {
    let dir = unique_temp_dir("aud_h20_resolver");
    let root_schema = dir.join("root.xsd");
    let small_inc = dir.join("small.xsd");
    let big_inc = dir.join("big.xsd");
    fs::write(&root_schema, b"<xs:schema/>").unwrap();
    fs::write(&small_inc, b"abcd").unwrap();
    fs::write(&big_inc, b"0123456789").unwrap();

    let mut resolver = FilesystemResolver::for_schema_file(&root_schema);
    resolver.max_schema_bytes = 6;
    assert_eq!(
        resolver.read_if_contained(&small_inc).as_deref(),
        Some("abcd")
    );
    assert!(resolver.read_if_contained(&big_inc).is_none());

    let outside = unique_temp_dir("aud_h20_outside");
    let ext = outside.join("ext.xsd");
    fs::write(&ext, b"x").unwrap();
    assert!(resolver.read_if_contained(&ext).is_none());

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&outside);
}

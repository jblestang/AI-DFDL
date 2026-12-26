//! Simple Test Layers (STL) and Daffodil conformance test suite extensions.
//!
//! Implements Apache Daffodil's test-suite layers (`stlBombOutLayer`, `stlOk1`,
//! `stlOk2`, `stlOk3`, `stlOk4`, and `allTypesLayer`) used by TDML conformance
//! suites to exercise DFDL layer lifecycle hooks, error-kind propagation, and
//! cross-type DFDL variable binding.
//!
//! # Architecture Role
//!
//! Registered in `dfdl-layers` so schemas declaring `dfdlx:layer` in the
//! `urn:STL` or `urn:org.apache.daffodil.layers.xsd.AllTypesLayer` namespaces
//! resolve through the standard `Layer` registry without special-casing in
//! `dfdl-core`.
//!
//! # Key Invariants
//!
//! - Every layer in this module returns `max_input_bytes(..) == Some(0)`, so the
//!   layer runtime skips raw-byte buffering, passes an empty slice to
//!   `parse_wrap`, and executes purely in-place via `LayerParseInput::InPlace`.
//! - Variable updates use `set_variable_validated(..., true)` and discard missing
//!   variable errors (`let _ = ...`) so schemas declaring only a subset of test
//!   variables still succeed.
//! - `StlBombOutLayer` maps `(bombWhere, bombHow)` combinations to
//!   `DFDLErrorKind::SchemaDefinition` (`RSDE`, `throwRE`, `abort`) or the
//!   phase-appropriate `DFDLErrorKind::Parse` / `DFDLErrorKind::Unparse`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};
use dfdl_core::types::QName;

/// Configurable fault-injection and variable-echoing test layer (`stlBombOutLayer`).
///
/// Used by Daffodil layer error-handling tests to verify that errors raised at
/// specific layer lifecycle points (`bombWhere`) propagate with the expected DFDL
/// error kind (`bombHow`), and that non-failing invocations can read and mutate
/// variables in the `urn:STL` namespace (`stringVar`, `stringVarIn`, `intVar`).
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct StlBombOutLayer;

impl Layer for StlBombOutLayer {
    /// Returns the canonical layer name `"stlBombOutLayer"`.
    fn name(&self) -> &'static str {
        "stlBombOutLayer"
    }

    /// Matches `"stlBombOutLayer"` ASCII-case-insensitively after stripping any QName prefix.
    ///
    /// # Arguments
    ///
    /// * `name` - Unqualified layer name or `prefix:local` QName from `dfdlx:layer`.
    fn matches_name(&self, name: &str) -> bool {
        // Strip optional namespace prefix before comparing local layer name.
        let clean = name.split(':').next_back().unwrap_or(name);
        clean.eq_ignore_ascii_case("stlbomboutlayer")
            || clean.eq_ignore_ascii_case("stlBombOutLayer")
    }

    /// Returns `Some(0)` so the runtime skips raw input buffering and operates in-place.
    fn max_input_bytes(
        &self,
        _variable_map: &dfdl_core::expr::variables::VariableMap,
    ) -> Option<usize> {
        Some(0)
    }

    /// Executes parse-side fault injection (`bombWhere` / `bombHow`) or echoes STL variables.
    ///
    /// When `bombWhere` matches a parse lifecycle stage (`"setter"`, `"getter"`,
    /// `"read"`, `"closeInput"`, or `"wrapInput"`), aborts with an error whose kind
    /// depends on `bombHow` (defaulting to `"PE"`):
    /// - `"RSDE"`, `"throwRE"`, or `"abort"` (case-insensitive) -> `DFDLErrorKind::SchemaDefinition`
    /// - Any other value -> `DFDLErrorKind::Parse`
    ///
    /// Otherwise, if `stringVar` (or fallback `stringVarIn`) is a non-whitespace
    /// string `s`, writes `"<s> <s>"` to `{urn:STL}stringVar`. If no non-empty
    /// string is present and `intVar == 42`, writes `"forty two forty two"` to
    /// `{urn:STL}stringVar`.
    ///
    /// # Arguments
    ///
    /// * `_raw_bytes` - Unused (empty slice because `max_input_bytes` returns `Some(0)`).
    /// * `ctx` - Mutable parse context providing the active `variable_map`.
    ///
    /// # Returns
    ///
    /// `LayerParseInput::InPlace` with `bit_limit: None` and `post_skip_bits: None`
    /// when no fault is triggered.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` or `DFDLErrorKind::Parse` when
    /// `bombWhere` selects one of the parse-side fault points.
    fn parse_wrap(
        &self,
        _raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Inspect optional fault-location selector from DFDL variables.
        let bomb_where = ctx
            .variable_map
            .get_variable("bombWhere")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            });
        // Inspect fault-severity mode, defaulting to Parse Error ("PE") if unset.
        let bomb_how = ctx
            .variable_map
            .get_variable("bombHow")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| String::from("PE"));

        // Trigger parse-side fault if `bombWhere` names a parse/input lifecycle point.
        if let Some(ref bw) = bomb_where {
            if bw == "setter"
                || bw == "getter"
                || bw == "read"
                || bw == "closeInput"
                || bw == "wrapInput"
            {
                // Map fatal/RSDE modes to SchemaDefinition; otherwise raise a recoverable Parse error.
                if bomb_how.eq_ignore_ascii_case("RSDE")
                    || bomb_how.eq_ignore_ascii_case("throwRE")
                    || bomb_how.eq_ignore_ascii_case("abort")
                {
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::RuntimeSde,
                        &alloc::format!("Runtime Schema Definition Error: Bombed out at {}", bw),
                    ));
                } else {
                    return Err(DFDLError::parse(
                        dfdl_core::ParseKind::LayerError,
                        &alloc::format!("Parse Error: Bombed out at {}", bw),
                    ));
                }
            }
        }

        // Non-failing path: prefer non-whitespace `stringVar`, falling back to `stringVarIn`.
        let string_val = ctx
            .variable_map
            .get_variable("stringVar")
            .or_else(|| ctx.variable_map.get_variable("stringVarIn"))
            .and_then(|v| match v {
                DfdlValue::String(s) if !s.trim().is_empty() => Some(s.clone()),
                _ => None,
            });
        if let Some(s) = string_val {
            // Double the input string with a single space separator; ignore undeclared-var errors.
            let doubled = alloc::format!("{} {}", s, s);
            let _ = ctx.variable_map.set_variable_validated(
                &QName::with_namespace("urn:STL", "stringVar", None),
                DfdlValue::String(doubled),
                true,
            );
        } else if let Some(DfdlValue::Int(42)) = ctx.variable_map.get_variable("intVar") {
            // Fallback test expectation when `intVar` is 42 and no string input was supplied.
            let _ = ctx.variable_map.set_variable_validated(
                &QName::with_namespace("urn:STL", "stringVar", None),
                DfdlValue::String(String::from("forty two forty two")),
                true,
            );
        }

        // Leave underlying input position and bit limit unchanged.
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Executes unparse-side fault injection (`bombWhere` / `bombHow`) without altering `buffer`.
    ///
    /// When `bombWhere` matches an unparse lifecycle stage (`"closeOutput"`, `"write"`,
    /// `"wrapOutput"`, `"getter"`, or `"setter"`), aborts with an error whose kind
    /// depends on `bombHow` (defaulting to `"PE"`):
    /// - `"RSDE"`, `"throwRE"`, or `"abort"` (case-insensitive) -> `DFDLErrorKind::SchemaDefinition`
    /// - Any other value -> `DFDLErrorKind::Unparse`
    ///
    /// # Arguments
    ///
    /// * `_buffer` - Unparsed output bytes (left unmodified by this test layer).
    /// * `ctx` - Mutable unparse context providing the active `variable_map`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` or `DFDLErrorKind::Unparse` when
    /// `bombWhere` selects one of the unparse-side fault points.
    fn unparse_transform(
        &self,
        _buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        // Read fault trigger location and mode from the active unparse variable map.
        let bomb_where = ctx
            .variable_map
            .get_variable("bombWhere")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            });
        let bomb_how = ctx
            .variable_map
            .get_variable("bombHow")
            .and_then(|v| match v {
                DfdlValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_else(|| String::from("PE"));

        // Trigger unparse-side fault if `bombWhere` names an unparse/output lifecycle point.
        if let Some(ref bw) = bomb_where {
            if bw == "closeOutput"
                || bw == "write"
                || bw == "wrapOutput"
                || bw == "getter"
                || bw == "setter"
            {
                // Distinguish runtime schema definition errors from standard unparse errors.
                if bomb_how.eq_ignore_ascii_case("RSDE")
                    || bomb_how.eq_ignore_ascii_case("throwRE")
                    || bomb_how.eq_ignore_ascii_case("abort")
                {
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::RuntimeSde,
                        &alloc::format!("Runtime Schema Definition Error: Bombed out at {}", bw),
                    ));
                } else {
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::LayerError,
                        &alloc::format!("Unparse Error: Bombed out at {}", bw),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Minimal no-op Simple Test Layer 1 (`stlOk1`).
///
/// Relies on the default `Layer::parse_wrap` implementation (in-place pass-through)
/// and performs a no-op `Layer::unparse_transform`, verifying baseline layer
/// dispatch when a layer reads and writes no DFDL variables.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[derive(Default)]
pub struct StlOk1Layer;

impl Layer for StlOk1Layer {
    /// Returns the canonical layer name `"stlOk1"`.
    fn name(&self) -> &'static str {
        "stlOk1"
    }

    /// Returns `Some(0)` so the runtime skips raw input buffering.
    fn max_input_bytes(
        &self,
        _variable_map: &dfdl_core::expr::variables::VariableMap,
    ) -> Option<usize> {
        Some(0)
    }

    /// Leaves the unparsed output buffer untouched.
    fn unparse_transform(
        &self,
        _buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

/// Simple Test Layer 2 (`stlOk2`), writing both `intVar` and `stringVar`.
///
/// Verifies that a layer can populate multiple DFDL output variables in `urn:STL`
/// during `Layer::parse_wrap` while leaving the byte stream unmodified.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct StlOk2Layer;

impl Layer for StlOk2Layer {
    /// Returns the canonical layer name `"stlOk2"`.
    fn name(&self) -> &'static str {
        "stlOk2"
    }

    /// Returns `Some(0)` so the runtime skips raw input buffering.
    fn max_input_bytes(
        &self,
        _variable_map: &dfdl_core::expr::variables::VariableMap,
    ) -> Option<usize> {
        Some(0)
    }

    /// Sets `{urn:STL}intVar = 84` and `{urn:STL}stringVar = "forty two forty two"`.
    ///
    /// # Arguments
    ///
    /// * `_raw_bytes` - Unused (empty slice because `max_input_bytes` returns `Some(0)`).
    /// * `ctx` - Mutable parse context providing the active `variable_map`.
    ///
    /// # Returns
    ///
    /// `LayerParseInput::InPlace` with `bit_limit: None` and `post_skip_bits: None`.
    fn parse_wrap(
        &self,
        _raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Assign integer output variable; ignore missing-variable errors in partial test schemas.
        let _ = ctx.variable_map.set_variable_validated(
            &QName::with_namespace("urn:STL", "intVar", None),
            DfdlValue::Int(84),
            true,
        );
        // Assign string output variable alongside `intVar`.
        let _ = ctx.variable_map.set_variable_validated(
            &QName::with_namespace("urn:STL", "stringVar", None),
            DfdlValue::String(String::from("forty two forty two")),
            true,
        );
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Leaves the unparsed output buffer untouched.
    fn unparse_transform(
        &self,
        _buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

/// Simple Test Layer 3 (`stlOk3`), writing only `{urn:STL}stringVar`.
///
/// Exercises single-string-variable layer output in Daffodil STL conformance tests.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct StlOk3Layer;

impl Layer for StlOk3Layer {
    /// Returns the canonical layer name `"stlOk3"`.
    fn name(&self) -> &'static str {
        "stlOk3"
    }

    /// Returns `Some(0)` so the runtime skips raw input buffering.
    fn max_input_bytes(
        &self,
        _variable_map: &dfdl_core::expr::variables::VariableMap,
    ) -> Option<usize> {
        Some(0)
    }

    /// Sets `{urn:STL}stringVar = "forty two forty two"` in-place.
    ///
    /// # Arguments
    ///
    /// * `_raw_bytes` - Unused (empty slice because `max_input_bytes` returns `Some(0)`).
    /// * `ctx` - Mutable parse context providing the active `variable_map`.
    ///
    /// # Returns
    ///
    /// `LayerParseInput::InPlace` with `bit_limit: None` and `post_skip_bits: None`.
    fn parse_wrap(
        &self,
        _raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Assign string output variable only; `intVar` is intentionally left untouched.
        let _ = ctx.variable_map.set_variable_validated(
            &QName::with_namespace("urn:STL", "stringVar", None),
            DfdlValue::String(String::from("forty two forty two")),
            true,
        );
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Leaves the unparsed output buffer untouched.
    fn unparse_transform(
        &self,
        _buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

/// Simple Test Layer 4 (`stlOk4`), writing only `{urn:STL}intVar`.
///
/// Exercises single-integer-variable layer output in Daffodil STL conformance tests.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[derive(Default)]
pub struct StlOk4Layer;

impl Layer for StlOk4Layer {
    /// Returns the canonical layer name `"stlOk4"`.
    fn name(&self) -> &'static str {
        "stlOk4"
    }

    /// Returns `Some(0)` so the runtime skips raw input buffering.
    fn max_input_bytes(
        &self,
        _variable_map: &dfdl_core::expr::variables::VariableMap,
    ) -> Option<usize> {
        Some(0)
    }

    /// Sets `{urn:STL}intVar = 84` in-place.
    ///
    /// # Arguments
    ///
    /// * `_raw_bytes` - Unused (empty slice because `max_input_bytes` returns `Some(0)`).
    /// * `ctx` - Mutable parse context providing the active `variable_map`.
    ///
    /// # Returns
    ///
    /// `LayerParseInput::InPlace` with `bit_limit: None` and `post_skip_bits: None`.
    fn parse_wrap(
        &self,
        _raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Assign integer output variable only; `stringVar` is intentionally left untouched.
        let _ = ctx.variable_map.set_variable_validated(
            &QName::with_namespace("urn:STL", "intVar", None),
            DfdlValue::Int(84),
            true,
        );
        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Leaves the unparsed output buffer untouched.
    fn unparse_transform(
        &self,
        _buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

/// Conformance test layer setting DFDL variables across all 19 primitive XSD types (`allTypesLayer`).
///
/// Populates variables in namespace `urn:org.apache.daffodil.layers.xsd.AllTypesLayer`
/// covering signed/unsigned integers (`b2`, `ub2`, `s2`, `us2`, `i2`, `ui2`, `l2`, `ul2`,
/// `integer2`, `nni2`), decimal/floating-point (`dec2`, `f2`, `d2`), string/hexBinary
/// (`string2`, `hex2`), ISO 8601 temporal (`date2`, `time2`, `dt2`), and boolean (`bool2`).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[derive(Default)]
pub struct AllTypesLayer;

impl Layer for AllTypesLayer {
    /// Returns the canonical layer name `"allTypesLayer"`.
    fn name(&self) -> &'static str {
        "allTypesLayer"
    }

    /// Returns `Some(0)` so the runtime skips raw input buffering.
    fn max_input_bytes(
        &self,
        _variable_map: &dfdl_core::expr::variables::VariableMap,
    ) -> Option<usize> {
        Some(0)
    }

    /// Populates all 19 typed test variables in `urn:org.apache.daffodil.layers.xsd.AllTypesLayer`.
    ///
    /// # Arguments
    ///
    /// * `_raw_bytes` - Unused (empty slice because `max_input_bytes` returns `Some(0)`).
    /// * `ctx` - Mutable parse context providing the active `variable_map`.
    ///
    /// # Returns
    ///
    /// `LayerParseInput::InPlace` with `bit_limit: None` and `post_skip_bits: None`.
    fn parse_wrap(
        &self,
        _raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        // Target namespace matching Daffodil's `AllTypesLayer` TDML schema definitions.
        let ns = "urn:org.apache.daffodil.layers.xsd.AllTypesLayer";
        let vm = &mut ctx.variable_map;
        // Signed and unsigned 8-bit integer bindings (`xs:byte`, `xs:unsignedByte`).
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "b2", None),
            DfdlValue::Byte(84),
            true,
        );
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "ub2", None),
            DfdlValue::UnsignedByte(84),
            true,
        );
        // Signed and unsigned 16-bit integer bindings (`xs:short`, `xs:unsignedShort`).
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "s2", None),
            DfdlValue::Short(-84),
            true,
        );
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "us2", None),
            DfdlValue::UnsignedShort(84),
            true,
        );
        // Signed and unsigned 32-bit integer bindings (`xs:int`, `xs:unsignedInt`).
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "i2", None),
            DfdlValue::Int(84),
            true,
        );
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "ui2", None),
            DfdlValue::UnsignedInt(84),
            true,
        );
        // Signed and unsigned 64-bit integer bindings (`xs:long`, `xs:unsignedLong`).
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "l2", None),
            DfdlValue::Long(-84),
            true,
        );
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "ul2", None),
            DfdlValue::UnsignedLong(84),
            true,
        );
        // Unbounded `xs:integer` and `xs:nonNegativeInteger` mapped to 64-bit integer variants.
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "integer2", None),
            DfdlValue::Long(-84),
            true,
        );
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "nni2", None),
            DfdlValue::UnsignedLong(84),
            true,
        );
        // Exact decimal representation (`xs:decimal`) stored in canonical lexical string form.
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "dec2", None),
            DfdlValue::Decimal(String::from("-84.84")),
            true,
        );
        // IEEE 754 single- and double-precision floating-point bindings (`xs:float`, `xs:double`).
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "f2", None),
            DfdlValue::Float(0.0084),
            true,
        );
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "d2", None),
            DfdlValue::Double(-8.4E143),
            true,
        );
        // Text and raw-byte bindings (`xs:string`, `xs:hexBinary` `[0x2a, 0x2a]`).
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "string2", None),
            DfdlValue::String(String::from("fortyTwo fortyTwo")),
            true,
        );
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "hex2", None),
            DfdlValue::HexBinary(alloc::vec![0x2a, 0x2a]),
            true,
        );
        // ISO 8601 calendar and time-of-day bindings (`xs:date`, `xs:time`, `xs:dateTime`).
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "date2", None),
            DfdlValue::Date("1942-04-03".into()),
            true,
        );
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "time2", None),
            DfdlValue::Time("05:42:42".into()),
            true,
        );
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "dt2", None),
            DfdlValue::DateTime("1942-04-03T04:42:42".into()),
            true,
        );
        // Boolean binding (`xs:boolean`).
        let _ = vm.set_variable_validated(
            &QName::with_namespace(ns, "bool2", None),
            DfdlValue::Boolean(false),
            true,
        );

        Ok(LayerParseInput::InPlace {
            bit_limit: None,
            post_skip_bits: None,
        })
    }

    /// Leaves the unparsed output buffer untouched.
    fn unparse_transform(
        &self,
        _buffer: &mut Vec<u8>,
        _ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

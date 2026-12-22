//! Schema resolution abstractions and implementations for XSD `include` and `import`.
//!
//! Provides the `SchemaResolver` trait and concrete adapters (`NullResolver`, `MapResolver`,
//! `CachingResolver`) for resolving external schemas referenced by `<xs:include>` and
//! `<xs:import>`, plus compile-time embedded Apache Daffodil general-format schemas.
//!
//! # Architecture Role
//!
//! Because `dfdl-schema` is `#![no_std]` + `alloc`, the schema compiler cannot access a host
//! filesystem or network stack directly. Instead, `compiler::schema_doc` delegates external
//! document loading to any caller-supplied `SchemaResolver` (including plain closures via the
//! blanket `FnMut(&str) -> Option<String>` impl) and falls back to `resolve_builtin_schema`
//! when referencing Daffodil's standard `DFDLGeneralFormat*.dfdl.xsd` assets.
//!
//! # Key Invariants
//!
//! - **Miss memoization & base-URI isolation**: `CachingResolver` keys its `BTreeMap` by
//!   `(base_uri, location)` (`(Option<String>, String)`) and stores `Option<String>`, caching
//!   both hits and misses while keeping identical relative `schemaLocation` paths under
//!   different enclosing base URIs separate.
//! - **No implicit I/O**: All built-in resolvers operate strictly in memory over `alloc`
//!   containers or `'static` embedded strings (`include_str!`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Schema composition via include/import)
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (DFDL schema namespaces and locations)
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (`<dfdl:format>` and general format reuse)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:include` and `xs:import`)

extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::string::String;

/// Abstraction for resolving external XML/XSD schema documents referenced by
/// `<xs:include>` (`schemaLocation`) or `<xs:import>` (`namespace`, `schemaLocation`).
///
/// Implementations take `&mut self` so resolvers may maintain caches, visit counters, or
/// stateful I/O handles without interior mutability in `#![no_std]` environments.
pub trait SchemaResolver {
    /// Resolves an included or imported XSD schema file given its location and optional base URI.
    ///
    /// # Arguments
    ///
    /// - `location`: Target location string from `schemaLocation` (or normalized path produced by
    ///   `resolve_schema_location`).
    /// - `base_uri`: Optional URI or path of the enclosing schema document requesting the include
    ///   or import (`None` for root-level or base-less invocations).
    ///
    /// # Returns
    ///
    /// `Some(xml_content)` containing the full UTF-8 XML schema document if resolved, or `None`
    /// if the location cannot be found by this resolver.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    fn resolve_schema(&mut self, location: &str, base_uri: Option<&str>) -> Option<String>;
}

/// Blanket implementation of `SchemaResolver` for any closure `FnMut(&str) -> Option<String>`.
///
/// Ensures backward compatibility with single-argument closure callbacks; `_base_uri` is
/// ignored because the compiler pre-normalizes relative paths before fallback lookup.
impl<F> SchemaResolver for F
where
    F: FnMut(&str) -> Option<String>,
{
    /// Invokes the underlying closure with `location`, ignoring `_base_uri`.
    #[inline]
    fn resolve_schema(&mut self, location: &str, _base_uri: Option<&str>) -> Option<String> {
        (self)(location)
    }
}

/// A no-op schema resolver that always returns `None`.
///
/// Used as the default resolver for single-document compilation (`SchemaCompiler::compile_str`)
/// when external `<xs:include>` or `<xs:import>` resolution is not needed.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullResolver;

impl SchemaResolver for NullResolver {
    /// Always returns `None`, signaling that no external schema documents are available.
    #[inline]
    fn resolve_schema(&mut self, _location: &str, _base_uri: Option<&str>) -> Option<String> {
        None
    }
}

/// In-memory `BTreeMap`-backed schema resolver.
///
/// Useful for unit tests, embedded multi-file schemas, or pre-loaded schema bundles in
/// `#![no_std]` environments. Lookups match exact `location` keys and ignore `base_uri`.
#[derive(Debug, Clone, Default)]
pub struct MapResolver {
    /// Mapping from exact `schemaLocation` strings to raw UTF-8 XML schema documents.
    schemas: BTreeMap<String, String>,
}

impl MapResolver {
    /// Creates a new empty `MapResolver` with no registered schemas.
    ///
    /// # Returns
    ///
    /// An empty `MapResolver` ready for `MapResolver::add` calls.
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            schemas: BTreeMap::new(),
        }
    }

    /// Registers a schema XML string for a specific location URI, overwriting any prior entry
    /// at the same `location` key.
    ///
    /// # Arguments
    ///
    /// - `location`: Exact `schemaLocation` key (or normalized relative/absolute path) matched
    ///   during `resolve_schema`.
    /// - `content`: Full UTF-8 XML content of the schema document.
    pub fn add(&mut self, location: impl Into<String>, content: impl Into<String>) {
        self.schemas.insert(location.into(), content.into());
    }

    /// Returns the number of schema documents currently registered in this map.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.schemas.len()
    }

    /// Returns `true` if no schema documents are registered in this map.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.schemas.is_empty()
    }
}

impl SchemaResolver for MapResolver {
    /// Looks up `location` in the internal `BTreeMap` (ignoring `_base_uri`) and clones the XML
    /// content if present.
    #[inline]
    fn resolve_schema(&mut self, location: &str, _base_uri: Option<&str>) -> Option<String> {
        self.schemas.get(location).cloned()
    }
}

/// Caching wrapper around any `SchemaResolver`.
///
/// Memoizes previous resolution results (both `Some` hits and `None` misses) keyed by
/// `(base_uri, location)` to avoid redundant I/O or repeated string allocations across diamond
/// `<xs:include>` / `<xs:import>` graphs.
#[derive(Debug, Clone, Default)]
pub struct CachingResolver<R> {
    /// Underlying resolver invoked on cache misses.
    inner: R,
    /// Memoized lookup table keyed by `(base_uri, location)`, storing both hits and misses.
    cache: BTreeMap<(Option<String>, String), Option<String>>,
}

impl<R: SchemaResolver> CachingResolver<R> {
    /// Wraps an existing `SchemaResolver` with an empty in-memory resolution cache.
    ///
    /// # Arguments
    ///
    /// - `inner`: Underlying resolver delegated to whenever a `(base_uri, location)` key is
    ///   absent from the cache.
    #[inline]
    pub const fn new(inner: R) -> Self {
        Self {
            inner,
            cache: BTreeMap::new(),
        }
    }

    /// Clears all memoized resolution entries (hits and misses) without resetting `inner`.
    #[inline]
    pub fn clear(&mut self) {
        self.cache.clear();
    }

    /// Returns the total number of distinct `(base_uri, location)` lookups cached so far
    /// (including cached misses).
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// Returns `true` if no lookups have been cached yet (or after `clear`).
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }
}

impl<R: SchemaResolver> SchemaResolver for CachingResolver<R> {
    /// Resolves `location` relative to `base_uri`, returning a cached clone on hit or delegating
    /// to `self.inner` on miss and storing the result (including `None`).
    ///
    /// # Arguments
    ///
    /// - `location`: Target schema location string.
    /// - `base_uri`: Optional enclosing document URI; included in the cache key so identical
    ///   relative paths under different base directories do not collide.
    fn resolve_schema(&mut self, location: &str, base_uri: Option<&str>) -> Option<String> {
        // Key by `(base_uri, location)` so relative paths from distinct directories stay isolated.
        let key = (base_uri.map(String::from), String::from(location));
        // Fast path: return previously cached XML (or `None` miss) without calling `inner`.
        if let Some(cached) = self.cache.get(&key) {
            return cached.clone();
        }
        // Cache miss: delegate to `inner` and memoize both hits and misses before returning.
        let resolved = self.inner.resolve_schema(location, base_uri);
        self.cache.insert(key, resolved.clone());
        resolved
    }
}

/// Compile-time embedded Apache Daffodil `DFDLGeneralFormat.dfdl.xsd` definition.
///
/// Defines `<dfdl:defineFormat name="GeneralFormat">` extending `GeneralFormatBase` with
/// `emptyElementParsePolicy="treatAsEmpty"`, allowing standard Daffodil schemas to compile in
/// `#![no_std]` environments without bundling external JAR or filesystem resources.
pub const BUILTIN_GENERAL_FORMAT_XSD: &str = include_str!("../assets/DFDLGeneralFormat.dfdl.xsd");

/// Compile-time embedded Apache Daffodil `DFDLGeneralFormatBase.dfdl.xsd` definition.
///
/// Defines `<dfdl:defineFormat name="GeneralFormatBase">` supplying Daffodil's baseline default
/// DFDL property set (text encoding `US-ASCII`, `bigEndian`, `alignment="1"`, etc.).
pub const BUILTIN_GENERAL_FORMAT_BASE_XSD: &str =
    include_str!("../assets/DFDLGeneralFormatBase.dfdl.xsd");

/// Resolves Apache Daffodil built-in `DFDLGeneralFormat*.dfdl.xsd` schema paths by suffix.
///
/// Matches classpath-style paths (such as `/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd`)
/// as well as bare filenames (`DFDLGeneralFormat.dfdl.xsd` / `DFDLGeneralFormatBase.dfdl.xsd`).
///
/// # Arguments
///
/// - `location`: `schemaLocation` string to inspect.
///
/// # Returns
///
/// `Some(xml)` pointing to `BUILTIN_GENERAL_FORMAT_XSD` or `BUILTIN_GENERAL_FORMAT_BASE_XSD`
/// when `location` ends with the corresponding filename, or `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (`<dfdl:format>` and `<dfdl:defineFormat>`)
#[must_use]
pub fn resolve_builtin_schema(location: &str) -> Option<&'static str> {
    // Match `DFDLGeneralFormat.dfdl.xsd` before general fallback (must not match `*Base.dfdl.xsd`).
    if location.ends_with("DFDLGeneralFormat.dfdl.xsd") {
        Some(BUILTIN_GENERAL_FORMAT_XSD)
    // Match `DFDLGeneralFormatBase.dfdl.xsd` (included by `DFDLGeneralFormat.dfdl.xsd` or directly).
    } else if location.ends_with("DFDLGeneralFormatBase.dfdl.xsd") {
        Some(BUILTIN_GENERAL_FORMAT_BASE_XSD)
    } else {
        // Unrecognized location: caller should try custom resolvers or report unresolved schema.
        None
    }
}

/// Unit tests for `MapResolver`, `CachingResolver`, and end-to-end compiler resolver integration.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies `MapResolver` registration/size queries and `CachingResolver` hit, miss,
    /// `base_uri` key isolation, and `clear()` behavior.
    #[test]
    fn test_map_and_caching_resolver() {
        // Arrange: register a single schema document in `MapResolver`.
        let mut map_resolver = MapResolver::new();
        assert!(map_resolver.is_empty());
        map_resolver.add("foo.xsd", "<xs:schema/>");
        assert_eq!(map_resolver.len(), 1);
        assert!(!map_resolver.is_empty());

        let mut caching = CachingResolver::new(map_resolver);
        assert!(caching.is_empty());

        // Act & Assert (hit + cache population): first lookup populates cache entry 1.
        let res = caching.resolve_schema("foo.xsd", None);
        assert_eq!(res, Some(String::from("<xs:schema/>")));
        assert_eq!(caching.len(), 1);

        // Act & Assert (cached hit): repeated lookup returns the same XML without adding an entry.
        let res2 = caching.resolve_schema("foo.xsd", None);
        assert_eq!(res2, Some(String::from("<xs:schema/>")));

        // Act & Assert (miss memoization): unknown location returns `None` and is also cached.
        let res_miss = caching.resolve_schema("unknown.xsd", None);
        assert_eq!(res_miss, None);
        assert_eq!(caching.len(), 2);

        // Same relative location under a different base_uri must not collide in cache.
        let res_base = caching.resolve_schema("foo.xsd", Some("dir_a/main.xsd"));
        assert_eq!(res_base, Some(String::from("<xs:schema/>")));
        assert_eq!(caching.len(), 3);

        // Reset: clearing the cache empties all stored hits and misses.
        caching.clear();
        assert!(caching.is_empty());
    }

    /// Verifies end-to-end compilation of `<xs:include schemaLocation="sub.xsd"/>` using
    /// `CachingResolver<MapResolver>`.
    #[test]
    fn test_compiler_with_map_resolver() {
        use crate::compiler::SchemaCompiler;

        // Arrange: define a root schema including `sub.xsd` which provides `<dfdl:format>`.
        let main_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:include schemaLocation="sub.xsd"/>
    <xs:element name="Root" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:representation="binary" dfdl:byteOrder="bigEndian"/>
</xs:schema>"#;

        let sub_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:annotation>
        <xs:appinfo source="http://www.dfdl.org/7793">
            <dfdl:format byteOrder="bigEndian"/>
        </xs:appinfo>
    </xs:annotation>
</xs:schema>"#;

        let mut map = MapResolver::new();
        map.add("sub.xsd", sub_xml);

        // Act: compile via `SchemaCompiler` wrapped with `CachingResolver`.
        let compiler = SchemaCompiler::compat();
        let schema = compiler
            .compile_str_with_resolver(main_xml, CachingResolver::new(map))
            .unwrap();
        // Assert: `Root` compiles cleanly after resolving `sub.xsd`.
        assert_eq!(schema.root_term().unwrap().name.local_name, "Root");
    }
}

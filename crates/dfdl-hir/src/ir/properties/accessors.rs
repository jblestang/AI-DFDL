//! Accessor, formatting, and validation delegation methods on [`ResolvedProperties`].

use super::*;

impl ResolvedProperties {
    /// Returns the raw or constant `dfdl:initiator` delimiter string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing either the constant delimiter list or the raw `{ ... }` expression
    /// string when `dfdl:initiator` is set; `None` when no initiator is declared.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    #[inline]
    #[must_use]
    pub fn initiator_str(&self) -> Option<&str> {
        self.initiator_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:terminator` delimiter string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing either the constant delimiter list or the raw `{ ... }` expression
    /// string when `dfdl:terminator` is set; `None` when no terminator is declared.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    #[inline]
    #[must_use]
    pub fn terminator_str(&self) -> Option<&str> {
        self.terminator_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:separator` delimiter string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing either the constant separator list or the raw `{ ... }` expression
    /// string for a sequence group; `None` when the sequence is unseparated.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence separators)
    #[inline]
    #[must_use]
    pub fn separator_str(&self) -> Option<&str> {
        self.separator_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:nilValue` token string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the whitespace-separated nil representation list or raw `{ ... }`
    /// expression; `None` when `dfdl:nilValue` is unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable elements)
    #[inline]
    #[must_use]
    pub fn nil_value_str(&self) -> Option<&str> {
        self.nil_value_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:outputNewLine` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the constant newline sequence (or raw `{ ... }` expression) stored in
    /// `ColdExtProperties::output_new_line_prop`; `None` if `ext` is `None` or unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:outputNewLine`)
    #[inline]
    #[must_use]
    pub fn output_new_line_str(&self) -> Option<&str> {
        self.output_new_line_prop().map(DfdlProp::as_str)
    }

    /// Returns the pre-compiled `dfdl:outputNewLine` property wrapper if defined.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` when `ext` carries a compiled `outputNewLine` property; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn output_new_line_prop(&self) -> Option<&DfdlProp<String>> {
        self.ext
            .as_deref()
            .and_then(|e| e.output_new_line_prop.as_ref())
    }

    /// Returns the configured `dfdl:binaryPackedSignCodes` string if present.
    ///
    /// # Returns
    ///
    /// `Some(&str)` with the four whitespace-separated hex nibble sign codes (positive, negative,
    /// unsigned, zero); `None` when default packed sign codes apply.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Packed decimal sign codes)
    #[inline]
    #[must_use]
    pub fn binary_packed_sign_codes(&self) -> Option<&str> {
        self.ext
            .as_deref()
            .and_then(|e| e.binary_packed_sign_codes.as_deref())
    }

    /// Returns the `dfdlx:layer` / `dfdlx:layerTransform` identifier if bound to this term.
    ///
    /// # Returns
    ///
    /// `Some(&str)` naming the layer transform (e.g. `"base64_MIME"` or `"gzip"`), or `None` if no
    /// layer wraps this sequence or element.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    #[inline]
    #[must_use]
    pub fn layer(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.layer.as_deref())
    }

    /// Returns the `dfdl:hiddenGroupRef` QName string if this sequence references a hidden group.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the target global group QName when `dfdl:hiddenGroupRef` is set;
    /// `None` for normal groups and elements.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups)
    #[inline]
    #[must_use]
    pub fn hidden_group_ref(&self) -> Option<&str> {
        self.ext
            .as_deref()
            .and_then(|e| e.hidden_group_ref.as_deref())
    }

    /// Returns the `dfdlx:repType` QName string if this simple type uses representation-type mapping.
    ///
    /// # Returns
    ///
    /// `Some(&str)` naming the underlying representation simple type, or `None` when not specified.
    #[inline]
    #[must_use]
    pub fn rep_type(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.rep_type.as_deref())
    }

    /// Returns the resolved `DfdlSimpleType` for `dfdlx:repType`, if compiled.
    ///
    /// # Returns
    ///
    /// `Some(DfdlSimpleType)` representing the physical primitive type parsed before logical
    /// enumeration/type-value translation, or `None` when `dfdlx:repType` is unused.
    #[inline]
    #[must_use]
    pub fn rep_simple_type(&self) -> Option<DfdlSimpleType> {
        self.ext.as_deref().and_then(|e| e.rep_simple_type)
    }

    /// Returns the raw unparsed `dfdl:fillByte` attribute string if preserved in `ColdExtProperties`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the exact schema string (for example `"%#r00;"` or `" "`) used for
    /// encoding compatibility checks and `dfdl:property('fillByte')`; `None` if not recorded.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`dfdl:fillByte`)
    #[inline]
    #[must_use]
    pub fn fill_byte_raw(&self) -> Option<&str> {
        self.ext.as_deref().and_then(|e| e.fill_byte_raw.as_deref())
    }

    /// Returns the `dfdl:lengthPattern` regular expression string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the pattern string used when `lengthKind="pattern"`; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
    #[inline]
    #[must_use]
    pub fn length_pattern(&self) -> Option<&str> {
        self.ext
            .as_deref()
            .and_then(|e| e.length_pattern.as_deref())
    }

    /// Returns the pre-compiled `DfdlRegex` for `dfdl:lengthPattern`, if present.
    ///
    /// # Returns
    ///
    /// `Some(&Arc<DfdlRegex>)` pre-compiled during schema resolution to avoid compiling regexes on
    /// every element occurrence; `None` if `lengthKind` is not `Pattern` or pattern was not compiled.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
    #[inline]
    #[must_use]
    pub fn length_pattern_regex(&self) -> Option<&Arc<dfdl_core::pattern::DfdlRegex>> {
        self.ext
            .as_deref()
            .and_then(|e| e.length_pattern_regex.as_ref())
    }

    /// Returns whether `dfdl:useNilForDefault` is enabled (`false` when `ext` is `None`).
    ///
    /// # Returns
    ///
    /// `true` if empty or defaulted nillable elements should produce `xsi:nil="true"` in the infoset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`dfdl:useNilForDefault`)
    #[inline]
    #[must_use]
    pub fn use_nil_for_default(&self) -> bool {
        self.ext.as_deref().is_some_and(|e| e.use_nil_for_default)
    }

    /// Returns the `dfdl:occursStopValue` token list if specified.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing whitespace-separated stop values for `occursCountKind="stopValue"`;
    /// `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursStopValue`)
    #[inline]
    #[must_use]
    pub fn occurs_stop_value(&self) -> Option<&str> {
        self.ext
            .as_deref()
            .and_then(|e| e.occurs_stop_value.as_deref())
    }

    /// Returns `dfdl:utf16Width`, defaulting to `Utf16Width::Fixed` when `ext` is `None`.
    ///
    /// # Returns
    ///
    /// `Utf16Width::Fixed` (2-byte UCS-2 code units) or `Utf16Width::Variable` (surrogate pairs).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:utf16Width`)
    #[inline]
    #[must_use]
    pub fn utf16_width(&self) -> dfdl_sir::common::Utf16Width {
        self.ext
            .as_deref()
            .map_or_else(Default::default, |e| e.utf16_width)
    }

    /// Returns the static fallback `dfdl:binaryFloatRep`, defaulting to `BinaryFloatRep::Ieee`.
    ///
    /// # Returns
    ///
    /// `BinaryFloatRep::Ieee` or `BinaryFloatRep::Ibm` (IBM System/390 hexadecimal float).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
    #[inline]
    #[must_use]
    pub fn binary_float_rep(&self) -> dfdl_sir::common::BinaryFloatRep {
        self.ext
            .as_deref()
            .map_or_else(Default::default, |e| e.binary_float_rep)
    }

    /// Returns the optional pre-compiled property wrapper for `dfdl:binaryFloatRep`.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<BinaryFloatRep>)` when `dfdl:binaryFloatRep` was compiled as a constant or
    /// dynamic expression in `ColdExtProperties`; `None` when using the static default.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`dfdl:binaryFloatRep`)
    #[inline]
    #[must_use]
    pub fn binary_float_rep_prop(&self) -> Option<&DfdlProp<dfdl_sir::common::BinaryFloatRep>> {
        self.ext
            .as_deref()
            .and_then(|e| e.binary_float_rep_prop.as_ref())
    }

    /// Returns `dfdl:binaryNumberCheckPolicy`, defaulting to `BinaryNumberCheckPolicy::Lax`.
    ///
    /// # Returns
    ///
    /// `Strict` or `Lax`, governing sign-nibble and digit validation for packed/BCD numbers.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`dfdl:binaryNumberCheckPolicy`)
    #[inline]
    #[must_use]
    pub fn binary_number_check_policy(&self) -> dfdl_sir::common::BinaryNumberCheckPolicy {
        self.ext
            .as_deref()
            .map_or_else(Default::default, |e| e.binary_number_check_policy)
    }

    /// Returns the element's compiled XSD `xs:element/@fixed` constraint value, if declared.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlValue)` holding the canonical typed fixed value checked during validation and
    /// `dfdl:checkConstraints`; `None` if no `@fixed` attribute was declared.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`fixed` value constraint)
    #[inline]
    #[must_use]
    pub fn fixed_value(&self) -> Option<&DfdlValue> {
        self.ext.as_deref().and_then(|e| e.fixed_value.as_ref())
    }

    /// Returns whether `dfdl:alignment` was specified as `"implicit"`.
    ///
    /// # Returns
    ///
    /// `true` when `ColdExtProperties::alignment_is_implicit` is set, indicating that
    /// `alignment_in_bits` resolves via DFDL Table 14 implicit rules instead of `alignmentUnits`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Implicit alignment)
    #[inline]
    #[must_use]
    pub fn is_alignment_implicit(&self) -> bool {
        self.ext.as_deref().is_some_and(|e| e.alignment_is_implicit)
    }

    /// Returns the lexical XML namespace bindings `(prefix, uri)` active for property `key`.
    ///
    /// When a DFDL property is inherited from an imported schema, `defineFormat`, or simple type in
    /// a different lexical scope, QNames or XPath expressions inside that property must resolve
    /// prefixes against the declaring scope rather than the target element's `in_scope_namespaces`.
    ///
    /// # Arguments
    ///
    /// * `key` - Property key convertible into `PropertyKeyName`.
    ///
    /// # Returns
    ///
    /// Slice of `(prefix, uri)` pairs from `ColdExtProperties::binding_ns_envs` if an override
    /// was recorded for `key`; otherwise falls back to `self.in_scope_namespaces`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QName resolution)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Expression namespace context)
    #[inline]
    #[must_use]
    pub fn binding_namespaces(
        &self,
        key: impl Into<dfdl_core::expr::PropertyKeyName>,
    ) -> &[(String, String)] {
        // Fast path: without cold extensions or overrides, every property shares the term's scope.
        let Some(ref ext) = self.ext else {
            return &self.in_scope_namespaces;
        };
        if ext.binding_ns_envs.is_empty() {
            return &self.in_scope_namespaces;
        }
        let prop_name = key.into();
        // Match the specific property's originating namespace table when available.
        if let Some((_, ns)) = ext.binding_ns_envs.iter().find(|(k, _)| k == &prop_name) {
            return ns.as_slice();
        }
        &self.in_scope_namespaces
    }

    /// Returns the recorded 1-based XML source line number where property `key` was bound.
    ///
    /// # Arguments
    ///
    /// * `key` - Property key convertible into `PropertyKeyName`.
    ///
    /// # Returns
    ///
    /// `Some(line)` (1-based XML line number) if provenance was captured during schema parsing;
    /// `None` if `ext` is absent or no line number was recorded for `key`.
    #[inline]
    #[must_use]
    pub fn binding_source_line(
        &self,
        key: impl Into<dfdl_core::expr::PropertyKeyName>,
    ) -> Option<u32> {
        let ext = self.ext.as_deref()?;
        if ext.binding_source_lines.is_empty() {
            return None;
        }
        // Linear scan over small provenance vector avoids hashing overhead in cold diagnostics.
        let prop_name = key.into();
        ext.binding_source_lines
            .iter()
            .find(|(k, _)| k == &prop_name)
            .map(|(_, line)| *line)
    }

    /// Returns the effective required alignment in bits before this term.
    ///
    /// When `dfdl:alignment="implicit"`, uses the term/type's Table 14 implicit alignment bits
    /// directly without consulting `alignmentUnits` (so `leadingSkip`/`trailingSkip` retain their
    /// declared `alignmentUnits`). Otherwise converts `self.alignment` according to
    /// `self.alignment_units` using saturating multiplication to prevent integer overflow.
    ///
    /// # Returns
    ///
    /// Required alignment boundary in bits (`>= 1` for valid DFDL schemas).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and Table 14 implicit alignment)
    #[inline]
    #[must_use]
    pub fn alignment_in_bits(&self) -> usize {
        // Implicit alignment overrides explicit alignmentUnits for the alignment step only.
        if let Some(ref ext) = self.ext {
            if ext.alignment_is_implicit && ext.implicit_alignment_bits > 0 {
                return ext.implicit_alignment_bits;
            }
        }
        // Convert byte-denominated alignment into bits, saturating on extreme values.
        match self.alignment_units {
            dfdl_sir::common::AlignmentUnits::Bytes => self.alignment.saturating_mul(8),
            dfdl_sir::common::AlignmentUnits::Bits => self.alignment,
        }
    }

    /// Returns whether a `lengthKind="prefixed"` element has a binary prefix (`prefixLengthType`)
    /// that inherits `dfdl:byteOrder` from this component.
    ///
    /// # Returns
    ///
    /// `true` when `length_kind == LengthKind::Prefixed` and either no `prefix_length_type`
    /// descriptor is attached or the descriptor indicates binary byte-order inheritance.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Prefixed length kind)
    #[inline]
    #[must_use]
    pub fn prefixed_inherits_byte_order(&self) -> bool {
        self.length_kind == dfdl_sir::common::LengthKind::Prefixed
            && self
                .prefix_length_type
                .as_deref()
                .is_none_or(dfdl_sir::common::PrefixLengthDescriptor::inherits_binary_byte_order)
    }

    /// Returns the effective fixed string character/byte length under `dfdl:lengthKind="implicit"`.
    ///
    /// Per DFDL §12.3.3, an `xs:string` with implicit length derives its fixed length from
    /// `xs:maxLength` first, falling back to `xs:length` if `xs:maxLength` is absent.
    ///
    /// # Returns
    ///
    /// `Some(len)` when `length_kind == LengthKind::Implicit` and either `facets.max_length` or
    /// `facets.length` is defined; `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Implicit length for strings)
    #[inline]
    #[must_use]
    pub fn implicit_string_length(&self) -> Option<usize> {
        if self.length_kind == dfdl_sir::common::LengthKind::Implicit {
            // `xs:maxLength` takes precedence over `xs:length` when both facets appear.
            self.facets.max_length.or(self.facets.length)
        } else {
            None
        }
    }

    /// Returns a mutable reference to `ColdExtProperties`, allocating the boxed block on demand.
    ///
    /// # Returns
    ///
    /// Mutable borrow of `ColdExtProperties` initialized with `Default::default()` if previously `None`.
    #[inline]
    pub fn ext_mut(&mut self) -> &mut ColdExtProperties {
        self.ext.get_or_insert_with(Default::default)
    }

    /// Returns the raw or constant `dfdl:calendarPattern` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the ICU calendar pattern or raw `{ ... }` expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarPattern`)
    #[inline]
    #[must_use]
    pub fn calendar_pattern_str(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_pattern_prop.as_ref())
            .map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:calendarLanguage` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the BCP-47 locale tag or raw `{ ... }` expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarLanguage`)
    #[inline]
    #[must_use]
    pub fn calendar_language_str(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_language_prop.as_ref())
            .map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:calendarTimeZone` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the time zone identifier or raw `{ ... }` expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarTimeZone`)
    #[inline]
    #[must_use]
    pub fn calendar_time_zone_str(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_time_zone_prop.as_ref())
            .map(DfdlProp::as_str)
    }

    /// Returns the pre-compiled `dfdl:calendarPattern` property wrapper if set.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` if `calendar` is allocated and `calendar_pattern_prop` is `Some`.
    #[inline]
    #[must_use]
    pub fn calendar_pattern_prop(&self) -> Option<&DfdlProp<String>> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_pattern_prop.as_ref())
    }

    /// Returns the pre-compiled `dfdl:calendarPattern` IR built at schema resolution time.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledCalendarPattern)` when a constant pattern was pre-compiled, avoiding
    /// repeated pattern tokenization during parse/unparse; `None` otherwise.
    #[inline]
    #[must_use]
    pub fn compiled_calendar_pattern(&self) -> Option<&super::CompiledCalendarPattern> {
        self.calendar
            .as_deref()
            .and_then(|c| c.compiled_calendar_pattern.as_ref())
    }

    /// Returns the pre-compiled `dfdl:calendarLanguage` property wrapper if set.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` if `calendar` is allocated and `calendar_language_prop` is `Some`.
    #[inline]
    #[must_use]
    pub fn calendar_language_prop(&self) -> Option<&DfdlProp<String>> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_language_prop.as_ref())
    }

    /// Returns the pre-compiled `dfdl:calendarTimeZone` property wrapper if set.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` if `calendar` is allocated and `calendar_time_zone_prop` is `Some`.
    #[inline]
    #[must_use]
    pub fn calendar_time_zone_prop(&self) -> Option<&DfdlProp<String>> {
        self.calendar
            .as_deref()
            .and_then(|c| c.calendar_time_zone_prop.as_ref())
    }

    /// Returns `dfdl:calendarCheckPolicy`, defaulting to `CalendarCheckPolicy::Lax`.
    ///
    /// # Returns
    ///
    /// `Lax` (allows out-of-range lenient normalization) or `Strict` (rejects invalid calendar fields).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarCheckPolicy`)
    #[inline]
    #[must_use]
    pub fn calendar_check_policy(&self) -> CalendarCheckPolicy {
        self.calendar
            .as_deref()
            .map_or_else(CalendarCheckPolicy::default, |c| c.calendar_check_policy)
    }

    /// Returns `dfdl:calendarFirstDayOfWeek`, defaulting to `CalendarFirstDayOfWeek::Sunday`.
    ///
    /// # Returns
    ///
    /// Weekday defining the start of calendar weeks for week-in-year/month pattern symbols.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarFirstDayOfWeek`)
    #[inline]
    #[must_use]
    pub fn calendar_first_day_of_week(&self) -> CalendarFirstDayOfWeek {
        self.calendar
            .as_deref()
            .map_or_else(CalendarFirstDayOfWeek::default, |c| {
                c.calendar_first_day_of_week
            })
    }

    /// Returns `dfdl:textCalendarJustification`, defaulting to `TextJustification::Left`.
    ///
    /// # Returns
    ///
    /// Text alignment mode used when padding or trimming text calendar representations.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (`dfdl:textCalendarJustification`)
    #[inline]
    #[must_use]
    pub fn text_calendar_justification(&self) -> TextJustification {
        self.calendar
            .as_deref()
            .map_or(TextJustification::Left, |c| c.text_calendar_justification)
    }

    /// Returns `dfdl:textCalendarPadCharacter` if configured on `CalendarProperties`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the single pad character string; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (`dfdl:textCalendarPadCharacter`)
    #[inline]
    #[must_use]
    pub fn text_calendar_pad_character(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.text_calendar_pad_character.as_deref())
    }

    /// Returns `dfdl:binaryCalendarRep`, defaulting to `BinaryCalendarRep::default()`.
    ///
    /// # Returns
    ///
    /// Binary calendar encoding (`BinarySeconds`, `BinaryMilliseconds`, `Bcd`, `Packed`, or `Ibm4690Packed`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`dfdl:binaryCalendarRep`)
    #[inline]
    #[must_use]
    pub fn binary_calendar_rep(&self) -> BinaryCalendarRep {
        self.calendar
            .as_deref()
            .map_or_else(BinaryCalendarRep::default, |c| c.binary_calendar_rep)
    }

    /// Returns `dfdl:binaryCalendarEpoch` if defined on `CalendarProperties`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` holding the ISO-8601 epoch reference string for `binarySeconds`/`binaryMilliseconds`;
    /// `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`dfdl:binaryCalendarEpoch`)
    #[inline]
    #[must_use]
    pub fn binary_calendar_epoch(&self) -> Option<&str> {
        self.calendar
            .as_deref()
            .and_then(|c| c.binary_calendar_epoch.as_deref())
    }

    /// Returns `dfdl:calendarDaysInFirstWeek` (`1..=7`, defaulting to `1`).
    ///
    /// # Returns
    ///
    /// Minimum number of days required in the first week of a year (`1..=7`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarDaysInFirstWeek`)
    #[inline]
    #[must_use]
    pub fn calendar_days_in_first_week(&self) -> u8 {
        self.calendar
            .as_deref()
            .map_or(1, |c| c.calendar_days_in_first_week)
    }

    /// Returns `dfdl:calendarCenturyStart` (`0..=99`, defaulting to `53`).
    ///
    /// # Returns
    ///
    /// Two-digit year threshold (`0..=99`) defining the 100-year window for two-digit year parsing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarCenturyStart`)
    #[inline]
    #[must_use]
    pub fn calendar_century_start(&self) -> u8 {
        self.calendar
            .as_deref()
            .map_or(53, |c| c.calendar_century_start)
    }

    /// Returns `dfdl:calendarObserveDST` (defaults to `true` when `calendar` is `None`).
    ///
    /// # Returns
    ///
    /// `true` if daylight saving time offsets should be applied for the configured `calendarTimeZone`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`dfdl:calendarObserveDST`)
    #[inline]
    #[must_use]
    pub fn calendar_observe_dst(&self) -> bool {
        self.calendar
            .as_deref()
            .is_none_or(|c| c.calendar_observe_dst)
    }

    /// Returns whether `dfdl:calendarPatternKind` is `"explicit"` (defaults to `false`, i.e. `"implicit"`).
    ///
    /// # Returns
    ///
    /// `true` when `dfdl:calendarPattern` is required and used verbatim; `false` when implicit XSD
    /// ISO-8601 calendar patterns apply.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`dfdl:calendarPatternKind`)
    #[inline]
    #[must_use]
    pub fn calendar_pattern_kind_explicit(&self) -> bool {
        self.calendar
            .as_deref()
            .is_some_and(|c| c.calendar_pattern_kind_explicit)
    }

    /// Returns a mutable reference to `CalendarProperties`, allocating the boxed block on demand.
    ///
    /// # Returns
    ///
    /// Mutable borrow of `CalendarProperties` initialized with `Default::default()` if previously `None`.
    #[inline]
    pub fn calendar_mut(&mut self) -> &mut CalendarProperties {
        self.calendar.get_or_insert_with(Default::default)
    }

    /// Returns `dfdl:textNumberPadCharacter` if configured in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the single pad character string for text numbers; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`dfdl:textNumberPadCharacter`)
    #[inline]
    #[must_use]
    pub fn text_number_pad_character(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_number_pad_character.as_deref())
    }

    /// Returns `dfdl:textStandardNaNRep` if configured in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` giving the textual token representing IEEE `NaN`; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardNaNRep`)
    #[inline]
    #[must_use]
    pub fn text_standard_nan_rep(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_nan_rep.as_deref())
    }

    /// Returns `dfdl:textStandardInfinityRep` if configured in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` giving the textual token representing positive/negative infinity; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardInfinityRep`)
    #[inline]
    #[must_use]
    pub fn text_standard_infinity_rep(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_infinity_rep.as_deref())
    }

    /// Returns `dfdl:textStandardZeroRep` if configured in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing whitespace-separated literal zero representations; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardZeroRep`)
    #[inline]
    #[must_use]
    pub fn text_standard_zero_rep(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_zero_rep.as_deref())
    }

    /// Returns `dfdl:textNumberRoundingMode`, defaulting to `TextNumberRoundingMode::RoundHalfEven`.
    ///
    /// # Returns
    ///
    /// Rounding mode applied when `textNumberRounding` is `explicit` during unparsing/formatting.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:textNumberRoundingMode`)
    #[inline]
    #[must_use]
    pub fn text_number_rounding_mode(&self) -> TextNumberRoundingMode {
        self.text_number_extras
            .as_deref()
            .map_or(TextNumberRoundingMode::RoundHalfEven, |t| {
                t.text_number_rounding_mode
            })
    }

    /// Returns `true` when `dfdl:textNumberRounding` is `"explicit"` (`false` for `"pattern"`).
    ///
    /// # Returns
    ///
    /// `true` if rounding uses `textNumberRoundingMode` and `textNumberRoundingIncrement`; `false`
    /// if rounding follows the precision implied by `textNumberPattern`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:textNumberRounding`)
    #[inline]
    #[must_use]
    pub fn text_number_rounding_explicit(&self) -> bool {
        self.text_number_extras
            .as_deref()
            .is_some_and(|t| t.text_number_rounding_explicit)
    }

    /// Returns `dfdl:textNumberRoundingIncrement` if defined in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the decimal increment string (used when rounding is explicit);
    /// `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:textNumberRoundingIncrement`)
    #[inline]
    #[must_use]
    pub fn text_number_rounding_increment(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_number_rounding_increment.as_deref())
    }

    /// Returns `dfdl:textZonedSignStyle`, defaulting to `TextZonedSignStyle::default()`.
    ///
    /// # Returns
    ///
    /// Sign-overpunch nibble convention (`AsciiStandard`, `AsciiTranslatedEBCDIC`, etc.) for zoned decimals.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`dfdl:textZonedSignStyle`)
    #[inline]
    #[must_use]
    pub fn text_zoned_sign_style(&self) -> TextZonedSignStyle {
        self.text_number_extras
            .as_deref()
            .map_or_else(TextZonedSignStyle::default, |t| t.text_zoned_sign_style)
    }

    /// Returns a mutable reference to `TextNumberExtras`, allocating the boxed block on demand.
    ///
    /// # Returns
    ///
    /// Mutable borrow of `TextNumberExtras` initialized with `Default::default()` if previously `None`.
    #[inline]
    pub fn text_number_extras_mut(&mut self) -> &mut TextNumberExtras {
        self.text_number_extras.get_or_insert_with(Default::default)
    }

    /// Returns `dfdl:textNumberPattern` if defined in `TextNumberExtras`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the raw ICU DecimalFormat pattern string; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern`)
    #[inline]
    #[must_use]
    pub fn text_number_pattern(&self) -> Option<&str> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_number_pattern.as_deref())
    }

    /// Returns the pre-compiled `dfdl:textNumberPattern` IR, if compiled at schema resolution time.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledNumberPattern)` containing pre-parsed positive/negative subpatterns, digit
    /// counts, and rounding metadata; `None` if no pattern was specified.
    #[inline]
    #[must_use]
    pub fn compiled_number_pattern(&self) -> Option<&super::CompiledNumberPattern> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.compiled_number_pattern.as_ref())
    }

    /// Returns the `dfdl:textStandardDecimalSeparator` property wrapper if `text_number_extras` is allocated.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` when `text_number_extras` is `Some`; `None` when the default `"."`
    /// applies without a boxed `TextNumberExtras`.
    #[inline]
    #[must_use]
    pub fn text_standard_decimal_separator_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .map(|t| &t.text_standard_decimal_separator_prop)
    }

    /// Returns whether `dfdl:textStandardDecimalSeparator` was explicitly specified in the schema.
    ///
    /// # Returns
    ///
    /// `true` if explicitly declared on the element or an inherited format scope; `false` if defaulted.
    #[inline]
    #[must_use]
    pub fn text_standard_decimal_separator_explicit(&self) -> bool {
        self.text_number_extras
            .as_deref()
            .is_some_and(|t| t.text_standard_decimal_separator_explicit)
    }

    /// Returns the `dfdl:textStandardGroupingSeparator` property wrapper if `text_number_extras` is allocated.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` when `text_number_extras` is `Some`; `None` when the default `","`
    /// applies without a boxed `TextNumberExtras`.
    #[inline]
    #[must_use]
    pub fn text_standard_grouping_separator_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .map(|t| &t.text_standard_grouping_separator_prop)
    }

    /// Returns whether `dfdl:textStandardGroupingSeparator` was explicitly specified in the schema.
    ///
    /// # Returns
    ///
    /// `true` if explicitly declared on the element or an inherited format scope; `false` if defaulted.
    #[inline]
    #[must_use]
    pub fn text_standard_grouping_separator_explicit(&self) -> bool {
        self.text_number_extras
            .as_deref()
            .is_some_and(|t| t.text_standard_grouping_separator_explicit)
    }

    /// Returns the `dfdl:textStandardExponentRep` property wrapper if defined.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` containing the constant exponent marker (e.g. `"E"`) or dynamic
    /// expression; `None` if unset.
    #[inline]
    #[must_use]
    pub fn text_standard_exponent_rep_prop(&self) -> Option<&DfdlProp<String>> {
        self.text_number_extras
            .as_deref()
            .and_then(|t| t.text_standard_exponent_rep_prop.as_ref())
    }

    /// Returns the raw or constant `dfdl:textStandardExponentRep` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the exponent marker or raw `{ ... }` expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardExponentRep`)
    #[inline]
    #[must_use]
    pub fn text_standard_exponent_rep_str(&self) -> Option<&str> {
        self.text_standard_exponent_rep_prop().map(DfdlProp::as_str)
    }

    /// Returns the pre-compiled `dfdl:textBooleanTrueRep` property wrapper if defined.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` containing the true token list or dynamic expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (`dfdl:textBooleanTrueRep`)
    #[inline]
    #[must_use]
    pub fn text_boolean_true_rep_prop(&self) -> Option<&DfdlProp<String>> {
        self.boolean
            .as_deref()
            .and_then(|b| b.text_boolean_true_rep_prop.as_ref())
    }

    /// Returns the pre-compiled `dfdl:textBooleanFalseRep` property wrapper if defined.
    ///
    /// # Returns
    ///
    /// `Some(&DfdlProp<String>)` containing the false token list or dynamic expression; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (`dfdl:textBooleanFalseRep`)
    #[inline]
    #[must_use]
    pub fn text_boolean_false_rep_prop(&self) -> Option<&DfdlProp<String>> {
        self.boolean
            .as_deref()
            .and_then(|b| b.text_boolean_false_rep_prop.as_ref())
    }

    /// Returns `dfdl:textBooleanJustification`, defaulting to `TextJustification::Left`.
    ///
    /// # Returns
    ///
    /// Justification applied when padding or trimming text boolean tokens.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (`dfdl:textBooleanJustification`)
    #[inline]
    #[must_use]
    pub fn text_boolean_justification(&self) -> TextJustification {
        self.boolean
            .as_deref()
            .map_or(TextJustification::Left, |b| b.text_boolean_justification)
    }

    /// Returns `dfdl:textBooleanPadCharacter` if configured on `BooleanProperties`.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the single pad character string; `None` if unset.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (`dfdl:textBooleanPadCharacter`)
    #[inline]
    #[must_use]
    pub fn text_boolean_pad_character(&self) -> Option<&str> {
        self.boolean
            .as_deref()
            .and_then(|b| b.text_boolean_pad_character.as_deref())
    }

    /// Returns `dfdl:binaryBooleanTrueRep`, defaulting to `BinaryBooleanRep::NotSpecified`.
    ///
    /// # Returns
    ///
    /// Integer bit representation for binary `true`, `Empty`, or `NotSpecified` when omitted.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`dfdl:binaryBooleanTrueRep`)
    #[inline]
    #[must_use]
    pub fn binary_boolean_true_rep(&self) -> BinaryBooleanRep {
        self.boolean
            .as_deref()
            .map_or(BinaryBooleanRep::NotSpecified, |b| {
                b.binary_boolean_true_rep
            })
    }

    /// Returns `dfdl:binaryBooleanFalseRep`, defaulting to `BinaryBooleanRep::NotSpecified`.
    ///
    /// # Returns
    ///
    /// Integer bit representation for binary `false`, `Empty`, or `NotSpecified` when omitted.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`dfdl:binaryBooleanFalseRep`)
    #[inline]
    #[must_use]
    pub fn binary_boolean_false_rep(&self) -> BinaryBooleanRep {
        self.boolean
            .as_deref()
            .map_or(BinaryBooleanRep::NotSpecified, |b| {
                b.binary_boolean_false_rep
            })
    }

    /// Returns a mutable reference to `BooleanProperties`, allocating the boxed block on demand.
    ///
    /// # Returns
    ///
    /// Mutable borrow of `BooleanProperties` initialized with `Default::default()` if previously `None`.
    #[inline]
    pub fn boolean_mut(&mut self) -> &mut BooleanProperties {
        self.boolean.get_or_insert_with(Default::default)
    }

    /// Returns the raw or constant `dfdl:textBooleanTrueRep` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` with the true token list or raw `{ ... }` expression; `None` if unset.
    #[inline]
    #[must_use]
    pub fn text_boolean_true_rep_str(&self) -> Option<&str> {
        self.text_boolean_true_rep_prop().map(DfdlProp::as_str)
    }

    /// Returns the raw or constant `dfdl:textBooleanFalseRep` string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` with the false token list or raw `{ ... }` expression; `None` if unset.
    #[inline]
    #[must_use]
    pub fn text_boolean_false_rep_str(&self) -> Option<&str> {
        self.text_boolean_false_rep_prop().map(DfdlProp::as_str)
    }

    /// Returns the raw `dfdl:inputValueCalc` expression string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the `{ ... }` calculation expression for computed elements; `None`
    /// for elements backed by bitstream data.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
    #[inline]
    #[must_use]
    pub fn input_value_calc_str(&self) -> Option<&str> {
        self.input_value_calc_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw `dfdl:outputValueCalc` expression string if defined.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the `{ ... }` expression evaluated when unparsing derived fields
    /// (such as length headers or checksums); `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    #[inline]
    #[must_use]
    pub fn output_value_calc_str(&self) -> Option<&str> {
        self.output_value_calc_prop.as_ref().map(DfdlProp::as_str)
    }

    /// Returns the raw dynamic `dfdl:length` expression string if `length_prop` is dynamic.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the `{ ... }` expression when `dfdl:length` is an expression;
    /// `None` if `length_prop` is absent or holds a static constant.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:length`)
    #[inline]
    #[must_use]
    pub fn length_expr_str(&self) -> Option<&str> {
        self.length_prop.as_ref().and_then(DfdlProp::raw_expr)
    }

    /// Returns the raw dynamic `dfdl:occursCount` expression string if `occurs_count_prop` is dynamic.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the `{ ... }` expression when `dfdl:occursCount` is an expression;
    /// `None` if `occurs_count_prop` is absent or constant.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCount`)
    #[inline]
    #[must_use]
    pub fn occurs_count_expr_str(&self) -> Option<&str> {
        self.occurs_count_prop.as_ref().and_then(DfdlProp::raw_expr)
    }

    /// Returns the raw dynamic `dfdl:byteOrder` expression string if `byte_order_prop` is dynamic.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the `{ ... }` expression when `dfdl:byteOrder` is evaluated at
    /// runtime; `None` when `byteOrder` is a static constant.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:byteOrder`)
    #[inline]
    #[must_use]
    pub fn byte_order_expr_str(&self) -> Option<&str> {
        self.byte_order_prop.raw_expr()
    }

    /// Returns the raw or constant `dfdl:textStandardDecimalSeparator` string (default `"."`).
    ///
    /// # Returns
    ///
    /// Configured decimal separator string or raw `{ ... }` expression, or `"."` when
    /// `text_number_extras` is `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardDecimalSeparator`)
    #[inline]
    #[must_use]
    pub fn text_standard_decimal_separator_str(&self) -> &str {
        self.text_number_extras
            .as_deref()
            .map_or(".", |t| t.text_standard_decimal_separator_prop.as_str())
    }

    /// Returns the raw or constant `dfdl:textStandardGroupingSeparator` string (default `","`).
    ///
    /// # Returns
    ///
    /// Configured grouping separator string or raw `{ ... }` expression, or `","` when
    /// `text_number_extras` is `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardGroupingSeparator`)
    #[inline]
    #[must_use]
    pub fn text_standard_grouping_separator_str(&self) -> &str {
        self.text_number_extras
            .as_deref()
            .map_or(",", |t| t.text_standard_grouping_separator_prop.as_str())
    }

    /// Returns the active `TextJustification` property matching the runtime `DfdlValue` category.
    ///
    /// DFDL selects distinct justification properties depending on the simple type family:
    /// numeric values use `dfdl:textNumberJustification`, booleans use
    /// `dfdl:textBooleanJustification`, calendars use `dfdl:textCalendarJustification`, and strings
    /// (plus any remaining non-scalar variants) use `dfdl:textStringJustification`.
    ///
    /// # Arguments
    ///
    /// * `val` - Infoset value whose simple-type family selects the justification property.
    ///
    /// # Returns
    ///
    /// The resolved `TextJustification` (`Left`, `Right`, `Center`, or `None`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text padding and justification)
    #[inline]
    #[must_use]
    pub fn text_justification_for_value(
        &self,
        val: &dfdl_infoset::value::DfdlValue,
    ) -> TextJustification {
        match val {
            // Numeric variants follow `dfdl:textNumberJustification` (default Right).
            dfdl_infoset::value::DfdlValue::Int(_)
            | dfdl_infoset::value::DfdlValue::Long(_)
            | dfdl_infoset::value::DfdlValue::Short(_)
            | dfdl_infoset::value::DfdlValue::Byte(_)
            | dfdl_infoset::value::DfdlValue::UnsignedInt(_)
            | dfdl_infoset::value::DfdlValue::UnsignedLong(_)
            | dfdl_infoset::value::DfdlValue::UnsignedShort(_)
            | dfdl_infoset::value::DfdlValue::UnsignedByte(_)
            | dfdl_infoset::value::DfdlValue::Float(_)
            | dfdl_infoset::value::DfdlValue::Double(_)
            | dfdl_infoset::value::DfdlValue::Decimal(_) => self.text_number_justification,
            // Booleans use `dfdl:textBooleanJustification` from cold BooleanProperties.
            dfdl_infoset::value::DfdlValue::Boolean(_) => self.text_boolean_justification(),
            // Calendars use `dfdl:textCalendarJustification` from cold CalendarProperties.
            dfdl_infoset::value::DfdlValue::DateTime(_)
            | dfdl_infoset::value::DfdlValue::Date(_)
            | dfdl_infoset::value::DfdlValue::Time(_) => self.text_calendar_justification(),
            // Strings and fallback types use `dfdl:textStringJustification`.
            _ => self.text_string_justification,
        }
    }

    /// Resolves the effective `TextTrimKind` for `simple_type`, mapping `TextTrimKind::PadChar`
    /// to `Tail`, `Head`, `Both`, or `None` based on the type's text justification property.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Simple type determining which `text*Justification` property applies when
    ///   `self.text_trim_kind` is `TextTrimKind::PadChar`.
    ///
    /// # Returns
    ///
    /// Concrete trim direction (`Head`, `Tail`, `Both`, or `None`). Note that `Left` justification
    /// pads on the right, so trimming `PadChar` removes `Tail` padding; `Right` justification
    /// pads on the left, so trimming removes `Head` padding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`dfdl:textTrimKind` and justification)
    #[inline]
    #[must_use]
    pub fn effective_trim_kind(&self, simple_type: dfdl_infoset::DfdlSimpleType) -> TextTrimKind {
        match self.text_trim_kind {
            TextTrimKind::PadChar => {
                // Select the justification property matching the element's simple type category.
                let just = if simple_type.is_numeric() {
                    self.text_number_justification
                } else if matches!(
                    simple_type,
                    dfdl_infoset::DfdlSimpleType::Date
                        | dfdl_infoset::DfdlSimpleType::Time
                        | dfdl_infoset::DfdlSimpleType::DateTime
                ) {
                    self.text_calendar_justification()
                } else if simple_type == dfdl_infoset::DfdlSimpleType::Boolean {
                    self.text_boolean_justification()
                } else {
                    self.text_string_justification
                };
                // Invert justification into the end(s) where pad characters appear.
                match just {
                    TextJustification::Left => TextTrimKind::Tail,
                    TextJustification::Right => TextTrimKind::Head,
                    TextJustification::Center => TextTrimKind::Both,
                    TextJustification::None => TextTrimKind::None,
                }
            }
            // Explicit non-PadChar modes (`None`, `Head`, `Tail`, `Both`) pass through unchanged.
            other => other,
        }
    }

    /// Returns whether this element models a binary blob (`dfdlx:objectKind="bytes"`).
    ///
    /// # Returns
    ///
    /// `true` when `ColdExtProperties::is_blob` is set; `false` otherwise.
    #[must_use]
    pub fn is_blob(&self) -> bool {
        self.ext.as_deref().is_some_and(|e| e.is_blob)
    }

    /// Returns `true` when `dfdl:floating="yes"` is set on this element (GFD.240 §14.4).
    #[inline]
    #[must_use]
    pub fn is_floating(&self) -> bool {
        self.ext.as_deref().is_some_and(|e| e.is_floating)
    }

    /// Formats an element `QName` using its explicit prefix or a matching prefix from `in_scope_namespaces`.
    ///
    /// Used in validation diagnostics and error reporting so element names appear with a human-readable
    /// lexical prefix whenever one is bound in scope, falling back to `name.local_name`.
    ///
    /// # Arguments
    ///
    /// * `name` - Element `QName` containing `local_name`, optional `prefix`, and optional `namespace`.
    ///
    /// # Returns
    ///
    /// Prefixed `"prefix:local"` string if an explicit non-empty prefix or matching namespace
    /// binding exists; otherwise `name.local_name` cloned.
    #[must_use]
    pub fn format_element_qname(&self, name: &QName) -> String {
        // Prefer an explicit non-empty prefix stored directly on the QName.
        if let Some(ref p) = name.prefix {
            if !p.is_empty() {
                return alloc::format!("{}:{}", p, name.local_name);
            }
        }
        // Otherwise look up a non-empty prefix bound to the element's target namespace URI.
        if let Some(ref ns) = name.namespace {
            if let Some((pfx, _)) = self
                .in_scope_namespaces
                .iter()
                .find(|(p, u)| !p.is_empty() && u.as_str() == ns.as_str())
            {
                return alloc::format!("{}:{}", pfx, name.local_name);
            }
        }
        name.local_name.clone()
    }

    /// Evaluates XSD simple-type facets (or `stringAsXml` well-formedness) against `val` and appends
    /// formatted validation diagnostics into `out`.
    ///
    /// # Arguments
    ///
    /// * `val` - Parsed or unparsed infoset value to validate.
    /// * `name` - Element `QName` formatted via `format_element_qname` for error messages.
    /// * `byte_pos` - Optional 0-based byte offset in the input stream for diagnostic location context.
    /// * `out` - Destination diagnostic accumulator vector.
    ///
    /// # Returns
    ///
    /// Number of validation diagnostics dropped if `out` failed to allocate/grow (`0` on normal
    /// success, whether or not validation errors were produced).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (XSD facets in DFDL)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining facets)
    pub fn push_facet_validation_errors(
        &self,
        val: &DfdlValue,
        name: &QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> dfdl_types::error::DFDLResult<usize> {
        let qname = self.format_element_qname(name);
        dfdl_sir::semantic::validation::push_facet_validation_errors_with(
            &qname,
            self.string_as_xml,
            Some(&self.facets),
            val,
            byte_pos,
            out,
        )
    }

    /// Validates `val` against `xs:element/@fixed` when present and appends a `Validation` error
    /// into `out` on mismatch.
    ///
    /// # Arguments
    ///
    /// * `val` - Parsed or unparsed infoset value to check against the fixed constraint.
    /// * `st` - Element's `DfdlSimpleType` used for typed value comparison.
    /// * `name` - Element `QName` formatted via `format_element_qname` for diagnostic messages.
    /// * `byte_pos` - Optional 0-based byte offset in the input stream for diagnostic context.
    /// * `out` - Destination diagnostic accumulator vector.
    ///
    /// # Returns
    ///
    /// `true` if no fixed-value mismatch occurred or the diagnostic was appended cleanly; `false`
    /// if the diagnostic could not be appended to `out`.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`fixed` attribute semantics)
    pub fn push_fixed_value_validation_error(
        &self,
        val: &DfdlValue,
        st: dfdl_infoset::DfdlSimpleType,
        name: &QName,
        byte_pos: Option<usize>,
        out: &mut Vec<DFDLError>,
    ) -> bool {
        let qname = self.format_element_qname(name);
        dfdl_sir::semantic::validation::push_fixed_value_validation_error_with(
            &qname,
            self.fixed_value(),
            val,
            st,
            byte_pos,
            out,
        )
    }
}

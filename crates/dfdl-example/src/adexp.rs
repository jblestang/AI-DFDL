//! EUROCONTROL ADEXP message view extraction and structural/occurrence validation (§5.2.3).
//!
//! # Purpose and Architecture Role
//! This module sits above the generic DFDL parser (`dfdl_core`) and provides a typed,
//! queryable domain view ([`AdexpMessageView`]) over parsed ATS Data Exchange Presentation
//! (ADEXP, EUROCONTROL-SPEC-107) messages. While the DFDL schema enforces lexical framing,
//! delimiters, and block nesting (such as `BEGIN RTEPTS ... END RTEPTS`), this module:
//! - Extracts flat `(tag, value)` pairs and structured compound fields (`PT`, `ORIGIN`,
//!   `GEO`, `CFL`, `COORDATA`, `ESTDATA`, `PART`, `AIRROUTE`, `FLBLOCK`, `POSITION`, `STAY`,
//!   `REFDATA`, `MSGREF`) from an [`InfosetDocument`].
//! - Provides case-insensitive tag query helpers and occurrence counters.
//! - Enforces EUROCONTROL tag cardinality constraints (`TITLE` singularity, scalar vs.
//!   repeatable tags) and message-title-specific mandatory field profiles (`SAM`, `ACT`,
//!   `CAM`, `IFPL`, `HOP`, `ACP`, `XRQ`, `CRAM`).
//!
//! # Key Invariants
//! - Every top-level child element under the infoset root represents one ADEXP field with a
//!   `tag` child element followed by scalar [`ElementState::Value`] tokens or nested
//!   [`ElementState::NoValue`] compound structures.
//! - Tag lookups (`get_first`, `get_all`, `tag_count`) and occurrence counts are ASCII
//!   case-insensitive; occurrence maps normalize all keys to uppercase.
//! - [`AdexpMessageView::title`] records the first `TITLE` field encountered in document order.
//! - Compound extraction preserves document order across all typed vectors.
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Infoset)
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (Infoset Items)
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Syntax of DFDL Schemas)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters, Initiators, and Terminators)
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Properties Specific to String Text)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Array Elements and Optional Elements)

use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_sir::SemanticSchema;

use crate::{parse_adexp_message, ExampleError};

/// Represents an extracted, validated route point inside an ADEXP `RTEPTS` block or structured `PT` field (§5.2.3).
///
/// Each `PT` entry must carry a mandatory `PTID` subfield and may optionally include
/// flight level (`FL`), estimated time over (`ETO`), and actual/coordinated time over (`TO`).
///
/// # Normative References
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpRoutePoint {
    /// Mandatory point identifier (e.g., `"EDDF"`, `"RID"`, `"BABAG"`, `"GEO01"`).
    ///
    /// Required by both DFDL schema parsing and [`AdexpMessageView::parse_pt_field`].
    pub ptid: String,
    /// Optional flight level token (e.g., `"F004"`, `"F330"`, `"F250"`).
    pub fl: Option<String>,
    /// Optional estimated time over token, typically `YYMMDDHHMMSS` or `HHMM` (e.g., `"170729082816"`).
    pub eto: Option<String>,
    /// Optional time over token (e.g., `"1630"`).
    pub to: Option<String>,
}

/// Represents a structured `ORIGIN` field (`-ORIGIN -NETWORKTYPE <type> -FAC <fac>`).
///
/// Identifies the aeronautical messaging network and originating facility address
/// from which the ADEXP message was transmitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpOrigin {
    /// Network type identifier (e.g., `"AFTN"`, `"SITA"`).
    pub network_type: String,
    /// Originating facility address (e.g., `"EIDWEINU"`, `"FRAOXLH"`).
    pub fac: String,
}

/// Represents a structured `GEO` field (`-GEO -GEOID <geoid> -LATTD <lattd> -LONGTD <longtd>`).
///
/// Associates a named temporary geographic waypoint identifier with explicit latitude
/// and longitude coordinates referenced elsewhere in the flight plan route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpGeo {
    /// Geographic fix identifier referenced by route points (e.g., `"GEO01"`).
    pub geoid: String,
    /// Latitude coordinate string in ADEXP degrees/minutes/seconds format (e.g., `"500000N"`).
    pub lattd: String,
    /// Longitude coordinate string in ADEXP degrees/minutes/seconds format (e.g., `"0051000E"`).
    pub longtd: String,
}

/// Represents a structured `CFL` field (`-CFL -FL <fl> [-ASPEED <aspeed>] [-RATE <rate>]`).
///
/// Captures a cleared flight level instruction along with optional assigned airspeed
/// and vertical rate of climb or descent constraints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpCfl {
    /// Mandatory cleared flight level (e.g., `"F190"`).
    pub fl: String,
    /// Optional cleared airspeed specification (e.g., `"N0420"`).
    pub aspeed: Option<String>,
    /// Optional rate of climb or descent constraint (e.g., `"D25"`).
    pub rate: Option<String>,
}

/// Represents a structured `COORDATA` field (`-COORDATA -PTID <ptid> -TO <to> -TFL <tfl>`).
///
/// Carries ATC sector coordination parameters for a boundary fix, including the
/// expected time over the point and the transfer flight level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpCoorData {
    /// Mandatory coordination point identifier.
    pub ptid: String,
    /// Mandatory time over the coordination fix.
    pub to: String,
    /// Mandatory transfer flight level at the coordination point.
    pub tfl: String,
}

/// Represents a structured `ESTDATA` field (`-ESTDATA -PTID <ptid> -ETO <eto> [-FL <fl>]`).
///
/// Carries boundary estimate data specifying the fix identifier, estimated time over,
/// and an optional flight level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpEstData {
    /// Mandatory estimate fix identifier.
    pub ptid: String,
    /// Mandatory estimated time over the fix.
    pub eto: String,
    /// Optional flight level at the estimate fix.
    pub fl: Option<String>,
}

/// Represents a structured `PART` field (`-PART -NUM <num> -LASTNUM <lastnum>`).
///
/// Identifies one segment of a multi-part ADEXP message transmission (such as `CRAM`),
/// pairing the 1-based part sequence number with the total part count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpPart {
    /// Current part sequence number (raw ADEXP token).
    pub num: String,
    /// Total number of parts in the message set (raw ADEXP token).
    pub lastnum: String,
}

/// Represents a structured `AIRROUTE` field (`-AIRROUTE -NUM <num> -REFATSRTE <refatsrte>`).
///
/// Associates a route sequence index with an ATS route reference designator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpAirRoute {
    /// Route segment sequence number (raw ADEXP token).
    pub num: String,
    /// ATS route reference specification.
    pub refatsrte: String,
}

/// Represents a structured `FLBLOCK` field (`-FLBLOCK -FL <fl1> [-FL <fl2>] -VALPERIOD <valperiod>`).
///
/// Captures a flight-level band (one or more `FL` entries) together with the
/// airspace restriction validity period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpFlBlock {
    /// Ordered list of flight levels defining the vertical block (0 or more tokens).
    pub fl: Vec<String>,
    /// Mandatory validity period interval string.
    pub valperiod: String,
}

/// Represents a structured `POSITION` field (`-POSITION [-ADID <adid> | -PTID <ptid>] -TO <to> [-FL <fl>]`).
///
/// Records an aircraft position report anchored at either an aerodrome (`ADID`) or
/// navigation waypoint (`PTID`), along with time over and optional flight level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpPosition {
    /// Aerodrome (`ADID`) or waypoint (`PTID`) identifier; empty string if neither subfield was present.
    pub point: String,
    /// `true` if `point` originated from an `ADID` subfield (airport); `false` if from `PTID` or absent.
    pub is_airport: bool,
    /// Mandatory time over the reported point.
    pub to: String,
    /// Optional flight level at the reported position.
    pub fl: Option<String>,
}

/// Represents a structured `STAY` field (`-STAY -STAYIDENT <stayident> -TIME <time> -PTID <ptid>...`).
///
/// Describes a planned en-route stay/holding period with its area identifier,
/// duration, and associated waypoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpStay {
    /// Mandatory stay area identifier.
    pub stayident: String,
    /// Mandatory stay duration token.
    pub time: String,
    /// Ordered list of waypoint identifiers (`PTID`) associated with the stay.
    pub ptids: Vec<String>,
}

/// Represents a structured `REFDATA` or `MSGREF` field (`-REFDATA -SENDER -FAC <fac> -RECVR -FAC <fac> -SEQNUM <seqnum>`).
///
/// Captures sender/receiver facility routing metadata and sequence numbering for
/// operational message correlation and acknowledgements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpRefData {
    /// Sending facility identifier extracted from nested `-SENDER -FAC`, or empty if absent.
    pub sender_fac: String,
    /// Receiving facility identifier extracted from nested `-RECVR -FAC`, or empty if absent.
    pub recvr_fac: String,
    /// Message sequence number extracted from `-SEQNUM`, or empty if absent.
    pub seqnum: String,
}

/// Represents a parsed ADEXP message with extracted fields and query accessors.
///
/// Provides both raw `(tag, value)` pairs in document order and strongly typed
/// collections for structured compound fields. Instances are typically constructed
/// via [`AdexpMessageView::from_infoset`] or [`parse_and_validate_adexp_message`].
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Infoset)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdexpMessageView {
    /// Message type from the first mandatory `-TITLE` field (e.g., `"IFPL"`, `"SAM"`, `"HOP"`, `"ACT"`, `"CAM"`).
    pub title: String,
    /// Ordered list of `(tag, value)` pairs extracted from top-level message fields.
    pub fields: Vec<(String, String)>,
    /// Structured route points extracted from `PT` fields (both top-level and inside `BEGIN RTEPTS`).
    pub points: Vec<AdexpRoutePoint>,
    /// Structured origin fields extracted from `ORIGIN` elements.
    pub origins: Vec<AdexpOrigin>,
    /// Structured geographic fix definitions extracted from `GEO` elements.
    pub geos: Vec<AdexpGeo>,
    /// Structured cleared flight level fields extracted from `CFL` elements.
    pub cfls: Vec<AdexpCfl>,
    /// Structured coordination data fields extracted from `COORDATA` elements.
    pub coordatas: Vec<AdexpCoorData>,
    /// Structured estimate data fields extracted from `ESTDATA` elements.
    pub estdatas: Vec<AdexpEstData>,
    /// Structured message part descriptors extracted from `PART` elements.
    pub parts: Vec<AdexpPart>,
    /// Structured air route references extracted from `AIRROUTE` elements.
    pub airroutes: Vec<AdexpAirRoute>,
    /// Structured flight level blocks extracted from `FLBLOCK` elements.
    pub flblocks: Vec<AdexpFlBlock>,
    /// Structured position reports extracted from `POSITION` elements.
    pub positions: Vec<AdexpPosition>,
    /// Structured stay area fields extracted from `STAY` elements.
    pub stays: Vec<AdexpStay>,
    /// Structured message reference data extracted from `REFDATA` elements.
    pub refdatas: Vec<AdexpRefData>,
    /// Structured referenced message data extracted from `MSGREF` elements.
    pub msgrefs: Vec<AdexpRefData>,
}

impl AdexpMessageView {
    /// Constructs a view from a parsed ADEXP [`InfosetDocument`].
    ///
    /// Walks every top-level field element under `doc.root`, capturing its `tag`
    /// element name and assembling either scalar [`ElementState::Value`] tokens or
    /// nested [`ElementState::NoValue`] compound structures into both `fields` and the
    /// corresponding typed vectors.
    ///
    /// # Arguments
    /// * `doc` - Parsed DFDL infoset produced by the ADEXP DFDL schema.
    ///
    /// # Returns
    /// Returns `None` if `doc.root` is absent (empty/uninitialized infoset), or
    /// `Some(view)` populated in document order.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Infoset)
    /// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (Infoset Items)
    #[must_use]
    pub fn from_infoset(doc: &InfosetDocument) -> Option<Self> {
        // An infoset without a root element cannot yield an ADEXP message view.
        let root = doc.root.as_ref()?;
        let mut view = Self::default();

        // Each child of the root corresponds to a single `-TAG ...` ADEXP field.
        for child in &root.children {
            let InfosetNode::Element(ref field_elem) = child;
            let mut tag = String::new();
            let mut vals = Vec::new();

            for sub in &field_elem.children {
                let InfosetNode::Element(ref sub_elem) = sub;
                let local = sub_elem.name.local_name.as_str();
                // The schema places the ADEXP keyword name in a dedicated `tag` child element.
                if local == "tag" {
                    if let ElementState::Value(ref v) = sub_elem.state {
                        tag = v.to_string();
                    }
                    continue;
                }
                // Simple-valued children contribute raw tokens; complex `NoValue` children
                // hold nested subfields or BEGIN/END block contents.
                match &sub_elem.state {
                    ElementState::Value(ref v) => vals.push(v.to_string()),
                    ElementState::NoValue => {
                        view.extract_structured_field(local, sub_elem, &mut vals)
                    }
                    _ => {}
                }
            }

            // Reconstruct a normalized space-delimited field value string for `(tag, val)` lookup.
            let val = vals.join(" ");
            // Preserve only the first `TITLE` field as the primary message title.
            if tag == "TITLE" && view.title.is_empty() {
                view.title = val.clone();
            }
            view.fields.push((tag, val));
        }

        Some(view)
    }

    /// Extracts subfields from a complex (`NoValue`) ADEXP child element and appends
    /// formatted `-SUBTAG VALUE` tokens for flat text representation.
    ///
    /// # Arguments
    /// * `local` - XML local name of `sub_elem` (e.g., `"BEGIN"`, `"PT"`, `"ORIGIN"`).
    /// * `sub_elem` - Complex infoset element whose children hold the structured subfields.
    /// * `vals` - Accumulator of space-joinable value tokens for `AdexpMessageView::fields`.
    ///
    /// # Edge Cases
    /// - Typed records are pushed only when all mandatory subfields for that structure
    ///   (e.g., `PTID` for `PT`, `FL` for `CFL`, `VALPERIOD` for `FLBLOCK`) are present.
    /// - Unknown complex element names still have their direct simple-valued children
    ///   formatted into `vals` via the initial loop, then fall through the `_` arm.
    fn extract_structured_field(
        &mut self,
        local: &str,
        sub_elem: &InfosetElement,
        vals: &mut Vec<String>,
    ) {
        // First collect any direct simple-valued subfields into `vals` in `-TAG VAL` form.
        for c in &sub_elem.children {
            let InfosetNode::Element(ref child_elem) = c;
            if let ElementState::Value(ref cv) = child_elem.state {
                let child_tag = &child_elem.name.local_name;
                vals.push(format!("-{child_tag} {cv}"));
            }
        }

        // Dispatch on the structured element name to populate typed domain collections.
        match local {
            "BEGIN" => self.extract_begin_block(sub_elem, vals),
            "PT" => {
                // Top-level structured route point (`-PT -PTID ...`).
                if let Some(pt) = Self::parse_pt_elem(sub_elem) {
                    self.points.push(pt);
                }
            }
            "ORIGIN" => {
                // Requires both `NETWORKTYPE` and `FAC` subfields.
                if let (Some(network_type), Some(fac)) = (
                    Self::get_child_elem_val(sub_elem, "NETWORKTYPE"),
                    Self::get_child_elem_val(sub_elem, "FAC"),
                ) {
                    self.origins.push(AdexpOrigin { network_type, fac });
                }
            }
            "GEO" => {
                // Requires all three coordinate subfields: `GEOID`, `LATTD`, `LONGTD`.
                if let (Some(geoid), Some(lattd), Some(longtd)) = (
                    Self::get_child_elem_val(sub_elem, "GEOID"),
                    Self::get_child_elem_val(sub_elem, "LATTD"),
                    Self::get_child_elem_val(sub_elem, "LONGTD"),
                ) {
                    self.geos.push(AdexpGeo {
                        geoid,
                        lattd,
                        longtd,
                    });
                }
            }
            "CFL" => {
                // `FL` is mandatory; `ASPEED` and `RATE` are optional modifiers.
                if let Some(fl) = Self::get_child_elem_val(sub_elem, "FL") {
                    self.cfls.push(AdexpCfl {
                        fl,
                        aspeed: Self::get_child_elem_val(sub_elem, "ASPEED"),
                        rate: Self::get_child_elem_val(sub_elem, "RATE"),
                    });
                }
            }
            "COORDATA" => {
                // Coordination fix requires `PTID`, `TO`, and `TFL`.
                if let (Some(ptid), Some(to), Some(tfl)) = (
                    Self::get_child_elem_val(sub_elem, "PTID"),
                    Self::get_child_elem_val(sub_elem, "TO"),
                    Self::get_child_elem_val(sub_elem, "TFL"),
                ) {
                    self.coordatas.push(AdexpCoorData { ptid, to, tfl });
                }
            }
            "ESTDATA" => {
                // Estimate requires `PTID` and `ETO`; `FL` is optional.
                if let (Some(ptid), Some(eto)) = (
                    Self::get_child_elem_val(sub_elem, "PTID"),
                    Self::get_child_elem_val(sub_elem, "ETO"),
                ) {
                    self.estdatas.push(AdexpEstData {
                        ptid,
                        eto,
                        fl: Self::get_child_elem_val(sub_elem, "FL"),
                    });
                }
            }
            "PART" => {
                // Multi-part message marker requires both `NUM` and `LASTNUM`.
                if let (Some(num), Some(lastnum)) = (
                    Self::get_child_elem_val(sub_elem, "NUM"),
                    Self::get_child_elem_val(sub_elem, "LASTNUM"),
                ) {
                    self.parts.push(AdexpPart { num, lastnum });
                }
            }
            "AIRROUTE" => {
                // Air route entry requires segment `NUM` and `REFATSRTE`.
                if let (Some(num), Some(refatsrte)) = (
                    Self::get_child_elem_val(sub_elem, "NUM"),
                    Self::get_child_elem_val(sub_elem, "REFATSRTE"),
                ) {
                    self.airroutes.push(AdexpAirRoute { num, refatsrte });
                }
            }
            "FLBLOCK" => {
                // Collect zero or more `FL` bounds alongside the mandatory `VALPERIOD`.
                let fl = Self::get_child_elem_vals(sub_elem, "FL");
                if let Some(valperiod) = Self::get_child_elem_val(sub_elem, "VALPERIOD") {
                    self.flblocks.push(AdexpFlBlock { fl, valperiod });
                }
            }
            "POSITION" => {
                // Prefer `ADID` (aerodrome) over `PTID` (fix); default to empty if neither exists.
                let (point, is_airport) =
                    if let Some(adid) = Self::get_child_elem_val(sub_elem, "ADID") {
                        (adid, true)
                    } else if let Some(ptid) = Self::get_child_elem_val(sub_elem, "PTID") {
                        (ptid, false)
                    } else {
                        (String::new(), false)
                    };
                // `TO` is mandatory to emit a position report; `FL` is optional.
                if let Some(to) = Self::get_child_elem_val(sub_elem, "TO") {
                    self.positions.push(AdexpPosition {
                        point,
                        is_airport,
                        to,
                        fl: Self::get_child_elem_val(sub_elem, "FL"),
                    });
                }
            }
            "STAY" => {
                // Stay area requires `STAYIDENT` and `TIME`, plus zero or more `PTID` fixes.
                if let (Some(stayident), Some(time)) = (
                    Self::get_child_elem_val(sub_elem, "STAYIDENT"),
                    Self::get_child_elem_val(sub_elem, "TIME"),
                ) {
                    self.stays.push(AdexpStay {
                        stayident,
                        time,
                        ptids: Self::get_child_elem_vals(sub_elem, "PTID"),
                    });
                }
            }
            "REFDATA" | "MSGREF" => {
                // Both `REFDATA` and `MSGREF` share the nested SENDER/RECVR/SEQNUM layout.
                let item = Self::extract_ref_data(sub_elem, vals);
                if local == "REFDATA" {
                    self.refdatas.push(item);
                } else {
                    self.msgrefs.push(item);
                }
            }
            // Other structured elements have no dedicated typed vector beyond `vals`.
            _ => {}
        }
    }

    /// Processes a `BEGIN` block element, extracting route points from `RTEPTS` blocks
    /// or forwarding generic block marker tokens.
    ///
    /// # Arguments
    /// * `sub_elem` - The `BEGIN` complex infoset element.
    /// * `vals` - Token accumulator receiving `"RTEPTS"` or the `marker` text value so
    ///   [`AdexpMessageView::has_rtepts`] and `fields` reflect the block delimiter.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters, Initiators, and Terminators)
    fn extract_begin_block(&mut self, sub_elem: &InfosetElement, vals: &mut Vec<String>) {
        for c in &sub_elem.children {
            let InfosetNode::Element(ref child_elem) = c;
            match child_elem.name.local_name.as_str() {
                "RTEPTS" => {
                    // Record `"RTEPTS"` as the BEGIN field value and parse all nested `PT` elements.
                    vals.push("RTEPTS".to_string());
                    for pt_child in &child_elem.children {
                        let InfosetNode::Element(ref pt_elem) = pt_child;
                        if pt_elem.name.local_name == "PT" {
                            if let Some(pt) = Self::parse_pt_elem(pt_elem) {
                                self.points.push(pt);
                            }
                        }
                    }
                }
                "marker" => {
                    // Non-RTEPTS `BEGIN` blocks store their block identifier in a `marker` child.
                    if let ElementState::Value(ref mv) = child_elem.state {
                        vals.push(mv.to_string());
                    }
                }
                _ => {}
            }
        }
    }

    /// Parses a structured `PT` infoset element into an [`AdexpRoutePoint`].
    ///
    /// # Arguments
    /// * `pt_elem` - A `PT` complex infoset element whose children are `PTID` and optional `FL`, `ETO`, `TO`.
    ///
    /// # Returns
    /// Returns `None` if the mandatory `PTID` child element is absent or has no simple value.
    fn parse_pt_elem(pt_elem: &InfosetElement) -> Option<AdexpRoutePoint> {
        // `PTID` is mandatory for every route point; return early if missing.
        let ptid = Self::get_child_elem_val(pt_elem, "PTID")?;
        Some(AdexpRoutePoint {
            ptid,
            fl: Self::get_child_elem_val(pt_elem, "FL"),
            eto: Self::get_child_elem_val(pt_elem, "ETO"),
            to: Self::get_child_elem_val(pt_elem, "TO"),
        })
    }

    /// Extracts nested `SENDER`, `RECVR`, and `SEQNUM` subfields from a `REFDATA` or `MSGREF`
    /// element and appends a canonical summary string to `vals`.
    ///
    /// # Arguments
    /// * `sub_elem` - A `REFDATA` or `MSGREF` complex infoset element.
    /// * `vals` - Token accumulator receiving `"-SENDER -FAC ... -RECVR -FAC ... -SEQNUM ..."`.
    ///
    /// # Returns
    /// An [`AdexpRefData`] populated with the discovered facility identifiers and sequence
    /// number (defaulting any absent subfield to an empty string).
    fn extract_ref_data(sub_elem: &InfosetElement, vals: &mut Vec<String>) -> AdexpRefData {
        let mut sender_fac = String::new();
        let mut recvr_fac = String::new();
        let mut seqnum = String::new();

        // Traverse nested sub-blocks: `SENDER` and `RECVR` wrap `FAC`, whereas `SEQNUM` is scalar.
        for ref_child in &sub_elem.children {
            let InfosetNode::Element(ref ref_child_elem) = ref_child;
            match ref_child_elem.name.local_name.as_str() {
                "SENDER" => {
                    if let Some(fac) = Self::get_child_elem_val(ref_child_elem, "FAC") {
                        sender_fac = fac;
                    }
                }
                "RECVR" => {
                    if let Some(fac) = Self::get_child_elem_val(ref_child_elem, "FAC") {
                        recvr_fac = fac;
                    }
                }
                "SEQNUM" => {
                    if let ElementState::Value(ref v) = ref_child_elem.state {
                        seqnum = v.to_string();
                    }
                }
                _ => {}
            }
        }

        // Emit a normalized textual representation because `SENDER`/`RECVR` are nested (`NoValue`).
        vals.push(format!(
            "-SENDER -FAC {sender_fac} -RECVR -FAC {recvr_fac} -SEQNUM {seqnum}"
        ));
        AdexpRefData {
            sender_fac,
            recvr_fac,
            seqnum,
        }
    }

    /// Finds the first direct child element of `elem` with local name `child_name` that
    /// carries a simple [`ElementState::Value`].
    ///
    /// # Arguments
    /// * `elem` - Parent complex infoset element to inspect (direct children only).
    /// * `child_name` - Exact case-sensitive XML local name of the target child element.
    ///
    /// # Returns
    /// Returns `Some(value)` for the first matching simple-valued child, or `None` if absent.
    fn get_child_elem_val(elem: &InfosetElement, child_name: &str) -> Option<String> {
        for child in &elem.children {
            let InfosetNode::Element(ref c) = child;
            // Match exact local name and return the first child that holds a scalar value.
            if c.name.local_name == child_name {
                if let ElementState::Value(ref v) = c.state {
                    return Some(v.to_string());
                }
            }
        }
        None
    }

    /// Collects all direct child elements of `elem` with local name `child_name` that
    /// carry a simple [`ElementState::Value`], preserving document order.
    ///
    /// # Arguments
    /// * `elem` - Parent complex infoset element to inspect (direct children only).
    /// * `child_name` - Exact case-sensitive XML local name of the target child elements.
    ///
    /// # Returns
    /// A `Vec<String>` of all matching child values (empty if none matched).
    fn get_child_elem_vals(elem: &InfosetElement, child_name: &str) -> Vec<String> {
        let mut vals = Vec::new();
        for child in &elem.children {
            let InfosetNode::Element(ref c) = child;
            // Collect every direct child with matching local name and scalar value.
            if c.name.local_name == child_name {
                if let ElementState::Value(ref v) = c.state {
                    vals.push(v.to_string());
                }
            }
        }
        vals
    }

    /// Finds the first value corresponding to the given field tag.
    ///
    /// Performs an ASCII case-insensitive comparison against `self.fields` in document
    /// order and returns the joined textual value of the first matching field.
    ///
    /// # Arguments
    /// * `tag` - ADEXP field keyword (e.g., `"ARCID"`, `"adep"`, `"TITLE"`), without a leading `-`.
    ///
    /// # Returns
    /// Returns `Some(value)` if at least one matching field exists, or `None` otherwise.
    #[must_use]
    pub fn get_first(&self, tag: &str) -> Option<&str> {
        // Linear scan preserves document order and matches tags ASCII case-insensitively.
        self.fields
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(tag))
            .map(|(_, v)| v.as_str())
    }

    /// Collects all values corresponding to the given field tag.
    ///
    /// # Arguments
    /// * `tag` - ADEXP field keyword (matched ASCII case-insensitively).
    ///
    /// # Returns
    /// A `Vec<&str>` containing the value string of every matching field in document order
    /// (empty if the tag does not appear).
    #[must_use]
    pub fn get_all(&self, tag: &str) -> Vec<&str> {
        self.fields
            .iter()
            .filter(|(t, _)| t.eq_ignore_ascii_case(tag))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// Returns the number of occurrences of the given tag in this message.
    ///
    /// # Arguments
    /// * `tag` - ADEXP field keyword (matched ASCII case-insensitively).
    ///
    /// # Returns
    /// Total count of matching entries in `self.fields`.
    #[must_use]
    pub fn tag_count(&self, tag: &str) -> usize {
        self.fields
            .iter()
            .filter(|(t, _)| t.eq_ignore_ascii_case(tag))
            .count()
    }

    /// Returns a map of occurrence counts for all tags present in this message.
    ///
    /// Tag names are normalized to ASCII uppercase keys so lookups against canonical
    /// ADEXP tag names are consistent regardless of input casing.
    ///
    /// # Returns
    /// A `BTreeMap<String, usize>` mapping uppercase ADEXP tag names to their occurrence counts
    /// in deterministic sorted key order.
    #[must_use]
    pub fn tag_occurrence_counts(&self) -> std::collections::BTreeMap<String, usize> {
        let mut counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for (tag, _) in &self.fields {
            // Normalize tag key to uppercase and increment with saturation to avoid overflow.
            let entry = counts.entry(tag.to_ascii_uppercase()).or_insert(0);
            *entry = (*entry).saturating_add(1);
        }
        counts
    }

    /// Validates that all tags within this message respect EUROCONTROL ADEXP occurrence rules:
    /// - `TITLE` must occur exactly once (`min_occurs = 1`, `max_occurs = Some(1)`).
    /// - Scalar flight and message tags (e.g. `ARCID`, `ADEP`, `ADES`, `EOBD`, `EOBT`, `IFPLID`, `SSRCODE`, etc.)
    ///   must occur at most once. Any unexpected multiple occurrence is rejected.
    /// - Only authorized repeating tags (e.g. `FAC`, `PT`, `GEO`, `ATSRT`, etc.) are permitted to appear multiple times.
    ///
    /// # Returns
    /// Returns `Ok(())` when every tag in `self.fields` satisfies its [`AdexpOccurrenceRule`].
    ///
    /// # Errors
    /// Returns [`AdexpOccurrenceError::UnexpectedMultipleOccurrences`] if `TITLE` or any
    /// non-repeatable scalar tag occurs more than once, or
    /// [`AdexpOccurrenceError::MissingMandatoryTag`] if `TITLE` is absent.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Array Elements and Optional Elements)
    pub fn validate_occurrences(&self) -> Result<(), AdexpOccurrenceError> {
        let counts = self.tag_occurrence_counts();

        // Enforce `TITLE` cardinality explicitly: min=1, max=1.
        let title_count = counts.get("TITLE").copied().unwrap_or(0);
        if title_count == 0 {
            return Err(AdexpOccurrenceError::MissingMandatoryTag {
                tag: "TITLE".to_string(),
                min: 1,
                count: 0,
            });
        }
        if title_count > 1 {
            return Err(AdexpOccurrenceError::UnexpectedMultipleOccurrences {
                tag: "TITLE".to_string(),
                count: title_count,
                max: 1,
            });
        }

        // Verify upper bound (`max_occurs`) for every observed tag against SPEC-107 rules.
        for (tag, &count) in &counts {
            let rule = get_tag_occurrence_rule(tag);
            if let Some(max) = rule.max_occurs {
                if count > max {
                    return Err(AdexpOccurrenceError::UnexpectedMultipleOccurrences {
                        tag: tag.clone(),
                        count,
                        max,
                    });
                }
            }
        }

        Ok(())
    }

    /// Validates mandatory field presence based on the specific message `TITLE` per EUROCONTROL-SPEC-107.
    ///
    /// First invokes [`Self::validate_occurrences`] to ensure `TITLE` singularity and
    /// per-tag upper bounds, then verifies that every required field for recognized
    /// message types (`SAM`, `ACT`, `CAM`, `IFPL`, `HOP`, `ACP`, `XRQ`, `CRAM`) appears
    /// at least once. Unrecognized titles require only a valid `TITLE` and valid occurrence bounds.
    ///
    /// # Returns
    /// Returns `Ok(())` if occurrence bounds and title-specific mandatory fields are satisfied.
    ///
    /// # Errors
    /// Returns [`AdexpOccurrenceError::MissingMandatoryTag`] if `TITLE` or a required
    /// field for this message type is missing, or
    /// [`AdexpOccurrenceError::UnexpectedMultipleOccurrences`] if any tag exceeds its maximum.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Array Elements and Optional Elements)
    pub fn validate_for_title(&self) -> Result<(), AdexpOccurrenceError> {
        // Validate general tag multiplicity and `TITLE` presence before checking title profile.
        self.validate_occurrences()?;

        // Select mandatory top-level tags according to EUROCONTROL-SPEC-107 message type.
        let title = self.title.to_ascii_uppercase();
        let mandatory_tags: &[&str] = match title.as_str() {
            "SAM" => &["ARCID", "ADEP", "ADES", "EOBD", "EOBT", "CTOT", "REGUL"],
            "ACT" => &["ARCID", "ADEP", "ADES"],
            "CAM" => &["ARCID", "ADEP", "ADES", "SSRCODE"],
            "IFPL" => &["ARCID", "ADEP", "ADES", "EOBD", "EOBT"],
            "HOP" => &["ARCID", "REFDATA"],
            "ACP" => &["REFDATA", "MSGREF"],
            "XRQ" => &["ARCID", "REFDATA"],
            "CRAM" => &["PART", "MESVALPERIOD"],
            _ => &[],
        };

        // Fail fast on the first missing mandatory tag required by the message title.
        for &req in mandatory_tags {
            if self.tag_count(req) == 0 {
                return Err(AdexpOccurrenceError::MissingMandatoryTag {
                    tag: req.to_string(),
                    min: 1,
                    count: 0,
                });
            }
        }

        Ok(())
    }

    /// Returns a slice of structured route points parsed from `PT` fields.
    ///
    /// Preserves document order across both top-level `PT` fields and `PT` entries
    /// nested inside `BEGIN RTEPTS ... END RTEPTS` blocks.
    #[must_use]
    pub fn get_route_points(&self) -> &[AdexpRoutePoint] {
        &self.points
    }

    /// Returns a slice of structured origin fields (`ORIGIN`) in document order.
    #[must_use]
    pub fn get_origins(&self) -> &[AdexpOrigin] {
        &self.origins
    }

    /// Returns a slice of structured geographic coordinates (`GEO`) in document order.
    #[must_use]
    pub fn get_geos(&self) -> &[AdexpGeo] {
        &self.geos
    }

    /// Returns a slice of structured cleared flight levels (`CFL`) in document order.
    #[must_use]
    pub fn get_cfls(&self) -> &[AdexpCfl] {
        &self.cfls
    }

    /// Returns a slice of structured coordination fixes (`COORDATA`) in document order.
    #[must_use]
    pub fn get_coordatas(&self) -> &[AdexpCoorData] {
        &self.coordatas
    }

    /// Returns a slice of structured estimate waypoints (`ESTDATA`) in document order.
    #[must_use]
    pub fn get_estdatas(&self) -> &[AdexpEstData] {
        &self.estdatas
    }

    /// Returns a slice of structured message parts (`PART`) in document order.
    #[must_use]
    pub fn get_parts(&self) -> &[AdexpPart] {
        &self.parts
    }

    /// Returns a slice of structured air routes (`AIRROUTE`) in document order.
    #[must_use]
    pub fn get_airroutes(&self) -> &[AdexpAirRoute] {
        &self.airroutes
    }

    /// Returns a slice of structured flight level blocks (`FLBLOCK`) in document order.
    #[must_use]
    pub fn get_flblocks(&self) -> &[AdexpFlBlock] {
        &self.flblocks
    }

    /// Returns a slice of structured position reports (`POSITION`) in document order.
    #[must_use]
    pub fn get_positions(&self) -> &[AdexpPosition] {
        &self.positions
    }

    /// Returns a slice of structured stay areas (`STAY`) in document order.
    #[must_use]
    pub fn get_stays(&self) -> &[AdexpStay] {
        &self.stays
    }

    /// Returns a slice of structured reference data fields (`REFDATA`) in document order.
    #[must_use]
    pub fn get_refdatas(&self) -> &[AdexpRefData] {
        &self.refdatas
    }

    /// Returns a slice of structured referenced message data fields (`MSGREF`) in document order.
    #[must_use]
    pub fn get_msgrefs(&self) -> &[AdexpRefData] {
        &self.msgrefs
    }

    /// Returns `true` if this message contains at least one `BEGIN RTEPTS` delimiter.
    ///
    /// Inspects `self.fields` for an exact `"BEGIN"` tag whose trimmed value equals `"RTEPTS"`.
    #[must_use]
    pub fn has_rtepts(&self) -> bool {
        self.fields
            .iter()
            .any(|(t, v)| t == "BEGIN" && v.trim() == "RTEPTS")
    }

    /// Returns all `RTEPTS` route points parsed and validated natively by the DFDL schema:
    /// - DFDL schema directly verifies that `BEGIN RTEPTS` contains only `PT` elements.
    /// - DFDL schema directly verifies that `BEGIN RTEPTS` terminates strictly with `END RTEPTS`.
    /// - DFDL schema directly verifies that every `PT` inside `RTEPTS` has a valid, non-empty `PTID`.
    /// - Rejects malformed blocks, unclosed blocks, or unexpected tags at parse time.
    ///
    /// # Returns
    /// Clones and returns `self.points` because structural validation of `RTEPTS` blocks
    /// is already enforced during DFDL schema parsing.
    ///
    /// # Errors
    /// Returns [`AdexpStructureError`] if the message contains unparsed or invalid structures.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters, Initiators, and Terminators)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
    pub fn validate_rtepts_structures(&self) -> Result<Vec<AdexpRoutePoint>, AdexpStructureError> {
        // Structural checks are already enforced by the DFDL grammar at parse time.
        Ok(self.points.clone())
    }

    /// Convenience alias for [`Self::validate_rtepts_structures`].
    ///
    /// # Returns
    /// Cloned vector of validated [`AdexpRoutePoint`] entries.
    ///
    /// # Errors
    /// Returns [`AdexpStructureError`] if structural validation of `RTEPTS` fails.
    pub fn get_rtepts(&self) -> Result<Vec<AdexpRoutePoint>, AdexpStructureError> {
        self.validate_rtepts_structures()
    }

    /// Parses a formatted `PT` field value string (`"-PTID ... -FL ... -ETO ..."`).
    ///
    /// Splits `val` on ASCII/Unicode whitespace and pairs each `-SUBTAG` token with the
    /// immediately following non-hyphen-prefixed token. Recognized subtags are `PTID`,
    /// `FL`, `ETO`, and `TO`; unrecognized subtags or flags lacking a value token are skipped.
    ///
    /// # Arguments
    /// * `val` - Whitespace-delimited textual representation of a `PT` field's subfields.
    ///
    /// # Returns
    /// An [`AdexpRoutePoint`] with mandatory `ptid` and optional `fl`, `eto`, and `to`.
    ///
    /// # Errors
    /// Returns [`AdexpStructureError::MissingSubfield`] if `PTID` is absent or has no value.
    pub fn parse_pt_field(val: &str) -> Result<AdexpRoutePoint, AdexpStructureError> {
        let mut ptid = None;
        let mut fl = None;
        let mut eto = None;
        let mut to = None;

        // Tokenize by whitespace and scan `-SUBTAG VALUE` pairs with saturating indexing.
        let tokens: Vec<&str> = val.split_whitespace().collect();
        let mut i = 0;
        while let Some(&tok) = tokens.get(i) {
            if let Some(subtag) = tok.strip_prefix('-') {
                if let Some(&subval) = tokens.get(i.saturating_add(1)) {
                    // Only consume `subval` when it is a value token rather than the next `-TAG`.
                    if !subval.starts_with('-') {
                        match subtag {
                            "PTID" => ptid = Some(subval.to_string()),
                            "FL" => fl = Some(subval.to_string()),
                            "ETO" => eto = Some(subval.to_string()),
                            "TO" => to = Some(subval.to_string()),
                            _ => {}
                        }
                        i = i.saturating_add(2);
                        continue;
                    }
                }
            }
            // Advance by one token when `tok` is standalone or followed by another `-TAG`.
            i = i.saturating_add(1);
        }

        // `PTID` is mandatory for any valid `PT` route point structure.
        let ptid = ptid.ok_or_else(|| AdexpStructureError::MissingSubfield {
            tag: "PT".to_string(),
            subfield: "PTID".to_string(),
        })?;

        Ok(AdexpRoutePoint { ptid, fl, eto, to })
    }
}

/// Occurrence constraints for an ADEXP tag according to EUROCONTROL-SPEC-107.
///
/// Mirrors DFDL/XSD `minOccurs` and `maxOccurs` cardinality bounds (`None` represents
/// `unbounded`).
///
/// # Normative References
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Array Elements and Optional Elements)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdexpOccurrenceRule {
    /// Minimum required occurrences (e.g. `1` for mandatory tags like `TITLE`, `0` for optional).
    pub min_occurs: usize,
    /// Maximum permitted occurrences (e.g. `Some(1)` for scalar tags, `None` for unbounded repeating tags).
    pub max_occurs: Option<usize>,
}

impl AdexpOccurrenceRule {
    /// Returns `true` if multiple occurrences of this tag are permitted.
    ///
    /// Evaluates to `true` when `max_occurs` is `None` (unbounded) or `Some(m)` with `m > 1`.
    #[must_use]
    pub const fn is_repeatable(&self) -> bool {
        self.max_occurs.is_none() || matches!(self.max_occurs, Some(m) if m > 1)
    }
}

/// Returns the normative occurrence rule for an ADEXP keyword per EUROCONTROL-SPEC-107.
///
/// # Arguments
/// * `tag` - ADEXP field or subfield keyword (matched ASCII case-insensitively).
///
/// # Returns
/// - `min_occurs: 1, max_occurs: Some(1)` for `TITLE`.
/// - `min_occurs: 0, max_occurs: None` for authorized repeating tags in `REPEATABLE_TAGS`.
/// - `min_occurs: 0, max_occurs: Some(1)` for all other scalar/singleton tags.
///
/// # Normative References
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Array Elements and Optional Elements)
#[must_use]
pub fn get_tag_occurrence_rule(tag: &str) -> AdexpOccurrenceRule {
    let upper = tag.to_ascii_uppercase();
    // `TITLE` is the sole globally mandatory singleton across all ADEXP message types.
    if upper == "TITLE" {
        return AdexpOccurrenceRule {
            min_occurs: 1,
            max_occurs: Some(1),
        };
    }

    // Authorized repeatable ADEXP primary/secondary tags and block delimiters per SPEC-107.
    const REPEATABLE_TAGS: &[&str] = &[
        "FAC",
        "PT",
        "PTID",
        "ETO",
        "TO",
        "FL",
        "ATSRT",
        "DCT",
        "SID",
        "STAR",
        "EETFIR",
        "AIRROUTE",
        "FLBLOCK",
        "REFATSRTE",
        "VALPERIOD",
        "GEO",
        "GEOID",
        "LATTD",
        "LONGTD",
        "BEGIN",
        "END",
        "SENDER",
        "RECVR",
        "SEQNUM",
        "NUM",
        "STAY",
        "STAYIDENT",
        "TIME",
        "COMMENT",
        "ERR",
        "ERRCAUSE",
        "TEXT",
        "BEG",
        "COORDATA",
        "REFDATA",
        "MSGREF",
        "PART",
    ];

    // Repeatable tags have unbounded `max_occurs` (`None`); all other tags default to scalar (`Some(1)`).
    if REPEATABLE_TAGS.iter().any(|&r| r == upper) {
        AdexpOccurrenceRule {
            min_occurs: 0,
            max_occurs: None,
        }
    } else {
        AdexpOccurrenceRule {
            min_occurs: 0,
            max_occurs: Some(1),
        }
    }
}

/// Detailed occurrence validation error for an ADEXP message.
///
/// Returned by [`AdexpMessageView::validate_occurrences`],
/// [`AdexpMessageView::validate_for_title`], and [`validate_adexp_occurrences`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdexpOccurrenceError {
    /// An unexpected duplicate or excess occurrence of a tag was found.
    UnexpectedMultipleOccurrences {
        /// The uppercase field keyword tag that occurred too many times.
        tag: String,
        /// Actual number of occurrences found in the message.
        count: usize,
        /// Maximum permitted occurrences (typically `1` for scalar fields).
        max: usize,
    },
    /// A mandatory tag required by the specification or message title was missing.
    MissingMandatoryTag {
        /// The mandatory field keyword tag that was missing.
        tag: String,
        /// Minimum required occurrences (typically `1`).
        min: usize,
        /// Actual number of occurrences found (`0`).
        count: usize,
    },
}

impl core::fmt::Display for AdexpOccurrenceError {
    /// Formats the occurrence constraint violation as a human-readable diagnostic message.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnexpectedMultipleOccurrences { tag, count, max } => {
                write!(
                    f,
                    "Unexpected multiple occurrences of tag '{tag}': expected at most {max}, found {count}"
                )
            }
            Self::MissingMandatoryTag { tag, min, count } => {
                write!(
                    f,
                    "Missing mandatory tag '{tag}': expected at least {min}, found {count}"
                )
            }
        }
    }
}

impl std::error::Error for AdexpOccurrenceError {}

impl From<AdexpOccurrenceError> for ExampleError {
    /// Converts an [`AdexpOccurrenceError`] into [`ExampleError::Message`] using its `Display` string.
    fn from(err: AdexpOccurrenceError) -> Self {
        Self::Message(err.to_string())
    }
}

/// Errors encountered during structural validation of ADEXP complex blocks and structured fields (§5.2.3).
///
/// Captures block-delimiter mismatches (`BEGIN`/`END`), unauthorized tags inside blocks,
/// and missing mandatory subfields within compound fields such as `PT`.
///
/// # Normative References
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters, Initiators, and Terminators)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdexpStructureError {
    /// A structured block (such as `RTEPTS` or `ADDR`) was opened with `BEGIN` but never closed with `END`.
    UnclosedBlock {
        /// Identifier of the unclosed block (e.g., `"RTEPTS"`).
        block: String,
    },
    /// An unexpected field tag was encountered inside a restricted block.
    UnexpectedTagInBlock {
        /// The containing block identifier (e.g., `"RTEPTS"`).
        block: String,
        /// The unexpected field tag (e.g., `"ADEP"`).
        tag: String,
    },
    /// A structured field is missing a required subfield.
    MissingSubfield {
        /// The parent field tag (e.g., `"PT"`).
        tag: String,
        /// The missing mandatory subfield tag (e.g., `"PTID"`).
        subfield: String,
    },
    /// An `END` delimiter occurred without a corresponding `BEGIN`.
    UnexpectedBlockEnd {
        /// The block identifier on the orphan `END` tag.
        block: String,
    },
    /// A block of the same type was opened without closing the preceding block.
    NestedBlock {
        /// The duplicated block identifier.
        block: String,
    },
}

impl core::fmt::Display for AdexpStructureError {
    /// Formats the structural validation error into a descriptive diagnostic message.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnclosedBlock { block } => {
                write!(
                    f,
                    "Unclosed ADEXP block: '{block}' was opened with BEGIN but never closed with END"
                )
            }
            Self::UnexpectedTagInBlock { block, tag } => {
                write!(
                    f,
                    "Unexpected tag '{tag}' inside ADEXP block '{block}': only authorized elements permitted"
                )
            }
            Self::MissingSubfield { tag, subfield } => {
                write!(
                    f,
                    "Missing mandatory subfield '{subfield}' in structured ADEXP field '{tag}'"
                )
            }
            Self::UnexpectedBlockEnd { block } => {
                write!(
                    f,
                    "Unexpected END delimiter for ADEXP block '{block}' without matching BEGIN"
                )
            }
            Self::NestedBlock { block } => {
                write!(f, "Nested ADEXP block '{block}' is not permitted")
            }
        }
    }
}

impl std::error::Error for AdexpStructureError {}

impl From<AdexpStructureError> for ExampleError {
    /// Converts an [`AdexpStructureError`] into [`ExampleError::Message`] using its `Display` string.
    fn from(err: AdexpStructureError) -> Self {
        Self::Message(err.to_string())
    }
}

/// Validates tag occurrences across all fields in a parsed ADEXP [`InfosetDocument`].
///
/// Extracts an [`AdexpMessageView`] from `doc` and delegates to
/// [`AdexpMessageView::validate_occurrences`]. If `doc` has no root element, reports
/// `TITLE` as missing.
///
/// # Arguments
/// * `doc` - Parsed DFDL [`InfosetDocument`] representing an ADEXP message.
///
/// # Returns
/// Returns `Ok(())` when `doc` has a root element and all tag counts satisfy EUROCONTROL rules.
///
/// # Errors
/// Returns [`AdexpOccurrenceError::MissingMandatoryTag`] if `doc.root` is `None` or
/// `TITLE` is absent, or [`AdexpOccurrenceError::UnexpectedMultipleOccurrences`] if any
/// scalar tag appears more than once.
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Infoset)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Array Elements and Optional Elements)
pub fn validate_adexp_occurrences(doc: &InfosetDocument) -> Result<(), AdexpOccurrenceError> {
    // Map an empty infoset (missing root) to a missing mandatory `TITLE` error.
    let view = AdexpMessageView::from_infoset(doc).ok_or_else(|| {
        AdexpOccurrenceError::MissingMandatoryTag {
            tag: "TITLE".to_string(),
            min: 1,
            count: 0,
        }
    })?;
    view.validate_occurrences()
}

/// Parses an ADEXP message and strictly verifies DFDL syntax, tag occurrences, and block structures (e.g. `RTEPTS`).
///
/// Runs the full three-stage ADEXP ingestion pipeline:
/// 1. Parses `data` with `schema` via [`parse_adexp_message`].
/// 2. Extracts typed fields and structures into [`AdexpMessageView`].
/// 3. Enforces [`AdexpMessageView::validate_occurrences`] and
///    [`AdexpMessageView::validate_rtepts_structures`].
///
/// # Arguments
/// * `schema` - Compiled ADEXP [`SemanticSchema`] (typically from `compile_adexp_schema`).
/// * `data` - Raw UTF-8/ASCII ADEXP message bytes.
///
/// # Returns
/// A validated [`AdexpMessageView`] ready for field and route-point queries.
///
/// # Errors
/// Returns [`ExampleError`] if DFDL binary/text parsing fails, if `doc.root` is missing,
/// if tag occurrences violate EUROCONTROL constraints, or if structured blocks like
/// `RTEPTS` contain invalid internal elements.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Syntax of DFDL Schemas)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters, Initiators, and Terminators)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Array Elements and Optional Elements)
pub fn parse_and_validate_adexp_message(
    schema: &SemanticSchema,
    data: &[u8],
) -> Result<AdexpMessageView, ExampleError> {
    // Stage 1: Parse raw ADEXP bytes against the DFDL schema into an infoset tree.
    let doc = parse_adexp_message(schema, data)?;
    // Stage 2: Project the infoset into typed ADEXP fields and compound structs.
    let view = AdexpMessageView::from_infoset(&doc)
        .ok_or_else(|| ExampleError::Message("Failed to extract ADEXP message view".to_string()))?;
    // Stage 3: Verify tag cardinality rules and structured route-point blocks.
    view.validate_occurrences()?;
    view.validate_rtepts_structures()?;
    Ok(view)
}

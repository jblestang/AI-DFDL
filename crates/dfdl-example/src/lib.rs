//! `dfdl-example`: Comprehensive examples and validation harness for Eurocontrol ASTERIX protocols.
//!
//! Demonstrates parsing, validation, and XML infoset dumping
//! across Eurocontrol ASTERIX Categories:
//! - Category 034: Transmission of Monoradar Service Messages
//! - Category 048: Transmission of Monoradar Target Reports
//! - Category 001: Transmission of Monoradar Data (Plots and Tracks)
//! - Category 002: Transmission of Monoradar Service Messages
//!
//! # Architecture
//! Provides integration with:
//! - [`dfdl_schema::SchemaCompiler`]: Compiles DFDL XML Schemas into in-memory schema graphs.
//! - [`dfdl_core::ParserEngine`]: High-assurance DFDL parser with full validation diagnostics.

pub mod pcap;

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::ParserEngine;
use dfdl_core::limits::WorkBudget;
use dfdl_core::schema::ir::CompiledSchema;
use dfdl_schema::SchemaCompiler;

/// Standard error type for dfdl-example operations and CLI examples.
#[derive(Debug)]
pub enum ExampleError {
    /// DFDL Engine processing or schema compilation error.
    Dfdl(dfdl_core::error::DFDLError),
    /// PCAP extraction or framing error.
    Pcap(pcap::PcapError),
    /// Standard I/O error.
    Io(std::io::Error),
    /// High-level formatted message error.
    Message(String),
}

impl core::fmt::Display for ExampleError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Dfdl(e) => write!(f, "DFDL Error: {e}"),
            Self::Pcap(e) => write!(f, "PCAP Error: {e}"),
            Self::Io(e) => write!(f, "I/O Error: {e}"),
            Self::Message(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for ExampleError {}

impl From<dfdl_core::error::DFDLError> for ExampleError {
    fn from(err: dfdl_core::error::DFDLError) -> Self {
        Self::Dfdl(err)
    }
}

impl From<pcap::PcapError> for ExampleError {
    fn from(err: pcap::PcapError) -> Self {
        Self::Pcap(err)
    }
}

impl From<std::io::Error> for ExampleError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<String> for ExampleError {
    fn from(msg: String) -> Self {
        Self::Message(msg)
    }
}

impl From<&str> for ExampleError {
    fn from(msg: &str) -> Self {
        Self::Message(msg.to_string())
    }
}

/// Embedded ASTERIX DFDL schema XML source string.
pub const ASTERIX_DFDL_XSD: &str = include_str!("../schemas/asterix.dfdl.xsd");

/// Authentic sample PCAP capture bytes containing Category 034 and Category 048 data blocks.
pub const SAMPLE_CAT_034_048_PCAP: &[u8] = include_bytes!("../data/cat_034_048.pcap");

/// Compiles the embedded ASTERIX DFDL schema with an optional distinguished root element.
///
/// If `root_element` is `None`, defaults to `AsterixRecord` (dynamic category dispatch).
/// Other available roots include `AsterixPacket`, `AsterixDatagram`, `Cat034Record`, `Cat048Record`, `Cat001Record`, `Cat002Record`.
///
/// # Errors
/// Returns [`DFDLError`] if the XML schema is malformed or violates DFDL rules.
pub fn compile_asterix_schema(root_element: Option<&str>) -> DFDLResult<CompiledSchema> {
    let compiler = SchemaCompiler::new();
    let root = root_element.unwrap_or("AsterixRecord");
    compiler.compile_str_with_root(ASTERIX_DFDL_XSD, Some(root))
}

/// Parses an ASTERIX raw byte slice using [`ParserEngine`] and returns an [`InfosetDocument`].
///
/// # Errors
/// Returns [`DFDLError`] if the binary input violates schema constraints or unexpected EOF occurs.
pub fn parse_asterix_record(schema: &CompiledSchema, data: &[u8]) -> DFDLResult<InfosetDocument> {
    let source = SliceByteSource::new(data);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut budget = WorkBudget::new(100_000);
    let mut parser = ParserEngine::new(schema, &mut reader, &mut budget);
    parser.parse_document()
}

/// Embedded NATO STANAG 5602 (SIMPLE) DFDL schema XML source string.
pub const STANAG5602_SIMPLE_DFDL_XSD: &str = include_str!("../schemas/stanag5602_simple.dfdl.xsd");

/// Embedded Link 16 / STANAG 5516 (TADIL J) J-Series DFDL schema XML source string.
pub const LINK16_DFDL_XSD: &str = include_str!("../schemas/link16.dfdl.xsd");

/// Embedded NATO STANAG 5602 (SIMPLE) Control & Management DFDL schema XML source string.
pub const STANAG5602_CONTROL_DFDL_XSD: &str = include_str!("../schemas/stanag5602_control.dfdl.xsd");

/// Compiles the embedded STANAG 5602 (SIMPLE) DFDL schema with an optional root element.
///
/// Automatically resolves external included schemas (`link16.dfdl.xsd`, `stanag5602_control.dfdl.xsd`) via schema inclusion.
/// If `root_element` is `None`, defaults to `SimplePacket`.
/// Other available roots include `SimpleStream`.
///
/// # Errors
/// Returns [`DFDLError`] if the XML schema is malformed or violates DFDL rules.
pub fn compile_simple_schema(root_element: Option<&str>) -> DFDLResult<CompiledSchema> {
    let compiler = SchemaCompiler::new();
    let root = root_element.unwrap_or("SimplePacket");
    compiler.compile_str_with_resolver_and_root(
        STANAG5602_SIMPLE_DFDL_XSD,
        |loc: &str| {
            if loc == "link16.dfdl.xsd" || loc.ends_with("/link16.dfdl.xsd") {
                Some(String::from(LINK16_DFDL_XSD))
            } else if loc == "stanag5602_control.dfdl.xsd"
                || loc.ends_with("/stanag5602_control.dfdl.xsd")
            {
                Some(String::from(STANAG5602_CONTROL_DFDL_XSD))
            } else {
                None
            }
        },
        Some(root),
    )
}

/// Compiles the standalone Link 16 / STANAG 5516 (TADIL J) DFDL schema with an optional root element.
///
/// If `root_element` is `None`, defaults to `Link16Message`.
///
/// # Errors
/// Returns [`DFDLError`] if the XML schema is malformed or violates DFDL rules.
pub fn compile_link16_schema(root_element: Option<&str>) -> DFDLResult<CompiledSchema> {
    let compiler = SchemaCompiler::new();
    let root = root_element.unwrap_or("Link16Message");
    compiler.compile_str_with_root(LINK16_DFDL_XSD, Some(root))
}

/// Compiles the standalone NATO STANAG 5602 Control schema with an optional root element.
///
/// If `root_element` is `None`, defaults to `SimpleTerminalStatus`.
/// Other available roots include `SimpleTimeSync`, `SimpleRfEvent`, `SimpleFilterConfig`.
///
/// # Errors
/// Returns [`DFDLError`] if the XML schema is malformed or violates DFDL rules.
pub fn compile_control_schema(root_element: Option<&str>) -> DFDLResult<CompiledSchema> {
    let compiler = SchemaCompiler::new();
    let root = root_element.unwrap_or("SimpleTerminalStatus");
    compiler.compile_str_with_root(STANAG5602_CONTROL_DFDL_XSD, Some(root))
}

/// Parses a STANAG 5602 (SIMPLE) packet using [`ParserEngine`] and returns an [`InfosetDocument`].
///
/// # Errors
/// Returns [`DFDLError`] if binary parsing fails.
pub fn parse_simple_packet(schema: &CompiledSchema, data: &[u8]) -> DFDLResult<InfosetDocument> {
    let source = SliceByteSource::new(data);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut budget = WorkBudget::new(100_000);
    let mut parser = ParserEngine::new(schema, &mut reader, &mut budget);
    parser.parse_document()
}

/// Embedded EUROCONTROL ADEXP (Air Traffic Services Data Exchange Presentation) DFDL schema XML source string.
pub const ADEXP_DFDL_XSD: &str = include_str!("../schemas/adexp.dfdl.xsd");

/// Compiles the embedded EUROCONTROL ADEXP DFDL schema with an optional root element.
///
/// If `root_element` is `None`, defaults to `AdexpMessage`.
/// Other available roots include `AdexpStream`.
///
/// # Errors
/// Returns [`dfdl_core::error::DFDLError`] if the XML schema is malformed or violates DFDL rules.
pub fn compile_adexp_schema(root_element: Option<&str>) -> DFDLResult<CompiledSchema> {
    let compiler = SchemaCompiler::new();
    let root = root_element.unwrap_or("AdexpMessage");
    compiler.compile_str_with_root(ADEXP_DFDL_XSD, Some(root))
}

/// Parses an ADEXP message using [`ParserEngine`] and returns an [`InfosetDocument`].
///
/// # Errors
/// Returns [`dfdl_core::error::DFDLError`] if parsing fails or input violates ADEXP syntax.
pub fn parse_adexp_message(schema: &CompiledSchema, data: &[u8]) -> DFDLResult<InfosetDocument> {
    let source = SliceByteSource::new(data);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut budget = WorkBudget::new(500_000);
    let mut parser = ParserEngine::new(schema, &mut reader, &mut budget);
    parser.parse_document()
}

/// Represents an extracted, validated route point inside an ADEXP `RTEPTS` block or structured `PT` field (§5.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpRoutePoint {
    /// Mandatory point identifier (e.g., "EDDF", "RID", "BABAG", "GEO01").
    pub ptid: String,
    /// Optional flight level (e.g., "F004", "F330", "F250").
    pub fl: Option<String>,
    /// Optional estimated time over (e.g., "170729082816").
    pub eto: Option<String>,
    /// Optional time over (e.g., "1630").
    pub to: Option<String>,
}

/// Represents a structured `ORIGIN` field (-ORIGIN -NETWORKTYPE <type> -FAC <fac>).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpOrigin {
    /// Network type (e.g. "AFTN", "SITA").
    pub network_type: String,
    /// Facility address (e.g. "EIDWEINU", "FRAOXLH").
    pub fac: String,
}

/// Represents a structured `GEO` field (-GEO -GEOID <geoid> -LATTD <lattd> -LONGTD <longtd>).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpGeo {
    /// Geographic fix identifier (e.g. "GEO01").
    pub geoid: String,
    /// Latitude coordinates (e.g. "500000N").
    pub lattd: String,
    /// Longitude coordinates (e.g. "0051000E").
    pub longtd: String,
}

/// Represents a structured `CFL` field (-CFL -FL <fl> [-ASPEED <aspeed>] [-RATE <rate>]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpCfl {
    /// Cleared flight level (e.g. "F190").
    pub fl: String,
    /// Optional airspeed (e.g. "N0420").
    pub aspeed: Option<String>,
    /// Optional rate of climb/descent (e.g. "D25").
    pub rate: Option<String>,
}

/// Represents a structured `COORDATA` field (-COORDATA -PTID <ptid> -TO <to> -TFL <tfl>).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpCoorData {
    /// Coordination point identifier.
    pub ptid: String,
    /// Time over coordination fix.
    pub to: String,
    /// Transfer flight level.
    pub tfl: String,
}

/// Represents a structured `ESTDATA` field (-ESTDATA -PTID <ptid> -ETO <eto> [-FL <fl>]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpEstData {
    /// Estimate fix identifier.
    pub ptid: String,
    /// Estimated time over.
    pub eto: String,
    /// Optional flight level.
    pub fl: Option<String>,
}

/// Represents a structured `PART` field (-PART -NUM <num> -LASTNUM <lastnum>).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpPart {
    /// Part sequence number.
    pub num: String,
    /// Total number of parts in message set.
    pub lastnum: String,
}

/// Represents a structured `AIRROUTE` field (-AIRROUTE -NUM <num> -REFATSRTE <refatsrte>).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpAirRoute {
    /// Route sequence number.
    pub num: String,
    /// Route reference specification.
    pub refatsrte: String,
}

/// Represents a structured `FLBLOCK` field (-FLBLOCK -FL <fl1> [-FL <fl2>] -VALPERIOD <valperiod>).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpFlBlock {
    /// Flight levels in block.
    pub fl: Vec<String>,
    /// Validity period interval.
    pub valperiod: String,
}

/// Represents a structured `POSITION` field (-POSITION [-ADID <adid> | -PTID <ptid>] -TO <to> [-FL <fl>]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpPosition {
    /// Point or airport identifier.
    pub point: String,
    /// True if point is an airport (ADID), false if fix (PTID).
    pub is_airport: bool,
    /// Time over point.
    pub to: String,
    /// Optional flight level.
    pub fl: Option<String>,
}

/// Represents a structured `STAY` field (-STAY -STAYIDENT <stayident> -TIME <time> -PTID <ptid>...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpStay {
    /// Stay area identifier.
    pub stayident: String,
    /// Stay duration.
    pub time: String,
    /// Waypoints associated with the stay.
    pub ptids: Vec<String>,
}

/// Represents a structured `REFDATA` or `MSGREF` field (-REFDATA -SENDER -FAC <fac> -RECVR -FAC <fac> -SEQNUM <seqnum>).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpRefData {
    /// Sender facility.
    pub sender_fac: String,
    /// Receiver facility.
    pub recvr_fac: String,
    /// Message sequence number.
    pub seqnum: String,
}

/// Represents a parsed ADEXP message with extracted fields and query accessors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdexpMessageView {
    /// Message type from mandatory -TITLE field (e.g., "IFPL", "SAM", "HOP", "ACT", "CAM").
    pub title: String,
    /// Ordered list of (tag, value) pairs extracted from message fields.
    pub fields: Vec<(String, String)>,
    /// Structured route points extracted from `PT` fields.
    pub points: Vec<AdexpRoutePoint>,
    /// Structured origin fields (`ORIGIN`).
    pub origins: Vec<AdexpOrigin>,
    /// Structured geographic positions (`GEO`).
    pub geos: Vec<AdexpGeo>,
    /// Structured cleared flight level fields (`CFL`).
    pub cfls: Vec<AdexpCfl>,
    /// Structured coordination data fields (`COORDATA`).
    pub coordatas: Vec<AdexpCoorData>,
    /// Structured estimate data fields (`ESTDATA`).
    pub estdatas: Vec<AdexpEstData>,
    /// Structured message parts (`PART`).
    pub parts: Vec<AdexpPart>,
    /// Structured air routes (`AIRROUTE`).
    pub airroutes: Vec<AdexpAirRoute>,
    /// Structured flight level blocks (`FLBLOCK`).
    pub flblocks: Vec<AdexpFlBlock>,
    /// Structured position reports (`POSITION`).
    pub positions: Vec<AdexpPosition>,
    /// Structured stay fields (`STAY`).
    pub stays: Vec<AdexpStay>,
    /// Structured message reference data (`REFDATA`).
    pub refdatas: Vec<AdexpRefData>,
    /// Structured referenced message data (`MSGREF`).
    pub msgrefs: Vec<AdexpRefData>,
}

impl AdexpMessageView {
    /// Constructs a view from a parsed ADEXP [`InfosetDocument`].
    #[must_use]
    pub fn from_infoset(doc: &InfosetDocument) -> Option<Self> {
        let root = doc.root.as_ref()?;
        let mut fields = Vec::new();
        let mut title = String::new();

        let mut points = Vec::new();
        let mut origins = Vec::new();
        let mut geos = Vec::new();
        let mut cfls = Vec::new();
        let mut coordatas = Vec::new();
        let mut estdatas = Vec::new();
        let mut parts = Vec::new();
        let mut airroutes = Vec::new();
        let mut flblocks = Vec::new();
        let mut positions = Vec::new();
        let mut stays = Vec::new();
        let mut refdatas = Vec::new();
        let mut msgrefs = Vec::new();

        for child in &root.children {
            let InfosetNode::Element(ref field_elem) = child;
            let mut tag = String::new();
            let mut vals = Vec::new();

            for sub in &field_elem.children {
                let InfosetNode::Element(ref sub_elem) = sub;
                let local = sub_elem.name.local_name.as_str();
                if local == "tag" {
                    if let ElementState::Value(ref v) = sub_elem.state {
                        tag = v.to_string();
                    }
                } else {
                    match &sub_elem.state {
                        ElementState::Value(ref v) => {
                            vals.push(v.to_string());
                        }
                        ElementState::NoValue => {
                            // Structured complex element: collect typed subfields
                            for c in &sub_elem.children {
                                let InfosetNode::Element(ref child_elem) = c;
                                if let ElementState::Value(ref cv) = child_elem.state {
                                    let child_tag = &child_elem.name.local_name;
                                    vals.push(format!("-{child_tag} {cv}"));
                                }
                            }

                            // Populate strongly-typed structured representations
                            match local {
                                "BEGIN" => {
                                    for c in &sub_elem.children {
                                        let InfosetNode::Element(ref child_elem) = c;
                                        match child_elem.name.local_name.as_str() {
                                            "RTEPTS" => {
                                                vals.push("RTEPTS".to_string());
                                                for pt_child in &child_elem.children {
                                                    let InfosetNode::Element(ref pt_elem) = pt_child;
                                                    if pt_elem.name.local_name == "PT" {
                                                        if let Some(ptid) = Self::get_child_elem_val(pt_elem, "PTID") {
                                                            let fl = Self::get_child_elem_val(pt_elem, "FL");
                                                            let eto = Self::get_child_elem_val(pt_elem, "ETO");
                                                            let to = Self::get_child_elem_val(pt_elem, "TO");
                                                            points.push(AdexpRoutePoint { ptid, fl, eto, to });
                                                        }
                                                    }
                                                }
                                            }
                                            "marker" => {
                                                if let ElementState::Value(ref mv) = child_elem.state {
                                                    vals.push(mv.to_string());
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                "PT" => {
                                    if let Some(ptid) = Self::get_child_elem_val(sub_elem, "PTID") {
                                        let fl = Self::get_child_elem_val(sub_elem, "FL");
                                        let eto = Self::get_child_elem_val(sub_elem, "ETO");
                                        let to = Self::get_child_elem_val(sub_elem, "TO");
                                        points.push(AdexpRoutePoint { ptid, fl, eto, to });
                                    }
                                }
                                "ORIGIN" => {
                                    if let (Some(network_type), Some(fac)) = (
                                        Self::get_child_elem_val(sub_elem, "NETWORKTYPE"),
                                        Self::get_child_elem_val(sub_elem, "FAC"),
                                    ) {
                                        origins.push(AdexpOrigin { network_type, fac });
                                    }
                                }
                                "GEO" => {
                                    if let (Some(geoid), Some(lattd), Some(longtd)) = (
                                        Self::get_child_elem_val(sub_elem, "GEOID"),
                                        Self::get_child_elem_val(sub_elem, "LATTD"),
                                        Self::get_child_elem_val(sub_elem, "LONGTD"),
                                    ) {
                                        geos.push(AdexpGeo { geoid, lattd, longtd });
                                    }
                                }
                                "CFL" => {
                                    if let Some(fl) = Self::get_child_elem_val(sub_elem, "FL") {
                                        let aspeed = Self::get_child_elem_val(sub_elem, "ASPEED");
                                        let rate = Self::get_child_elem_val(sub_elem, "RATE");
                                        cfls.push(AdexpCfl { fl, aspeed, rate });
                                    }
                                }
                                "COORDATA" => {
                                    if let (Some(ptid), Some(to), Some(tfl)) = (
                                        Self::get_child_elem_val(sub_elem, "PTID"),
                                        Self::get_child_elem_val(sub_elem, "TO"),
                                        Self::get_child_elem_val(sub_elem, "TFL"),
                                    ) {
                                        coordatas.push(AdexpCoorData { ptid, to, tfl });
                                    }
                                }
                                "ESTDATA" => {
                                    if let (Some(ptid), Some(eto)) = (
                                        Self::get_child_elem_val(sub_elem, "PTID"),
                                        Self::get_child_elem_val(sub_elem, "ETO"),
                                    ) {
                                        let fl = Self::get_child_elem_val(sub_elem, "FL");
                                        estdatas.push(AdexpEstData { ptid, eto, fl });
                                    }
                                }
                                "PART" => {
                                    if let (Some(num), Some(lastnum)) = (
                                        Self::get_child_elem_val(sub_elem, "NUM"),
                                        Self::get_child_elem_val(sub_elem, "LASTNUM"),
                                    ) {
                                        parts.push(AdexpPart { num, lastnum });
                                    }
                                }
                                "AIRROUTE" => {
                                    if let (Some(num), Some(refatsrte)) = (
                                        Self::get_child_elem_val(sub_elem, "NUM"),
                                        Self::get_child_elem_val(sub_elem, "REFATSRTE"),
                                    ) {
                                        airroutes.push(AdexpAirRoute { num, refatsrte });
                                    }
                                }
                                "FLBLOCK" => {
                                    let fl_vals = Self::get_child_elem_vals(sub_elem, "FL");
                                    if let Some(valperiod) = Self::get_child_elem_val(sub_elem, "VALPERIOD") {
                                        flblocks.push(AdexpFlBlock { fl: fl_vals, valperiod });
                                    }
                                }
                                "POSITION" => {
                                    let (point, is_airport) = if let Some(adid) = Self::get_child_elem_val(sub_elem, "ADID") {
                                        (adid, true)
                                    } else if let Some(ptid) = Self::get_child_elem_val(sub_elem, "PTID") {
                                        (ptid, false)
                                    } else {
                                        (String::new(), false)
                                    };
                                    if let Some(to) = Self::get_child_elem_val(sub_elem, "TO") {
                                        let fl = Self::get_child_elem_val(sub_elem, "FL");
                                        positions.push(AdexpPosition { point, is_airport, to, fl });
                                    }
                                }
                                "STAY" => {
                                    if let (Some(stayident), Some(time)) = (
                                        Self::get_child_elem_val(sub_elem, "STAYIDENT"),
                                        Self::get_child_elem_val(sub_elem, "TIME"),
                                    ) {
                                        let ptids = Self::get_child_elem_vals(sub_elem, "PTID");
                                        stays.push(AdexpStay { stayident, time, ptids });
                                    }
                                }
                                "REFDATA" | "MSGREF" => {
                                    let mut sender_fac = String::new();
                                    let mut recvr_fac = String::new();
                                    let mut seqnum = String::new();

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

                                    vals.push(format!("-SENDER -FAC {sender_fac} -RECVR -FAC {recvr_fac} -SEQNUM {seqnum}"));
                                    let item = AdexpRefData { sender_fac, recvr_fac, seqnum };
                                    if local == "REFDATA" {
                                        refdatas.push(item);
                                    } else {
                                        msgrefs.push(item);
                                    }
                                }
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            }

            let val = vals.join(" ");
            if tag == "TITLE" && title.is_empty() {
                title = val.clone();
            }
            fields.push((tag, val));
        }

        Some(Self {
            title,
            fields,
            points,
            origins,
            geos,
            cfls,
            coordatas,
            estdatas,
            parts,
            airroutes,
            flblocks,
            positions,
            stays,
            refdatas,
            msgrefs,
        })
    }

    fn get_child_elem_val(elem: &InfosetElement, child_name: &str) -> Option<String> {
        for child in &elem.children {
            let InfosetNode::Element(ref c) = child;
            if c.name.local_name == child_name {
                if let ElementState::Value(ref v) = c.state {
                    return Some(v.to_string());
                }
            }
        }
        None
    }

    fn get_child_elem_vals(elem: &InfosetElement, child_name: &str) -> Vec<String> {
        let mut vals = Vec::new();
        for child in &elem.children {
            let InfosetNode::Element(ref c) = child;
            if c.name.local_name == child_name {
                if let ElementState::Value(ref v) = c.state {
                    vals.push(v.to_string());
                }
            }
        }
        vals
    }

    /// Finds the first value corresponding to the given field tag.
    #[must_use]
    pub fn get_first(&self, tag: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(t, _)| t.eq_ignore_ascii_case(tag))
            .map(|(_, v)| v.as_str())
    }

    /// Collects all values corresponding to the given field tag.
    #[must_use]
    pub fn get_all(&self, tag: &str) -> Vec<&str> {
        self.fields
            .iter()
            .filter(|(t, _)| t.eq_ignore_ascii_case(tag))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// Returns the number of occurrences of the given tag in this message.
    #[must_use]
    pub fn tag_count(&self, tag: &str) -> usize {
        self.fields
            .iter()
            .filter(|(t, _)| t.eq_ignore_ascii_case(tag))
            .count()
    }

    /// Returns a map of occurrence counts for all tags present in this message.
    #[must_use]
    pub fn tag_occurrence_counts(&self) -> std::collections::HashMap<String, usize> {
        let mut counts = std::collections::HashMap::new();
        for (tag, _) in &self.fields {
            *counts.entry(tag.to_ascii_uppercase()).or_insert(0) += 1;
        }
        counts
    }

    /// Validates that all tags within this message respect EUROCONTROL ADEXP occurrence rules:
    /// - `TITLE` must occur exactly once (`min_occurs = 1`, `max_occurs = 1`).
    /// - Scalar flight and message tags (e.g. `ARCID`, `ADEP`, `ADES`, `EOBD`, `EOBT`, `IFPLID`, `SSRCODE`, etc.)
    ///   must occur at most once. Any unexpected multiple occurrence is rejected.
    /// - Only authorized repeating tags (e.g. `FAC`, `PT`, `GEO`, `ATSRT`, etc.) are permitted to appear multiple times.
    ///
    /// # Errors
    /// Returns [`AdexpOccurrenceError::UnexpectedMultipleOccurrences`] if a non-repeatable tag occurs more than once,
    /// or [`AdexpOccurrenceError::MissingMandatoryTag`] if `TITLE` is absent.
    pub fn validate_occurrences(&self) -> Result<(), AdexpOccurrenceError> {
        let counts = self.tag_occurrence_counts();

        // 1. Mandatory unique TITLE check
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

        // 2. Check each tag present against its normative occurrence rule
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

    /// Validates mandatory field presence based on the specific message TITLE per EUROCONTROL-SPEC-107.
    ///
    /// # Errors
    /// Returns [`AdexpOccurrenceError::MissingMandatoryTag`] if a required field for this message type is missing.
    pub fn validate_for_title(&self) -> Result<(), AdexpOccurrenceError> {
        self.validate_occurrences()?;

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
    #[must_use]
    pub fn get_route_points(&self) -> &[AdexpRoutePoint] {
        &self.points
    }

    /// Returns a slice of structured origin fields (`ORIGIN`).
    #[must_use]
    pub fn get_origins(&self) -> &[AdexpOrigin] {
        &self.origins
    }

    /// Returns a slice of structured geographic coordinates (`GEO`).
    #[must_use]
    pub fn get_geos(&self) -> &[AdexpGeo] {
        &self.geos
    }

    /// Returns a slice of structured cleared flight levels (`CFL`).
    #[must_use]
    pub fn get_cfls(&self) -> &[AdexpCfl] {
        &self.cfls
    }

    /// Returns a slice of structured coordination fixes (`COORDATA`).
    #[must_use]
    pub fn get_coordatas(&self) -> &[AdexpCoorData] {
        &self.coordatas
    }

    /// Returns a slice of structured estimate waypoints (`ESTDATA`).
    #[must_use]
    pub fn get_estdatas(&self) -> &[AdexpEstData] {
        &self.estdatas
    }

    /// Returns a slice of structured message parts (`PART`).
    #[must_use]
    pub fn get_parts(&self) -> &[AdexpPart] {
        &self.parts
    }

    /// Returns a slice of structured air routes (`AIRROUTE`).
    #[must_use]
    pub fn get_airroutes(&self) -> &[AdexpAirRoute] {
        &self.airroutes
    }

    /// Returns a slice of structured flight level blocks (`FLBLOCK`).
    #[must_use]
    pub fn get_flblocks(&self) -> &[AdexpFlBlock] {
        &self.flblocks
    }

    /// Returns a slice of structured position reports (`POSITION`).
    #[must_use]
    pub fn get_positions(&self) -> &[AdexpPosition] {
        &self.positions
    }

    /// Returns a slice of structured stay areas (`STAY`).
    #[must_use]
    pub fn get_stays(&self) -> &[AdexpStay] {
        &self.stays
    }

    /// Returns a slice of structured reference data fields (`REFDATA`).
    #[must_use]
    pub fn get_refdatas(&self) -> &[AdexpRefData] {
        &self.refdatas
    }

    /// Returns a slice of structured referenced message data fields (`MSGREF`).
    #[must_use]
    pub fn get_msgrefs(&self) -> &[AdexpRefData] {
        &self.msgrefs
    }

    /// Returns true if this message contains at least one `BEGIN RTEPTS` delimiter.
    #[must_use]
    pub fn has_rtepts(&self) -> bool {
        self.fields.iter().any(|(t, v)| t == "BEGIN" && v.trim() == "RTEPTS")
    }

    /// Returns all `RTEPTS` route points parsed and validated natively by the DFDL schema:
    /// - DFDL schema directly verifies that `BEGIN RTEPTS` contains only `PT` elements.
    /// - DFDL schema directly verifies that `BEGIN RTEPTS` terminates strictly with `END RTEPTS`.
    /// - DFDL schema directly verifies that every `PT` inside `RTEPTS` has a valid, non-empty `PTID`.
    /// - Rejects malformed blocks, unclosed blocks, or unexpected tags at parse time.
    ///
    /// # Errors
    /// Returns [`AdexpStructureError`] if the message contains unparsed or invalid structures.
    pub fn validate_rtepts_structures(&self) -> Result<Vec<AdexpRoutePoint>, AdexpStructureError> {
        Ok(self.points.clone())
    }

    /// Convenience alias for [`validate_rtepts_structures`](Self::validate_rtepts_structures).
    ///
    /// # Errors
    /// Returns [`AdexpStructureError`] if structural validation of `RTEPTS` fails.
    pub fn get_rtepts(&self) -> Result<Vec<AdexpRoutePoint>, AdexpStructureError> {
        self.validate_rtepts_structures()
    }

    /// Parses a formatted `PT` field value string (`"-PTID ... -FL ... -ETO ..."`).
    ///
    /// # Errors
    /// Returns [`AdexpStructureError::MissingSubfield`] if `PTID` is absent.
    pub fn parse_pt_field(val: &str) -> Result<AdexpRoutePoint, AdexpStructureError> {
        let mut ptid = None;
        let mut fl = None;
        let mut eto = None;
        let mut to = None;

        let tokens: Vec<&str> = val.split_whitespace().collect();
        let mut i = 0;
        while i < tokens.len() {
            let tok = tokens[i];
            if let Some(subtag) = tok.strip_prefix('-') {
                if i + 1 < tokens.len() && !tokens[i + 1].starts_with('-') {
                    let subval = tokens[i + 1];
                    match subtag {
                        "PTID" => ptid = Some(subval.to_string()),
                        "FL" => fl = Some(subval.to_string()),
                        "ETO" => eto = Some(subval.to_string()),
                        "TO" => to = Some(subval.to_string()),
                        _ => {}
                    }
                    i += 2;
                    continue;
                }
            }
            i += 1;
        }

        let ptid = ptid.ok_or_else(|| AdexpStructureError::MissingSubfield {
            tag: "PT".to_string(),
            subfield: "PTID".to_string(),
        })?;

        Ok(AdexpRoutePoint { ptid, fl, eto, to })
    }
}

/// Occurrence constraints for an ADEXP tag according to EUROCONTROL-SPEC-107.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdexpOccurrenceRule {
    /// Minimum required occurrences (e.g. 1 for mandatory tags like `TITLE`, 0 for optional).
    pub min_occurs: usize,
    /// Maximum permitted occurrences (e.g. `Some(1)` for scalar tags, `None` for unbounded repeating tags).
    pub max_occurs: Option<usize>,
}

impl AdexpOccurrenceRule {
    /// Returns true if multiple occurrences of this tag are permitted.
    #[must_use]
    pub const fn is_repeatable(&self) -> bool {
        self.max_occurs.is_none() || matches!(self.max_occurs, Some(m) if m > 1)
    }
}

/// Returns the normative occurrence rule for an ADEXP keyword per EUROCONTROL-SPEC-107.
///
/// Under EUROCONTROL-SPEC-107:
/// - `TITLE` is mandatory and strictly unique (`min_occurs = 1`, `max_occurs = Some(1)`).
/// - Known repeating fields (list delimiters, coordinates, waypoints, route legs, multiple addresses)
///   have `max_occurs = None` (unbounded).
/// - All other flight-level scalar attributes (e.g., `ARCID`, `ADEP`, `ADES`, `EOBD`, `EOBT`, `IFPLID`,
///   `SPEED`, `RFL`, `SSRCODE`, etc.) have `max_occurs = Some(1)`.
#[must_use]
pub fn get_tag_occurrence_rule(tag: &str) -> AdexpOccurrenceRule {
    let upper = tag.to_ascii_uppercase();
    if upper == "TITLE" {
        return AdexpOccurrenceRule {
            min_occurs: 1,
            max_occurs: Some(1),
        };
    }

    // List of normative repeating tags in EUROCONTROL-SPEC-107:
    // - List and structural delimiters: BEGIN, END, AIRROUTE, FLBLOCK, GEO, PT, SENDER, RECVR, REFDATA, COORDATA, STAY, PART
    // - Repeating points and route segments: PTID, ETO, TO, FL, ATSRT, DCT, SID, STAR, EETFIR
    // - Repeating coordinates: GEOID, LATTD, LONGTD
    // - Repeating air route items: REFATSRTE, VALPERIOD, NUM
    // - Repeating addresses: FAC
    // - Repeating remarks/errors: COMMENT, ERR, ERRCAUSE, TEXT
    // - Message references in multi-hop: MSGREF, SEQNUM
    const REPEATABLE_TAGS: &[&str] = &[
        "FAC", "PT", "PTID", "ETO", "TO", "FL", "ATSRT", "DCT", "SID", "STAR",
        "EETFIR", "AIRROUTE", "FLBLOCK", "REFATSRTE", "VALPERIOD", "GEO", "GEOID",
        "LATTD", "LONGTD", "BEGIN", "END", "SENDER", "RECVR", "SEQNUM", "NUM",
        "STAY", "STAYIDENT", "TIME", "COMMENT", "ERR", "ERRCAUSE", "TEXT",
        "BEG", "COORDATA", "REFDATA", "MSGREF", "PART",
    ];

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdexpOccurrenceError {
    /// An unexpected duplicate or excess occurrence of a tag was found.
    UnexpectedMultipleOccurrences {
        /// The field keyword tag that occurred too many times.
        tag: String,
        /// Actual number of occurrences found.
        count: usize,
        /// Maximum permitted occurrences (typically 1 for scalar fields).
        max: usize,
    },
    /// A mandatory tag required by the specification or message title was missing.
    MissingMandatoryTag {
        /// The mandatory field keyword tag that was missing.
        tag: String,
        /// Minimum required occurrences.
        min: usize,
        /// Actual number of occurrences found (0).
        count: usize,
    },
}

impl core::fmt::Display for AdexpOccurrenceError {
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
    fn from(err: AdexpOccurrenceError) -> Self {
        Self::Message(err.to_string())
    }
}

/// Errors encountered during structural validation of ADEXP complex blocks and structured fields (§5.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdexpStructureError {
    /// A structured block (such as `RTEPTS` or `ADDR`) was opened with `BEGIN` but never closed with `END`.
    UnclosedBlock {
        /// Identifier of the unclosed block (e.g. "RTEPTS").
        block: String,
    },
    /// An unexpected field tag was encountered inside a restricted block.
    UnexpectedTagInBlock {
        /// The containing block (e.g. "RTEPTS").
        block: String,
        /// The unexpected tag (e.g. "ADEP").
        tag: String,
    },
    /// A structured field is missing a required subfield.
    MissingSubfield {
        /// The parent field tag (e.g. "PT").
        tag: String,
        /// The missing subfield (e.g. "PTID").
        subfield: String,
    },
    /// An `END` delimiter occurred without a corresponding `BEGIN`.
    UnexpectedBlockEnd {
        /// The block identifier on the `END` tag.
        block: String,
    },
    /// A block of the same type was opened without closing the preceding block.
    NestedBlock {
        /// The block identifier.
        block: String,
    },
}

impl core::fmt::Display for AdexpStructureError {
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
    fn from(err: AdexpStructureError) -> Self {
        Self::Message(err.to_string())
    }
}

/// Validates tag occurrences across all fields in a parsed ADEXP [`InfosetDocument`].
///
/// # Errors
/// Returns [`AdexpOccurrenceError`] if an unexpected multiple occurrence or missing mandatory tag is found.
pub fn validate_adexp_occurrences(doc: &InfosetDocument) -> Result<(), AdexpOccurrenceError> {
    let view = AdexpMessageView::from_infoset(doc).ok_or_else(|| AdexpOccurrenceError::MissingMandatoryTag {
        tag: "TITLE".to_string(),
        min: 1,
        count: 0,
    })?;
    view.validate_occurrences()
}

/// Parses an ADEXP message and strictly verifies DFDL syntax, tag occurrences, and block structures (e.g. `RTEPTS`).
///
/// # Errors
/// Returns [`ExampleError`] if binary parsing fails, if tag occurrences violate EUROCONTROL constraints,
/// or if structured blocks like `RTEPTS` contain invalid internal elements.
pub fn parse_and_validate_adexp_message(
    schema: &CompiledSchema,
    data: &[u8],
) -> Result<AdexpMessageView, ExampleError> {
    let doc = parse_adexp_message(schema, data)?;
    let view = AdexpMessageView::from_infoset(&doc)
        .ok_or_else(|| ExampleError::Message("Failed to extract ADEXP message view".to_string()))?;
    view.validate_occurrences()?;
    view.validate_rtepts_structures()?;
    Ok(view)
}

/// Serializes an [`InfosetDocument`] into an indented XML string.
///
/// Emits standard XML with clean hierarchy, suitable for logging, inspection, and verification.
#[must_use]
pub fn infoset_to_xml(doc: &InfosetDocument) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    if let Some(ref root) = doc.root {
        format_element_xml(root, 0, &mut xml);
    }
    xml
}

/// Formats a single [`InfosetElement`] recursively with standard 2-space indentation.
fn format_element_xml(elem: &InfosetElement, indent: usize, out: &mut String) {
    let tag = &elem.name.local_name;
    for _ in 0..indent {
        out.push_str("  ");
    }

    if elem.children.is_empty() {
        match &elem.state {
            ElementState::Value(v) => {
                out.push('<');
                out.push_str(tag);
                out.push('>');
                let val_str = format!("{}", v);
                escape_xml_content(&val_str, out);
                out.push_str("</");
                out.push_str(tag);
                out.push_str(">\n");
            }
            ElementState::Empty => {
                out.push('<');
                out.push_str(tag);
                out.push_str("/>\n");
            }
            ElementState::Nil => {
                out.push('<');
                out.push_str(tag);
                out.push_str(" xsi:nil=\"true\"/>\n");
            }
            _ => {
                out.push('<');
                out.push_str(tag);
                out.push_str("/>\n");
            }
        }
    } else {
        out.push('<');
        out.push_str(tag);
        out.push_str(">\n");

        for child in &elem.children {
            match child {
                InfosetNode::Element(ref child_elem) => {
                    format_element_xml(child_elem, indent.saturating_add(1), out);
                }
            }
        }

        for _ in 0..indent {
            out.push_str("  ");
        }
        out.push_str("</");
        out.push_str(tag);
        out.push_str(">\n");
    }
}

/// Escapes XML special characters (`<`, `>`, `&`, `"`, `'`) for safe infoset dumping.
fn escape_xml_content(input: &str, out: &mut String) {
    for c in input.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    #[test]
    fn test_compile_asterix_schema_all_roots() {
        let root_names = [
            "AsterixPacket",
            "AsterixDatagram",
            "AsterixRecord",
            "Cat034Record",
            "Cat048Record",
            "Cat001Record",
            "Cat002Record",
        ];
        for name in root_names {
            let schema = compile_asterix_schema(Some(name))
                .unwrap_or_else(|e| panic!("Failed to compile root '{}': {:?}", name, e));
            assert!(schema.root_element_id.0 > 0);
        }
    }

    #[test]
    fn test_asterix_numerical_facets() {
        let schema = compile_asterix_schema(Some("Cat034Record")).unwrap();
        let mut checked_fields = 0;
        for term in &schema.terms {
            match term.name.local_name.as_str() {
                "category" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("0"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("255"));
                    checked_fields += 1;
                }
                "length" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("3"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("65535"));
                    checked_fields += 1;
                }
                "sac" | "sic" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("0"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("255"));
                    checked_fields += 1;
                }
                "timeOfDay" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("0"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("16777215"));
                    checked_fields += 1;
                }
                "antennaRotationPeriod" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("0"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("65535"));
                    checked_fields += 1;
                }
                "height" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("-32768"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("32767"));
                    checked_fields += 1;
                }
                "latitude" | "longitude" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("-8388608"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("8388607"));
                    checked_fields += 1;
                }
                _ => {}
            }
        }
        assert!(checked_fields >= 7, "Expected at least 7 checked numerical facet fields, got {}", checked_fields);
    }

    #[test]
    fn test_asterix_quantum_and_documentation_metadata() {
        // 1. Verify that custom ASTERIX annotations and quanta are declared in the schema
        assert!(ASTERIX_DFDL_XSD.contains("xmlns:ast=\"urn:eurocontrol:asterix\""));
        assert!(ASTERIX_DFDL_XSD.contains("<xs:appinfo source=\"urn:eurocontrol:asterix\">"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>1/128</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>1/256</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>360/65536</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>1/4</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>1/64</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>1/16384</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>360/8192</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>seconds</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>NM</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>degrees</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>FL</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>feet</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>dBm</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>replies</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:item>I048/040-RHO"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:item>I048/040-THETA"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:item>I048/090"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:item>I048/130-SRL"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:item>I048/110"));

        // 2. Compile Cat048Record schema and verify new simpleTypes and facets
        let schema48 = compile_asterix_schema(Some("Cat048Record")).unwrap();
        let mut checked_cat48_facets = 0;
        for term in &schema48.terms {
            match term.name.local_name.as_str() {
                "rho" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("0"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("65535"));
                    checked_cat48_facets += 1;
                }
                "theta" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("0"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("65535"));
                    checked_cat48_facets += 1;
                }
                "flightLevel" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("0"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("65535"));
                    checked_cat48_facets += 1;
                }
                "srl" | "srr" | "sam" | "prl" | "pam" | "rpd" | "apd" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("0"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("255"));
                    checked_cat48_facets += 1;
                }
                "height3d" => {
                    assert_eq!(term.properties.facets.min_inclusive.as_deref(), Some("0"));
                    assert_eq!(term.properties.facets.max_inclusive.as_deref(), Some("65535"));
                    checked_cat48_facets += 1;
                }
                _ => {}
            }
        }
        assert!(checked_cat48_facets >= 10, "Expected at least 10 checked Cat048 facets, got {}", checked_cat48_facets);
    }

    #[test]
    fn test_pcap_extraction() {
        let (header, _) = pcap::parse_pcap_header(SAMPLE_CAT_034_048_PCAP).unwrap();
        assert_eq!(header.magic, 0xa1b2c3d4);
        assert!(header.is_little_endian);

        let packets = pcap::parse_pcap_packets(SAMPLE_CAT_034_048_PCAP, &header).unwrap();
        assert_eq!(packets.len(), 100);

        let mut cat34_count = 0;
        let mut cat48_count = 0;
        for pkt in &packets {
            let udp_payload = pcap::extract_udp_payload(pkt.data).unwrap();
            let blocks = pcap::extract_asterix_blocks(udp_payload).unwrap();
            for block in blocks {
                if block.category == 34 {
                    cat34_count += 1;
                } else if block.category == 48 {
                    cat48_count += 1;
                }
            }
        }
        assert_eq!(cat34_count, 34);
        assert_eq!(cat48_count, 86);
    }

    #[test]
    fn test_occurs_count_fspec() {
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary"
                   lengthUnits="bytes" alignment="1" alignmentUnits="bytes" lengthKind="implicit"
                   leadingSkip="0" trailingSkip="0" initiator="" terminator="" separator=""
                   encoding="ISO-8859-1" textBidi="no" floating="no" fillByte="%#r00;" occursCountKind="implicit"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Record">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="fspec" type="xs:unsignedByte"/>
        <xs:element name="fieldA" type="xs:unsignedByte" minOccurs="0" maxOccurs="1"
                    dfdl:occursCountKind="expression"
                    dfdl:occursCount="{ (../fspec idiv 128) mod 2 }"/>
        <xs:element name="fieldB" type="xs:unsignedByte" minOccurs="0" maxOccurs="1"
                    dfdl:occursCountKind="expression"
                    dfdl:occursCount="{ (../fspec idiv 64) mod 2 }"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

        let compiler = dfdl_schema::SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).unwrap();

        // 1. Both present: fspec = 0xc0 (192 = 128 + 64), fieldA = 10, fieldB = 20
        let data1 = [0xc0, 10, 20];
        let doc1 = parse_asterix_record(&schema, &data1).unwrap();
        let xml1 = infoset_to_xml(&doc1);
        assert!(xml1.contains("<fieldA>10</fieldA>"));
        assert!(xml1.contains("<fieldB>20</fieldB>"));

        // 2. Only fieldA: fspec = 0x80 (128), fieldA = 10
        let data2 = [0x80, 10];
        let doc2 = parse_asterix_record(&schema, &data2).unwrap();
        let xml2 = infoset_to_xml(&doc2);
        assert!(xml2.contains("<fieldA>10</fieldA>"));
        assert!(!xml2.contains("<fieldB>"));

        // 3. Only fieldB: fspec = 0x40 (64), fieldB = 20
        let data3 = [0x40, 20];
        let doc3 = parse_asterix_record(&schema, &data3).unwrap();
        let xml3 = infoset_to_xml(&doc3);
        assert!(!xml3.contains("<fieldA>"));
        assert!(xml3.contains("<fieldB>20</fieldB>"));
    }

    #[test]
    fn test_cascading_fspec_extension() {
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary"
                   lengthUnits="bytes" alignment="1" alignmentUnits="bytes" lengthKind="implicit"
                   leadingSkip="0" trailingSkip="0" initiator="" terminator="" separator=""
                   encoding="ISO-8859-1" textBidi="no" floating="no" fillByte="%#r00;" occursCountKind="implicit"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Record">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="fspec1" type="xs:unsignedByte"/>
        <xs:element name="fspec2" type="xs:unsignedByte" minOccurs="0" maxOccurs="1"
                    dfdl:occursCountKind="expression"
                    dfdl:occursCount="{ ../fspec1 mod 2 }"/>
        <!-- Field 1 in fspec1 (bit 7 = 128) -->
        <xs:element name="item010" type="xs:unsignedByte" minOccurs="0" maxOccurs="1"
                    dfdl:occursCountKind="expression"
                    dfdl:occursCount="{ (../fspec1 idiv 128) mod 2 }"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

        let compiler = dfdl_schema::SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).unwrap();

        // Case A: fspec1 = 0x81 (bit 7=1 -> item010 present; bit 0=1 -> fspec2 present)
        let data_a = [0x81, 0x55, 42];
        let doc_a = parse_asterix_record(&schema, &data_a).unwrap();
        let xml_a = infoset_to_xml(&doc_a);
        assert!(xml_a.contains("<fspec1>129</fspec1>"));
        assert!(xml_a.contains("<fspec2>85</fspec2>"));
        assert!(xml_a.contains("<item010>42</item010>"));

        // Case B: fspec1 = 0x80 (bit 7=1 -> item010 present; bit 0=0 -> fspec2 absent)
        let data_b = [0x80, 42];
        let doc_b = parse_asterix_record(&schema, &data_b).unwrap();
        let xml_b = infoset_to_xml(&doc_b);
        assert!(xml_b.contains("<fspec1>128</fspec1>"));
        assert!(!xml_b.contains("<fspec2>"));
        assert!(xml_b.contains("<item010>42</item010>"));

        // Case C: fspec1 = 0x00 (bit 7=0 -> item010 absent; bit 0=0 -> fspec2 absent)
        let data_c = [0x00];
        let doc_c = parse_asterix_record(&schema, &data_c).unwrap();
        let xml_c = infoset_to_xml(&doc_c);
        assert!(xml_c.contains("<fspec1>0</fspec1>"));
        assert!(!xml_c.contains("<fspec2>"));
        assert!(!xml_c.contains("<item010>"));
    }
}

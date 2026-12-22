//! Compile-time DFDL calendar property syntax and timezone name validation.
//!
//! Lives in `dfdl_sir::common` so `dfdl-hir` can validate `dfdl:calendarLanguage`,
//! `dfdl:calendarTimeZone`, and `dfdl:binaryCalendarEpoch` without depending on
//! `dfdl-kernel` (and therefore without pulling `jiff` or `icu_*` into schema compilation).
//!
//! # Key Invariants
//!
//! - **Parity with `jiff`'s bundled TZDB**: [`IANA_TIMEZONE_NAMES`] and
//!   [`CLDR_DFDL_TZ_ALIASES`] are strictly sorted and guarded by a parity test in
//!   `dfdl-kernel::shared::calendar::tz` against `jiff::tz::TimeZoneDatabase::bundled()`.
//! - **Exact-case matching**: [`is_known_tz_name`] uses binary search on exact-case
//!   entries and excludes synthetic `"Etc/Unknown"`.
//! - **`#![no_std]` compatible**: zero `std`, `jiff`, or `icu_*` dependencies.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`calendarLanguage`, `calendarTimeZone`)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`binaryCalendarEpoch`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:dateTime` lexical space)

extern crate alloc;

use pest::Parser;

use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_infoset::iso_calendar::{days_in_month, is_valid_tz_hm_range};

/// Private Pest parser wrapper generated from `common/calendar_props.pest`.
///
/// Kept in a nested module with `#![allow(missing_docs)]` because `pest_derive`
/// generates the `Rule` enum and `Parser` trait implementation without docstrings.
mod pest_grammar {
    #![allow(missing_docs)]
    use pest_derive::Parser;

    /// Pest PEG parser compiled from `common/calendar_props.pest`.
    #[derive(Parser)]
    #[grammar = "common/calendar_props.pest"]
    pub(super) struct CalendarPropsPestParser;
}

use pest_grammar::{CalendarPropsPestParser, Rule};

/// Sorted exact-case IANA time zone identifiers matching `jiff`'s bundled TZDB.
///
/// Synthetic `"Etc/Unknown"` is excluded. Parity with `jiff` is verified by
/// `dfdl_kernel::shared::calendar::tz::tests::sir_iana_tz_table_matches_jiff_bundled_tzdb`.
pub const IANA_TIMEZONE_NAMES: &[&str] = &[
    "Africa/Abidjan",
    "Africa/Accra",
    "Africa/Addis_Ababa",
    "Africa/Algiers",
    "Africa/Asmara",
    "Africa/Asmera",
    "Africa/Bamako",
    "Africa/Bangui",
    "Africa/Banjul",
    "Africa/Bissau",
    "Africa/Blantyre",
    "Africa/Brazzaville",
    "Africa/Bujumbura",
    "Africa/Cairo",
    "Africa/Casablanca",
    "Africa/Ceuta",
    "Africa/Conakry",
    "Africa/Dakar",
    "Africa/Dar_es_Salaam",
    "Africa/Djibouti",
    "Africa/Douala",
    "Africa/El_Aaiun",
    "Africa/Freetown",
    "Africa/Gaborone",
    "Africa/Harare",
    "Africa/Johannesburg",
    "Africa/Juba",
    "Africa/Kampala",
    "Africa/Khartoum",
    "Africa/Kigali",
    "Africa/Kinshasa",
    "Africa/Lagos",
    "Africa/Libreville",
    "Africa/Lome",
    "Africa/Luanda",
    "Africa/Lubumbashi",
    "Africa/Lusaka",
    "Africa/Malabo",
    "Africa/Maputo",
    "Africa/Maseru",
    "Africa/Mbabane",
    "Africa/Mogadishu",
    "Africa/Monrovia",
    "Africa/Nairobi",
    "Africa/Ndjamena",
    "Africa/Niamey",
    "Africa/Nouakchott",
    "Africa/Ouagadougou",
    "Africa/Porto-Novo",
    "Africa/Sao_Tome",
    "Africa/Timbuktu",
    "Africa/Tripoli",
    "Africa/Tunis",
    "Africa/Windhoek",
    "America/Adak",
    "America/Anchorage",
    "America/Anguilla",
    "America/Antigua",
    "America/Araguaina",
    "America/Argentina/Buenos_Aires",
    "America/Argentina/Catamarca",
    "America/Argentina/ComodRivadavia",
    "America/Argentina/Cordoba",
    "America/Argentina/Jujuy",
    "America/Argentina/La_Rioja",
    "America/Argentina/Mendoza",
    "America/Argentina/Rio_Gallegos",
    "America/Argentina/Salta",
    "America/Argentina/San_Juan",
    "America/Argentina/San_Luis",
    "America/Argentina/Tucuman",
    "America/Argentina/Ushuaia",
    "America/Aruba",
    "America/Asuncion",
    "America/Atikokan",
    "America/Atka",
    "America/Bahia",
    "America/Bahia_Banderas",
    "America/Barbados",
    "America/Belem",
    "America/Belize",
    "America/Blanc-Sablon",
    "America/Boa_Vista",
    "America/Bogota",
    "America/Boise",
    "America/Buenos_Aires",
    "America/Cambridge_Bay",
    "America/Campo_Grande",
    "America/Cancun",
    "America/Caracas",
    "America/Catamarca",
    "America/Cayenne",
    "America/Cayman",
    "America/Chicago",
    "America/Chihuahua",
    "America/Ciudad_Juarez",
    "America/Coral_Harbour",
    "America/Cordoba",
    "America/Costa_Rica",
    "America/Coyhaique",
    "America/Creston",
    "America/Cuiaba",
    "America/Curacao",
    "America/Danmarkshavn",
    "America/Dawson",
    "America/Dawson_Creek",
    "America/Denver",
    "America/Detroit",
    "America/Dominica",
    "America/Edmonton",
    "America/Eirunepe",
    "America/El_Salvador",
    "America/Ensenada",
    "America/Fort_Nelson",
    "America/Fort_Wayne",
    "America/Fortaleza",
    "America/Glace_Bay",
    "America/Godthab",
    "America/Goose_Bay",
    "America/Grand_Turk",
    "America/Grenada",
    "America/Guadeloupe",
    "America/Guatemala",
    "America/Guayaquil",
    "America/Guyana",
    "America/Halifax",
    "America/Havana",
    "America/Hermosillo",
    "America/Indiana/Indianapolis",
    "America/Indiana/Knox",
    "America/Indiana/Marengo",
    "America/Indiana/Petersburg",
    "America/Indiana/Tell_City",
    "America/Indiana/Vevay",
    "America/Indiana/Vincennes",
    "America/Indiana/Winamac",
    "America/Indianapolis",
    "America/Inuvik",
    "America/Iqaluit",
    "America/Jamaica",
    "America/Jujuy",
    "America/Juneau",
    "America/Kentucky/Louisville",
    "America/Kentucky/Monticello",
    "America/Knox_IN",
    "America/Kralendijk",
    "America/La_Paz",
    "America/Lima",
    "America/Los_Angeles",
    "America/Louisville",
    "America/Lower_Princes",
    "America/Maceio",
    "America/Managua",
    "America/Manaus",
    "America/Marigot",
    "America/Martinique",
    "America/Matamoros",
    "America/Mazatlan",
    "America/Mendoza",
    "America/Menominee",
    "America/Merida",
    "America/Metlakatla",
    "America/Mexico_City",
    "America/Miquelon",
    "America/Moncton",
    "America/Monterrey",
    "America/Montevideo",
    "America/Montreal",
    "America/Montserrat",
    "America/Nassau",
    "America/New_York",
    "America/Nipigon",
    "America/Nome",
    "America/Noronha",
    "America/North_Dakota/Beulah",
    "America/North_Dakota/Center",
    "America/North_Dakota/New_Salem",
    "America/Nuuk",
    "America/Ojinaga",
    "America/Panama",
    "America/Pangnirtung",
    "America/Paramaribo",
    "America/Phoenix",
    "America/Port-au-Prince",
    "America/Port_of_Spain",
    "America/Porto_Acre",
    "America/Porto_Velho",
    "America/Puerto_Rico",
    "America/Punta_Arenas",
    "America/Rainy_River",
    "America/Rankin_Inlet",
    "America/Recife",
    "America/Regina",
    "America/Resolute",
    "America/Rio_Branco",
    "America/Rosario",
    "America/Santa_Isabel",
    "America/Santarem",
    "America/Santiago",
    "America/Santo_Domingo",
    "America/Sao_Paulo",
    "America/Scoresbysund",
    "America/Shiprock",
    "America/Sitka",
    "America/St_Barthelemy",
    "America/St_Johns",
    "America/St_Kitts",
    "America/St_Lucia",
    "America/St_Thomas",
    "America/St_Vincent",
    "America/Swift_Current",
    "America/Tegucigalpa",
    "America/Thule",
    "America/Thunder_Bay",
    "America/Tijuana",
    "America/Toronto",
    "America/Tortola",
    "America/Vancouver",
    "America/Virgin",
    "America/Whitehorse",
    "America/Winnipeg",
    "America/Yakutat",
    "America/Yellowknife",
    "Antarctica/Casey",
    "Antarctica/Davis",
    "Antarctica/DumontDUrville",
    "Antarctica/Macquarie",
    "Antarctica/Mawson",
    "Antarctica/McMurdo",
    "Antarctica/Palmer",
    "Antarctica/Rothera",
    "Antarctica/South_Pole",
    "Antarctica/Syowa",
    "Antarctica/Troll",
    "Antarctica/Vostok",
    "Arctic/Longyearbyen",
    "Asia/Aden",
    "Asia/Almaty",
    "Asia/Amman",
    "Asia/Anadyr",
    "Asia/Aqtau",
    "Asia/Aqtobe",
    "Asia/Ashgabat",
    "Asia/Ashkhabad",
    "Asia/Atyrau",
    "Asia/Baghdad",
    "Asia/Bahrain",
    "Asia/Baku",
    "Asia/Bangkok",
    "Asia/Barnaul",
    "Asia/Beirut",
    "Asia/Bishkek",
    "Asia/Brunei",
    "Asia/Calcutta",
    "Asia/Chita",
    "Asia/Choibalsan",
    "Asia/Chongqing",
    "Asia/Chungking",
    "Asia/Colombo",
    "Asia/Dacca",
    "Asia/Damascus",
    "Asia/Dhaka",
    "Asia/Dili",
    "Asia/Dubai",
    "Asia/Dushanbe",
    "Asia/Famagusta",
    "Asia/Gaza",
    "Asia/Harbin",
    "Asia/Hebron",
    "Asia/Ho_Chi_Minh",
    "Asia/Hong_Kong",
    "Asia/Hovd",
    "Asia/Irkutsk",
    "Asia/Istanbul",
    "Asia/Jakarta",
    "Asia/Jayapura",
    "Asia/Jerusalem",
    "Asia/Kabul",
    "Asia/Kamchatka",
    "Asia/Karachi",
    "Asia/Kashgar",
    "Asia/Kathmandu",
    "Asia/Katmandu",
    "Asia/Khandyga",
    "Asia/Kolkata",
    "Asia/Krasnoyarsk",
    "Asia/Kuala_Lumpur",
    "Asia/Kuching",
    "Asia/Kuwait",
    "Asia/Macao",
    "Asia/Macau",
    "Asia/Magadan",
    "Asia/Makassar",
    "Asia/Manila",
    "Asia/Muscat",
    "Asia/Nicosia",
    "Asia/Novokuznetsk",
    "Asia/Novosibirsk",
    "Asia/Omsk",
    "Asia/Oral",
    "Asia/Phnom_Penh",
    "Asia/Pontianak",
    "Asia/Pyongyang",
    "Asia/Qatar",
    "Asia/Qostanay",
    "Asia/Qyzylorda",
    "Asia/Rangoon",
    "Asia/Riyadh",
    "Asia/Saigon",
    "Asia/Sakhalin",
    "Asia/Samarkand",
    "Asia/Seoul",
    "Asia/Shanghai",
    "Asia/Singapore",
    "Asia/Srednekolymsk",
    "Asia/Taipei",
    "Asia/Tashkent",
    "Asia/Tbilisi",
    "Asia/Tehran",
    "Asia/Tel_Aviv",
    "Asia/Thimbu",
    "Asia/Thimphu",
    "Asia/Tokyo",
    "Asia/Tomsk",
    "Asia/Ujung_Pandang",
    "Asia/Ulaanbaatar",
    "Asia/Ulan_Bator",
    "Asia/Urumqi",
    "Asia/Ust-Nera",
    "Asia/Vientiane",
    "Asia/Vladivostok",
    "Asia/Yakutsk",
    "Asia/Yangon",
    "Asia/Yekaterinburg",
    "Asia/Yerevan",
    "Atlantic/Azores",
    "Atlantic/Bermuda",
    "Atlantic/Canary",
    "Atlantic/Cape_Verde",
    "Atlantic/Faeroe",
    "Atlantic/Faroe",
    "Atlantic/Jan_Mayen",
    "Atlantic/Madeira",
    "Atlantic/Reykjavik",
    "Atlantic/South_Georgia",
    "Atlantic/St_Helena",
    "Atlantic/Stanley",
    "Australia/ACT",
    "Australia/Adelaide",
    "Australia/Brisbane",
    "Australia/Broken_Hill",
    "Australia/Canberra",
    "Australia/Currie",
    "Australia/Darwin",
    "Australia/Eucla",
    "Australia/Hobart",
    "Australia/LHI",
    "Australia/Lindeman",
    "Australia/Lord_Howe",
    "Australia/Melbourne",
    "Australia/NSW",
    "Australia/North",
    "Australia/Perth",
    "Australia/Queensland",
    "Australia/South",
    "Australia/Sydney",
    "Australia/Tasmania",
    "Australia/Victoria",
    "Australia/West",
    "Australia/Yancowinna",
    "Brazil/Acre",
    "Brazil/DeNoronha",
    "Brazil/East",
    "Brazil/West",
    "CET",
    "CST6CDT",
    "Canada/Atlantic",
    "Canada/Central",
    "Canada/Eastern",
    "Canada/Mountain",
    "Canada/Newfoundland",
    "Canada/Pacific",
    "Canada/Saskatchewan",
    "Canada/Yukon",
    "Chile/Continental",
    "Chile/EasterIsland",
    "Cuba",
    "EET",
    "EST",
    "EST5EDT",
    "Egypt",
    "Eire",
    "Etc/GMT",
    "Etc/GMT+0",
    "Etc/GMT+1",
    "Etc/GMT+10",
    "Etc/GMT+11",
    "Etc/GMT+12",
    "Etc/GMT+2",
    "Etc/GMT+3",
    "Etc/GMT+4",
    "Etc/GMT+5",
    "Etc/GMT+6",
    "Etc/GMT+7",
    "Etc/GMT+8",
    "Etc/GMT+9",
    "Etc/GMT-0",
    "Etc/GMT-1",
    "Etc/GMT-10",
    "Etc/GMT-11",
    "Etc/GMT-12",
    "Etc/GMT-13",
    "Etc/GMT-14",
    "Etc/GMT-2",
    "Etc/GMT-3",
    "Etc/GMT-4",
    "Etc/GMT-5",
    "Etc/GMT-6",
    "Etc/GMT-7",
    "Etc/GMT-8",
    "Etc/GMT-9",
    "Etc/GMT0",
    "Etc/Greenwich",
    "Etc/UCT",
    "Etc/UTC",
    "Etc/Universal",
    "Etc/Zulu",
    "Europe/Amsterdam",
    "Europe/Andorra",
    "Europe/Astrakhan",
    "Europe/Athens",
    "Europe/Belfast",
    "Europe/Belgrade",
    "Europe/Berlin",
    "Europe/Bratislava",
    "Europe/Brussels",
    "Europe/Bucharest",
    "Europe/Budapest",
    "Europe/Busingen",
    "Europe/Chisinau",
    "Europe/Copenhagen",
    "Europe/Dublin",
    "Europe/Gibraltar",
    "Europe/Guernsey",
    "Europe/Helsinki",
    "Europe/Isle_of_Man",
    "Europe/Istanbul",
    "Europe/Jersey",
    "Europe/Kaliningrad",
    "Europe/Kiev",
    "Europe/Kirov",
    "Europe/Kyiv",
    "Europe/Lisbon",
    "Europe/Ljubljana",
    "Europe/London",
    "Europe/Luxembourg",
    "Europe/Madrid",
    "Europe/Malta",
    "Europe/Mariehamn",
    "Europe/Minsk",
    "Europe/Monaco",
    "Europe/Moscow",
    "Europe/Nicosia",
    "Europe/Oslo",
    "Europe/Paris",
    "Europe/Podgorica",
    "Europe/Prague",
    "Europe/Riga",
    "Europe/Rome",
    "Europe/Samara",
    "Europe/San_Marino",
    "Europe/Sarajevo",
    "Europe/Saratov",
    "Europe/Simferopol",
    "Europe/Skopje",
    "Europe/Sofia",
    "Europe/Stockholm",
    "Europe/Tallinn",
    "Europe/Tirane",
    "Europe/Tiraspol",
    "Europe/Ulyanovsk",
    "Europe/Uzhgorod",
    "Europe/Vaduz",
    "Europe/Vatican",
    "Europe/Vienna",
    "Europe/Vilnius",
    "Europe/Volgograd",
    "Europe/Warsaw",
    "Europe/Zagreb",
    "Europe/Zaporozhye",
    "Europe/Zurich",
    "Factory",
    "GB",
    "GB-Eire",
    "GMT",
    "GMT+0",
    "GMT-0",
    "GMT0",
    "Greenwich",
    "HST",
    "Hongkong",
    "Iceland",
    "Indian/Antananarivo",
    "Indian/Chagos",
    "Indian/Christmas",
    "Indian/Cocos",
    "Indian/Comoro",
    "Indian/Kerguelen",
    "Indian/Mahe",
    "Indian/Maldives",
    "Indian/Mauritius",
    "Indian/Mayotte",
    "Indian/Reunion",
    "Iran",
    "Israel",
    "Jamaica",
    "Japan",
    "Kwajalein",
    "Libya",
    "MET",
    "MST",
    "MST7MDT",
    "Mexico/BajaNorte",
    "Mexico/BajaSur",
    "Mexico/General",
    "NZ",
    "NZ-CHAT",
    "Navajo",
    "PRC",
    "PST8PDT",
    "Pacific/Apia",
    "Pacific/Auckland",
    "Pacific/Bougainville",
    "Pacific/Chatham",
    "Pacific/Chuuk",
    "Pacific/Easter",
    "Pacific/Efate",
    "Pacific/Enderbury",
    "Pacific/Fakaofo",
    "Pacific/Fiji",
    "Pacific/Funafuti",
    "Pacific/Galapagos",
    "Pacific/Gambier",
    "Pacific/Guadalcanal",
    "Pacific/Guam",
    "Pacific/Honolulu",
    "Pacific/Johnston",
    "Pacific/Kanton",
    "Pacific/Kiritimati",
    "Pacific/Kosrae",
    "Pacific/Kwajalein",
    "Pacific/Majuro",
    "Pacific/Marquesas",
    "Pacific/Midway",
    "Pacific/Nauru",
    "Pacific/Niue",
    "Pacific/Norfolk",
    "Pacific/Noumea",
    "Pacific/Pago_Pago",
    "Pacific/Palau",
    "Pacific/Pitcairn",
    "Pacific/Pohnpei",
    "Pacific/Ponape",
    "Pacific/Port_Moresby",
    "Pacific/Rarotonga",
    "Pacific/Saipan",
    "Pacific/Samoa",
    "Pacific/Tahiti",
    "Pacific/Tarawa",
    "Pacific/Tongatapu",
    "Pacific/Truk",
    "Pacific/Wake",
    "Pacific/Wallis",
    "Pacific/Yap",
    "Poland",
    "Portugal",
    "ROC",
    "ROK",
    "Singapore",
    "Turkey",
    "UCT",
    "US/Alaska",
    "US/Aleutian",
    "US/Arizona",
    "US/Central",
    "US/East-Indiana",
    "US/Eastern",
    "US/Hawaii",
    "US/Indiana-Starke",
    "US/Michigan",
    "US/Mountain",
    "US/Pacific",
    "US/Samoa",
    "UTC",
    "Universal",
    "W-SU",
    "WET",
    "Zulu",
];

/// Sorted non-IANA CLDR/DFDL timezone aliases accepted alongside [`IANA_TIMEZONE_NAMES`].
///
/// Matches the exact alias arms in `dfdl_kernel::shared::calendar::tz::resolve_tz_name`.
pub const CLDR_DFDL_TZ_ALIASES: &[&str] = &[
    "AEDT",
    "AEST",
    "AKDT",
    "AKST",
    "BST",
    "CDT",
    "CEST",
    "CST",
    "CT",
    "Central Daylight Time",
    "Central Standard Time",
    "Central Time",
    "EDT",
    "ET",
    "Eastern Daylight Time",
    "Eastern Standard Time",
    "Eastern Time",
    "IST",
    "JST",
    "KST",
    "Los Angeles Time",
    "MDT",
    "MT",
    "Mountain Daylight Time",
    "Mountain Standard Time",
    "Mountain Time",
    "NZST",
    "PDT",
    "PST",
    "PT",
    "Pacific Daylight Time",
    "Pacific Standard Time",
    "Pacific Time",
    "uslax",
    "usnyc",
];

/// Returns `true` if `name` is `"Z"`, an exact-case IANA zone in [`IANA_TIMEZONE_NAMES`],
/// or a non-IANA alias in [`CLDR_DFDL_TZ_ALIASES`].
///
/// # Arguments
///
/// - `name`: Candidate timezone identifier (surrounding whitespace is not trimmed).
///
/// # Returns
///
/// `true` when recognized without querying `jiff`; `false` otherwise.
#[inline]
#[must_use]
pub fn is_known_tz_name(name: &str) -> bool {
    name == "Z"
        || IANA_TIMEZONE_NAMES.binary_search(&name).is_ok()
        || CLDR_DFDL_TZ_ALIASES.binary_search(&name).is_ok()
}

/// Validates BCP-47 calendar language syntax according to DFDL §13.11.
///
/// Accepts tags matching the regular grammar
/// `([A-Za-z]{1,8}([\-_][A-Za-z0-9]{1,8})*)` after trimming surrounding
/// whitespace. Both hyphen (`-`) and underscore (`_`) subtag delimiters are
/// permitted per DFDL's `calendarLanguage` property rules.
///
/// # Arguments
///
/// - `lang`: Raw `dfdl:calendarLanguage` schema property value (whitespace trimmed).
///
/// # Returns
///
/// `Ok(())` when the trimmed string has a 1..=8 ASCII-letter primary language
/// subtag and zero or more 1..=8 ASCII-alphanumeric secondary subtags.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if the tag is empty, contains
/// empty subtags (leading, trailing, or consecutive delimiters), exceeds 8 ASCII
/// characters in any subtag, or contains non-ASCII/non-alphanumeric characters.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
pub fn validate_calendar_language_syntax(lang: &str) -> DFDLResult<()> {
    // Strip leading/trailing whitespace before splitting into subtags.
    let trimmed = lang.trim();
    // DFDL allows both standard BCP-47 `-` and locale-style `_` separators.
    let mut parts = trimmed.split(['-', '_']);
    // First subtag (primary language) must be 1..=8 ASCII letters; subsequent
    // subtags may include ASCII digits (1..=8 chars) and cannot be empty.
    let valid = match parts.next() {
        Some(first)
            if (1..=8).contains(&first.len()) && first.bytes().all(|b| b.is_ascii_alphabetic()) =>
        {
            parts.all(|seg| {
                (1..=8).contains(&seg.len()) && seg.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        }
        _ => false,
    };
    // Emit a DFDL schema definition error on any syntactic mismatch.
    if !valid {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: dfdl:calendarLanguage property syntax error: '{}'",
                trimmed
            ),
        ));
    }
    Ok(())
}

/// Parses the syntactic form `hh:mm | hhmm | h[h]` without range-checking `(hh, mm)`.
///
/// Splits an unsigned numeric offset suffix into raw `(hours, minutes)` integers.
/// Bounds checking (for example rejecting `14:30` or `05:60`) is intentionally
/// deferred to the caller via `is_valid_tz_hm_range` so syntax validation and
/// semantic range checks stay decoupled.
///
/// # Arguments
///
/// - `rest`: Unsigned offset suffix after stripping any leading `+` or `-` sign.
///
/// # Returns
///
/// `Some((hours, minutes))` for `h:mm`, `hh:mm`, `hhmm`, `h`, or `hh`; `None`
/// if `rest` does not match one of those exact ASCII digit shapes (for example
/// 3-digit `123`, single-digit minutes `5:3`, or non-digits).
fn parse_tz_hm_spec_parts(rest: &str) -> Option<(i32, i32)> {
    // Colon-separated form: 1 or 2 hour digits followed by exactly 2 minute digits (`h:mm` or `hh:mm`).
    if let Some((h_str, m_str)) = rest.split_once(':') {
        if !(1..=2).contains(&h_str.len())
            || !h_str.bytes().all(|b| b.is_ascii_digit())
            || m_str.len() != 2
            || !m_str.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        Some((h_str.parse::<i32>().ok()?, m_str.parse::<i32>().ok()?))
    // Compact 4-digit form: `hhmm` (minutes are always the trailing 2 digits).
    } else if rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_digit()) {
        let h = rest.get(..2)?.parse::<i32>().ok()?;
        let m = rest.get(2..4)?.parse::<i32>().ok()?;
        Some((h, m))
    // Hour-only form: `h` or `hh`, implicitly `:00` minutes.
    } else if (1..=2).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_digit()) {
        Some((rest.parse::<i32>().ok()?, 0))
    // Reject 3-digit or other malformed lengths (`+123`, empty, etc.).
    } else {
        None
    }
}

/// Parses `hh:mm | hhmm | h[h]` and enforces valid DFDL/XSD timezone hour/minute bounds.
///
/// Combines `parse_tz_hm_spec_parts` with `is_valid_tz_hm_range` so only offsets
/// in `00:00..=13:59` or `14:00` succeed.
///
/// # Arguments
///
/// - `rest`: Unsigned offset suffix after stripping any leading `+` or `-` sign.
///
/// # Returns
///
/// `Some((hours, minutes))` when both syntax and DFDL/XSD bounds (`<= 14:00`,
/// minutes `0..=59`) are satisfied; `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[inline]
pub fn parse_tz_hm_spec(rest: &str) -> Option<(i32, i32)> {
    let (h, m) = parse_tz_hm_spec_parts(rest)?;
    if is_valid_tz_hm_range(h, m) {
        Some((h, m))
    } else {
        None
    }
}

/// Extracts signed `(hh, mm)` minutes from a Pest `xs_tz` inner token stream.
///
/// Expects the `xs_tz` branch `tz_sign ~ two_digits ~ ":" ~ two_digits` produced
/// by `calendar_props.pest`. The literal `"Z"` alternative has an empty inner
/// stream and is handled by the caller before invoking this helper.
///
/// # Arguments
///
/// - `inner`: Pest `Pair<'a, Rule>` iterator over the child tokens of `Rule::xs_tz`.
///
/// # Returns
///
/// `Some(signed_minutes)` in `[-840, +840]` east of UTC, or `None` if the token
/// sequence does not match `tz_sign ~ two_digits (~ two_digits)?` or violates
/// `is_valid_tz_hm_range`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn parse_pest_signed_hm<'a>(
    mut inner: impl Iterator<Item = pest::iterators::Pair<'a, Rule>>,
) -> Option<i32> {
    // First token must be the sign (`+` or `-`).
    let sign = match inner.next()?.as_str() {
        "+" => 1i32,
        "-" => -1i32,
        _ => return None,
    };
    // Second token must be a two-digit hour field.
    let hh_pair = inner.next()?;
    if hh_pair.as_rule() != Rule::two_digits {
        return None;
    }
    let hh = hh_pair.as_str().parse::<i32>().ok()?;
    // Third token is a two-digit minute field (or defaults to 0 if omitted).
    let mm = match inner.next() {
        Some(mp) if mp.as_rule() == Rule::two_digits => mp.as_str().parse::<i32>().ok()?,
        Some(_) => return None,
        None => 0,
    };
    // Enforce XSD `xs:dateTime` timezone range (`00:00..=13:59` or `14:00`).
    if !is_valid_tz_hm_range(hh, mm) {
        return None;
    }
    // Convert `(hh, mm)` into signed total minutes using saturating arithmetic.
    Some(sign.saturating_mul(hh.saturating_mul(60).saturating_add(mm)))
}

/// Validates `dfdl:calendarTimeZone` syntax without heap allocations (§13.11).
///
/// Accepts:
/// 1. Empty string (or whitespace-only), meaning no explicit timezone is forced.
/// 2. `Etc/GMT±h[h]` with hour in `0..=14`.
/// 3. `UTC`, `utc`, `GMT`, or `gmt` optionally followed by `±(hh:mm | hhmm | h[h])`.
/// 4. Bare numeric offsets `±(hh:mm | hhmm | h[h])` within `00:00..=13:59` or `14:00`.
/// 5. Literal `"Z"` (UTC).
/// 6. Any recognized IANA/Olson zone identifier or CLDR/DFDL timezone alias
///    listed in [`IANA_TIMEZONE_NAMES`] or [`CLDR_DFDL_TZ_ALIASES`].
///
/// # Arguments
///
/// - `tz`: Raw `dfdl:calendarTimeZone` property string from the schema.
///
/// # Returns
///
/// `Ok(())` if `tz` is empty or matches one of the valid DFDL timezone forms.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when `tz` is non-empty and fails
/// syntax, range, or IANA zone resolution checks.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub fn validate_calendar_time_zone(tz: &str) -> DFDLResult<()> {
    let trimmed = tz.trim();
    // An empty `calendarTimeZone` is valid in DFDL (indicates floating/unspecified zone).
    if trimmed.is_empty() {
        return Ok(());
    }
    // Lazily construct the schema definition error only on failure paths.
    let err = || {
        DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!("Schema Definition Error: Invalid calendarTimeZone '{}'", tz),
        )
    };

    // Ordered alternatives matching DFDL timezone property grammar:
    // 1. `Etc/GMT±h[h]` (only 0..=14 allowed; exact syntactic match must not fall back to IANA).
    if let Some(after) = trimmed.strip_prefix("Etc/GMT") {
        if let Some(h_str) = after.strip_prefix('+').or_else(|| after.strip_prefix('-')) {
            // Require 1..=2 digits so inputs like `Etc/GMT+005` are rejected immediately.
            if (1..=2).contains(&h_str.len()) && h_str.bytes().all(|b| b.is_ascii_digit()) {
                return if h_str.parse::<i32>().is_ok_and(|h| (0..=14).contains(&h)) {
                    Ok(())
                } else {
                    Err(err())
                };
            }
        }
    }

    // 2. `(UTC|utc|GMT|gmt)(±(hh:mm|hhmm|h[h]))?`
    if let Some(after) = trimmed
        .strip_prefix("UTC")
        .or_else(|| trimmed.strip_prefix("utc"))
        .or_else(|| trimmed.strip_prefix("GMT"))
        .or_else(|| trimmed.strip_prefix("gmt"))
    {
        // Bare `UTC`, `utc`, `GMT`, or `gmt` without an offset is valid.
        if after.is_empty() {
            return Ok(());
        }
        // Signed suffix after prefix; malformed suffixes like `UTCZ` fall through to error.
        if let Some(rest) = after.strip_prefix('+').or_else(|| after.strip_prefix('-')) {
            if let Some((h, m)) = parse_tz_hm_spec_parts(rest) {
                return if is_valid_tz_hm_range(h, m) {
                    Ok(())
                } else {
                    Err(err())
                };
            }
        }
    }

    // 3. Bare `±(hh:mm|hhmm|h[h])`
    if let Some(rest) = trimmed
        .strip_prefix('+')
        .or_else(|| trimmed.strip_prefix('-'))
    {
        if let Some((h, m)) = parse_tz_hm_spec_parts(rest) {
            return if is_valid_tz_hm_range(h, m) {
                Ok(())
            } else {
                Err(err())
            };
        }
    }

    // 4. `Z`
    if trimmed == "Z" {
        return Ok(());
    }

    // 5. Built-in IANA / Olson zone name
    // Pre-filter to allowed zone characters before querying the bundled TZDB.
    let is_iana_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b' '));
    if is_iana_chars && is_known_tz_name(trimmed) {
        return Ok(());
    }

    Err(err())
}

/// Validates ISO-8601 `xs:dateTime` syntax and calendar bounds for `dfdl:binaryCalendarEpoch` (§13.13).
///
/// Parses `s` using the Pest `xs_date_time` rule and then enforces semantic XSD 1.0
/// constraints that a context-free PEG grammar cannot express cleanly:
/// - Years with more than 4 digits cannot have a leading `'0'`.
/// - Year `0000` is prohibited by XSD 1.0.
/// - Days must lie within `1..=days_in_month(leap_y, month)` under the proleptic
///   Gregorian calendar (shifting negative XSD years by `+1` for leap calculation).
/// - Clock values must be `00:00:00..=23:59:59` (with arbitrary fractional digits)
///   or `24:00:00` with optional `.0*` zero-only fractional digits.
/// - Any signed timezone suffix must satisfy `00:00..=13:59` or `14:00`.
///
/// # Arguments
///
/// - `s`: Candidate `dfdl:binaryCalendarEpoch` lexical value (no outer whitespace trimming).
///
/// # Returns
///
/// `true` if `s` is a valid XSD 1.0 `xs:dateTime` epoch string; `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub fn is_valid_xs_date_time_epoch(s: &str) -> bool {
    // Bound Pest input length and call budget before parsing (`AUD-F09`).
    const MAX_PEST_INPUT_BYTES: usize = 65_536;
    const PEST_CALL_LIMIT: usize = 100_000;
    if s.len() > MAX_PEST_INPUT_BYTES {
        return false;
    }
    pest::set_call_limit(core::num::NonZeroUsize::new(PEST_CALL_LIMIT));
    // Parse against the strict Pest `xs_date_time` PEG rule (`SOI` to `EOI`).
    let Ok(mut pairs) = CalendarPropsPestParser::parse(Rule::xs_date_time, s) else {
        return false;
    };
    let Some(root) = pairs.next() else {
        return false;
    };
    // Collect optional sign, year, fixed 2-digit fields `[MM, DD, hh, mm, ss]`,
    // optional fractional second digits, and optional timezone pair.
    let mut is_neg = false;
    let mut year_str: Option<&str> = None;
    let mut two_digit_parts = [0u32; 5];
    let mut td_idx = 0usize;
    let mut frac: Option<&str> = None;
    let mut tz_pair = None;
    for part in root.into_inner() {
        match part.as_rule() {
            Rule::neg_sign => is_neg = true,
            Rule::year => year_str = Some(part.as_str()),
            Rule::two_digits => {
                // Store each two-digit capture sequentially into `[month, day, hour, minute, second]`.
                if let Some(slot) = two_digit_parts.get_mut(td_idx) {
                    let Ok(val) = part.as_str().parse::<u32>() else {
                        return false;
                    };
                    *slot = val;
                    td_idx = td_idx.saturating_add(1);
                } else {
                    return false;
                }
            }
            Rule::frac_digits => frac = Some(part.as_str()),
            Rule::xs_tz => tz_pair = Some(part),
            _ => {}
        }
    }
    let Some(y_s) = year_str else {
        return false;
    };
    // Reject missing date/time components and XSD-invalid leading zeros on 5+ digit years (e.g. `01970`).
    if td_idx != 5 || (y_s.len() > 4 && y_s.starts_with('0')) {
        return false;
    }
    let Ok(raw_y) = y_s.parse::<i64>() else {
        return false;
    };
    // Year 0000 is disallowed in XML Schema 1.0 `xs:dateTime`.
    if raw_y == 0 {
        return false;
    }
    let Some(year) = (if is_neg {
        raw_y.checked_neg()
    } else {
        Some(raw_y)
    }) else {
        return false;
    };
    let [month_u, day_u, hour, minute, second] = two_digit_parts;
    // Validate 1-based month (`1..=12`).
    let month = month_u as usize;
    if !(1..=12).contains(&month) {
        return false;
    }
    // XSD 1.0 omits year 0, so `-0001` corresponds to astronomical year `0` (leap)
    // and `-0004` corresponds to `-3` (non-leap) when computing `days_in_month`.
    let leap_y = if year < 0 {
        year.saturating_add(1)
    } else {
        year
    };
    let max_d = days_in_month(leap_y, month);
    // Validate 1-based day against the actual month length (accounting for leap Feb 29).
    let day = i64::from(day_u);
    if day < 1 || day > max_d {
        return false;
    }
    // Allow `00:00:00..=23:59:59` with any fractional seconds, or `24:00:00` with zero-only fraction.
    let valid_clock = (hour <= 23 && minute <= 59 && second <= 59)
        || (hour == 24
            && minute == 0
            && second == 0
            && frac.is_none_or(|f| f.bytes().all(|b| b == b'0')));
    if !valid_clock {
        return false;
    }
    // If a timezone was matched, literal `"Z"` has an empty inner iterator; `±HH:MM` must pass bounds.
    if let Some(tz_p) = tz_pair {
        let inner = tz_p.into_inner();
        if inner.peek().is_some() && parse_pest_signed_hm(inner).is_none() {
            return false;
        }
    }
    true
}

/// Unit tests for BCP-47 language syntax, `calendarTimeZone`, and `binaryCalendarEpoch`.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies `validate_calendar_language_syntax` and `validate_calendar_time_zone`
    /// across valid and invalid DFDL §13.11 property values.
    #[test]
    fn validates_bcp47_and_timezones() {
        // Valid BCP-47 tags: 1..=8 alpha primary, optional `-`/`_` + 1..=8 alphanumeric subtags.
        assert!(validate_calendar_language_syntax("en").is_ok());
        assert!(validate_calendar_language_syntax("en-US").is_ok());
        assert!(validate_calendar_language_syntax("en_US").is_ok());
        assert!(validate_calendar_language_syntax("zh-Hans-CN").is_ok());
        assert!(validate_calendar_language_syntax("de_DE").is_ok());
        assert!(validate_calendar_language_syntax("abcdefgh").is_ok());
        assert!(validate_calendar_language_syntax("a-12345678").is_ok());
        // Invalid BCP-47 tags: empty, digit-leading primary, over-long subtags, bad delimiters/chars.
        assert!(validate_calendar_language_syntax("").is_err());
        assert!(validate_calendar_language_syntax("   ").is_err());
        assert!(validate_calendar_language_syntax("1en").is_err());
        assert!(validate_calendar_language_syntax("toolongprimary").is_err());
        assert!(validate_calendar_language_syntax("en-").is_err());
        assert!(validate_calendar_language_syntax("-en").is_err());
        assert!(validate_calendar_language_syntax("en--US").is_err());
        assert!(validate_calendar_language_syntax("en-123456789").is_err());
        assert!(validate_calendar_language_syntax("en@US").is_err());

        // Valid `calendarTimeZone` values: empty, UTC/GMT variants, bare offsets, Etc/GMT, IANA zones.
        assert!(validate_calendar_time_zone("").is_ok());
        assert!(validate_calendar_time_zone("UTC").is_ok());
        assert!(validate_calendar_time_zone("utc").is_ok());
        assert!(validate_calendar_time_zone("GMT").is_ok());
        assert!(validate_calendar_time_zone("gmt").is_ok());
        assert!(validate_calendar_time_zone("Z").is_ok());
        assert!(validate_calendar_time_zone("UTC+05:30").is_ok());
        assert!(validate_calendar_time_zone("GMT-4").is_ok());
        assert!(validate_calendar_time_zone("UTC+0530").is_ok());
        assert!(validate_calendar_time_zone("+14:00").is_ok());
        assert!(validate_calendar_time_zone("-14:00").is_ok());
        assert!(validate_calendar_time_zone("+00:00").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT+0").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT+5").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT+14").is_ok());
        assert!(validate_calendar_time_zone("Etc/GMT-14").is_ok());
        assert!(validate_calendar_time_zone("GMT+05:30").is_ok());
        assert!(validate_calendar_time_zone("America/New_York").is_ok());
        assert!(validate_calendar_time_zone("Australia/Lord_Howe").is_ok());
        assert!(validate_calendar_time_zone("GMT0").is_ok());
        // Invalid `calendarTimeZone` values: bad combinations, out-of-range offsets, unknown zones.
        assert!(validate_calendar_time_zone("UTCZ").is_err());
        assert!(validate_calendar_time_zone("GMTZ").is_err());
        assert!(validate_calendar_time_zone("Etc/GMT+005").is_err());
        assert!(validate_calendar_time_zone("Etc/GMT+15").is_err());
        assert!(validate_calendar_time_zone("Etc/GMT-15").is_err());
        assert!(validate_calendar_time_zone("UTC+14:01").is_err());
        assert!(validate_calendar_time_zone("UTC+15:00").is_err());
        assert!(validate_calendar_time_zone("+05:60").is_err());
        assert!(validate_calendar_time_zone("+123").is_err());
        assert!(validate_calendar_time_zone("ZZ").is_err());
        assert!(validate_calendar_time_zone("GMT99").is_err());
        assert!(validate_calendar_time_zone("GMT+99:99").is_err());
        assert!(validate_calendar_time_zone("Invalid/Zone").is_err());
        assert!(validate_calendar_time_zone("UTC+5:3").is_err());
        assert!(validate_calendar_time_zone("+14:30").is_err());
    }

    /// Verifies compile-time `is_valid_xs_date_time_epoch` calendar and clock edge cases.
    #[test]
    fn validates_xs_date_time_epochs() {
        // Valid epochs: standard Unix epoch and leap-day `24:00:00.000` midnight with `+14:00`.
        assert!(is_valid_xs_date_time_epoch("1970-01-01T00:00:00Z"));
        assert!(is_valid_xs_date_time_epoch("2024-02-29T24:00:00.000+14:00"));
        // Invalid epochs: year 0000, non-leap Feb 29, `24:00:01` overflow, 5-digit leading zero.
        assert!(!is_valid_xs_date_time_epoch("0000-01-01T00:00:00"));
        assert!(!is_valid_xs_date_time_epoch("2023-02-29T00:00:00"));
        assert!(!is_valid_xs_date_time_epoch("2023-01-01T24:00:01"));
        assert!(!is_valid_xs_date_time_epoch("01970-01-01T00:00:00"));
    }
}

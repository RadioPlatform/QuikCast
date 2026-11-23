//! Immutable, bounded listener policy. No request-time file or network I/O.
use crate::{
    client::{NetworkSet, canonical_ip, parse_access_networks, parse_allow_networks},
    config::Config,
    error::Error,
};
use serde::{Deserialize, Serialize};
use std::{
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

pub(crate) const MAX_RULES: usize = 256;
pub(crate) const MAX_UA_RULE_BYTES: usize = 256;
const COUNTRY_CODES: &str = "AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS XK YE YT ZA ZM ZW";

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AccessPolicyConfig {
    pub ip_allow: Vec<String>,
    pub ip_allow_file: Option<PathBuf>,
    pub ip_deny: Vec<String>,
    pub ip_deny_file: Option<PathBuf>,
    pub user_agent_allow: Vec<String>,
    pub user_agent_deny: Vec<String>,
    pub countries_allow: Vec<String>,
    pub countries_deny: Vec<String>,
    /// Autonomous system numbers to admit or refuse. Uses `[access] asn_database`, or the bundled database.
    pub asns_allow: Vec<u32>,
    pub asns_deny: Vec<u32>,
    /// Most simultaneous listeners one address may hold; 0 means no limit.
    pub listeners_per_ip: usize,
}
impl AccessPolicyConfig {
    fn has_asn_rules(&self) -> bool {
        !self.asns_allow.is_empty() || !self.asns_deny.is_empty()
    }
    pub(crate) fn resolve(&mut self, parent: &std::path::Path) {
        for file in [&mut self.ip_allow_file, &mut self.ip_deny_file]
            .into_iter()
            .flatten()
        {
            *file = parent.join(&*file);
        }
    }
}
#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AccessConfig {
    pub geoip_database: Option<PathBuf>,
    /// MaxMind-format ASN database (for example GeoLite2-ASN) used by `asns_allow` and `asns_deny`.
    pub asn_database: Option<PathBuf>,
    /// A rules file in the Quikcast rules language, evaluated after these TOML rules.
    pub rules_file: Option<PathBuf>,
    /// Writable directory for the last good copy of each list loaded from a URL.
    pub rules_cache_dir: Option<PathBuf>,
    #[serde(flatten)]
    pub policy: AccessPolicyConfig,
}
#[derive(Default)]
pub(crate) struct Policy {
    ip_allow: NetworkSet,
    ip_deny: NetworkSet,
    ua_allow: Vec<UaRule>,
    ua_deny: Vec<UaRule>,
    country_allow: Vec<[u8; 2]>,
    country_deny: Vec<[u8; 2]>,
    asn_allow: Vec<u32>,
    asn_deny: Vec<u32>,
    listeners_per_ip: usize,
}
#[derive(PartialEq, Eq)]
enum UaRule {
    Exact(String),
    Prefix(String),
    Substring(String),
}
impl UaRule {
    fn matches(&self, ua: &str) -> bool {
        match self {
            Self::Exact(v) => ua == v,
            Self::Prefix(v) => ua.starts_with(v),
            Self::Substring(v) => ua.contains(v),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Denial {
    IpDenied,
    IpNotAllowed,
    CountryDenied,
    CountryNotAllowed,
    CountryUnknown,
    CountryLookupError,
    UserAgentDenied,
    UserAgentNotAllowed,
    AsnDenied,
    AsnNotAllowed,
    AsnLookupError,
    /// Refused by a temporary runtime ban rather than by configuration.
    IpBanned,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asn {
    Found(u32),
    Unknown,
    Local,
    LookupError,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Country {
    Found([u8; 2]),
    Unknown,
    Local,
    LookupError,
}
#[derive(Serialize)]
pub(crate) struct PolicyInfo {
    ip_allow_rules: usize,
    ip_deny_rules: usize,
    user_agent_allow_rules: usize,
    user_agent_deny_rules: usize,
    countries_allow: Vec<String>,
    countries_deny: Vec<String>,
    asns_allow: Vec<u32>,
    asns_deny: Vec<u32>,
    listeners_per_ip: usize,
}
fn invalid(field: &str, detail: &str) -> Error {
    Error::AccessConfiguration(format!("{field}: {detail}"))
}
pub(crate) fn country_code(s: &str) -> Option<[u8; 2]> {
    if s.len() == 2 && COUNTRY_CODES.split_ascii_whitespace().any(|code| code == s) {
        Some([s.as_bytes()[0], s.as_bytes()[1]])
    } else {
        None
    }
}
fn unique<T: PartialEq>(values: impl Iterator<Item = Result<T, Error>>) -> Result<Vec<T>, Error> {
    let mut result = Vec::new();
    for value in values {
        let value = value?;
        if !result.contains(&value) {
            result.push(value);
        }
    }
    Ok(result)
}
impl Policy {
    pub(crate) fn build(config: Option<&AccessPolicyConfig>, scope: &str) -> Result<Self, Error> {
        let Some(c) = config else {
            return Ok(Self::default());
        };
        for (field, values, max) in [
            ("user_agent_allow", &c.user_agent_allow, MAX_RULES),
            ("user_agent_deny", &c.user_agent_deny, MAX_RULES),
            ("countries_allow", &c.countries_allow, 249),
            ("countries_deny", &c.countries_deny, 249),
        ] {
            if values.len() > max {
                return Err(invalid(&format!("{scope}.{field}"), "list bound exceeded"));
            }
        }
        for (field, values) in [("asns_allow", &c.asns_allow), ("asns_deny", &c.asns_deny)] {
            if values.len() > MAX_RULES {
                return Err(invalid(&format!("{scope}.{field}"), "list bound exceeded"));
            }
            if values.contains(&0) {
                return Err(invalid(
                    &format!("{scope}.{field}"),
                    "AS number 0 is reserved",
                ));
            }
        }
        if c.listeners_per_ip > 1_000_000 {
            return Err(invalid(
                &format!("{scope}.listeners_per_ip"),
                "must be 0..=1000000",
            ));
        }
        let uas = |values: &[String], field: &str| {
            unique(values.iter().enumerate().map(|(index, v)| {
                let error = || {
                    invalid(
                        &format!("{scope}.{field}[{index}]"),
                        "expected exact:, prefix:, or substring: with 1..=256 value bytes",
                    )
                };
                let (mode, value) = v.split_once(':').ok_or_else(error)?;
                if value.is_empty()
                    || value.len() > MAX_UA_RULE_BYTES
                    || value.chars().any(char::is_control)
                {
                    return Err(error());
                }
                match mode {
                    "exact" => Ok(UaRule::Exact(value.into())),
                    "prefix" => Ok(UaRule::Prefix(value.into())),
                    "substring" => Ok(UaRule::Substring(value.into())),
                    _ => Err(error()),
                }
            }))
        };
        let countries = |values: &[String], field: &str| {
            unique(values.iter().enumerate().map(|(index, v)| {
                country_code(&v.to_ascii_uppercase()).ok_or_else(|| {
                    invalid(
                        &format!("{scope}.{field}[{index}]"),
                        &format!("invalid country code (ISO alpha-2 or XK) {v:?}"),
                    )
                })
            }))
        };
        Ok(Self {
            ip_allow: parse_allow_networks(
                &c.ip_allow,
                c.ip_allow_file.as_deref(),
                &format!("{scope}.ip_allow"),
            )?,
            ip_deny: parse_access_networks(
                &c.ip_deny,
                c.ip_deny_file.as_deref(),
                &format!("{scope}.ip_deny"),
            )?,
            ua_allow: uas(&c.user_agent_allow, "user_agent_allow")?,
            ua_deny: uas(&c.user_agent_deny, "user_agent_deny")?,
            country_allow: countries(&c.countries_allow, "countries_allow")?,
            country_deny: countries(&c.countries_deny, "countries_deny")?,
            asn_allow: unique(c.asns_allow.iter().map(|v| Ok(*v)))?,
            asn_deny: unique(c.asns_deny.iter().map(|v| Ok(*v)))?,
            listeners_per_ip: c.listeners_per_ip,
        })
    }
    pub(crate) fn listeners_per_ip(&self) -> usize {
        self.listeners_per_ip
    }
    fn needs_asn(&self) -> bool {
        !self.asn_allow.is_empty() || !self.asn_deny.is_empty()
    }
    fn evaluate_asn(&self, lookup: &mut impl FnMut() -> Asn) -> Result<(), Denial> {
        if !self.needs_asn() {
            return Ok(());
        }
        match lookup() {
            Asn::Found(number) => {
                if self.asn_deny.contains(&number) {
                    return Err(Denial::AsnDenied);
                }
                if !self.asn_allow.is_empty() && !self.asn_allow.contains(&number) {
                    return Err(Denial::AsnNotAllowed);
                }
            }
            // A corrupt database fails closed even for a deny-only policy.
            Asn::LookupError => return Err(Denial::AsnLookupError),
            Asn::Unknown | Asn::Local => {
                if !self.asn_allow.is_empty() {
                    return Err(Denial::AsnNotAllowed);
                }
            }
        }
        Ok(())
    }
    pub(crate) fn enabled(&self) -> bool {
        !self.ip_allow.is_empty()
            || !self.ip_deny.is_empty()
            || !self.ua_allow.is_empty()
            || !self.ua_deny.is_empty()
            || self.needs_country()
            || self.needs_asn()
    }
    fn needs_country(&self) -> bool {
        !self.country_allow.is_empty() || !self.country_deny.is_empty()
    }
    pub(crate) fn info(&self) -> PolicyInfo {
        let codes = |values: &[[u8; 2]]| {
            values
                .iter()
                .map(|c| String::from_utf8_lossy(c).into_owned())
                .collect()
        };
        PolicyInfo {
            ip_allow_rules: self.ip_allow.len(),
            ip_deny_rules: self.ip_deny.len(),
            user_agent_allow_rules: self.ua_allow.len(),
            user_agent_deny_rules: self.ua_deny.len(),
            countries_allow: codes(&self.country_allow),
            countries_deny: codes(&self.country_deny),
            asns_allow: self.asn_allow.clone(),
            asns_deny: self.asn_deny.clone(),
            listeners_per_ip: self.listeners_per_ip,
        }
    }
    fn evaluate(
        &self,
        ip: IpAddr,
        ua: Option<&str>,
        lookup: &mut impl FnMut() -> Country,
    ) -> Result<(), Denial> {
        if self.ip_deny.contains(ip) {
            return Err(Denial::IpDenied);
        }
        if !self.ip_allow.is_empty() && !self.ip_allow.contains(ip) {
            return Err(Denial::IpNotAllowed);
        }
        if self.needs_country() {
            let country = lookup();
            if let Country::Found(code) = country {
                if self.country_deny.contains(&code) {
                    return Err(Denial::CountryDenied);
                }
                if !self.country_allow.is_empty() && !self.country_allow.contains(&code) {
                    return Err(Denial::CountryNotAllowed);
                }
            } else {
                // Genuine runtime corruption fails closed even for deny-only policy.
                if country == Country::LookupError {
                    return Err(Denial::CountryLookupError);
                }
                if !self.country_allow.is_empty() {
                    return Err(Denial::CountryUnknown);
                }
            }
        }
        if ua.is_some_and(|ua| self.ua_deny.iter().any(|r| r.matches(ua))) {
            return Err(Denial::UserAgentDenied);
        }
        if !self.ua_allow.is_empty()
            && !ua.is_some_and(|ua| self.ua_allow.iter().any(|r| r.matches(ua)))
        {
            return Err(Denial::UserAgentNotAllowed);
        }
        Ok(())
    }
}
type CountryReader = maxminddb::Reader<Vec<u8>>;
static BUNDLED_READER: OnceLock<Result<Arc<CountryReader>, String>> = OnceLock::new();
static BUNDLED_ASN_READER: OnceLock<Result<Arc<CountryReader>, String>> = OnceLock::new();

// MaxMind uses country.iso_code; ip-location-db uses country_code, and newer
// ip-location-db files carry both. Legacy codes are normalized whichever field
// supplies them.
fn database_country<'a>(
    record: &maxminddb::LookupResult<'a, Vec<u8>>,
) -> Result<Option<&'a str>, maxminddb::MaxMindDbError> {
    match record.decode_path::<&str>(&maxminddb::path!["country", "iso_code"])? {
        Some(code) => Ok(normalize_database_country(code)),
        None => Ok(record
            .decode_path::<&str>(&maxminddb::path!["country_code"])?
            .and_then(normalize_database_country)),
    }
}

// Canonicalize legacy/exceptionally reserved codes present in ip-location-db.
// AN has multiple successor territories, so it cannot identify one country.
fn normalize_database_country(code: &str) -> Option<&str> {
    match code {
        "FX" => Some("FR"),
        "AC" | "TA" => Some("SH"),
        "AN" => None,
        _ => Some(code),
    }
}

fn validate_database(bytes: Vec<u8>) -> Result<CountryReader, Error> {
    let reader = maxminddb::Reader::from_source(bytes)
        .map_err(|e| Error::caused("invalid MMDB database", e))?;
    reader
        .verify()
        .map_err(|e| Error::caused("invalid MMDB database", e))?;
    // Validate actual country schema, not only the advertised database type.
    let mut found = false;
    // The database repeats a few hundred distinct codes across millions of
    // networks; validate each distinct code once instead of per network.
    let mut validated = std::collections::HashSet::new();
    for (index, record) in reader
        .networks(Default::default())
        .map_err(|e| Error::caused("invalid MMDB database", e))?
        .enumerate()
    {
        if index >= 2_000_000 {
            return Err(invalid(
                "access.geoip_database",
                "country validation exceeds 2 million networks",
            ));
        }
        let record = record.map_err(|e| Error::caused("invalid MMDB database", e))?;
        if let Some(code) =
            database_country(&record).map_err(|e| Error::caused("invalid MMDB database", e))?
        {
            if !validated.contains(code) {
                if country_code(code).is_none() {
                    return Err(invalid(
                        "access.geoip_database",
                        &format!("invalid country.iso_code or country_code: {code:?}"),
                    ));
                }
                validated.insert(code.to_owned());
            }
            found = true;
        }
    }
    if !found {
        return Err(invalid(
            "access.geoip_database",
            "database has no country.iso_code or country_code records",
        ));
    }
    Ok(reader)
}

pub(crate) struct Access {
    pub(crate) global: Policy,
    reader: Arc<CountryReader>,
    asn_reader: Option<Arc<CountryReader>>,
}
fn read_database(path: &std::path::Path, field: &str) -> Result<Vec<u8>, Error> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(128 * 1024 * 1024 + 1).read_to_end(&mut bytes))
        .map_err(|e| {
            Error::caused(
                format!("access.{field}: failed to read {}", path.display()),
                e,
            )
        })?;
    if bytes.len() > 128 * 1024 * 1024 {
        return Err(invalid(
            &format!("access.{field}"),
            "database exceeds 128 MiB",
        ));
    }
    Ok(bytes)
}
fn asn_number(
    record: &maxminddb::LookupResult<'_, Vec<u8>>,
) -> Result<Option<u32>, maxminddb::MaxMindDbError> {
    record.decode_path::<u32>(&maxminddb::path!["autonomous_system_number"])
}
fn validate_asn_database(bytes: Vec<u8>) -> Result<CountryReader, Error> {
    let reader = maxminddb::Reader::from_source(bytes)
        .map_err(|e| Error::caused("invalid MMDB database", e))?;
    reader
        .verify()
        .map_err(|e| Error::caused("invalid MMDB database", e))?;
    for (index, record) in reader
        .networks(Default::default())
        .map_err(|e| Error::caused("invalid MMDB database", e))?
        .enumerate()
    {
        if index >= 2_000_000 {
            break;
        }
        let record = record.map_err(|e| Error::caused("invalid MMDB database", e))?;
        if asn_number(&record)
            .map_err(|e| Error::caused("invalid MMDB database", e))?
            .is_some()
        {
            return Ok(reader);
        }
    }
    Err(invalid(
        "access.asn_database",
        "database has no autonomous_system_number records",
    ))
}
impl Access {
    #[cfg(test)]
    pub(crate) fn build(config: &Config) -> Result<Self, Error> {
        Self::build_with(config, false)
    }
    /// Like [`Self::build`]; `rules_need_asn` loads the ASN database for a rules file.
    pub(crate) fn build_with(config: &Config, rules_need_asn: bool) -> Result<Self, Error> {
        let global = Policy::build(config.access.as_ref().map(|a| &a.policy), "access")?;
        let reader = if let Some(path) = config
            .access
            .as_ref()
            .and_then(|a| a.geoip_database.as_ref())
        {
            // Explicit paths always take precedence, and failures reject startup/reload.
            // Reopen on every reload, even when the path has not changed.
            use std::io::Read;
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .and_then(|f| f.take(128 * 1024 * 1024 + 1).read_to_end(&mut bytes))
                .map_err(|e| {
                    Error::caused(
                        format!("access.geoip_database: failed to read {}", path.display()),
                        e,
                    )
                })?;
            if bytes.len() > 128 * 1024 * 1024 {
                return Err(invalid("access.geoip_database", "database exceeds 128 MiB"));
            }
            Arc::new(
                validate_database(bytes)
                    .map_err(|e| e.context(format!("access.geoip_database: {}", path.display())))?,
            )
        } else {
            // Immutable embedded data is verified once and shared across reloads/servers.
            BUNDLED_READER
                .get_or_init(|| {
                    validate_database(include_bytes!("../assets/geoip/user-country.mmdb").to_vec())
                        .map(Arc::new)
                        .map_err(|e| e.to_string())
                })
                .as_ref()
                .map_err(|e| invalid("access.geoip_database", e))?
                .clone()
        };
        let wants_asn = rules_need_asn
            || config
                .access
                .as_ref()
                .is_some_and(|a| a.policy.has_asn_rules())
            || config
                .mounts
                .iter()
                .any(|m| m.access.as_ref().is_some_and(|a| a.has_asn_rules()));
        let asn_path = config.access.as_ref().and_then(|a| a.asn_database.as_ref());
        let asn_reader = match asn_path {
            Some(path) => Some(Arc::new(
                validate_asn_database(read_database(path, "asn_database")?)
                    .map_err(|e| e.context(format!("access.asn_database: {}", path.display())))?,
            )),
            // Without an explicit file, a combined country + ASN `geoip_database`
            // serves both; otherwise the embedded snapshot is used.
            None if wants_asn => {
                let combined = config
                    .access
                    .as_ref()
                    .and_then(|a| a.geoip_database.as_ref())
                    .and_then(|path| {
                        read_database(path, "geoip_database")
                            .and_then(validate_asn_database)
                            .ok()
                    });
                match combined {
                    Some(reader) => Some(Arc::new(reader)),
                    None => Some(
                        BUNDLED_ASN_READER
                            .get_or_init(|| {
                                validate_asn_database(
                                    include_bytes!("../assets/geoip/origin-asn.mmdb").to_vec(),
                                )
                                .map(Arc::new)
                                .map_err(|e| e.to_string())
                            })
                            .as_ref()
                            .map_err(|e| invalid("access.asn_database", e))?
                            .clone(),
                    ),
                }
            }
            None => None,
        };
        Ok(Self {
            global,
            reader,
            asn_reader,
        })
    }
    fn lookup_asn(&self, ip: IpAddr) -> Asn {
        let Some(reader) = &self.asn_reader else {
            return Asn::LookupError;
        };
        if local(ip) {
            return Asn::Local;
        }
        match reader.lookup(ip).and_then(|r| asn_number(&r)) {
            Ok(Some(number)) => Asn::Found(number),
            Ok(None) => Asn::Unknown,
            Err(_) => Asn::LookupError,
        }
    }
    pub(crate) fn geoip_loaded(&self) -> bool {
        true
    }
    fn lookup(&self, ip: IpAddr) -> Country {
        if local(ip) {
            return Country::Local;
        }
        match self.reader.lookup(ip).and_then(|r| database_country(&r)) {
            Ok(Some(code)) => country_code(code)
                .map(Country::Found)
                .unwrap_or(Country::LookupError),
            Ok(None) => Country::Unknown,
            Err(_) => Country::LookupError,
        }
    }
    /// ISO 3166-1 alpha-2 code for `ip` from the same database as `countries_deny`;
    /// `None` for local addresses, unknown addresses and lookup errors.
    pub(crate) fn country_code(&self, ip: IpAddr) -> Option<String> {
        match self.lookup(ip) {
            Country::Found(code) => Some(String::from_utf8_lossy(&code).into_owned()),
            _ => None,
        }
    }
    pub(crate) fn evaluate(
        &self,
        ip: IpAddr,
        ua: Option<&str>,
        mount: Option<&Policy>,
    ) -> Result<(), Denial> {
        self.evaluate_with_lookup(ip, ua, mount, || self.lookup(ip))
    }
    fn evaluate_with_lookup(
        &self,
        ip: IpAddr,
        ua: Option<&str>,
        mount: Option<&Policy>,
        mut resolve: impl FnMut() -> Country,
    ) -> Result<(), Denial> {
        let mut cached = None;
        let mut lookup = || *cached.get_or_insert_with(&mut resolve);
        self.global.evaluate(ip, ua, &mut lookup)?;
        if let Some(mount) = mount {
            mount.evaluate(ip, ua, &mut lookup)?;
        }
        let mut asn = None;
        let mut lookup_asn = || *asn.get_or_insert_with(|| self.lookup_asn(ip));
        self.global.evaluate_asn(&mut lookup_asn)?;
        if let Some(mount) = mount {
            mount.evaluate_asn(&mut lookup_asn)?;
        }
        Ok(())
    }
}
impl crate::rules::Geo for Access {
    fn country(&self, ip: IpAddr) -> Result<Option<[u8; 2]>, ()> {
        match self.lookup(canonical_ip(ip)) {
            Country::Found(code) => Ok(Some(code)),
            Country::Unknown | Country::Local => Ok(None),
            Country::LookupError => Err(()),
        }
    }
    fn asn(&self, ip: IpAddr) -> Result<Option<u32>, ()> {
        match self.lookup_asn(canonical_ip(ip)) {
            Asn::Found(number) => Ok(Some(number)),
            Asn::Unknown | Asn::Local => Ok(None),
            Asn::LookupError => Err(()),
        }
    }
}
fn local(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(ip) => {
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast()
                || ip.octets()[0] == 0
                || (ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]))
        }
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_unique_local()
                || ip.is_unicast_link_local()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bundled_database_never_yields_legacy_country_codes() -> Result<(), Error> {
        // The bundled file may carry country.iso_code, country_code or both;
        // legacy codes must be normalized (or dropped) whichever one supplies them.
        let bytes = include_bytes!("../assets/geoip/user-country.mmdb").to_vec();
        let reader = validate_database(bytes)?;
        let mut countries = 0;
        for record in reader
            .networks(Default::default())
            .map_err(|e| Error::caused("invalid MMDB database", e))?
        {
            let record = record.map_err(|e| Error::caused("invalid MMDB database", e))?;
            if let Some(code) =
                database_country(&record).map_err(|e| Error::caused("invalid MMDB database", e))?
            {
                assert!(!matches!(code, "AN" | "FX" | "AC" | "TA"), "{code}");
                countries += 1;
            }
        }
        assert!(countries > 100_000);
        Ok(())
    }
    use super::*;
    type TestResult = Result<(), Box<dyn std::error::Error>>;
    fn policy(text: &str) -> Result<Policy, Error> {
        Policy::build(
            Some(&toml::from_str::<AccessPolicyConfig>(text)?),
            "test.access",
        )
    }
    fn temp_dir(tag: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let dir = std::env::temp_dir().join(format!("quikcast-{tag}-{}", u64::from_le_bytes(id)));
        std::fs::create_dir(&dir)?;
        Ok(dir)
    }
    fn decision(
        text: &str,
        ip: &str,
        ua: Option<&str>,
    ) -> Result<Result<(), Denial>, Box<dyn std::error::Error>> {
        Ok(policy(text)?.evaluate(canonical_ip(ip.parse()?), ua, &mut || Country::Unknown))
    }
    fn geo_config(text: &str) -> Result<Config, Error> {
        let access = AccessConfig {
            geoip_database: Some(PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/fixtures/geoip/GeoIP2-Country-Test.mmdb"
            ))),
            policy: toml::from_str(text)?,
            ..Default::default()
        };
        Ok(Config {
            access: Some(access),
            ..Default::default()
        })
    }
    #[test]
    fn ip_exact_and_cidr_v4_v6_allow_deny() -> TestResult {
        for (rule, hit, miss) in [
            ("203.0.113.8", "203.0.113.8", "203.0.113.9"),
            ("203.0.113.0/24", "203.0.113.8", "203.0.114.8"),
            ("2001:db8::1", "2001:db8::1", "2001:db8::2"),
            ("2001:db8::/32", "2001:db8:12::1", "2001:db9::1"),
            ("0.0.0.0/0", "1.2.3.4", "2001:db8::1"),
            ("::/0", "2001:db8::1", "1.2.3.4"),
        ] {
            assert_eq!(
                decision(&format!("ip_deny = [\"{rule}\"]"), hit, None)?,
                Err(Denial::IpDenied)
            );
            assert_eq!(
                decision(&format!("ip_deny = [\"{rule}\"]"), miss, None)?,
                Ok(())
            );
            assert_eq!(
                decision(&format!("ip_allow = [\"{rule}\"]"), hit, None)?,
                Ok(())
            );
            assert_eq!(
                decision(&format!("ip_allow = [\"{rule}\"]"), miss, None)?,
                Err(Denial::IpNotAllowed)
            );
        }
        assert_eq!(
            decision(
                "ip_allow=['203.0.113.8']\nip_deny=['203.0.113.0/24']",
                "203.0.113.8",
                None
            )?,
            Err(Denial::IpDenied)
        );
        assert_eq!(decision("", "203.0.113.8", None)?, Ok(()));
        Ok(())
    }
    #[test]
    fn mapped_addresses_and_normalized_duplicates() -> TestResult {
        assert_eq!(
            decision("ip_deny=['192.0.2.0/24']", "::ffff:192.0.2.1", None)?,
            Err(Denial::IpDenied)
        );
        assert_eq!(
            decision("ip_deny=['::ffff:192.0.2.0/120']", "192.0.2.1", None)?,
            Err(Denial::IpDenied)
        );
        let p = policy("ip_allow=['192.0.2.1/24','192.0.2.0/24','::ffff:192.0.2.0/120']")?;
        assert_eq!(p.ip_allow.len(), 1);
        assert!(policy("ip_allow=['::ffff:192.0.2.0/95']").is_err());
        Ok(())
    }
    #[test]
    fn invalid_ip_and_prefix_config() {
        for ip in [
            "999.1.1.1",
            "10.0.0.0/99",
            "hello",
            "2001::db8::1",
            "::/129",
            "1.2.3.4/",
            "1.2.3.4/24/2",
            "1.2.3.4/-1",
        ] {
            assert!(policy(&format!("ip_allow=['{ip}']")).is_err(), "{ip}");
        }
    }
    #[test]
    fn user_agent_modes_case_and_missing() -> TestResult {
        for (rule, hit, miss) in [
            ("exact:bad-monitor", "bad-monitor", "bad-monitor/1"),
            ("prefix:curl/", "curl/8.0", "Curl/8.0"),
            (
                "substring:python-requests",
                "test python-requests/1",
                "Python-Requests/1",
            ),
        ] {
            assert_eq!(
                decision(&format!("user_agent_deny=['{rule}']"), "1.2.3.4", Some(hit))?,
                Err(Denial::UserAgentDenied)
            );
            assert_eq!(
                decision(
                    &format!("user_agent_deny=['{rule}']"),
                    "1.2.3.4",
                    Some(miss)
                )?,
                Ok(())
            );
            assert_eq!(
                decision(
                    &format!("user_agent_allow=['{rule}']"),
                    "1.2.3.4",
                    Some(hit)
                )?,
                Ok(())
            );
            assert_eq!(
                decision(
                    &format!("user_agent_allow=['{rule}']"),
                    "1.2.3.4",
                    Some(miss)
                )?,
                Err(Denial::UserAgentNotAllowed)
            );
            assert_eq!(
                decision(&format!("user_agent_allow=['{rule}']"), "1.2.3.4", None)?,
                Err(Denial::UserAgentNotAllowed)
            );
            assert_eq!(
                decision(&format!("user_agent_deny=['{rule}']"), "1.2.3.4", None)?,
                Ok(())
            );
        }
        assert_eq!(
            decision(
                "user_agent_allow=['prefix:curl/']\nuser_agent_deny=['substring:curl']",
                "1.2.3.4",
                Some("curl/8")
            )?,
            Err(Denial::UserAgentDenied)
        );
        // Use the entire parsed header, not the 256-character inspection copy.
        assert_eq!(
            decision(
                "user_agent_deny=['substring:blocked']",
                "1.2.3.4",
                Some(&format!("{}blocked", "x".repeat(300)))
            )?,
            Err(Denial::UserAgentDenied)
        );
        Ok(())
    }
    #[test]
    fn malformed_ua_and_all_list_bounds() -> TestResult {
        for rule in ["curl", "regex:.*", "EXACT:curl", "exact:"] {
            assert!(policy(&format!("user_agent_allow=['{rule}']")).is_err());
        }
        assert!(policy(&format!("user_agent_deny=['exact:{}']", "x".repeat(257))).is_err());
        for field in [
            "ip_allow",
            "ip_deny",
            "user_agent_allow",
            "user_agent_deny",
            "countries_allow",
            "countries_deny",
        ] {
            let value = if field.starts_with("ip_") {
                "1.2.3.4"
            } else if field.starts_with("countries") {
                "GH"
            } else {
                "exact:curl"
            };
            let max = if field.starts_with("ip_") {
                crate::client::MAX_IP_RULES
            } else if field.starts_with("countries") {
                249
            } else {
                MAX_RULES
            };
            assert!(
                policy(&format!(
                    "{field}=[{}]",
                    vec![format!("'{value}'"); max + 1].join(",")
                ))
                .is_err()
            );
        }
        assert_eq!(
            policy("user_agent_allow=['exact:curl','exact:curl']")?
                .ua_allow
                .len(),
            1
        );
        Ok(())
    }
    #[test]
    fn ip_list_file_merges_comments_whitespace_and_deduplicates() -> TestResult {
        let dir = temp_dir("access-list-merge")?;
        let list = dir.join("blocked.txt");
        std::fs::write(
            &list,
            "# blocked ranges\n\n  203.0.113.20  \n203.0.113.0/24\n#203.0.114.1\n::ffff:192.0.2.0/120\n",
        )?;
        let p = policy(&format!(
            "ip_deny=['198.51.100.1','203.0.113.20']\nip_deny_file='{}'",
            list.display()
        ))?;
        assert_eq!(p.ip_deny.len(), 4);
        for denied in ["198.51.100.1", "203.0.113.20", "203.0.113.7", "192.0.2.1"] {
            assert_eq!(
                p.evaluate(denied.parse()?, None, &mut || Country::Unknown),
                Err(Denial::IpDenied),
                "{denied}"
            );
        }
        assert_eq!(
            p.evaluate("198.51.100.2".parse()?, None, &mut || Country::Unknown),
            Ok(())
        );
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn ip_list_file_errors_identify_path_and_line() -> TestResult {
        let dir = temp_dir("access-list-errors")?;
        let list = dir.join("blocked.txt");
        std::fs::write(&list, "203.0.113.0/24\nnot-an-ip\n")?;
        let error = policy(&format!("ip_deny_file='{}'", list.display()))
            .err()
            .ok_or("invalid file rule accepted")?
            .to_string();
        assert!(error.contains("test.access.ip_deny_file"), "{error}");
        assert!(error.contains(&format!("{}:2", list.display())), "{error}");
        assert!(error.contains("not-an-ip"), "{error}");
        let missing = dir.join("missing.txt");
        let error = policy(&format!("ip_deny_file='{}'", missing.display()))
            .err()
            .ok_or("missing list file accepted")?
            .to_string();
        assert!(error.contains("failed to read"), "{error}");
        let oversized = dir.join("oversized.txt");
        std::fs::write(&oversized, vec![b'#'; 2 * 1024 * 1024])?;
        let error = policy(&format!("ip_deny_file='{}'", oversized.display()))
            .err()
            .ok_or("oversized list file accepted")?
            .to_string();
        assert!(error.contains("exceeds"), "{error}");
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn empty_allow_file_is_rejected_but_empty_deny_file_is_accepted() -> TestResult {
        let dir = temp_dir("access-list-empty")?;
        let list = dir.join("empty.txt");
        std::fs::write(&list, "# nothing yet\n\n")?;
        let error = policy(&format!("ip_allow_file='{}'", list.display()))
            .err()
            .ok_or("empty allow file accepted")?
            .to_string();
        assert!(error.contains("test.access.ip_allow_file"), "{error}");
        assert!(error.contains("no rules"), "{error}");
        let p = policy(&format!("ip_deny_file='{}'", list.display()))?;
        assert!(p.ip_deny.is_empty());
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn ip_list_file_tolerates_bom_and_crlf() -> TestResult {
        let dir = temp_dir("access-list-bom")?;
        let list = dir.join("blocked.txt");
        std::fs::write(&list, "\u{feff}203.0.113.0/24\r\n198.51.100.9\r\n")?;
        let p = policy(&format!("ip_deny_file='{}'", list.display()))?;
        assert_eq!(p.ip_deny.len(), 2);
        assert!(p.ip_deny.contains("203.0.113.5".parse()?));
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn duplicate_file_rules_do_not_count_toward_bound() -> TestResult {
        let dir = temp_dir("access-list-dups")?;
        let list = dir.join("blocked.txt");
        let lines = vec!["203.0.113.1"; crate::client::MAX_IP_RULES + 5].join("\n");
        std::fs::write(&list, format!("{lines}\n"))?;
        let p = policy(&format!("ip_deny_file='{}'", list.display()))?;
        assert_eq!(p.ip_deny.len(), 1);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn ip_list_file_entries_count_toward_combined_bound() -> TestResult {
        let dir = temp_dir("access-list-bound")?;
        let list = dir.join("blocked.txt");
        let lines = (0..crate::client::MAX_IP_RULES - 1)
            .map(|i| format!("10.{}.{}.1", i / 256, i % 256))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&list, format!("{lines}\n"))?;
        let p = policy(&format!(
            "ip_deny=['198.51.100.1']\nip_deny_file='{}'",
            list.display()
        ))?;
        assert_eq!(p.ip_deny.len(), crate::client::MAX_IP_RULES);
        std::fs::write(&list, format!("{lines}\n203.0.114.1\n"))?;
        let error = policy(&format!(
            "ip_deny=['198.51.100.1']\nip_deny_file='{}'",
            list.display()
        ))
        .err()
        .ok_or("combined bound exceeded accepted")?
        .to_string();
        assert!(error.contains("test.access.ip_deny"), "{error}");
        assert!(error.contains("list bound exceeded"), "{error}");
        assert!(error.contains("10000"), "{error}");
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn country_validation_and_normalization() -> TestResult {
        let p = policy("countries_allow=['gh','GH','ng']")?;
        assert_eq!(p.country_allow, vec![*b"GH", *b"NG"]);
        for code in ["USA", "G", "1A", "ZZ", "Å", ""] {
            assert!(policy(&format!("countries_deny=['{code}']")).is_err());
        }
        Ok(())
    }
    #[test]
    fn real_mmdb_country_semantics_ipv4_ipv6() -> TestResult {
        let access = Access::build(&geo_config("countries_allow=['gb']")?)?;
        assert_eq!(
            access.lookup("81.2.69.160".parse()?),
            Country::Found(*b"GB")
        );
        assert_eq!(
            access.lookup("2001:218::1".parse()?),
            Country::Found(*b"JP")
        );
        for (rules, ip, expected) in [
            ("countries_allow=['GB']", "81.2.69.160", Ok(())),
            (
                "countries_deny=['GB']",
                "81.2.69.160",
                Err(Denial::CountryDenied),
            ),
            (
                "countries_allow=['GH']",
                "81.2.69.160",
                Err(Denial::CountryNotAllowed),
            ),
            ("countries_deny=['GH']", "81.2.69.160", Ok(())),
            ("countries_allow=['JP']", "2001:218::1", Ok(())),
            (
                "countries_deny=['JP']",
                "2001:218::1",
                Err(Denial::CountryDenied),
            ),
            (
                "countries_allow=['GB']\ncountries_deny=['GB']",
                "81.2.69.160",
                Err(Denial::CountryDenied),
            ),
        ] {
            assert_eq!(
                Access::build(&geo_config(rules)?)?.evaluate(ip.parse()?, None, None),
                expected
            );
        }
        Ok(())
    }
    #[test]
    fn unknown_local_and_runtime_failure_semantics() -> TestResult {
        for ip in [
            "192.0.2.1",
            "10.1.2.3",
            "127.0.0.1",
            "169.254.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "100.64.0.1",
        ] {
            let allow = Access::build(&geo_config("countries_allow=['GB']")?)?;
            let deny = Access::build(&geo_config("countries_deny=['GB']")?)?;
            assert_eq!(
                allow.evaluate(ip.parse()?, None, None),
                Err(Denial::CountryUnknown)
            );
            assert_eq!(deny.evaluate(ip.parse()?, None, None), Ok(()));
            assert_eq!(
                allow.lookup(ip.parse()?),
                if ip == "192.0.2.1" {
                    Country::Unknown
                } else {
                    Country::Local
                }
            );
        }
        let p = policy("ip_allow=['10.0.0.0/8']\ncountries_allow=['GB']")?;
        assert_eq!(
            p.evaluate("10.1.2.3".parse()?, None, &mut || Country::Local),
            Err(Denial::CountryUnknown)
        );
        for rules in ["countries_allow=['GB']", "countries_deny=['GB']"] {
            assert_eq!(
                policy(rules)?.evaluate("1.2.3.4".parse()?, None, &mut || Country::LookupError),
                Err(Denial::CountryLookupError)
            );
        }
        Ok(())
    }
    #[test]
    fn bundled_database_default_country_rules_and_explicit_override() -> TestResult {
        let default = Access::build(&Config::default())?;
        assert!(default.geoip_loaded());
        for ip in ["8.8.8.8", "2001:4860:4860::8888"] {
            assert_eq!(default.lookup(ip.parse()?), Country::Found(*b"US"));
        }
        let mut c = geo_config("countries_allow=['US']")?;
        c.access.as_mut().ok_or("missing config")?.geoip_database = None;
        let bundled = Access::build(&c)?;
        assert!(Arc::ptr_eq(&default.reader, &bundled.reader));
        assert!(bundled.evaluate("8.8.8.8".parse()?, None, None).is_ok());
        assert!(
            bundled
                .evaluate("81.2.69.160".parse()?, None, None)
                .is_err()
        );
        let explicit = Access::build(&geo_config("countries_allow=['GB']")?)?;
        assert_eq!(
            explicit.lookup("81.2.69.160".parse()?),
            Country::Found(*b"GB")
        );
        assert_eq!(explicit.lookup("8.8.8.8".parse()?), Country::Unknown);
        // A configured ip-location-db file uses the same root country_code schema.
        c.access.as_mut().ok_or("missing config")?.geoip_database = Some(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/assets/geoip/user-country.mmdb"
            )
            .into(),
        );
        assert_eq!(
            Access::build(&c)?.lookup("8.8.8.8".parse()?),
            Country::Found(*b"US")
        );
        assert_eq!(country_code("XK"), Some(*b"XK"));
        assert_eq!(normalize_database_country("FX"), Some("FR"));
        assert_eq!(normalize_database_country("AC"), Some("SH"));
        assert_eq!(normalize_database_country("TA"), Some("SH"));
        assert_eq!(normalize_database_country("AN"), None);
        Ok(())
    }
    #[test]
    fn missing_corrupt_and_wrong_schema_database() -> TestResult {
        let mut c = geo_config("countries_allow=['GB']")?;
        c.access.as_mut().ok_or("missing config")?.geoip_database =
            Some("/nonexistent/quikcast.mmdb".into());
        assert!(Access::build(&c).is_err());
        let temp =
            std::env::temp_dir().join(format!("quikcast-corrupt-{}.mmdb", std::process::id()));
        std::fs::write(&temp, b"not an mmdb")?;
        c.access.as_mut().ok_or("missing config")?.geoip_database = Some(temp.clone());
        assert!(Access::build(&c).is_err());
        let mut bytes = include_bytes!("../fixtures/geoip/GeoIP2-Country-Test.mmdb").to_vec();
        for index in 0..bytes.len() - 7 {
            if &bytes[index..index + 7] == b"country" {
                bytes[index] = b'x';
            }
        }
        std::fs::write(&temp, &bytes)?;
        let reader = maxminddb::Reader::from_source(bytes)?;
        reader.verify()?;
        assert!(Access::build(&c).is_err());
        let mut corrupt = include_bytes!("../fixtures/geoip/GeoIP2-Country-Test.mmdb").to_vec();
        corrupt[0..6].fill(255);
        std::fs::write(&temp, corrupt)?;
        assert!(Access::build(&c).is_err());
        std::fs::remove_file(temp)?;
        Ok(())
    }
    #[test]
    fn reader_survives_file_removal_and_is_shared_read_safe() -> TestResult {
        let mut c = geo_config("countries_allow=['GB']")?;
        let path =
            std::env::temp_dir().join(format!("quikcast-open-once-{}.mmdb", std::process::id()));
        std::fs::write(
            &path,
            include_bytes!("../fixtures/geoip/GeoIP2-Country-Test.mmdb"),
        )?;
        c.access.as_mut().ok_or("missing config")?.geoip_database = Some(path.clone());
        let access = Access::build(&c)?;
        std::fs::remove_file(path)?;
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let access = &access;
                scope.spawn(move || {
                    for _ in 0..20 {
                        assert_eq!(
                            access.evaluate(IpAddr::from([81, 2, 69, 160]), None, None),
                            Ok(())
                        );
                    }
                });
            }
        });
        Ok(())
    }
    #[test]
    fn global_mount_composition_and_lookup_reuse() -> TestResult {
        for (global, mount, ua, expected) in [
            (
                "ip_allow=['81.2.69.0/24']",
                "user_agent_allow=['exact:radio']",
                Some("radio"),
                Ok(()),
            ),
            (
                "ip_deny=['81.2.69.0/24']",
                "ip_allow=['81.2.69.0/24']",
                None,
                Err(Denial::IpDenied),
            ),
            (
                "ip_allow=['81.2.69.0/24']",
                "user_agent_allow=['exact:radio']",
                None,
                Err(Denial::UserAgentNotAllowed),
            ),
            (
                "user_agent_allow=['exact:radio']",
                "countries_allow=['GB']",
                Some("radio"),
                Ok(()),
            ),
            (
                "countries_allow=['GB']",
                "countries_deny=['GB']",
                None,
                Err(Denial::CountryDenied),
            ),
        ] {
            let access = Access::build(&geo_config(global)?)?;
            let mount = policy(mount)?;
            assert_eq!(
                access.evaluate("81.2.69.160".parse()?, ua, Some(&mount)),
                expected
            );
        }
        let access = Access::build(&geo_config("countries_allow=['GB']")?)?;
        assert_eq!(access.evaluate("81.2.69.160".parse()?, None, None), Ok(()));
        let p = policy("ip_deny=['1.2.3.4']\ncountries_allow=['GB']")?;
        assert_eq!(
            p.evaluate("1.2.3.4".parse()?, None, &mut || panic!(
                "lookup must not run after IP denial"
            )),
            Err(Denial::IpDenied)
        );
        // Exercise the actual request evaluator with a counted lookup.
        let p = policy("countries_allow=['GB']")?;
        let mut calls = 0;
        assert_eq!(
            access.evaluate_with_lookup("81.2.69.160".parse()?, None, Some(&p), || {
                calls += 1;
                Country::Found(*b"GB")
            }),
            Ok(())
        );
        assert_eq!(calls, 1);
        Ok(())
    }
    #[test]
    fn mount_policy_validation_before_bind() -> TestResult {
        for fields in [
            "ip_deny=['999.1.1.1']",
            "user_agent_deny=['regex:.*']",
            "countries_allow=['ZZ']",
        ] {
            let c: Config = toml::from_str(&format!(
                "[[mounts]]\npath='/radio'\nsecret='0123456789abcdef'\n[mounts.access]\n{fields}"
            ))?;
            assert!(crate::server::Server::new(c).is_err());
        }
        let c: Config = toml::from_str(
            "[[mounts]]\npath='/radio'\nsecret='0123456789abcdef'\n[mounts.access]\nip_allow=['127.0.0.1']\ncountries_allow=['GB']",
        )?;
        assert!(crate::server::Server::new(c).is_ok());
        Ok(())
    }
    #[test]
    fn database_path_resolves_beside_configuration() -> TestResult {
        let dir = std::env::temp_dir().join(format!("quikcast-relative-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("country.mmdb"),
            include_bytes!("../fixtures/geoip/GeoIP2-Country-Test.mmdb"),
        )?;
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[access]\ngeoip_database='country.mmdb'\n[[mounts]]\npath='/radio'\nsecret='0123456789abcdef'\n[mounts.access]\ncountries_allow=['GB']",
        )?;
        let c = Config::load(&path)?;
        assert_eq!(
            c.access.as_ref().and_then(|a| a.geoip_database.as_ref()),
            Some(&dir.join("country.mmdb"))
        );
        let server = crate::server::Server::new(c)?;
        assert!(server.runtime.config.load().access.geoip_loaded());
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn ip_list_paths_resolve_beside_configuration() -> TestResult {
        let dir = temp_dir("access-list-relative")?;
        std::fs::write(dir.join("blocked.txt"), "# loaded\n203.0.113.0/24\n")?;
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[access]\nip_deny_file='blocked.txt'\n[[mounts]]\npath='/radio'\nsecret='0123456789abcdef'\n[mounts.access]\nip_allow_file='blocked.txt'\n[mounts.source_access]\nip_deny_file='blocked.txt'\n",
        )?;
        let c = Config::load(&path)?;
        let expected = dir.join("blocked.txt");
        assert_eq!(
            c.access
                .as_ref()
                .and_then(|a| a.policy.ip_deny_file.as_deref()),
            Some(expected.as_path())
        );
        assert_eq!(
            c.mounts[0]
                .access
                .as_ref()
                .and_then(|a| a.ip_allow_file.as_deref()),
            Some(expected.as_path())
        );
        assert_eq!(
            c.mounts[0]
                .source_access
                .as_ref()
                .and_then(|a| a.ip_deny_file.as_deref()),
            Some(expected.as_path())
        );
        assert!(crate::server::Server::new(c).is_ok());
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn toml_model_accepts_fields_rejects_unknown_and_mount_database() -> TestResult {
        let c: Config = toml::from_str(
            "[access]\nip_deny=['1.2.3.4']\nuser_agent_deny=['prefix:curl/']\n[[mounts]]\npath='/radio'\n[mounts.access]\nip_allow=['10.0.0.0/8']",
        )?;
        assert_eq!(c.access.ok_or("access missing")?.policy.ip_deny.len(), 1);
        assert_eq!(
            c.mounts[0]
                .access
                .as_ref()
                .ok_or("mount access missing")?
                .ip_allow
                .len(),
            1
        );
        assert!(toml::from_str::<Config>("[access]\nunknown=true").is_err());
        assert!(
            toml::from_str::<Config>(
                "[[mounts]]\npath='/radio'\n[mounts.access]\ngeoip_database='x'"
            )
            .is_err()
        );
        assert!(Access::build(&Config::default())?.geoip_loaded());
        Ok(())
    }

    /// A hand-built IPv4-only MMDB: 8.0.0.0/8 is AS64500 and 9.0.0.0/8 is AS64501.
    fn asn_database() -> Vec<u8> {
        const NODES: u32 = 8;
        let record = |value: u32| [(value >> 16) as u8, (value >> 8) as u8, value as u8];
        let empty = NODES;
        let mut tree = Vec::new();
        for node in 0..NODES {
            // 8 = 00001000 and 9 = 00001001 share their first seven bits, so the path
            // is a chain of nodes whose off-path side is empty; the last node splits.
            let (zero, one) = if node < 7 {
                let next = node + 1;
                if node < 4 {
                    (next, empty)
                } else if node == 4 {
                    (empty, next)
                } else {
                    (next, empty)
                }
            } else {
                (NODES + 16, NODES + 16 + 29)
            };
            tree.extend(record(zero));
            tree.extend(record(one));
        }
        let key = b"autonomous_system_number";
        let entry = |number: u16| {
            let mut bytes = vec![0xE1, 0x40 | key.len() as u8];
            bytes.extend(key);
            bytes.extend([0xC2, (number >> 8) as u8, number as u8]);
            bytes
        };
        let (first, second) = (entry(64500), entry(64501));
        assert_eq!(first.len(), 29);
        let string = |text: &str| {
            let mut bytes = vec![0x40 | text.len() as u8];
            bytes.extend(text.as_bytes());
            bytes
        };
        let u16v = |v: u16| vec![0xA2, (v >> 8) as u8, v as u8];
        let u32v = |v: u32| {
            vec![
                0xC4,
                (v >> 24) as u8,
                (v >> 16) as u8,
                (v >> 8) as u8,
                v as u8,
            ]
        };
        let mut meta = vec![0xE9];
        for (name, value) in [
            ("binary_format_major_version", u16v(2)),
            ("binary_format_minor_version", u16v(0)),
            ("build_epoch", vec![0x08, 0x02, 0, 0, 0, 0, 0, 0, 0, 1]),
            ("database_type", string("Test-ASN")),
            (
                "description",
                [vec![0xE1], string("en"), string("Test")].concat(),
            ),
            ("ip_version", u16v(4)),
            ("languages", [vec![0x01, 0x04], string("en")].concat()),
            ("node_count", u32v(NODES)),
            ("record_size", u16v(24)),
        ] {
            meta.extend(string(name));
            meta.extend(value);
        }
        let mut out = tree;
        out.extend([0; 16]);
        out.extend(first);
        out.extend(second);
        out.extend(b"\xAB\xCD\xEFMaxMind.com");
        out.extend(meta);
        out
    }
    fn asn_config(rules: &str, database: Option<PathBuf>) -> Result<Config, Error> {
        Ok(Config {
            access: Some(AccessConfig {
                asn_database: database,
                policy: toml::from_str(rules)?,
                ..Default::default()
            }),
            ..Default::default()
        })
    }
    #[test]
    fn asn_rules_use_a_database_and_fail_closed_without_one() -> TestResult {
        let dir = temp_dir("asn")?;
        let path = dir.join("asn.mmdb");
        std::fs::write(&path, asn_database())?;
        let deny = Access::build(&asn_config("asns_deny=[64500]", Some(path.clone()))?)?;
        assert_eq!(
            deny.evaluate("8.1.1.1".parse()?, None, None),
            Err(Denial::AsnDenied)
        );
        assert_eq!(deny.evaluate("9.1.1.1".parse()?, None, None), Ok(()));
        // An address the database does not know passes a deny list...
        assert_eq!(deny.evaluate("1.1.1.1".parse()?, None, None), Ok(()));
        let allow = Access::build(&asn_config("asns_allow=[64501]", Some(path.clone()))?)?;
        assert_eq!(allow.evaluate("9.1.1.1".parse()?, None, None), Ok(()));
        assert_eq!(
            allow.evaluate("8.1.1.1".parse()?, None, None),
            Err(Denial::AsnNotAllowed)
        );
        // ...but fails an allow list, as do private addresses.
        assert_eq!(
            allow.evaluate("1.1.1.1".parse()?, None, None),
            Err(Denial::AsnNotAllowed)
        );
        assert_eq!(
            allow.evaluate("10.0.0.1".parse()?, None, None),
            Err(Denial::AsnNotAllowed)
        );
        // A mount adds to the global rules.
        let mount = policy("asns_deny=[64501]")?;
        let open = Access::build(&asn_config("", Some(path.clone()))?)?;
        assert_eq!(
            open.evaluate("9.1.1.1".parse()?, None, Some(&mount)),
            Err(Denial::AsnDenied)
        );
        assert_eq!(
            open.evaluate("8.1.1.1".parse()?, None, Some(&mount)),
            Ok(())
        );
        // The bundled database is used when no file is configured.
        assert!(Access::build(&asn_config("", None)?).is_ok());
        let bundled = Access::build(&asn_config("asns_deny=[15169]", None)?)?;
        for ip in ["8.8.8.8", "2001:4860:4860::8888"] {
            assert_eq!(
                bundled.evaluate(ip.parse()?, None, None),
                Err(Denial::AsnDenied)
            );
        }
        assert_eq!(bundled.evaluate("1.1.1.1".parse()?, None, None), Ok(()));
        let mut config = asn_config("", None)?;
        config.mounts.push(toml::from_str(
            "path='/a'\nsecret='0123456789abcdef'\n[access]\nasns_deny=[1]",
        )?);
        assert!(Access::build(&config).is_ok());
        for bad in [&b"not a database"[..], &[]] {
            std::fs::write(&path, bad)?;
            assert!(Access::build(&asn_config("asns_deny=[1]", Some(path.clone()))?).is_err());
        }
        assert!(Access::build(&asn_config("asns_deny=[1]", Some(dir.join("absent")))?).is_err());
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn asn_rule_and_per_address_limit_validation() -> TestResult {
        assert!(policy("asns_deny=[0]").is_err());
        assert!(policy("asns_allow=[0]").is_err());
        assert!(policy("listeners_per_ip=1000001").is_err());
        let info = policy("asns_deny=[64500,64500,64501]\nlisteners_per_ip=3")?;
        assert_eq!(info.info().asns_deny, vec![64500, 64501]);
        assert_eq!(info.listeners_per_ip(), 3);
        assert!(info.enabled());
        assert_eq!(policy("")?.listeners_per_ip(), 0);
        Ok(())
    }
}

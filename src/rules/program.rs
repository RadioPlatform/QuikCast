//! Compilation (names, types, limits) and evaluation. A compiled [`Program`] is
//! immutable apart from hit counters; evaluating it allocates nothing.
use super::{
    lexer::Pos,
    lists::{IpRange, ListData, ListKind, RangeSet, Remote},
    parser::{ActionAst, CmpOp, Expect, Expr, Item, Lit},
};
use crate::error::Error;
use std::{
    cell::Cell,
    collections::HashMap,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

pub(crate) const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_RULES: usize = 1_000;
const MAX_LETS: usize = 1_000;
const MAX_TESTS: usize = 500;
const MAX_NODES: usize = 50_000;
const MAX_LIST_ITEMS: usize = 10_000;
const MAX_LISTS: usize = 64;
const MAX_REMOTE_LISTS: usize = 32;
const MAX_MATCH_BYTES: usize = 256;
const MAX_BAN: u64 = crate::bans::MAX_BAN_SECONDS;
const KEYWORDS: &[&str] = &[
    "let", "allow", "deny", "log", "ban", "send", "limit", "when", "default", "source", "test",
    "in", "unknown", "true", "false", "load", "timezone", "header", "query", "server",
];
const MAX_RATE_WINDOWS: usize = 8;

/// What kind of request is being decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Stream,
    Hls,
    Playlist,
    Source,
}
impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Stream => "stream",
            Self::Hls => "hls",
            Self::Playlist => "playlist",
            Self::Source => "source",
        }
    }
    pub(crate) fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "stream" => Self::Stream,
            "hls" => Self::Hls,
            "playlist" => Self::Playlist,
            "source" => Self::Source,
            _ => return None,
        })
    }
}
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

/// A text value of the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Text {
    Ua,
    Mount,
    Referer,
    Host,
    Kind,
    Day,
    Header(http::HeaderName),
    Query(Box<str>),
}
/// A number the server knows at request time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Number {
    /// Connections from this address within the window (seconds), this one included.
    IpRate(u32),
    IpListeners,
    MountListeners,
    ServerListeners,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    Ip,
    Country,
    Asn,
    Time,
    Text(Text),
    Number(Number),
}
impl Field {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "ip" => Self::Ip,
            "country" => Self::Country,
            "asn" => Self::Asn,
            "time" => Self::Time,
            "ua" => Self::Text(Text::Ua),
            "mount" => Self::Text(Text::Mount),
            "referer" => Self::Text(Text::Referer),
            "host" => Self::Text(Text::Host),
            "kind" => Self::Text(Text::Kind),
            "day" => Self::Text(Text::Day),
            _ => return None,
        })
    }
    fn name(&self) -> String {
        match self {
            Self::Ip => "ip".into(),
            Self::Country => "country".into(),
            Self::Asn => "asn".into(),
            Self::Time => "time".into(),
            Self::Text(Text::Ua) => "ua".into(),
            Self::Text(Text::Mount) => "mount".into(),
            Self::Text(Text::Referer) => "referer".into(),
            Self::Text(Text::Host) => "host".into(),
            Self::Text(Text::Kind) => "kind".into(),
            Self::Text(Text::Day) => "day".into(),
            Self::Text(Text::Header(name)) => format!("header({:?})", name.as_str()),
            Self::Text(Text::Query(name)) => format!("query({name:?})"),
            Self::Number(Number::IpRate(window)) => {
                format!("ip.rate({})", duration_text(u64::from(*window)))
            }
            Self::Number(Number::IpListeners) => "ip.listeners".into(),
            Self::Number(Number::MountListeners) => "mount.listeners".into(),
            Self::Number(Number::ServerListeners) => "server.listeners".into(),
        }
    }
}

#[derive(Clone)]
pub(crate) enum ListRef {
    Local(Arc<ListData>),
    Remote(Arc<Remote>),
}
impl ListRef {
    /// Run `f` on the list's current contents. A remote list that is empty in tests
    /// (`remote_empty`) answers `empty`.
    fn read<R>(&self, remote_empty: bool, empty: R, f: impl FnOnce(&ListData) -> R) -> R {
        match self {
            Self::Local(data) => f(data),
            Self::Remote(_) if remote_empty => empty,
            Self::Remote(remote) => f(&remote.data.load()),
        }
    }
    fn contains(&self, ip: IpAddr, remote_empty: bool) -> bool {
        self.read(remote_empty, false, |data| data.has_ip(ip))
    }
}
/// A set of strings for `in`, `has`, `starts` and `ends`: written in the rules file, or loaded.
#[derive(Clone)]
pub(crate) enum TextSet {
    Inline(Box<[Box<str>]>),
    List(ListRef),
}
impl TextSet {
    fn any(&self, remote_empty: bool, mut test: impl FnMut(&str) -> bool) -> bool {
        match self {
            Self::Inline(items) => items.iter().any(|s| test(s)),
            Self::List(list) => list.read(remote_empty, false, |data| {
                data.text().iter().any(|s| test(s))
            }),
        }
    }
}
#[derive(Clone)]
pub(crate) enum IpTest {
    Range(IpRange),
    Set(ListRef),
}
#[derive(Clone)]
pub(crate) enum CodeTest<T> {
    Eq(T),
    In(Box<[T]>),
    Unknown,
}
impl<T: PartialEq + Copy> CodeTest<T> {
    fn eval(&self, value: Option<T>) -> bool {
        match self {
            Self::Eq(want) => value == Some(*want),
            Self::In(set) => value.is_some_and(|v| set.contains(&v)),
            Self::Unknown => value.is_none(),
        }
    }
}
#[derive(Clone)]
pub(crate) enum StrTest {
    Eq(Box<str>),
    In(TextSet),
    Has(TextSet),
    Starts(TextSet),
    Ends(TextSet),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NumOp {
    Eq,
    NotEq,
    Gt,
    Ge,
    Lt,
    Le,
}
#[derive(Clone)]
pub(crate) enum Cond {
    Const(bool),
    And(Box<[Cond]>),
    Or(Box<[Cond]>),
    Not(Box<Cond>),
    Ip(IpTest),
    Country(CodeTest<[u8; 2]>),
    Asn(CodeTest<u32>),
    /// `country in list` for a loaded list.
    CountryList(ListRef),
    /// `asn in list` for a loaded list.
    AsnList(ListRef),
    Str(Text, StrTest),
    Num(Number, NumOp, u64),
    /// Local time of day in `[start, end)`, in minutes; wraps past midnight when `end < start`.
    Time(u32, u32),
}
impl Cond {
    fn nodes(&self) -> usize {
        match self {
            Self::And(items) | Self::Or(items) => 1 + items.iter().map(Self::nodes).sum::<usize>(),
            Self::Not(inner) => 1 + inner.nodes(),
            _ => 1,
        }
    }
    fn visit(&self, f: &mut impl FnMut(&Cond)) {
        f(self);
        match self {
            Self::And(items) | Self::Or(items) => items.iter().for_each(|c| c.visit(f)),
            Self::Not(inner) => inner.visit(f),
            _ => {}
        }
    }
    /// `Err` only when a GeoIP/ASN database lookup failed; the caller refuses.
    fn eval(&self, request: &Request<'_>) -> Result<bool, ()> {
        Ok(match self {
            Self::Const(value) => *value,
            Self::And(items) => {
                for item in items {
                    if !item.eval(request)? {
                        return Ok(false);
                    }
                }
                true
            }
            Self::Or(items) => {
                for item in items {
                    if item.eval(request)? {
                        return Ok(true);
                    }
                }
                false
            }
            Self::Not(inner) => !inner.eval(request)?,
            Self::Ip(IpTest::Range(range)) => range.contains(request.visit.ip),
            Self::Ip(IpTest::Set(list)) => list.contains(request.visit.ip, request.remote_empty),
            Self::Country(test) => test.eval(request.country()?),
            Self::Asn(test) => test.eval(request.asn()?),
            Self::CountryList(list) => request.country()?.is_some_and(|code| {
                list.read(request.remote_empty, false, |data| data.has_country(code))
            }),
            Self::AsnList(list) => request.asn()?.is_some_and(|number| {
                list.read(request.remote_empty, false, |data| data.has_asn(number))
            }),
            Self::Str(text, test) => {
                let value = request.text(text);
                let empty = request.remote_empty;
                match test {
                    StrTest::Eq(want) => value == &**want,
                    StrTest::In(set) => set.any(empty, |s| value == s),
                    StrTest::Has(set) => set.any(empty, |s| value.contains(s)),
                    StrTest::Starts(set) => set.any(empty, |s| value.starts_with(s)),
                    StrTest::Ends(set) => set.any(empty, |s| value.ends_with(s)),
                }
            }
            Self::Num(number, op, want) => {
                let value = request.number(*number);
                match op {
                    NumOp::Eq => value == *want,
                    NumOp::NotEq => value != *want,
                    NumOp::Gt => value > *want,
                    NumOp::Ge => value >= *want,
                    NumOp::Lt => value < *want,
                    NumOp::Le => value <= *want,
                }
            }
            Self::Time(start, end) => {
                let now = request.minute_of_day();
                if start <= end {
                    (*start..*end).contains(&now)
                } else {
                    now >= *start || now < *end
                }
            }
        })
    }
}

/// Country and ASN lookups, provided by the access databases.
pub(crate) trait Geo {
    /// `Ok(None)` for private and unlisted addresses, `Err` for a damaged database.
    fn country(&self, ip: IpAddr) -> Result<Option<[u8; 2]>, ()>;
    fn asn(&self, ip: IpAddr) -> Result<Option<u32>, ()>;
}
/// What the server knows right now. Each value is asked for only if a reached rule needs it.
pub(crate) trait Live {
    /// Connections from this address in the last `window` seconds, this one included.
    fn ip_rate(&self, window: u32) -> u64;
    fn ip_listeners(&self) -> u64;
    fn mount_listeners(&self) -> u64;
    fn server_listeners(&self) -> u64;
    fn unix_time(&self) -> i64;
}

/// The request being decided.
pub(crate) struct Visit<'a> {
    pub ip: IpAddr,
    pub mount: &'a str,
    pub kind: Kind,
    pub headers: &'a http::HeaderMap,
    /// The raw query string, without `?`.
    pub query: &'a str,
}

type Lazy<T> = Cell<Option<Result<Option<T>, ()>>>;
/// One visitor. Lookups run at most once, and only if a reached rule needs them.
pub(crate) struct Request<'a> {
    visit: Visit<'a>,
    geo: &'a dyn Geo,
    live: &'a dyn Live,
    country: Lazy<[u8; 2]>,
    asn: Lazy<u32>,
    /// Minutes east of UTC for `time` and `day`.
    offset: Cell<i32>,
    /// User-Agent, Referer and Host, looked up once each.
    common: [Cell<Option<&'a str>>; 3],
    remote_empty: bool,
    counting: bool,
}
fn header(headers: &http::HeaderMap, name: impl http::header::AsHeaderName) -> &str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}
fn without_port(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    }
}
fn query_value<'a>(query: &'a str, key: &str) -> &'a str {
    query
        .split('&')
        .find_map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (name == key).then_some(value)
        })
        .unwrap_or("")
}
impl<'a> Request<'a> {
    pub(crate) fn new(visit: Visit<'a>, geo: &'a dyn Geo, live: &'a dyn Live) -> Self {
        Self {
            visit: Visit {
                ip: crate::client::canonical_ip(visit.ip),
                ..visit
            },
            geo,
            live,
            country: Cell::new(None),
            asn: Cell::new(None),
            offset: Cell::new(0),
            common: Default::default(),
            remote_empty: false,
            counting: true,
        }
    }
    /// For tests and `--explain`: no hit counting, optional fixed lookups.
    pub(crate) fn offline(
        mut self,
        country: Option<Option<[u8; 2]>>,
        asn: Option<Option<u32>>,
        remote_empty: bool,
    ) -> Self {
        self.country = Cell::new(country.map(Ok));
        self.asn = Cell::new(asn.map(Ok));
        self.remote_empty = remote_empty;
        self.counting = false;
        self
    }
    pub(crate) fn ip(&self) -> IpAddr {
        self.visit.ip
    }
    pub(crate) fn country(&self) -> Result<Option<[u8; 2]>, ()> {
        if let Some(value) = self.country.get() {
            return value;
        }
        let value = self.geo.country(self.visit.ip);
        self.country.set(Some(value));
        value
    }
    pub(crate) fn asn(&self) -> Result<Option<u32>, ()> {
        if let Some(value) = self.asn.get() {
            return value;
        }
        let value = self.geo.asn(self.visit.ip);
        self.asn.set(Some(value));
        value
    }
    fn local_seconds(&self) -> i64 {
        self.live.unix_time() + i64::from(self.offset.get()) * 60
    }
    fn minute_of_day(&self) -> u32 {
        (self.local_seconds().rem_euclid(86_400) / 60) as u32
    }
    fn weekday(&self) -> usize {
        // 1970-01-01 was a Thursday; index 0 is Monday.
        (self.local_seconds().div_euclid(86_400) + 3).rem_euclid(7) as usize
    }
    fn cached(&self, slot: usize, find: impl FnOnce() -> &'a str) -> &'a str {
        if let Some(value) = self.common[slot].get() {
            return value;
        }
        let value = find();
        self.common[slot].set(Some(value));
        value
    }
    fn text(&self, text: &Text) -> &'a str {
        let headers = self.visit.headers;
        match text {
            Text::Ua => self.cached(0, || header(headers, http::header::USER_AGENT)),
            Text::Referer => self.cached(1, || header(headers, http::header::REFERER)),
            Text::Host => self.cached(2, || without_port(header(headers, http::header::HOST))),
            Text::Mount => self.visit.mount,
            Text::Kind => self.visit.kind.name(),
            Text::Day => DAYS[self.weekday()],
            Text::Header(name) => header(headers, name),
            Text::Query(key) => query_value(self.visit.query, key),
        }
    }
    fn number(&self, number: Number) -> u64 {
        match number {
            Number::IpRate(window) => self.live.ip_rate(window),
            Number::IpListeners => self.live.ip_listeners(),
            Number::MountListeners => self.live.mount_listeners(),
            Number::ServerListeners => self.live.server_listeners(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Allow,
    Deny,
    Log,
    Ban(Duration),
    Send(Box<str>),
    Limit(Duration),
}
impl Action {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Allow => "allow".into(),
            Self::Deny => "deny".into(),
            Self::Log => "log".into(),
            Self::Ban(d) => format!("ban {}", duration_text(d.as_secs())),
            Self::Send(mount) => format!("send {mount:?}"),
            Self::Limit(d) => format!("limit {}", duration_text(d.as_secs())),
        }
    }
}
fn duration_text(seconds: u64) -> String {
    for (unit, size) in [("d", 86_400), ("h", 3600), ("m", 60)] {
        if seconds.is_multiple_of(size) {
            return format!("{}{unit}", seconds / size);
        }
    }
    format!("{seconds}s")
}

pub(crate) struct Rule {
    /// The `label:` in front of the rule, if it has one.
    pub label: Option<Box<str>>,
    pub action: Action,
    pub cond: Cond,
    pub line: u32,
    pub hits: AtomicU64,
}
impl Rule {
    /// How logs, `--explain` and test failures name the rule.
    pub(crate) fn display(&self) -> String {
        match &self.label {
            Some(label) => label.to_string(),
            None => format!("line {}", self.line),
        }
    }
}
#[derive(Default)]
pub(crate) struct Scope {
    pub rules: Vec<Rule>,
    pub default_allow: bool,
    /// Minutes east of UTC for `time` and `day` (the file's `timezone`).
    pub offset: i32,
}

#[derive(Clone, Copy)]
pub(crate) enum Verdict<'p> {
    /// `None`: no rule decided and the default is allow.
    Allow(Option<&'p Rule>),
    /// `None`: the default is deny.
    Deny(Option<&'p Rule>),
    Ban(&'p Rule, Duration),
    /// Redirect the listener to another mount.
    Send(&'p Rule, &'p str),
    /// A GeoIP or ASN database lookup failed; the request is refused.
    LookupError,
}
impl Verdict<'_> {
    pub(crate) fn allowed(&self) -> bool {
        matches!(self, Self::Allow(_))
    }
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Allow(Some(rule)) => format!("allow by {}", rule.display()),
            Self::Allow(None) => "allow (default)".into(),
            Self::Deny(Some(rule)) => format!("deny by {}", rule.display()),
            Self::Deny(None) => "deny (default)".into(),
            Self::Ban(rule, ttl) => {
                format!("ban {} by {}", duration_text(ttl.as_secs()), rule.display())
            }
            Self::Send(rule, mount) => format!("send to {mount} by {}", rule.display()),
            Self::LookupError => "deny (GeoIP/ASN database lookup failed)".into(),
        }
    }
}
/// The decision plus what the non-deciding rules on the way added.
pub(crate) struct Outcome<'p> {
    pub verdict: Verdict<'p>,
    /// Hits on `log` rules.
    pub logged: u32,
    /// The shortest `limit` that matched, with its rule.
    pub limit: Option<(Duration, &'p Rule)>,
}
impl Outcome<'_> {
    pub(crate) fn describe(&self) -> String {
        match (&self.verdict, self.limit) {
            (Verdict::Allow(_), Some((cap, rule))) => format!(
                "{}, session limited to {} by {}",
                self.verdict.describe(),
                duration_text(cap.as_secs()),
                rule.display()
            ),
            _ => self.verdict.describe(),
        }
    }
}

impl Scope {
    /// Run the rules for one visitor. `trace` sees every rule reached and whether it matched.
    pub(crate) fn evaluate<'p>(
        &'p self,
        request: &Request<'_>,
        mut trace: impl FnMut(&Rule, bool),
    ) -> Outcome<'p> {
        request.offset.set(self.offset);
        let mut logged = 0;
        let mut limit: Option<(Duration, &Rule)> = None;
        let outcome = |verdict, logged, limit| Outcome {
            verdict,
            logged,
            limit,
        };
        for rule in &self.rules {
            let Ok(matched) = rule.cond.eval(request) else {
                return outcome(Verdict::LookupError, logged, limit);
            };
            trace(rule, matched);
            if !matched {
                continue;
            }
            if request.counting {
                rule.hits.fetch_add(1, Ordering::Relaxed);
            }
            let verdict = match &rule.action {
                Action::Log => {
                    logged += 1;
                    if request.counting {
                        tracing::debug!(rule = %rule.display(), remote_ip = %request.visit.ip, mount = %request.visit.mount, "rules: log rule matched");
                    }
                    continue;
                }
                Action::Limit(cap) => {
                    if limit.is_none_or(|(current, _)| *cap < current) {
                        limit = Some((*cap, rule));
                    }
                    continue;
                }
                Action::Allow => Verdict::Allow(Some(rule)),
                Action::Deny => Verdict::Deny(Some(rule)),
                Action::Ban(ttl) => Verdict::Ban(rule, *ttl),
                Action::Send(mount) => Verdict::Send(rule, mount),
            };
            return outcome(verdict, logged, limit);
        }
        let verdict = if self.default_allow {
            Verdict::Allow(None)
        } else {
            Verdict::Deny(None)
        };
        outcome(verdict, logged, limit)
    }
}

/// Fixed request-time values for tests and `--explain`.
#[derive(Clone)]
pub(crate) struct Fixed {
    pub rate: u64,
    pub ip_listeners: u64,
    pub mount_listeners: u64,
    pub server_listeners: u64,
    pub unix: i64,
}
impl Live for Fixed {
    fn ip_rate(&self, _: u32) -> u64 {
        self.rate
    }
    fn ip_listeners(&self) -> u64 {
        self.ip_listeners
    }
    fn mount_listeners(&self) -> u64 {
        self.mount_listeners
    }
    fn server_listeners(&self) -> u64 {
        self.server_listeners
    }
    fn unix_time(&self) -> i64 {
        self.unix
    }
}
/// Monday 2024-01-01 00:00 UTC: tests run on this Monday unless they set `day`.
const TEST_MONDAY: i64 = 1_704_067_200;
/// Seconds since the epoch at local `minutes` on weekday `day` (0 = Monday) of the test week.
pub(crate) fn test_clock(day: usize, minutes: u32, offset: i32) -> i64 {
    TEST_MONDAY + day as i64 * 86_400 + i64::from(minutes) * 60 - i64::from(offset) * 60
}
pub(crate) fn weekday_index(text: &str) -> Option<usize> {
    DAYS.iter().position(|d| *d == text)
}

/// One imaginary visitor for tests and `--explain`.
pub(crate) struct Probe {
    pub ip: IpAddr,
    pub mount: String,
    pub kind: Kind,
    pub headers: http::HeaderMap,
    pub query: String,
    pub country: Option<Option<[u8; 2]>>,
    pub asn: Option<Option<u32>>,
    pub fixed: Fixed,
    /// Local time and weekday overrides, applied in the file's timezone.
    pub time: Option<u32>,
    pub day: Option<usize>,
}

struct TestCase {
    source: bool,
    expect: Expect,
    rule: Option<String>,
    probe: Probe,
    line: u32,
}

pub(crate) struct ListInfo {
    pub name: String,
    pub source: String,
    pub remote: Option<Arc<Remote>>,
    pub local_entries: usize,
}

pub(crate) struct Program {
    pub file: PathBuf,
    pub listener: Scope,
    pub source: Scope,
    pub lists: Vec<ListInfo>,
    tests: Vec<TestCase>,
    pub needs_asn: bool,
    /// Distinct `ip.rate(…)` windows, in seconds; the server counts connections only for these.
    pub rate_windows: Vec<u32>,
    /// Whether any rule reads `ip.listeners`; the server then counts listeners per address.
    pub needs_ip_listeners: bool,
    pub offset: i32,
    pub loaded_at: u64,
}

#[derive(Clone)]
enum Val {
    Cond(Cond),
    Field(Field),
    Str(String),
    Num(u64),
    Dur,
    Time(u32),
    Net(IpRange),
    Country([u8; 2]),
    Asn(u32),
    Unknown,
    IpSet(ListRef),
    AsnList(ListRef),
    CountryList(ListRef),
    TextList(ListRef),
    Countries(Vec<[u8; 2]>),
    Asns(Vec<u32>),
    Strs(Vec<String>),
}
impl Val {
    fn kind(&self) -> String {
        match self {
            Self::Cond(_) => "a condition".into(),
            Self::Field(field) => format!("the {} field", field.name()),
            Self::Str(_) => "a string".into(),
            Self::Num(_) => "a number".into(),
            Self::Dur => "a duration".into(),
            Self::Time(_) => "a time".into(),
            Self::Net(_) => "an IP address".into(),
            Self::Country(_) => "a country code".into(),
            Self::Asn(_) => "an ASN".into(),
            Self::Unknown => "`unknown`".into(),
            Self::IpSet(_) => "an IP list".into(),
            Self::AsnList(_) => "an ASN list".into(),
            Self::CountryList(_) => "a country list".into(),
            Self::TextList(_) => "a text list".into(),
            Self::Countries(_) => "a list of countries".into(),
            Self::Asns(_) => "a list of ASNs".into(),
            Self::Strs(_) => "a list of strings".into(),
        }
    }
}

type CompileError = (Pos, String);

struct Compiler<'a> {
    base: &'a Path,
    cache_dir: Option<&'a Path>,
    old: Option<&'a Program>,
    lists: Vec<ListInfo>,
    remote_count: usize,
    lets: usize,
    let_names: std::collections::HashSet<String>,
    /// Compiling the `source { }` section, where per-listener values do not exist.
    in_source: bool,
    /// The file's `timezone`, once seen.
    offset: Option<i32>,
}

fn lit_val(lit: &Lit) -> Val {
    match lit {
        Lit::Str(s) => Val::Str(s.clone()),
        Lit::Num(n) => Val::Num(*n),
        Lit::Dur(_) => Val::Dur,
        Lit::Time(t) => Val::Time(*t),
        Lit::Net(n) => Val::Net(*n),
        Lit::Country(c) => Val::Country(*c),
        Lit::Asn(a) => Val::Asn(*a),
        Lit::Unknown => Val::Unknown,
        Lit::Bool(b) => Val::Cond(Cond::Const(*b)),
    }
}
fn match_text(value: String, pos: Pos) -> Result<Box<str>, CompileError> {
    if value.is_empty() || value.len() > MAX_MATCH_BYTES {
        return Err((
            pos,
            format!("match text must be 1 to {MAX_MATCH_BYTES} bytes"),
        ));
    }
    Ok(value.into_boxed_str())
}

impl Compiler<'_> {
    fn value(&mut self, expr: &Expr, env: &HashMap<String, Val>) -> Result<Val, CompileError> {
        match expr {
            Expr::Name(name, pos) => {
                if let Some(field) = Field::parse(name) {
                    return Ok(Val::Field(field));
                }
                if name == "server" {
                    return Err((*pos, "`server` needs a property: server.listeners".into()));
                }
                env.get(name).cloned().ok_or_else(|| {
                    (
                        *pos,
                        format!("`{name}` is not defined; define it with `let` above"),
                    )
                })
            }
            Expr::Lit(lit, _) => Ok(lit_val(lit)),
            Expr::List(items, pos) => self.list(items, *pos),
            Expr::Load { pos, .. } => Err((*pos, "load() can only be used in `let`".into())),
            Expr::Cmp {
                left,
                op,
                right,
                pos,
            } => {
                let left = self.value(left, env)?;
                let right = self.value(right, env)?;
                Ok(Val::Cond(compare(left, *op, right, *pos)?))
            }
            Expr::Call {
                target,
                method,
                args,
                pos,
            } => {
                if let Expr::Name(name, _) = &**target
                    && name == "ip"
                    && method == "rate"
                {
                    let [Expr::Lit(Lit::Dur(window), _)] = args.as_slice() else {
                        return Err((*pos, "`ip.rate()` takes a window such as `1m`".into()));
                    };
                    if !(10..=3600).contains(window) {
                        return Err((*pos, "the `ip.rate()` window is between 10s and 1h".into()));
                    }
                    if self.in_source {
                        return Err((*pos, "`ip.rate()` is only available for listeners".into()));
                    }
                    return Ok(Val::Field(Field::Number(Number::IpRate(*window as u32))));
                }
                let target = self.value(target, env)?;
                let args = args
                    .iter()
                    .map(|a| self.value(a, env))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Val::Cond(call(target, method, args, *pos)?))
            }
            Expr::Prop { target, name, pos } => {
                let owner = match &**target {
                    Expr::Name(owner, _) => owner.as_str(),
                    _ => "",
                };
                let number = match (owner, name.as_str()) {
                    ("ip", "listeners") => Number::IpListeners,
                    ("mount", "listeners") => Number::MountListeners,
                    ("server", "listeners") => Number::ServerListeners,
                    _ => {
                        return Err((
                            *pos,
                            format!(
                                "unknown property `.{name}`; use ip.listeners, mount.listeners or server.listeners"
                            ),
                        ));
                    }
                };
                if self.in_source && number == Number::IpListeners {
                    return Err((
                        *pos,
                        "`ip.listeners` is only available for listeners".into(),
                    ));
                }
                Ok(Val::Field(Field::Number(number)))
            }
            Expr::Func { name, args, pos } => {
                let [Expr::Lit(Lit::Str(arg), _)] = args.as_slice() else {
                    return Err((*pos, format!("`{name}()` takes one name in quotes")));
                };
                match name.as_str() {
                    "header" => {
                        let header =
                            http::HeaderName::from_bytes(arg.to_ascii_lowercase().as_bytes())
                                .map_err(|_| {
                                    (*pos, format!("{arg:?} is not a valid header name"))
                                })?;
                        Ok(Val::Field(Field::Text(Text::Header(header))))
                    }
                    "query" => {
                        if arg.is_empty() || arg.len() > 64 || arg.contains(['&', '=', '#']) {
                            return Err((
                                *pos,
                                "a query parameter name is 1 to 64 characters without & = or #"
                                    .into(),
                            ));
                        }
                        Ok(Val::Field(Field::Text(Text::Query(
                            arg.clone().into_boxed_str(),
                        ))))
                    }
                    "load" => Err((*pos, "load() can only be used in `let`".into())),
                    _ => Err((
                        *pos,
                        format!("unknown function `{name}()`; use header() or query()"),
                    )),
                }
            }
            Expr::Not(inner, _) => Ok(Val::Cond(Cond::Not(Box::new(self.cond(inner, env)?)))),
            Expr::And(items) => Ok(Val::Cond(Cond::And(
                items
                    .iter()
                    .map(|e| self.cond(e, env))
                    .collect::<Result<_, _>>()?,
            ))),
            Expr::Or(items) => Ok(Val::Cond(Cond::Or(
                items
                    .iter()
                    .map(|e| self.cond(e, env))
                    .collect::<Result<_, _>>()?,
            ))),
        }
    }
    fn cond(&mut self, expr: &Expr, env: &HashMap<String, Val>) -> Result<Cond, CompileError> {
        match self.value(expr, env)? {
            Val::Cond(cond) => Ok(cond),
            other => Err((
                expr.pos(),
                format!("expected a condition, found {}", other.kind()),
            )),
        }
    }
    fn list(&mut self, items: &[(Lit, Pos)], pos: Pos) -> Result<Val, CompileError> {
        if items.is_empty() {
            return Err((pos, "a list needs at least one item".into()));
        }
        if items.len() > MAX_LIST_ITEMS {
            return Err((pos, format!("a list holds at most {MAX_LIST_ITEMS} items")));
        }
        let mismatch =
            |at: Pos, first: &str| Err((at, format!("every item in this list must be {first}")));
        match &items[0].0 {
            Lit::Net(_) => {
                let mut ranges = Vec::new();
                for (lit, at) in items {
                    let Lit::Net(range) = lit else {
                        return mismatch(*at, "an IP address or range");
                    };
                    ranges.push(*range);
                }
                Ok(Val::IpSet(ListRef::Local(Arc::new(ListData::Ip(
                    RangeSet::new(&ranges),
                )))))
            }
            Lit::Country(_) => {
                let mut codes = Vec::new();
                for (lit, at) in items {
                    let Lit::Country(code) = lit else {
                        return mismatch(*at, "a country code");
                    };
                    if !codes.contains(code) {
                        codes.push(*code);
                    }
                }
                Ok(Val::Countries(codes))
            }
            Lit::Asn(_) => {
                let mut numbers = Vec::new();
                for (lit, at) in items {
                    let Lit::Asn(number) = lit else {
                        return mismatch(*at, "an ASN such as AS16509");
                    };
                    if !numbers.contains(number) {
                        numbers.push(*number);
                    }
                }
                Ok(Val::Asns(numbers))
            }
            Lit::Str(_) => {
                let mut texts = Vec::new();
                for (lit, at) in items {
                    let Lit::Str(text) = lit else {
                        return mismatch(*at, "a string");
                    };
                    texts.push(text.clone());
                }
                Ok(Val::Strs(texts))
            }
            _ => Err((
                items[0].1,
                "lists hold IP addresses, countries, ASNs or strings".into(),
            )),
        }
    }
    fn load(
        &mut self,
        name: &str,
        source: &str,
        options: &[(String, Lit, Pos)],
        pos: Pos,
    ) -> Result<Val, CompileError> {
        if self.lists.len() >= MAX_LISTS {
            return Err((pos, format!("at most {MAX_LISTS} lists can be loaded")));
        }
        if source.starts_with("http://") {
            return Err((pos, "lists from URLs must use https://".into()));
        }
        let mut kind = ListKind::Ip;
        for (option, lit, at) in options {
            if option == "as" {
                let Lit::Str(word) = lit else {
                    return Err((*at, "`as` takes a name in quotes, such as \"asn\"".into()));
                };
                kind = ListKind::parse(word).ok_or((
                    *at,
                    format!(
                        "unknown list type {word:?}; use \"ip\", \"asn\", \"country\" or \"text\""
                    ),
                ))?;
            }
        }
        if !source.starts_with("https://") {
            if let Some((option, _, at)) = options.iter().find(|(option, _, _)| option != "as") {
                return Err((*at, format!("`{option}` only applies to lists from URLs")));
            }
            let path = confine(self.base, source).map_err(|message| (pos, message))?;
            let set = super::lists::read_file(&path, kind).map_err(|e| (pos, e.to_string()))?;
            let entries = set.len();
            self.lists.push(ListInfo {
                name: name.into(),
                source: source.into(),
                remote: None,
                local_entries: entries,
            });
            return Ok(typed_list(kind, ListRef::Local(Arc::new(set))));
        }
        if self.remote_count >= MAX_REMOTE_LISTS {
            return Err((
                pos,
                format!("at most {MAX_REMOTE_LISTS} lists can come from URLs"),
            ));
        }
        if crate::relay::config::Endpoint::parse(source).is_err() {
            return Err((pos, "invalid list URL".into()));
        }
        let mut every = 3600;
        let mut max_drop = 50u8;
        let mut token = None;
        for (option, lit, at) in options {
            match (option.as_str(), lit) {
                ("as", _) => {}
                ("every", Lit::Dur(seconds)) => {
                    if !(300..=7 * 86_400).contains(seconds) {
                        return Err((*at, "`every` must be between 5m and 7d".into()));
                    }
                    every = *seconds;
                }
                ("max_drop", Lit::Num(percent)) => {
                    max_drop = u8::try_from(*percent)
                        .ok()
                        .filter(|p| *p <= 100)
                        .ok_or((*at, "`max_drop` is a percentage from 0 to 100".to_owned()))?;
                }
                ("token_file", Lit::Str(path)) => {
                    let path = self.base.join(path);
                    let bytes = crate::secrets::read(&path, "token_file", 4096)
                        .map_err(|e| (*at, e.to_string()))?;
                    if bytes.is_empty()
                        || bytes.len() > 4096
                        || bytes.iter().any(|b| !b.is_ascii_graphic())
                    {
                        return Err((
                            *at,
                            "token_file must hold 1 to 4096 printable characters without spaces"
                                .into(),
                        ));
                    }
                    token = Some(bytes);
                }
                ("every" | "max_drop" | "token_file", _) => {
                    return Err((*at, format!("wrong kind of value for `{option}`")));
                }
                _ => {
                    return Err((
                        *at,
                        format!("unknown option `{option}`; use as, every, token_file or max_drop"),
                    ));
                }
            }
        }
        let every = Duration::from_secs(every);
        let key = Remote::key(source, kind, every, max_drop, token.as_deref());
        let reused = self.old.and_then(|old| {
            old.lists
                .iter()
                .filter_map(|l| l.remote.as_ref())
                .find(|r| r.key == key)
                .cloned()
        });
        let remote = match reused {
            Some(remote) => remote,
            None => Arc::new(
                Remote::new(source.into(), kind, every, max_drop, token, self.cache_dir)
                    .map_err(|e| (pos, e.to_string()))?,
            ),
        };
        self.remote_count += 1;
        self.lists.push(ListInfo {
            name: name.into(),
            source: super::lists::redact(source),
            remote: Some(remote.clone()),
            local_entries: 0,
        });
        Ok(typed_list(kind, ListRef::Remote(remote)))
    }
}

/// Resolve a `load()` path and require it to stay inside the rules file's folder. The real
/// path is checked, so `..`, absolute paths elsewhere and symlinks that leave the folder
/// are all refused.
fn confine(base: &Path, source: &str) -> Result<PathBuf, String> {
    let base = if base.as_os_str().is_empty() {
        Path::new(".")
    } else {
        base
    };
    let root = std::fs::canonicalize(base)
        .map_err(|e| format!("load: cannot resolve the rules file's folder: {e}"))?;
    let wanted = base.join(source);
    let real = std::fs::canonicalize(&wanted)
        .map_err(|e| format!("load: failed to read {}: {e}", wanted.display()))?;
    if !real.starts_with(&root) {
        return Err(format!(
            "load: {source:?} is outside the rules file's folder ({}); keep lists next to the rules file or in a sub-folder",
            root.display()
        ));
    }
    Ok(real)
}

fn typed_list(kind: ListKind, list: ListRef) -> Val {
    match kind {
        ListKind::Ip => Val::IpSet(list),
        ListKind::Asn => Val::AsnList(list),
        ListKind::Country => Val::CountryList(list),
        ListKind::Text => Val::TextList(list),
    }
}

fn compare(left: Val, op: CmpOp, right: Val, pos: Pos) -> Result<Cond, CompileError> {
    let Val::Field(field) = left else {
        return Err((
            pos,
            format!(
                "the left side of a comparison must be a field (such as ip, country, ua or ip.rate(1m)), not {}",
                left.kind()
            ),
        ));
    };
    let membership = matches!(op, CmpOp::In | CmpOp::NotIn);
    let ordering = matches!(op, CmpOp::Gt | CmpOp::Ge | CmpOp::Lt | CmpOp::Le);
    let wrong = |hint: &str| -> Result<Cond, CompileError> {
        Err((
            pos,
            format!("{} is compared with {}; {hint}", field.name(), right.kind()),
        ))
    };
    if let Field::Number(number) = field {
        let Val::Num(want) = right else {
            return wrong("write a number such as 30");
        };
        let op = match op {
            CmpOp::Eq => NumOp::Eq,
            CmpOp::NotEq => NumOp::NotEq,
            CmpOp::Gt => NumOp::Gt,
            CmpOp::Ge => NumOp::Ge,
            CmpOp::Lt => NumOp::Lt,
            CmpOp::Le => NumOp::Le,
            CmpOp::In | CmpOp::NotIn => {
                return Err((
                    pos,
                    "numbers are compared with == != > >= < <=, not `in`".into(),
                ));
            }
        };
        return Ok(Cond::Num(number, op, want));
    }
    if ordering {
        return Err((
            pos,
            format!(
                "`>` `>=` `<` `<=` compare numbers, and {} is not one",
                field.name()
            ),
        ));
    }
    let check_values = |values: &[String]| -> Result<(), CompileError> {
        for value in values {
            let valid = match &field {
                Field::Text(Text::Kind) => Kind::parse(value).is_some(),
                Field::Text(Text::Day) => weekday_index(value).is_some(),
                _ => true,
            };
            if !valid {
                let allowed = if field == Field::Text(Text::Kind) {
                    "stream, hls, playlist or source"
                } else {
                    "mon, tue, wed, thu, fri, sat or sun"
                };
                return Err((
                    pos,
                    format!("{value:?} is not a {}; use {allowed}", field.name()),
                ));
            }
        }
        Ok(())
    };
    let cond = match (field.clone(), membership, right.clone()) {
        (Field::Ip, false, Val::Net(range)) => Cond::Ip(IpTest::Range(range)),
        (Field::Ip, true, Val::IpSet(list)) => Cond::Ip(IpTest::Set(list)),
        (Field::Ip, true, Val::Net(range)) => Cond::Ip(IpTest::Range(range)),
        (Field::Ip, _, _) => {
            return wrong("write an address, a range such as 10.0.0.0/8, or an IP list");
        }
        (Field::Country, false, Val::Country(code)) => Cond::Country(CodeTest::Eq(code)),
        (Field::Country, false, Val::Unknown) => Cond::Country(CodeTest::Unknown),
        (Field::Country, true, Val::Countries(codes)) => {
            Cond::Country(CodeTest::In(codes.into_boxed_slice()))
        }
        (Field::Country, true, Val::CountryList(list)) => Cond::CountryList(list),
        (Field::Country, true, Val::Country(code)) => Cond::Country(CodeTest::Eq(code)),
        (Field::Country, _, _) => {
            return wrong("write a country code such as GH, a list of them, or `unknown`");
        }
        (Field::Asn, false, Val::Asn(number)) => Cond::Asn(CodeTest::Eq(number)),
        (Field::Asn, false, Val::Unknown) => Cond::Asn(CodeTest::Unknown),
        (Field::Asn, true, Val::Asns(numbers)) => {
            Cond::Asn(CodeTest::In(numbers.into_boxed_slice()))
        }
        (Field::Asn, true, Val::AsnList(list)) => Cond::AsnList(list),
        (Field::Asn, true, Val::Asn(number)) => Cond::Asn(CodeTest::Eq(number)),
        (Field::Asn, _, _) => {
            return wrong("write an ASN such as AS16509, a list of them, or `unknown`");
        }
        (Field::Time, _, _) => {
            return Err((pos, "check the time with time.between(22:00, 02:00)".into()));
        }
        (Field::Text(text), false, Val::Str(value)) => {
            check_values(std::slice::from_ref(&value))?;
            Cond::Str(text, StrTest::Eq(value.into_boxed_str()))
        }
        (Field::Text(text), true, Val::Strs(values)) => {
            check_values(&values)?;
            Cond::Str(
                text,
                StrTest::In(TextSet::Inline(
                    values.into_iter().map(String::into_boxed_str).collect(),
                )),
            )
        }
        (Field::Text(text), true, Val::TextList(list)) => {
            if matches!(text, Text::Kind | Text::Day) {
                return wrong("a loaded list cannot be used with `kind` or `day`");
            }
            Cond::Str(text, StrTest::In(TextSet::List(list)))
        }
        (Field::Text(_), _, _) => {
            return wrong(if membership {
                "write a list of strings"
            } else {
                "write a string in quotes"
            });
        }
        (Field::Number(_), _, _) => unreachable!("numbers are handled above"),
    };
    Ok(if matches!(op, CmpOp::NotEq | CmpOp::NotIn) {
        Cond::Not(Box::new(cond))
    } else {
        cond
    })
}

fn call(target: Val, method: &str, args: Vec<Val>, pos: Pos) -> Result<Cond, CompileError> {
    if let Val::Field(Field::Time) = target {
        if method != "between" {
            return Err((
                pos,
                format!("unknown method `time.{method}()`; use time.between(start, end)"),
            ));
        }
        let [Val::Time(start), Val::Time(end)] = args.as_slice() else {
            return Err((
                pos,
                "`time.between()` takes two times, such as (22:00, 02:00)".into(),
            ));
        };
        if start == end {
            return Err((
                pos,
                "`time.between()` needs different start and end times".into(),
            ));
        }
        return Ok(Cond::Time(*start, *end));
    }
    let text = match target {
        Val::Field(Field::Text(text)) => text,
        other => {
            return Err((
                pos,
                format!(
                    "`.{method}()` works on text fields such as ua, mount or referer, not {}",
                    other.kind()
                ),
            ));
        }
    };
    let mut args = args.into_iter();
    let (Some(arg), None) = (args.next(), args.next()) else {
        return Err((pos, format!("`.{method}()` takes one argument")));
    };
    let texts = match arg {
        Val::Str(text) => TextSet::Inline(Box::new([match_text(text, pos)?])),
        Val::Strs(texts) => TextSet::Inline(
            texts
                .into_iter()
                .map(|t| match_text(t, pos))
                .collect::<Result<_, _>>()?,
        ),
        Val::TextList(list) => TextSet::List(list),
        other => {
            return Err((
                pos,
                format!(
                    "`.{method}()` takes a string or a list of strings, not {}",
                    other.kind()
                ),
            ));
        }
    };
    let test = match method {
        "has" => StrTest::Has(texts),
        "starts" => StrTest::Starts(texts),
        "ends" => StrTest::Ends(texts),
        _ => {
            return Err((
                pos,
                format!("unknown method `.{method}()`; use has, starts or ends"),
            ));
        }
    };
    Ok(Cond::Str(text, test))
}

struct Built {
    scope: Scope,
}

impl Program {
    /// Read, parse and compile a rules file. Remote lists whose URL and options are
    /// unchanged are taken over from `old`, data and all.
    pub(crate) fn load(
        path: &Path,
        cache_dir: Option<&Path>,
        old: Option<&Program>,
    ) -> Result<Self, Error> {
        let bytes = crate::secrets::read(path, "access.rules_file", MAX_FILE_BYTES)?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(Error::AccessConfiguration(format!(
                "{}: larger than 1 MiB",
                path.display()
            )));
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            Error::AccessConfiguration(format!("{}: not valid UTF-8", path.display()))
        })?;
        Self::compile(text, path, cache_dir, old)
    }

    pub(crate) fn compile(
        text: &str,
        path: &Path,
        cache_dir: Option<&Path>,
        old: Option<&Program>,
    ) -> Result<Self, Error> {
        let at = |(pos, message): (Pos, String)| {
            Error::AccessConfiguration(format!(
                "{}:{}:{}: {message}",
                path.display(),
                pos.line,
                pos.col
            ))
        };
        let tokens = super::lexer::lex(text).map_err(at)?;
        let items = super::parser::parse(tokens).map_err(at)?;
        let base = path.parent().unwrap_or(Path::new("."));
        let mut compiler = Compiler {
            base,
            cache_dir,
            old,
            lists: Vec::new(),
            remote_count: 0,
            lets: 0,
            let_names: Default::default(),
            in_source: false,
            offset: None,
        };
        let mut env = HashMap::new();
        let mut names: HashMap<String, (bool, u32)> = HashMap::new();
        let mut tests = Vec::new();
        let mut source_scope: Option<Scope> = None;
        let listener = build_scope(
            &mut compiler,
            &items,
            false,
            &mut env,
            &mut names,
            &mut tests,
            &mut source_scope,
        )
        .map_err(at)?
        .scope;
        let offset = compiler.offset.unwrap_or(0);
        let mut listener = listener;
        listener.offset = offset;
        let mut source = source_scope.unwrap_or(Scope {
            rules: Vec::new(),
            default_allow: true,
            offset,
        });
        source.offset = offset;
        let total_rules = listener.rules.len() + source.rules.len();
        if total_rules > MAX_RULES {
            return Err(at((
                Pos { line: 1, col: 1 },
                format!("more than {MAX_RULES} rules"),
            )));
        }
        let nodes: usize = listener
            .rules
            .iter()
            .chain(&source.rules)
            .map(|r| r.cond.nodes())
            .sum();
        if nodes > MAX_NODES {
            return Err(at((
                Pos { line: 1, col: 1 },
                format!("conditions too large ({nodes} parts, at most {MAX_NODES})"),
            )));
        }
        // Validate test expectations against the rules they name.
        let mut cases = Vec::new();
        for (source_test, expect, rule, fields, pos) in tests {
            if let Some(rule) = &rule
                && names
                    .get(rule)
                    .is_none_or(|(in_source, _)| *in_source != source_test)
            {
                return Err(at((
                    pos,
                    format!(
                        "no {} rule labelled `{rule}`",
                        if source_test { "source" } else { "listener" }
                    ),
                )));
            }
            if source_test && matches!(expect, Expect::Ban | Expect::Send) {
                return Err(at((pos, "source rules cannot ban or send".into())));
            }
            cases.push(test_case(source_test, expect, rule, fields, pos).map_err(at)?);
        }
        let (mut needs_asn, mut needs_ip_listeners) = (false, false);
        let mut rate_windows: Vec<u32> = Vec::new();
        for rule in listener.rules.iter().chain(&source.rules) {
            rule.cond.visit(&mut |cond| match cond {
                Cond::Asn(_) => needs_asn = true,
                Cond::Num(Number::IpListeners, ..) => needs_ip_listeners = true,
                Cond::Num(Number::IpRate(window), ..) if !rate_windows.contains(window) => {
                    rate_windows.push(*window)
                }
                _ => {}
            });
        }
        if rate_windows.len() > MAX_RATE_WINDOWS {
            return Err(at((
                Pos { line: 1, col: 1 },
                format!("at most {MAX_RATE_WINDOWS} different ip.rate() windows"),
            )));
        }
        Ok(Self {
            file: path.to_owned(),
            needs_asn,
            rate_windows,
            needs_ip_listeners,
            offset,
            listener,
            source,
            lists: compiler.lists,
            tests: cases,
            loaded_at: crate::management::unix_ms(),
        })
    }

    pub(crate) fn display_name(&self) -> String {
        self.file.file_name().map_or_else(
            || self.file.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    }

    /// Run every `test` block; the first failure is the error.
    pub(crate) fn run_tests(&self, geo: &dyn Geo) -> Result<(), Error> {
        for case in &self.tests {
            let scope = if case.source {
                &self.source
            } else {
                &self.listener
            };
            let outcome = self.decide(scope, &case.probe, geo, true, |_, _| {});
            let verdict = outcome.verdict;
            let named = |rule: &Rule| {
                case.rule
                    .as_deref()
                    .is_none_or(|n| rule.label.as_deref() == Some(n))
            };
            let passed = match (case.expect, verdict) {
                (Expect::Allow, Verdict::Allow(rule)) => {
                    case.rule.is_none() || rule.is_some_and(named)
                }
                (Expect::Deny, Verdict::Deny(rule)) => {
                    case.rule.is_none() || rule.is_some_and(named)
                }
                (Expect::Deny | Expect::Ban, Verdict::Ban(rule, _)) => named(rule),
                (Expect::Send, Verdict::Send(rule, _)) => named(rule),
                (Expect::Deny, Verdict::LookupError) => case.rule.is_none(),
                _ => false,
            };
            if !passed {
                let wanted = match (case.expect, &case.rule) {
                    (expect, Some(rule)) => format!("{} by {rule}", expect_word(expect)),
                    (expect, None) => expect_word(expect).into(),
                };
                return Err(Error::AccessConfiguration(format!(
                    "{}:{}: test failed: expected {wanted}, got {}",
                    self.file.display(),
                    case.line,
                    outcome.describe()
                )));
            }
        }
        Ok(())
    }

    /// Evaluate one imaginary visitor offline.
    fn decide<'p>(
        &'p self,
        scope: &'p Scope,
        probe: &Probe,
        geo: &dyn Geo,
        remote_empty: bool,
        trace: impl FnMut(&Rule, bool),
    ) -> Outcome<'p> {
        let mut fixed = probe.fixed.clone();
        if probe.time.is_some() || probe.day.is_some() {
            // Fill whichever of day and time is missing from the probe's own clock.
            let local = fixed.unix + i64::from(self.offset) * 60;
            let today = (local.div_euclid(86_400) + 3).rem_euclid(7) as usize;
            let minute = (local.rem_euclid(86_400) / 60) as u32;
            fixed.unix = test_clock(
                probe.day.unwrap_or(today),
                probe.time.unwrap_or(minute),
                self.offset,
            );
        }
        let visit = Visit {
            ip: probe.ip,
            mount: &probe.mount,
            kind: probe.kind,
            headers: &probe.headers,
            query: &probe.query,
        };
        let request =
            Request::new(visit, geo, &fixed).offline(probe.country, probe.asn, remote_empty);
        scope.evaluate(&request, trace)
    }

    /// The `--explain` report for one visitor.
    pub(crate) fn explain(&self, geo: &dyn Geo, probe: &Probe, source: bool) -> String {
        let visit = Visit {
            ip: probe.ip,
            mount: &probe.mount,
            kind: probe.kind,
            headers: &probe.headers,
            query: &probe.query,
        };
        let header =
            Request::new(visit, geo, &probe.fixed).offline(probe.country, probe.asn, false);
        let code = match header.country() {
            Ok(Some(c)) => String::from_utf8_lossy(&c).into_owned(),
            Ok(None) => "unknown".into(),
            Err(()) => "lookup-error".into(),
        };
        let number = match header.asn() {
            Ok(Some(n)) => format!("AS{n}"),
            Ok(None) => "unknown".into(),
            Err(()) => "lookup-error".into(),
        };
        let ua = probe
            .headers
            .get(http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let mut out = format!(
            "{}ip {}  country {}  asn {}  mount {}  ua {:?}\n",
            if source { "source " } else { "" },
            header.ip(),
            code,
            number,
            probe.mount,
            ua
        );
        let scope = if source { &self.source } else { &self.listener };
        let action_width = scope
            .rules
            .iter()
            .map(|r| r.action.label().len())
            .max()
            .unwrap_or(5)
            .max(5);
        let name_width = scope
            .rules
            .iter()
            .map(|r| r.label.as_ref().map_or(1, |l| l.len()))
            .max()
            .unwrap_or(0);
        let file = self.display_name();
        let mut lines = String::new();
        let outcome = self.decide(scope, probe, geo, false, |rule, matched| {
            lines.push_str(&format!(
                "  {:<6} {:<action_width$} {:<name_width$}  {file}:{}\n",
                if matched { "MATCH" } else { "no" },
                rule.action.label(),
                rule.label.as_deref().unwrap_or("-"),
                rule.line
            ));
        });
        out.push_str(&lines);
        out.push_str(&format!("decision: {}\n", outcome.describe()));
        out
    }
}

fn expect_word(expect: Expect) -> &'static str {
    match expect {
        Expect::Allow => "allow",
        Expect::Deny => "deny",
        Expect::Ban => "ban",
        Expect::Send => "send",
    }
}

type RawTest = (bool, Expect, Option<String>, Vec<(String, Lit, Pos)>, Pos);

fn test_case(
    source: bool,
    expect: Expect,
    rule: Option<String>,
    fields: Vec<(String, Lit, Pos)>,
    pos: Pos,
) -> Result<TestCase, CompileError> {
    let mut probe = Probe {
        ip: IpAddr::from([0, 0, 0, 0]),
        mount: String::new(),
        kind: if source { Kind::Source } else { Kind::Stream },
        headers: http::HeaderMap::new(),
        query: String::new(),
        country: None,
        asn: None,
        fixed: Fixed {
            rate: 1,
            ip_listeners: 0,
            mount_listeners: 0,
            server_listeners: 0,
            unix: 0,
        },
        time: Some(12 * 60),
        day: Some(0),
    };
    let (mut has_ip, mut has_mount) = (false, false);
    let mut seen = Vec::new();
    let set_header = |probe: &mut Probe, name: &str, value: &str, at: Pos| {
        let name = http::HeaderName::from_bytes(name.trim().to_ascii_lowercase().as_bytes())
            .map_err(|_| (at, format!("{name:?} is not a valid header name")))?;
        let value = http::HeaderValue::from_str(value.trim())
            .map_err(|_| (at, "invalid header value".to_owned()))?;
        probe.headers.append(name, value);
        Ok::<_, CompileError>(())
    };
    for (name, lit, at) in fields {
        if name != "header" && seen.contains(&name) {
            return Err((at, format!("`{name}` given twice")));
        }
        seen.push(name.clone());
        match (name.as_str(), lit) {
            ("ip", Lit::Net(range)) => {
                probe.ip = match range {
                    IpRange::V4(lo, hi) if lo == hi => IpAddr::from(std::net::Ipv4Addr::from(lo)),
                    IpRange::V6(lo, hi) if lo == hi => IpAddr::from(std::net::Ipv6Addr::from(lo)),
                    _ => return Err((at, "a test's ip is one address, not a range".into())),
                };
                has_ip = true;
            }
            ("mount", Lit::Str(mount)) => {
                probe.mount = mount;
                has_mount = true;
            }
            ("ua", Lit::Str(value)) => set_header(&mut probe, "user-agent", &value, at)?,
            ("referer", Lit::Str(value)) => set_header(&mut probe, "referer", &value, at)?,
            ("host", Lit::Str(value)) => set_header(&mut probe, "host", &value, at)?,
            ("header", Lit::Str(line)) => {
                let Some((name, value)) = line.split_once(':') else {
                    return Err((at, "write a header as \"name: value\"".into()));
                };
                set_header(&mut probe, name, value, at)?;
            }
            ("query", Lit::Str(query)) => probe.query = query.trim_start_matches('?').into(),
            ("kind", Lit::Str(kind)) if !source => {
                probe.kind = Kind::parse(&kind).filter(|k| *k != Kind::Source).ok_or((
                    at,
                    "a listener test's kind is stream, hls or playlist".to_owned(),
                ))?;
            }
            ("country", Lit::Country(code)) => probe.country = Some(Some(code)),
            ("country", Lit::Unknown) => probe.country = Some(None),
            ("asn", Lit::Asn(number)) => probe.asn = Some(Some(number)),
            ("asn", Lit::Unknown) => probe.asn = Some(None),
            ("rate", Lit::Num(n)) => probe.fixed.rate = n,
            ("ip_listeners", Lit::Num(n)) => probe.fixed.ip_listeners = n,
            ("mount_listeners", Lit::Num(n)) => probe.fixed.mount_listeners = n,
            ("server_listeners", Lit::Num(n)) => probe.fixed.server_listeners = n,
            ("time", Lit::Time(minutes)) => probe.time = Some(minutes),
            ("day", Lit::Str(day)) => {
                probe.day = Some(weekday_index(&day).ok_or((
                    at,
                    "a day is mon, tue, wed, thu, fri, sat or sun".to_owned(),
                ))?);
            }
            (
                "ip" | "mount" | "ua" | "referer" | "host" | "header" | "query" | "kind"
                | "country" | "asn" | "rate" | "ip_listeners" | "mount_listeners"
                | "server_listeners" | "time" | "day",
                _,
            ) => {
                return Err((at, format!("wrong kind of value for `{name}`")));
            }
            _ => {
                return Err((
                    at,
                    format!(
                        "unknown test field `{name}`; see the rules reference for the test fields"
                    ),
                ));
            }
        }
    }
    if !has_ip || !has_mount {
        return Err((pos, "a test needs `ip` and `mount`".into()));
    }
    Ok(TestCase {
        source,
        expect,
        rule,
        probe,
        line: pos.line,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_scope(
    compiler: &mut Compiler<'_>,
    items: &[Item],
    in_source: bool,
    env: &mut HashMap<String, Val>,
    names: &mut HashMap<String, (bool, u32)>,
    tests: &mut Vec<RawTest>,
    source_scope: &mut Option<Scope>,
) -> Result<Built, CompileError> {
    let mut scope = Scope {
        rules: Vec::new(),
        default_allow: true,
        offset: 0,
    };
    compiler.in_source = in_source;
    let mut default_seen: Option<Pos> = None;
    for item in items {
        match item {
            Item::Let { name, value, pos } => {
                if KEYWORDS.contains(&name.as_str()) || Field::parse(name).is_some() {
                    return Err((*pos, format!("`{name}` is a reserved word or field")));
                }
                if env.contains_key(name) {
                    return Err((*pos, format!("`{name}` is already defined")));
                }
                compiler.lets += 1;
                if compiler.lets > MAX_LETS {
                    return Err((*pos, format!("more than {MAX_LETS} `let` names")));
                }
                let val = match value {
                    Expr::Load {
                        source,
                        options,
                        pos,
                    } => compiler.load(name, source, options, *pos)?,
                    other => compiler.value(other, env)?,
                };
                if let Val::Field(_) = val {
                    return Err((*pos, "a `let` cannot rename a field".into()));
                }
                if let Some((_, line)) = names.get(name) {
                    return Err((
                        *pos,
                        format!(
                            "`{name}` is already the label of the rule on line {line}; pick another name"
                        ),
                    ));
                }
                compiler.let_names.insert(name.clone());
                env.insert(name.clone(), val);
            }
            Item::Rule {
                action,
                label,
                cond,
                pos,
            } => {
                if let Some(default) = default_seen {
                    return Err((
                        *pos,
                        format!(
                            "this rule comes after `default` (line {}) and would never run",
                            default.line
                        ),
                    ));
                }
                if let Some((label, at)) = label {
                    if KEYWORDS.contains(&label.as_str()) || Field::parse(label).is_some() {
                        return Err((
                            *at,
                            format!("`{label}` is a reserved word or field; pick another label"),
                        ));
                    }
                    if label.len() > 64 {
                        return Err((*at, "a label is at most 64 characters".into()));
                    }
                    if let Some((_, line)) = names.get(label) {
                        return Err((
                            *at,
                            format!("the label `{label}` is already used on line {line}"),
                        ));
                    }
                    if compiler.let_names.contains(label) {
                        return Err((
                            *at,
                            format!(
                                "`{label}` is already a variable; give the rule a label that says what it does, such as `allow_{label}` or `block_{label}`"
                            ),
                        ));
                    }
                }
                let action = match action {
                    ActionAst::Allow => Action::Allow,
                    ActionAst::Deny => Action::Deny,
                    ActionAst::Log => Action::Log,
                    ActionAst::Ban(_) | ActionAst::Send(_) | ActionAst::Limit(_) if in_source => {
                        return Err((
                            *pos,
                            "`ban`, `send` and `limit` are not allowed in `source { }`".into(),
                        ));
                    }
                    ActionAst::Ban(seconds) => {
                        if !(1..=MAX_BAN).contains(seconds) {
                            return Err((*pos, "a ban lasts from 1s to 30d".into()));
                        }
                        Action::Ban(Duration::from_secs(*seconds))
                    }
                    ActionAst::Send(mount) => {
                        if !crate::protocol::valid_mount_path(mount).unwrap_or(false) {
                            return Err((
                                *pos,
                                format!(
                                    "{mount:?} is not a mount path such as \"/international.mp3\""
                                ),
                            ));
                        }
                        Action::Send(mount.clone().into_boxed_str())
                    }
                    ActionAst::Limit(seconds) => {
                        if !(60..=7 * 86_400).contains(seconds) {
                            return Err((*pos, "a limit is between 1m and 7d".into()));
                        }
                        Action::Limit(Duration::from_secs(*seconds))
                    }
                };
                let cond = compiler.cond(cond, env)?;
                if in_source {
                    let mut per_listener = false;
                    cond.visit(&mut |c| {
                        if matches!(c, Cond::Num(Number::IpRate(_) | Number::IpListeners, ..)) {
                            per_listener = true;
                        }
                    });
                    if per_listener {
                        return Err((
                            *pos,
                            "`ip.rate()` and `ip.listeners` are only available for listeners"
                                .into(),
                        ));
                    }
                }
                if let Some((label, _)) = label {
                    names.insert(label.clone(), (in_source, pos.line));
                }
                scope.rules.push(Rule {
                    label: label.as_ref().map(|(l, _)| l.clone().into_boxed_str()),
                    action,
                    cond,
                    line: pos.line,
                    hits: AtomicU64::new(0),
                });
            }
            Item::Timezone { offset, pos } => {
                if compiler.offset.is_some() {
                    return Err((*pos, "`timezone` given twice".into()));
                }
                compiler.offset = Some(*offset);
            }
            Item::Default { allow, pos } => {
                if default_seen.is_some() {
                    return Err((*pos, "`default` given twice".into()));
                }
                default_seen = Some(*pos);
                scope.default_allow = *allow;
            }
            Item::Source { items, pos } => {
                if source_scope.is_some() {
                    return Err((*pos, "only one `source { }` section is allowed".into()));
                }
                let mut inner = env.clone();
                let built =
                    build_scope(compiler, items, true, &mut inner, names, tests, &mut None)?;
                compiler.in_source = false;
                *source_scope = Some(built.scope);
            }
            Item::Test {
                source,
                expect,
                rule,
                fields,
                pos,
            } => {
                if tests.len() >= MAX_TESTS {
                    return Err((*pos, format!("more than {MAX_TESTS} tests")));
                }
                tests.push((*source, *expect, rule.clone(), fields.clone(), *pos));
            }
        }
    }
    Ok(Built { scope })
}

#[cfg(test)]
mod tests {
    use super::*;
    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Fixed lookups: 41.x is GH, 3.x is US in AS16509, 10.x is private.
    struct FakeGeo;
    impl Geo for FakeGeo {
        fn country(&self, ip: IpAddr) -> Result<Option<[u8; 2]>, ()> {
            Ok(match ip {
                IpAddr::V4(v4) if v4.octets()[0] == 41 => Some(*b"GH"),
                IpAddr::V4(v4) if v4.octets()[0] == 3 => Some(*b"US"),
                IpAddr::V4(v4) if v4.octets()[0] == 66 => return Err(()),
                _ => None,
            })
        }
        fn asn(&self, ip: IpAddr) -> Result<Option<u32>, ()> {
            Ok(match ip {
                IpAddr::V4(v4) if v4.octets()[0] == 3 => Some(16509),
                _ => None,
            })
        }
    }
    fn program(text: &str) -> Result<Program, Error> {
        Program::compile(text, Path::new("/etc/quikcast/security.qc"), None, None)
    }
    fn error(text: &str) -> String {
        program(text)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
    }
    fn decide(
        p: &Program,
        ip: &str,
        ua: &str,
        mount: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let geo = FakeGeo;
        let headers = with_ua(ua);
        let request = Request::new(visit(ip.parse()?, mount, &headers, ""), &geo, &NOON);
        Ok(p.listener.evaluate(&request, |_, _| {}).describe())
    }
    /// Monday 12:00 UTC, one connection, nobody listening.
    const NOON: Fixed = Fixed {
        rate: 1,
        ip_listeners: 0,
        mount_listeners: 0,
        server_listeners: 0,
        unix: TEST_MONDAY + 12 * 3600,
    };
    fn with_ua(ua: &str) -> http::HeaderMap {
        let mut headers = http::HeaderMap::new();
        if let Ok(value) = http::HeaderValue::from_str(ua)
            && !ua.is_empty()
        {
            headers.insert(http::header::USER_AGENT, value);
        }
        headers
    }
    fn visit<'a>(
        ip: IpAddr,
        mount: &'a str,
        headers: &'a http::HeaderMap,
        query: &'a str,
    ) -> Visit<'a> {
        Visit {
            ip,
            mount,
            kind: Kind::Stream,
            headers,
            query,
        }
    }
    fn probe(ip: &str, mount: &str) -> Result<Probe, Box<dyn std::error::Error>> {
        Ok(Probe {
            ip: ip.parse()?,
            mount: mount.into(),
            kind: Kind::Stream,
            headers: http::HeaderMap::new(),
            query: String::new(),
            country: None,
            asn: None,
            fixed: NOON,
            time: None,
            day: None,
        })
    }

    const SAMPLE: &str = r#"
// sample
let office  = [10.0.0.0/8, 192.168.1.0/24]
let home    = [GH, NG, KE]
let hosting = [AS16509, AS14061]
let bot     = ua.has(["python-requests", "Go-http-client"]) || ua.starts("curl/")

staff:        allow  when ip in office
seen_hosting: log    when asn in hosting
datacenters:  deny   when asn in hosting
scraper:      ban 6h when ip == 198.51.100.7
bots_abroad:  deny   when bot && country !in home
members:      deny   when mount == "/members.mp3" && country != GH
no_country:   deny   when country == unknown && !(ip in office)

default allow

source {
  studio_only: deny when mount == "/radio.mp3" && ip !in office
}

test allow { ip: 41.66.12.9, ua: "VLC/3.0.20", mount: "/radio.mp3" }
test deny datacenters { ip: 3.5.140.2, ua: "curl/8.4", mount: "/radio.mp3" }
test ban scraper { ip: 198.51.100.7, mount: "/radio.mp3", country: GH }
test deny { ip: 198.51.100.7, mount: "/radio.mp3" }
test allow staff { ip: 10.1.2.3, ua: "curl/8.4", mount: "/members.mp3" }
test deny members { ip: 203.0.113.9, country: NG, asn: unknown, mount: "/members.mp3" }
test source deny studio_only { ip: 198.51.100.1, mount: "/radio.mp3" }
test source allow { ip: 10.0.0.5, mount: "/radio.mp3" }
"#;

    #[test]
    fn sample_compiles_and_its_tests_pass() -> TestResult {
        let p = program(SAMPLE)?;
        p.run_tests(&FakeGeo)?;
        assert_eq!(p.listener.rules.len(), 7);
        assert_eq!(p.source.rules.len(), 1);
        assert!(p.needs_asn);
        assert_eq!(
            decide(&p, "41.1.1.1", "curl/8", "/radio.mp3")?,
            "allow (default)"
        );
        assert_eq!(
            decide(&p, "3.1.1.1", "VLC", "/radio.mp3")?,
            "deny by datacenters"
        );
        assert_eq!(decide(&p, "198.51.100.7", "", "/a")?, "ban 6h by scraper");
        assert_eq!(decide(&p, "203.0.113.1", "", "/a")?, "deny by no_country");
        assert_eq!(
            decide(&p, "66.0.0.1", "", "/a")?,
            "deny (GeoIP/ASN database lookup failed)"
        );
        // Hits counted once per live match; `log` keeps going.
        let seen = p
            .listener
            .rules
            .iter()
            .find(|r| r.label.as_deref() == Some("seen_hosting"))
            .map(|r| r.hits.load(Ordering::Relaxed));
        assert_eq!(seen, Some(1));
        Ok(())
    }

    #[test]
    fn failing_tests_report_their_line() -> TestResult {
        let p = program("all: deny when true\ntest allow { ip: 1.2.3.4, mount: \"/a\" }\n")?;
        let message = p
            .run_tests(&FakeGeo)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            message.contains("security.qc:2: test failed: expected allow, got deny by all"),
            "{message}"
        );
        Ok(())
    }

    #[test]
    fn explain_traces_each_rule() -> TestResult {
        let p = program(SAMPLE)?;
        let mut visitor = probe("3.5.140.2", "/radio.mp3")?;
        visitor.headers = with_ua("curl/8.4");
        let report = p.explain(&FakeGeo, &visitor, false);
        assert!(
            report.starts_with(
                "ip 3.5.140.2  country US  asn AS16509  mount /radio.mp3  ua \"curl/8.4\"\n"
            ),
            "{report}"
        );
        assert!(report.contains("  no     allow  staff "), "{report}");
        assert!(report.contains("  MATCH  log    seen_hosting "), "{report}");
        assert!(
            report.ends_with("decision: deny by datacenters\n"),
            "{report}"
        );
        Ok(())
    }

    #[test]
    fn mistakes_are_caught_with_positions() {
        for (text, needle) in [
            (
                "x: deny when country == \"GH\"",
                "1:22: country is compared with a string",
            ),
            (
                "x: deny when ip == GH",
                "ip is compared with a country code",
            ),
            ("x: deny when nope", "`nope` is not defined"),
            ("let ip = [GH]", "reserved word or field"),
            ("let a = [GH]\nlet a = [NG]", "2:1: `a` is already defined"),
            (
                "let a = [GH, AS1]",
                "every item in this list must be a country code",
            ),
            (
                "x: deny when ua.has(\"\")",
                "match text must be 1 to 256 bytes",
            ),
            ("x: deny when ua.matches(\"a\")", "unknown method"),
            ("x: deny when country.has(\"a\")", "works on text fields"),
            ("default deny\nx: deny when true", "after `default`"),
            (
                "x: deny when true\nx: deny when false",
                "already used on line 1",
            ),
            ("source { x: ban 1h when true }", "not allowed in `source"),
            ("x: ban 31d when true", "from 1s to 30d"),
            ("x: deny when GH", "expected a condition"),
            ("x: deny when ip in 10.0.0.0/8 &&", "expected a value"),
            ("let l = load(\"http://x.example/a\")", "must use https://"),
            (
                "let l = load(\"https://x.example/a\", every: 1m)",
                "between 5m and 7d",
            ),
            (
                "let l = load(\"https://x.example/a\", often: 1h)",
                "unknown option",
            ),
            (
                "let l = load(\"lists/a.txt\", every: 1h)",
                "only applies to lists from URLs",
            ),
            (
                "x: deny when ip in load(\"a\")",
                "can only be used in `let`",
            ),
            ("test allow { ip: 1.2.3.4 }", "needs `ip` and `mount`"),
            (
                "test allow nope { ip: 1.2.3.4, mount: \"/\" }",
                "no listener rule labelled",
            ),
            (
                "test allow { ip: 1.2.3.0/24, mount: \"/\" }",
                "one address, not a range",
            ),
            (
                "deny \"datacenters\" when true",
                "labels go in front without quotes, as in `datacenters: deny when",
            ),
            (
                "deny \"curl abroad\" when true",
                "labels go in front without quotes",
            ),
            ("2fast: deny when true", "names cannot start with a digit"),
            ("Bots: deny when true", "names use lowercase letters"),
            (
                "let office = [GH]\noffice: allow when true",
                "`office` is already a variable",
            ),
            (
                "office: allow when true\nlet office = [GH]",
                "already the label of the rule on line 1",
            ),
            ("default: deny when true", "reserved word or field"),
            ("ip: deny when true", "reserved word or field"),
            ("x: when true", "after the label"),
            (
                "x: deny when true\ntest deny \"x\" { ip: 1.2.3.4, mount: \"/\" }",
                "name the rule without quotes",
            ),
        ] {
            let message = error(text);
            assert!(message.contains(needle), "{text:?} gave {message:?}");
        }
    }

    const MORE: &str = r#"
timezone +01:00
let site = "https://myradio.com"
let home = [GH]

hotlink:    deny   when referer != "" && !referer.starts(site)
app_only:   deny   when mount == "/app.mp3" && header("x-app-key") != "k1"
no_token:   deny   when kind == "hls" && query("token") == ""
wrong_host: deny   when host != "" && host != "radio.example"
hammer:     ban 1h when ip.rate(1m) > 30
hoarder:    deny   when ip.listeners >= 3
busy:       deny   when mount.listeners > 800 && country !in home
full:       deny   when server.listeners >= 5000
swap:       send "/international.mp3" when mount == "/radio.mp3" && country !in home
cap:        limit 2h when country !in home
late:       deny   when mount == "/late.mp3" && !time.between(22:00, 02:00)
weekend:    deny   when mount == "/weekday.mp3" && day in ["sat", "sun"]

test allow { ip: 41.1.1.1, mount: "/radio.mp3", referer: "https://myradio.com/player" }
test deny hotlink { ip: 41.1.1.1, mount: "/radio.mp3", referer: "https://evil.example/" }
test deny app_only { ip: 41.1.1.1, mount: "/app.mp3", header: "x-app-key: nope" }
test allow { ip: 41.1.1.1, mount: "/app.mp3", header: "X-App-Key: k1" }
test deny no_token { ip: 41.1.1.1, mount: "/hls/x", kind: "hls" }
test allow { ip: 41.1.1.1, mount: "/hls/x", kind: "hls", query: "a=1&token=abc" }
test deny wrong_host { ip: 41.1.1.1, mount: "/radio.mp3", host: "other.example:8000" }
test allow { ip: 41.1.1.1, mount: "/radio.mp3", host: "radio.example:8000" }
test ban hammer { ip: 41.1.1.1, mount: "/radio.mp3", rate: 31 }
test allow { ip: 41.1.1.1, mount: "/radio.mp3", rate: 30 }
test deny hoarder { ip: 41.1.1.1, mount: "/radio.mp3", ip_listeners: 3 }
test deny busy { ip: 3.1.1.1, mount: "/x.mp3", mount_listeners: 801 }
test allow { ip: 41.1.1.1, mount: "/x.mp3", mount_listeners: 801 }
test deny full { ip: 41.1.1.1, mount: "/x.mp3", server_listeners: 5000 }
test send swap { ip: 3.1.1.1, mount: "/radio.mp3" }
test deny late { ip: 41.1.1.1, mount: "/late.mp3", time: 12:00 }
test allow { ip: 41.1.1.1, mount: "/late.mp3", time: 23:30 }
test allow { ip: 41.1.1.1, mount: "/late.mp3", time: 01:59 }
test deny late { ip: 41.1.1.1, mount: "/late.mp3", time: 02:00 }
test deny weekend { ip: 41.1.1.1, mount: "/weekday.mp3", day: "sun" }
test allow { ip: 41.1.1.1, mount: "/weekday.mp3", day: "fri" }
"#;

    #[test]
    fn request_behaviour_load_actions_and_time_work() -> TestResult {
        let p = program(MORE)?;
        p.run_tests(&FakeGeo)?;
        assert_eq!(p.rate_windows, [60]);
        assert!(p.needs_ip_listeners);
        assert_eq!(p.offset, 60);
        // A visitor abroad on another mount is allowed, with the session capped.
        assert_eq!(
            decide(&p, "3.1.1.1", "VLC", "/other.mp3")?,
            "allow (default), session limited to 2h by cap"
        );
        // Noon UTC is 13:00 in the file's timezone: outside the late show.
        assert_eq!(decide(&p, "41.1.1.1", "VLC", "/late.mp3")?, "deny by late");
        Ok(())
    }

    #[test]
    fn new_mistakes_are_caught() {
        for (text, needle) in [
            ("x: deny when ip.rate(5s) > 1", "between 10s and 1h"),
            ("x: deny when ip.listeners == \"3\"", "write a number"),
            ("x: deny when ip.listeners in [GH]", "write a number"),
            ("x: deny when ip.listeners in 3", "not `in`"),
            ("x: deny when ua > 3", "compare numbers"),
            ("x: deny when kind == \"radio\"", "is not a kind"),
            ("x: deny when day in [\"saturday\"]", "is not a day"),
            ("x: deny when time == 22:00", "time.between"),
            (
                "x: deny when time.between(22:00, 22:00)",
                "different start and end",
            ),
            ("x: deny when time.between(22:00)", "takes two times"),
            (
                "source { x: deny when ip.rate(1m) > 3 }",
                "only available for listeners",
            ),
            (
                "source { x: deny when ip.listeners > 3 }",
                "only available for listeners",
            ),
            (
                "source { x: send \"/a.mp3\" when true }",
                "not allowed in `source",
            ),
            ("x: send \"nope\" when true", "not a mount path"),
            ("x: limit 10s when true", "between 1m and 7d"),
            (
                "x: deny when header(\"bad header\") == \"\"",
                "not a valid header name",
            ),
            (
                "x: deny when query(\"a=b\") == \"\"",
                "query parameter name",
            ),
            ("x: deny when foo(\"a\") == \"\"", "unknown function"),
            ("x: deny when ip.speed > 1", "unknown property"),
            ("x: deny when server == 1", "server.listeners"),
            ("timezone +01:00\ntimezone +02:00", "`timezone` given twice"),
            ("timezone +15:00", "UTC offset"),
            (
                "test send { ip: 1.2.3.4, mount: \"/\", kind: \"source\" }",
                "kind is stream, hls or playlist",
            ),
            (
                "test allow { ip: 1.2.3.4, mount: \"/\", day: \"funday\" }",
                "a day is",
            ),
        ] {
            let message = error(text);
            assert!(message.contains(needle), "{text:?} gave {message:?}");
        }
    }

    #[test]
    fn deep_nesting_is_refused() {
        let text = format!("x: deny when {}true{}", "(".repeat(40), ")".repeat(40));
        assert!(error(&text).contains("nested deeper"));
        let text = format!("x: deny when {}true", "!".repeat(40));
        assert!(error(&text).contains("nested deeper"));
    }

    #[test]
    fn unknown_values_follow_the_documented_rules() -> TestResult {
        let p = program(
            "let home = [GH]\nis_in: log when country in home\nnot_in: log when country !in home\neq: log when country == GH\nne: log when country != GH\nis_unknown: log when country == unknown\nlog when true\n",
        )?;
        let geo = FakeGeo;
        let mut hits = Vec::new();
        let headers = http::HeaderMap::new();
        let request = Request::new(visit("10.0.0.1".parse()?, "/", &headers, ""), &geo, &NOON);
        p.listener.evaluate(&request, |rule, matched| {
            hits.push((rule.display(), matched))
        });
        let matched: Vec<_> = hits
            .iter()
            .filter(|(_, m)| *m)
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(matched, ["not_in", "ne", "is_unknown", "line 7"]);
        Ok(())
    }

    #[test]
    fn local_lists_load_relative_to_the_rules_file() -> TestResult {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let dir = std::env::temp_dir().join(format!("quikcast-rules-{}", u64::from_le_bytes(id)));
        std::fs::create_dir_all(dir.join("lists"))?;
        std::fs::write(dir.join("lists/bad.txt"), "# scrapers\n203.0.113.0/24\n")?;
        let path = dir.join("security.qc");
        let p = Program::compile(
            "let bad = load(\"lists/bad.txt\")\nblock_bad: deny when ip in bad\ntest deny block_bad { ip: 203.0.113.50, mount: \"/\" }\n",
            &path,
            None,
            None,
        )?;
        p.run_tests(&FakeGeo)?;
        assert_eq!(p.lists[0].local_entries, 1);
        std::fs::write(dir.join("lists/bad.txt"), "oops\n")?;
        let message = Program::compile("let bad = load(\"lists/bad.txt\")", &path, None, None)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(message.contains("bad.txt:1: invalid IP/CIDR"), "{message}");
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn asn_country_and_text_lists_load_from_files() -> TestResult {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let dir = std::env::temp_dir().join(format!("quikcast-rules-{}", u64::from_le_bytes(id)));
        std::fs::create_dir_all(dir.join("lists"))?;
        std::fs::write(
            dir.join("lists/asns.txt"),
            "# hosting\nAS16509\n14061 ; DO\nas64500\n",
        )?;
        std::fs::write(dir.join("lists/home.txt"), "gh\nNG\nke # Kenya\n")?;
        std::fs::write(
            dir.join("lists/uas.txt"),
            "# bots\npython-requests\nMozilla/5.0 (X11; Linux)\n",
        )?;
        let path = dir.join("security.qc");
        let p = Program::compile(
            r#"
let hosting = load("lists/asns.txt", as: "asn")
let home    = load("lists/home.txt", as: "country")
let bots    = load("lists/uas.txt", as: "text")

datacenters: deny when asn in hosting
abroad:      deny when country !in home
bot:         deny when ua.has(bots)
exact:       deny when ua in bots
"#,
            &path,
            None,
            None,
        )?;
        let entries: Vec<usize> = p.lists.iter().map(|l| l.local_entries).collect();
        assert_eq!(entries, [3, 3, 2]);
        assert_eq!(decide(&p, "3.1.1.1", "VLC", "/r")?, "deny by datacenters");
        assert_eq!(decide(&p, "41.1.1.1", "VLC", "/r")?, "allow (default)");
        assert_eq!(
            decide(&p, "41.1.1.1", "python-requests/2.31", "/r")?,
            "deny by bot"
        );
        assert_eq!(
            decide(&p, "41.1.1.1", "Mozilla/5.0 (X11; Linux) Gecko", "/r")?,
            "deny by bot"
        );
        assert_eq!(decide(&p, "10.1.1.1", "VLC", "/r")?, "deny by abroad");
        let exact = Program::compile(
            "let bots = load(\"lists/uas.txt\", as: \"text\")\nexact: deny when ua in bots\n",
            &path,
            None,
            None,
        )?;
        assert_eq!(
            decide(&exact, "41.1.1.1", "python-requests", "/r")?,
            "deny by exact"
        );
        assert_eq!(
            decide(&exact, "41.1.1.1", "python-requests/2", "/r")?,
            "allow (default)"
        );
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn load_paths_cannot_leave_the_rules_folder() -> TestResult {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let root = std::env::temp_dir().join(format!("quikcast-rules-{}", u64::from_le_bytes(id)));
        let dir = root.join("etc");
        std::fs::create_dir_all(dir.join("lists/nested"))?;
        std::fs::write(root.join("outside.txt"), "203.0.113.0/24\n")?;
        std::fs::write(dir.join("lists/nested/ok.txt"), "203.0.113.0/24\n")?;
        let path = dir.join("security.qc");
        let compile = |text: &str| {
            Program::compile(text, &path, None, None)
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        // Sub-folders, `./`, harmless `..` that stays inside, and absolute paths inside are fine.
        compile("let a = load(\"lists/nested/ok.txt\")")?;
        compile("let a = load(\"./lists/../lists/nested/ok.txt\")")?;
        let inside = dir.join("lists/nested/ok.txt");
        compile(&format!("let a = load({:?})", inside.display().to_string()))?;
        // Leaving the folder is refused, however it is spelled.
        let outside = root.join("outside.txt");
        for source in [
            "../outside.txt".to_owned(),
            "lists/../../outside.txt".to_owned(),
            outside.display().to_string(),
        ] {
            let message = compile(&format!("let a = load({source:?})"))
                .err()
                .unwrap_or_default();
            assert!(
                message.contains("outside the rules file's folder"),
                "{source}: {message}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, dir.join("lists/link.txt"))?;
            let message = compile("let a = load(\"lists/link.txt\")")
                .err()
                .unwrap_or_default();
            assert!(
                message.contains("outside the rules file's folder"),
                "{message}"
            );
        }
        let message = compile("let a = load(\"lists/missing.txt\")")
            .err()
            .unwrap_or_default();
        assert!(message.contains("failed to read"), "{message}");
        std::fs::remove_dir_all(&root)?;
        Ok(())
    }

    #[test]
    fn typed_lists_report_mistakes() -> TestResult {
        let mut id = [0; 8];
        getrandom::fill(&mut id)?;
        let dir = std::env::temp_dir().join(format!("quikcast-rules-{}", u64::from_le_bytes(id)));
        std::fs::create_dir_all(dir.join("lists"))?;
        std::fs::write(dir.join("lists/asns.txt"), "AS16509\nnope\n")?;
        let path = dir.join("security.qc");
        let fails = |text: &str| {
            Program::compile(text, &path, None, None)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default()
        };
        let message = fails("let a = load(\"lists/asns.txt\", as: \"asn\")");
        assert!(message.contains("asns.txt:2: invalid ASN"), "{message}");
        // The same file read as IPs is wrong too, and says so.
        let message = fails("let a = load(\"lists/asns.txt\")");
        assert!(message.contains("asns.txt:1: invalid IP/CIDR"), "{message}");
        let message = fails("let a = load(\"lists/asns.txt\", as: \"bogus\")");
        assert!(message.contains("unknown list type"), "{message}");
        let message = fails("let a = load(\"lists/asns.txt\", as: 5)");
        assert!(message.contains("`as` takes a name in quotes"), "{message}");
        let message = fails("let a = load(\"lists/asns.txt\", as: \"asn\", every: 1h)");
        assert!(
            message.contains("`every` only applies to lists from URLs"),
            "{message}"
        );
        std::fs::write(dir.join("lists/asns.txt"), "AS16509\n")?;
        // A list compares only with its own field.
        let message =
            fails("let a = load(\"lists/asns.txt\", as: \"asn\")\nwrong: deny when country in a\n");
        assert!(
            message.contains("country is compared with an ASN list"),
            "{message}"
        );
        let message =
            fails("let a = load(\"lists/asns.txt\", as: \"asn\")\nwrong: deny when ua.has(a)\n");
        assert!(
            message.contains("takes a string or a list of strings, not an ASN list"),
            "{message}"
        );
        let message =
            fails("let a = load(\"lists/asns.txt\", as: \"text\")\nwrong: deny when kind in a\n");
        assert!(
            message.contains("cannot be used with `kind` or `day`"),
            "{message}"
        );
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn remote_typed_lists_fill_in_after_download() -> TestResult {
        let text = "let feed = load(\"https://lists.example/asns.txt\", as: \"asn\", every: 1h)\nblock: deny when asn in feed\ntest allow { ip: 3.1.1.1, mount: \"/\" }\n";
        let p = program(text)?;
        // Lists from URLs are empty in tests, so the rule matches nothing yet.
        p.run_tests(&FakeGeo)?;
        assert_eq!(decide(&p, "3.1.1.1", "VLC", "/r")?, "allow (default)");
        let Some(remote) = &p.lists[0].remote else {
            return Err("remote list missing".into());
        };
        let now = std::time::Instant::now();
        assert!(remote.claim(now));
        remote.apply(
            super::super::lists::Download::Body {
                bytes: bytes::Bytes::from_static(b"AS16509\n"),
                etag: None,
                last_modified: None,
            },
            now,
        );
        assert_eq!(decide(&p, "3.1.1.1", "VLC", "/r")?, "deny by block");
        assert_eq!(decide(&p, "41.1.1.1", "VLC", "/r")?, "allow (default)");
        // The same URL read as another kind is a different list.
        let other = Program::compile(
            &text.replace("\"asn\"", "\"text\""),
            Path::new("/etc/quikcast/security.qc"),
            None,
            Some(&p),
        );
        assert!(other.is_err(), "asn rule on a text list must not compile");
        let same_kind =
            Program::compile(text, Path::new("/etc/quikcast/security.qc"), None, Some(&p))?;
        let Some(again) = &same_kind.lists[0].remote else {
            return Err("remote list missing".into());
        };
        assert!(Arc::ptr_eq(remote, again));
        Ok(())
    }

    #[test]
    fn remote_lists_are_empty_in_tests_and_reused_on_reload() -> TestResult {
        let text = "let feed = load(\"https://lists.example/feed.txt\", every: 1h)\nblock_feed: deny when ip in feed\nnot_partner: deny when ip !in feed && mount == \"/p\"\ntest allow { ip: 1.2.3.4, mount: \"/\" }\ntest deny not_partner { ip: 1.2.3.4, mount: \"/p\" }\n";
        let first = program(text)?;
        first.run_tests(&FakeGeo)?;
        let second = Program::compile(
            text,
            Path::new("/etc/quikcast/security.qc"),
            None,
            Some(&first),
        )?;
        let (Some(a), Some(b)) = (&first.lists[0].remote, &second.lists[0].remote) else {
            return Err("remote list missing".into());
        };
        assert!(Arc::ptr_eq(a, b));
        let changed = Program::compile(
            &text.replace("every: 1h", "every: 2h"),
            Path::new("/etc/quikcast/security.qc"),
            None,
            Some(&first),
        )?;
        let Some(c) = &changed.lists[0].remote else {
            return Err("remote list missing".into());
        };
        assert!(!Arc::ptr_eq(a, c));
        Ok(())
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    struct NoGeo;
    impl Geo for NoGeo {
        fn country(&self, _: IpAddr) -> Result<Option<[u8; 2]>, ()> {
            Ok(Some(*b"US"))
        }
        fn asn(&self, _: IpAddr) -> Result<Option<u32>, ()> {
            Ok(Some(64500))
        }
    }
    /// `cargo test --release --lib rules::program::bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn twenty_rules_and_a_large_list() -> Result<(), Box<dyn std::error::Error>> {
        let mut text =
            String::from("let home = [GH, NG, KE]\nlet hosting = [AS1, AS2, AS3]\nlet big = [");
        for i in 0..10_000u32 {
            text.push_str(&format!(
                "{}.{}.{}.0/24,",
                20 + i / 65536,
                (i / 256) % 256,
                i % 256
            ));
        }
        text.push_str("]\n");
        for i in 0..18 {
            text.push_str(&format!(
                "r{i}: deny when ua.has(\"bot{i}\") && country !in home\n"
            ));
        }
        text.push_str("block_hosting: deny when asn in hosting\nblock_big: deny when ip in big\n");
        let p = Program::compile(&text, Path::new("bench.qc"), None, None)?;
        let geo = NoGeo;
        let rounds = 1_000_000u32;
        let started = std::time::Instant::now();
        let mut allowed = 0;
        let mut headers = http::HeaderMap::new();
        headers.insert(
            http::header::USER_AGENT,
            http::HeaderValue::from_static("Mozilla/5.0 (Player)"),
        );
        let live = Fixed {
            rate: 1,
            ip_listeners: 0,
            mount_listeners: 0,
            server_listeners: 0,
            unix: 0,
        };
        for i in 0..rounds {
            let ip = IpAddr::from([100, 64, (i % 256) as u8, 1]);
            let visit = Visit {
                ip,
                mount: "/radio.mp3",
                kind: Kind::Stream,
                headers: &headers,
                query: "",
            };
            let request = Request::new(visit, &geo, &live);
            allowed += usize::from(p.listener.evaluate(&request, |_, _| {}).verdict.allowed());
        }
        let per = started.elapsed() / rounds;
        println!("20 rules, 10k-entry list: {per:?} per decision ({allowed} allowed)");
        let set = RangeSet::new(
            &(0..1_000_000u32)
                .map(|i| IpRange::V4(i * 16, i * 16 + 7))
                .collect::<Vec<_>>(),
        );
        let started = std::time::Instant::now();
        let mut hits = 0;
        for i in 0..rounds {
            hits += usize::from(
                set.contains(IpAddr::from((i.wrapping_mul(2_654_435_761)).to_be_bytes())),
            );
        }
        println!(
            "1M-entry list lookup: {:?} ({hits} hits)",
            started.elapsed() / rounds
        );
        Ok(())
    }
}

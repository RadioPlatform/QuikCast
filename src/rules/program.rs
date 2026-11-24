//! Compilation (names, types, limits) and evaluation. A compiled [`Program`] is
//! immutable apart from hit counters; evaluating it allocates nothing.
use super::{
    lexer::Pos,
    lists::{IpRange, RangeSet, Remote},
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
    "let", "allow", "deny", "log", "ban", "when", "default", "source", "test", "in", "unknown",
    "true", "false", "load",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    Ip,
    Country,
    Asn,
    Ua,
    Mount,
}
impl Field {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "ip" => Self::Ip,
            "country" => Self::Country,
            "asn" => Self::Asn,
            "ua" => Self::Ua,
            "mount" => Self::Mount,
            _ => return None,
        })
    }
    fn name(self) -> &'static str {
        match self {
            Self::Ip => "ip",
            Self::Country => "country",
            Self::Asn => "asn",
            Self::Ua => "ua",
            Self::Mount => "mount",
        }
    }
}

#[derive(Clone)]
pub(crate) enum ListRef {
    Local(Arc<RangeSet>),
    Remote(Arc<Remote>),
}
impl ListRef {
    fn contains(&self, ip: IpAddr, remote_empty: bool) -> bool {
        match self {
            Self::Local(set) => set.contains(ip),
            Self::Remote(_) if remote_empty => false,
            Self::Remote(remote) => remote.data.load().contains(ip),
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
    In(Box<[Box<str>]>),
    Has(Box<[Box<str>]>),
    Starts(Box<[Box<str>]>),
    Ends(Box<[Box<str>]>),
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
    Str(Field, StrTest),
}
impl Cond {
    fn nodes(&self) -> usize {
        match self {
            Self::And(items) | Self::Or(items) => 1 + items.iter().map(Self::nodes).sum::<usize>(),
            Self::Not(inner) => 1 + inner.nodes(),
            _ => 1,
        }
    }
    fn uses(&self, field: Field) -> bool {
        match self {
            Self::And(items) | Self::Or(items) => items.iter().any(|c| c.uses(field)),
            Self::Not(inner) => inner.uses(field),
            Self::Country(_) => field == Field::Country,
            Self::Asn(_) => field == Field::Asn,
            _ => false,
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
            Self::Ip(IpTest::Range(range)) => range.contains(request.ip),
            Self::Ip(IpTest::Set(list)) => list.contains(request.ip, request.remote_empty),
            Self::Country(test) => test.eval(request.country()?),
            Self::Asn(test) => test.eval(request.asn()?),
            Self::Str(field, test) => {
                let value = if *field == Field::Ua {
                    request.ua
                } else {
                    request.mount
                };
                match test {
                    StrTest::Eq(want) => value == &**want,
                    StrTest::In(set) => set.iter().any(|s| value == &**s),
                    StrTest::Has(set) => set.iter().any(|s| value.contains(&**s)),
                    StrTest::Starts(set) => set.iter().any(|s| value.starts_with(&**s)),
                    StrTest::Ends(set) => set.iter().any(|s| value.ends_with(&**s)),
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

type Lazy<T> = Cell<Option<Result<Option<T>, ()>>>;
/// One visitor. Lookups run at most once, and only if a reached rule needs them.
pub(crate) struct Request<'a> {
    pub ip: IpAddr,
    pub ua: &'a str,
    pub mount: &'a str,
    geo: &'a dyn Geo,
    country: Lazy<[u8; 2]>,
    asn: Lazy<u32>,
    remote_empty: bool,
    live: bool,
}
impl<'a> Request<'a> {
    pub(crate) fn new(ip: IpAddr, ua: &'a str, mount: &'a str, geo: &'a dyn Geo) -> Self {
        Self {
            ip: crate::client::canonical_ip(ip),
            ua,
            mount,
            geo,
            country: Cell::new(None),
            asn: Cell::new(None),
            remote_empty: false,
            live: true,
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
        self.live = false;
        self
    }
    pub(crate) fn country(&self) -> Result<Option<[u8; 2]>, ()> {
        if let Some(value) = self.country.get() {
            return value;
        }
        let value = self.geo.country(self.ip);
        self.country.set(Some(value));
        value
    }
    pub(crate) fn asn(&self) -> Result<Option<u32>, ()> {
        if let Some(value) = self.asn.get() {
            return value;
        }
        let value = self.geo.asn(self.ip);
        self.asn.set(Some(value));
        value
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Allow,
    Deny,
    Log,
    Ban(Duration),
}
impl Action {
    pub(crate) fn label(self) -> String {
        match self {
            Self::Allow => "allow".into(),
            Self::Deny => "deny".into(),
            Self::Log => "log".into(),
            Self::Ban(d) => format!("ban {}", duration_text(d.as_secs())),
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
}

#[derive(Clone, Copy)]
pub(crate) enum Verdict<'p> {
    /// `None`: no rule decided and the default is allow.
    Allow(Option<&'p Rule>),
    /// `None`: the default is deny.
    Deny(Option<&'p Rule>),
    Ban(&'p Rule, Duration),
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
            Self::LookupError => "deny (GeoIP/ASN database lookup failed)".into(),
        }
    }
}

impl Scope {
    /// Run the rules for one visitor. `trace` sees every rule reached and whether it matched.
    pub(crate) fn evaluate<'p>(
        &'p self,
        request: &Request<'_>,
        logged: &mut u32,
        mut trace: impl FnMut(&Rule, bool),
    ) -> Verdict<'p> {
        for rule in &self.rules {
            let Ok(matched) = rule.cond.eval(request) else {
                return Verdict::LookupError;
            };
            trace(rule, matched);
            if !matched {
                continue;
            }
            if request.live {
                rule.hits.fetch_add(1, Ordering::Relaxed);
            }
            match rule.action {
                Action::Log => {
                    *logged += 1;
                    if request.live {
                        tracing::debug!(rule = %rule.display(), remote_ip = %request.ip, mount = %request.mount, "rules: log rule matched");
                    }
                }
                Action::Allow => return Verdict::Allow(Some(rule)),
                Action::Deny => return Verdict::Deny(Some(rule)),
                Action::Ban(ttl) => return Verdict::Ban(rule, ttl),
            }
        }
        if self.default_allow {
            Verdict::Allow(None)
        } else {
            Verdict::Deny(None)
        }
    }
}

struct TestCase {
    source: bool,
    expect: Expect,
    rule: Option<String>,
    ip: IpAddr,
    ua: String,
    mount: String,
    country: Option<Option<[u8; 2]>>,
    asn: Option<Option<u32>>,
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
    pub loaded_at: u64,
}

#[derive(Clone)]
enum Val {
    Cond(Cond),
    Field(Field),
    Str(String),
    Num,
    Dur,
    Net(IpRange),
    Country([u8; 2]),
    Asn(u32),
    Unknown,
    IpSet(ListRef),
    Countries(Vec<[u8; 2]>),
    Asns(Vec<u32>),
    Strs(Vec<String>),
}
impl Val {
    fn kind(&self) -> &'static str {
        match self {
            Self::Cond(_) => "a condition",
            Self::Field(Field::Ip) => "the ip field",
            Self::Field(Field::Country) => "the country field",
            Self::Field(Field::Asn) => "the asn field",
            Self::Field(Field::Ua) => "the ua field",
            Self::Field(Field::Mount) => "the mount field",
            Self::Str(_) => "a string",
            Self::Num => "a number",
            Self::Dur => "a duration",
            Self::Net(_) => "an IP address",
            Self::Country(_) => "a country code",
            Self::Asn(_) => "an ASN",
            Self::Unknown => "`unknown`",
            Self::IpSet(_) => "an IP list",
            Self::Countries(_) => "a list of countries",
            Self::Asns(_) => "a list of ASNs",
            Self::Strs(_) => "a list of strings",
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
}

fn lit_val(lit: &Lit) -> Val {
    match lit {
        Lit::Str(s) => Val::Str(s.clone()),
        Lit::Num(_) => Val::Num,
        Lit::Dur(_) => Val::Dur,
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
                arg,
                pos,
            } => {
                let target = self.value(target, env)?;
                let arg = self.value(arg, env)?;
                Ok(Val::Cond(call(target, method, arg, *pos)?))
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
                Ok(Val::IpSet(ListRef::Local(Arc::new(RangeSet::new(&ranges)))))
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
        if !source.starts_with("https://") {
            if let Some((option, _, at)) = options.first() {
                return Err((*at, format!("`{option}` only applies to lists from URLs")));
            }
            let path = self.base.join(source);
            let set = super::lists::read_file(&path).map_err(|e| (pos, e.to_string()))?;
            let entries = set.len();
            self.lists.push(ListInfo {
                name: name.into(),
                source: source.into(),
                remote: None,
                local_entries: entries,
            });
            return Ok(Val::IpSet(ListRef::Local(Arc::new(set))));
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
                        format!("unknown option `{option}`; use every, token_file or max_drop"),
                    ));
                }
            }
        }
        let every = Duration::from_secs(every);
        let key = Remote::key(source, every, max_drop, token.as_deref());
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
                Remote::new(source.into(), every, max_drop, token, self.cache_dir)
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
        Ok(Val::IpSet(ListRef::Remote(remote)))
    }
}

fn compare(left: Val, op: CmpOp, right: Val, pos: Pos) -> Result<Cond, CompileError> {
    let Val::Field(field) = left else {
        return Err((
            pos,
            format!(
                "the left side of a comparison must be a field (ip, country, asn, ua or mount), not {}",
                left.kind()
            ),
        ));
    };
    let membership = matches!(op, CmpOp::In | CmpOp::NotIn);
    let wrong = |hint: &str| -> Result<Cond, CompileError> {
        Err((
            pos,
            format!("{} is compared with {}; {hint}", field.name(), right.kind()),
        ))
    };
    let cond = match (field, membership, right.clone()) {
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
        (Field::Country, true, Val::Country(code)) => Cond::Country(CodeTest::Eq(code)),
        (Field::Country, _, _) => {
            return wrong("write a country code such as GH, a list of them, or `unknown`");
        }
        (Field::Asn, false, Val::Asn(number)) => Cond::Asn(CodeTest::Eq(number)),
        (Field::Asn, false, Val::Unknown) => Cond::Asn(CodeTest::Unknown),
        (Field::Asn, true, Val::Asns(numbers)) => {
            Cond::Asn(CodeTest::In(numbers.into_boxed_slice()))
        }
        (Field::Asn, true, Val::Asn(number)) => Cond::Asn(CodeTest::Eq(number)),
        (Field::Asn, _, _) => {
            return wrong("write an ASN such as AS16509, a list of them, or `unknown`");
        }
        (Field::Ua | Field::Mount, false, Val::Str(text)) => {
            Cond::Str(field, StrTest::Eq(text.into_boxed_str()))
        }
        (Field::Ua | Field::Mount, true, Val::Strs(texts)) => Cond::Str(
            field,
            StrTest::In(texts.into_iter().map(String::into_boxed_str).collect()),
        ),
        (Field::Ua | Field::Mount, _, _) => {
            return wrong(if membership {
                "write a list of strings"
            } else {
                "write a string in quotes"
            });
        }
    };
    Ok(if matches!(op, CmpOp::NotEq | CmpOp::NotIn) {
        Cond::Not(Box::new(cond))
    } else {
        cond
    })
}

fn call(target: Val, method: &str, arg: Val, pos: Pos) -> Result<Cond, CompileError> {
    let field = match target {
        Val::Field(field @ (Field::Ua | Field::Mount)) => field,
        other => {
            return Err((
                pos,
                format!("`.{method}()` works on ua and mount, not {}", other.kind()),
            ));
        }
    };
    let texts: Box<[Box<str>]> = match arg {
        Val::Str(text) => Box::new([match_text(text, pos)?]),
        Val::Strs(texts) => texts
            .into_iter()
            .map(|t| match_text(t, pos))
            .collect::<Result<_, _>>()?,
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
    Ok(Cond::Str(field, test))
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
        let source = source_scope.unwrap_or(Scope {
            rules: Vec::new(),
            default_allow: true,
        });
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
            if source_test && expect == Expect::Ban {
                return Err(at((pos, "source rules cannot ban".into())));
            }
            cases.push(test_case(source_test, expect, rule, fields, pos).map_err(at)?);
        }
        let uses = |field| {
            listener
                .rules
                .iter()
                .chain(&source.rules)
                .any(|r| r.cond.uses(field))
        };
        let needs_asn = uses(Field::Asn);
        Ok(Self {
            file: path.to_owned(),
            needs_asn,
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
            let request = Request::new(case.ip, &case.ua, &case.mount, geo).offline(
                case.country,
                case.asn,
                true,
            );
            let scope = if case.source {
                &self.source
            } else {
                &self.listener
            };
            let verdict = scope.evaluate(&request, &mut 0, |_, _| {});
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
                    verdict.describe()
                )));
            }
        }
        Ok(())
    }

    /// The `--explain` report for one visitor.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn explain(
        &self,
        geo: &dyn Geo,
        ip: IpAddr,
        ua: &str,
        mount: &str,
        country: Option<Option<[u8; 2]>>,
        asn: Option<Option<u32>>,
        source: bool,
    ) -> String {
        let request = Request::new(ip, ua, mount, geo).offline(country, asn, false);
        let code = |value: Result<Option<[u8; 2]>, ()>| match value {
            Ok(Some(c)) => String::from_utf8_lossy(&c).into_owned(),
            Ok(None) => "unknown".into(),
            Err(()) => "lookup-error".into(),
        };
        let number = match request.asn() {
            Ok(Some(n)) => format!("AS{n}"),
            Ok(None) => "unknown".into(),
            Err(()) => "lookup-error".into(),
        };
        let mut out = format!(
            "{}ip {}  country {}  asn {}  mount {}  ua {:?}\n",
            if source { "source " } else { "" },
            request.ip,
            code(request.country()),
            number,
            mount,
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
        let verdict = scope.evaluate(&request, &mut 0, |rule, matched| {
            out.push_str(&format!(
                "  {:<6} {:<action_width$} {:<name_width$}  {file}:{}\n",
                if matched { "MATCH" } else { "no" },
                rule.action.label(),
                rule.label.as_deref().unwrap_or("-"),
                rule.line
            ));
        });
        out.push_str(&format!("decision: {}\n", verdict.describe()));
        out
    }
}

fn expect_word(expect: Expect) -> &'static str {
    match expect {
        Expect::Allow => "allow",
        Expect::Deny => "deny",
        Expect::Ban => "ban",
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
    let mut case = TestCase {
        source,
        expect,
        rule,
        ip: IpAddr::from([0, 0, 0, 0]),
        ua: String::new(),
        mount: String::new(),
        country: None,
        asn: None,
        line: pos.line,
    };
    let (mut has_ip, mut has_mount) = (false, false);
    let mut seen = Vec::new();
    for (name, lit, at) in fields {
        if seen.contains(&name) {
            return Err((at, format!("`{name}` given twice")));
        }
        seen.push(name.clone());
        match (name.as_str(), lit) {
            ("ip", Lit::Net(range)) => {
                let ip = match range {
                    IpRange::V4(lo, hi) if lo == hi => IpAddr::from(std::net::Ipv4Addr::from(lo)),
                    IpRange::V6(lo, hi) if lo == hi => IpAddr::from(std::net::Ipv6Addr::from(lo)),
                    _ => return Err((at, "a test's ip is one address, not a range".into())),
                };
                case.ip = ip;
                has_ip = true;
            }
            ("mount", Lit::Str(mount)) => {
                case.mount = mount;
                has_mount = true;
            }
            ("ua", Lit::Str(ua)) => case.ua = ua,
            ("country", Lit::Country(code)) => case.country = Some(Some(code)),
            ("country", Lit::Unknown) => case.country = Some(None),
            ("asn", Lit::Asn(number)) => case.asn = Some(Some(number)),
            ("asn", Lit::Unknown) => case.asn = Some(None),
            ("ip" | "mount" | "ua" | "country" | "asn", _) => {
                return Err((at, format!("wrong kind of value for `{name}`")));
            }
            _ => {
                return Err((
                    at,
                    format!("unknown test field `{name}`; use ip, mount, ua, country or asn"),
                ));
            }
        }
    }
    if !has_ip || !has_mount {
        return Err((pos, "a test needs `ip` and `mount`".into()));
    }
    Ok(case)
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
    };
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
                let action = match *action {
                    ActionAst::Allow => Action::Allow,
                    ActionAst::Deny => Action::Deny,
                    ActionAst::Log => Action::Log,
                    ActionAst::Ban(_) if in_source => {
                        return Err((*pos, "`ban` is not allowed in `source { }`".into()));
                    }
                    ActionAst::Ban(seconds) => {
                        if !(1..=MAX_BAN).contains(&seconds) {
                            return Err((*pos, "a ban lasts from 1s to 30d".into()));
                        }
                        Action::Ban(Duration::from_secs(seconds))
                    }
                };
                let cond = compiler.cond(cond, env)?;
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
        let request = Request::new(ip.parse()?, ua, mount, &geo);
        Ok(p.listener.evaluate(&request, &mut 0, |_, _| {}).describe())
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
        let report = p.explain(
            &FakeGeo,
            "3.5.140.2".parse()?,
            "curl/8.4",
            "/radio.mp3",
            None,
            None,
            false,
        );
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
            ("x: deny when country.has(\"a\")", "works on ua and mount"),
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
        let request = Request::new("10.0.0.1".parse()?, "", "/", &geo);
        p.listener.evaluate(&request, &mut 0, |rule, matched| {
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
        text.push_str("hosting: deny when asn in hosting\nbig: deny when ip in big\n");
        let p = Program::compile(&text, Path::new("bench.qc"), None, None)?;
        let geo = NoGeo;
        let rounds = 1_000_000u32;
        let started = std::time::Instant::now();
        let mut allowed = 0;
        for i in 0..rounds {
            let ip = IpAddr::from([100, 64, (i % 256) as u8, 1]);
            let request = Request::new(ip, "Mozilla/5.0 (Player)", "/radio.mp3", &geo);
            allowed += usize::from(p.listener.evaluate(&request, &mut 0, |_, _| {}).allowed());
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

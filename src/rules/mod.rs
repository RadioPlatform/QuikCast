//! The rules language: an optional file of named access rules with tests, compiled
//! once per load and evaluated per connection without allocating. See
//! `docs/reference/rules.md` for the language and `docs/internal/rules-spec.md`
//! for the design.
mod lexer;
pub(crate) mod lists;
mod parser;
mod program;
mod rates;

pub(crate) use program::{
    Fixed, Geo, Kind, Live, Probe, Program, Request, Scope, Verdict, Visit, weekday_index,
};
pub(crate) use rates::Rates;

/// How many `ip.rate()` windows one file may use.
pub(crate) const fn rates_capacity() -> usize {
    rates::MAX_WINDOWS
}

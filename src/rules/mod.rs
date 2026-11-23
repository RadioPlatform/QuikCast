//! The rules language: an optional file of named access rules with tests, compiled
//! once per load and evaluated per connection without allocating. See
//! `docs/reference/rules.md` for the language and `docs/internal/rules-spec.md`
//! for the design.
mod lexer;
pub(crate) mod lists;
mod parser;
mod program;

pub(crate) use program::{Geo, Program, Request, Scope, Verdict};

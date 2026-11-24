//! Recursive-descent parser from tokens to the syntax tree. Nesting is bounded so
//! a hostile file cannot overflow the stack.
use super::lexer::{Pos, Tok, Token};

pub(crate) const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug)]
pub(crate) enum Lit {
    Str(String),
    Num(u64),
    Dur(u64),
    Net(super::lists::IpRange),
    Country([u8; 2]),
    Asn(u32),
    Unknown,
    Bool(bool),
    /// Minutes after midnight.
    Time(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CmpOp {
    Eq,
    NotEq,
    In,
    NotIn,
    Gt,
    Ge,
    Lt,
    Le,
}

#[derive(Clone, Debug)]
pub(crate) enum Expr {
    Or(Vec<Expr>),
    And(Vec<Expr>),
    Not(Box<Expr>, Pos),
    Cmp {
        left: Box<Expr>,
        op: CmpOp,
        right: Box<Expr>,
        pos: Pos,
    },
    /// `target.method(args)`, such as `ua.has("x")` or `time.between(22:00, 02:00)`.
    Call {
        target: Box<Expr>,
        method: String,
        args: Vec<Expr>,
        pos: Pos,
    },
    /// `target.name`, such as `ip.listeners`.
    Prop {
        target: Box<Expr>,
        name: String,
        pos: Pos,
    },
    /// `name(args)`, such as `header("x-app-key")`.
    Func {
        name: String,
        args: Vec<Expr>,
        pos: Pos,
    },
    Name(String, Pos),
    Lit(Lit, Pos),
    List(Vec<(Lit, Pos)>, Pos),
    Load {
        source: String,
        options: Vec<(String, Lit, Pos)>,
        pos: Pos,
    },
}
impl Expr {
    pub(crate) fn pos(&self) -> Pos {
        match self {
            Self::Or(items) | Self::And(items) => items[0].pos(),
            Self::Not(_, pos)
            | Self::Cmp { pos, .. }
            | Self::Call { pos, .. }
            | Self::Prop { pos, .. }
            | Self::Func { pos, .. }
            | Self::Name(_, pos)
            | Self::Lit(_, pos)
            | Self::List(_, pos)
            | Self::Load { pos, .. } => *pos,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActionAst {
    Allow,
    Deny,
    Log,
    /// Seconds.
    Ban(u64),
    /// Redirect to this mount.
    Send(String),
    /// Cap the session at this many seconds.
    Limit(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Expect {
    Allow,
    Deny,
    Send,
    Ban,
}

#[derive(Debug)]
pub(crate) enum Item {
    Let {
        name: String,
        value: Expr,
        pos: Pos,
    },
    Rule {
        action: ActionAst,
        /// The optional `label:` in front of the rule.
        label: Option<(String, Pos)>,
        cond: Expr,
        pos: Pos,
    },
    Default {
        allow: bool,
        pos: Pos,
    },
    /// `timezone +01:00`: the offset `time` and `day` use.
    Timezone {
        offset: i32,
        pos: Pos,
    },
    Source {
        items: Vec<Item>,
        pos: Pos,
    },
    Test {
        source: bool,
        expect: Expect,
        rule: Option<String>,
        fields: Vec<(String, Lit, Pos)>,
        pos: Pos,
    },
}

pub(crate) type ParseError = (Pos, String);

pub(crate) fn parse(tokens: Vec<Token>) -> Result<Vec<Item>, ParseError> {
    let mut parser = Parser { tokens, at: 0 };
    let mut items = Vec::new();
    while parser.peek() != &Tok::Eof {
        items.push(parser.item(false)?);
    }
    Ok(items)
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}
impl Parser {
    fn peek(&self) -> &Tok {
        &self.tokens[self.at].tok
    }
    fn peek_at(&self, offset: usize) -> &Tok {
        &self.tokens[(self.at + offset).min(self.tokens.len() - 1)].tok
    }
    fn pos(&self) -> Pos {
        self.tokens[self.at].pos
    }
    fn next(&mut self) -> Token {
        let token = self.tokens[self.at].clone();
        if self.at + 1 < self.tokens.len() {
            self.at += 1;
        }
        token
    }
    fn error<T>(&self, wanted: &str) -> Result<T, ParseError> {
        Err((
            self.pos(),
            format!("expected {wanted}, found {}", self.peek().describe()),
        ))
    }
    fn expect(&mut self, tok: Tok, wanted: &str) -> Result<Pos, ParseError> {
        if *self.peek() == tok {
            Ok(self.next().pos)
        } else {
            self.error(wanted)
        }
    }
    fn keyword(&self, word: &str) -> bool {
        matches!(self.peek(), Tok::Ident(w) if w == word)
    }
    fn ident(&mut self, wanted: &str) -> Result<(String, Pos), ParseError> {
        match self.peek().clone() {
            Tok::Ident(name) => {
                let pos = self.next().pos;
                Ok((name, pos))
            }
            _ => self.error(wanted),
        }
    }
    fn string(&mut self, wanted: &str) -> Result<String, ParseError> {
        match self.peek().clone() {
            Tok::Str(text) => {
                self.next();
                Ok(text)
            }
            _ => self.error(wanted),
        }
    }

    fn item(&mut self, in_source: bool) -> Result<Item, ParseError> {
        let pos = self.pos();
        let Tok::Ident(word) = self.peek().clone() else {
            return self.error("`let`, a rule, `default`, `source` or `test`");
        };
        if *self.peek_at(1) == Tok::Colon {
            // `label: deny when ...`
            self.next();
            self.next();
            return match self.peek().clone() {
                Tok::Ident(action)
                    if matches!(
                        action.as_str(),
                        "allow" | "deny" | "log" | "ban" | "send" | "limit"
                    ) =>
                {
                    let rule_pos = self.pos();
                    self.next();
                    self.rule(&action, Some((word, pos)), rule_pos)
                }
                _ => self.error("an action (allow, deny, log, ban, send or limit) after the label"),
            };
        }
        match word.as_str() {
            "let" => {
                self.next();
                let (name, _) = self.ident("a name")?;
                self.expect(Tok::Assign, "`=`")?;
                let value = self.expr(0)?;
                Ok(Item::Let { name, value, pos })
            }
            "allow" | "deny" | "log" | "ban" | "send" | "limit" => {
                self.next();
                self.rule(&word, None, pos)
            }
            "timezone" if !in_source => {
                self.next();
                match self.peek().clone() {
                    Tok::Offset(offset) => {
                        self.next();
                        Ok(Item::Timezone { offset, pos })
                    }
                    _ => self.error("a UTC offset such as +01:00"),
                }
            }
            "default" => {
                self.next();
                let allow = if self.keyword("allow") {
                    true
                } else if self.keyword("deny") {
                    false
                } else {
                    return self.error("`allow` or `deny`");
                };
                self.next();
                Ok(Item::Default { allow, pos })
            }
            "source" if !in_source => {
                self.next();
                self.expect(Tok::LBrace, "`{`")?;
                let mut items = Vec::new();
                while *self.peek() != Tok::RBrace {
                    if *self.peek() == Tok::Eof {
                        return self.error("`}` to close `source`");
                    }
                    if self.keyword("test") || self.keyword("source") {
                        return Err((
                            self.pos(),
                            "`source { }` holds only `let`, rules and `default`".into(),
                        ));
                    }
                    items.push(self.item(true)?);
                }
                self.next();
                Ok(Item::Source { items, pos })
            }
            "test" if !in_source => {
                self.next();
                let source = self.keyword("source");
                if source {
                    self.next();
                }
                let expect = if self.keyword("allow") {
                    Expect::Allow
                } else if self.keyword("deny") {
                    Expect::Deny
                } else if self.keyword("ban") {
                    Expect::Ban
                } else if self.keyword("send") {
                    Expect::Send
                } else {
                    return self.error("`allow`, `deny`, `ban` or `send`");
                };
                self.next();
                let rule = match self.peek().clone() {
                    Tok::Ident(label) => {
                        self.next();
                        Some(label)
                    }
                    Tok::Str(_) => {
                        return Err((
                            self.pos(),
                            "name the rule without quotes, as in `test deny datacenters { … }`"
                                .into(),
                        ));
                    }
                    _ => None,
                };
                self.expect(Tok::LBrace, "`{`")?;
                let mut fields = Vec::new();
                while *self.peek() != Tok::RBrace {
                    let (name, field_pos) = self.ident("a field such as `ip`")?;
                    self.expect(Tok::Colon, "`:`")?;
                    let lit = self.literal()?;
                    fields.push((name, lit, field_pos));
                    if *self.peek() == Tok::Comma {
                        self.next();
                    } else if *self.peek() != Tok::RBrace {
                        return self.error("`,` or `}`");
                    }
                }
                self.next();
                Ok(Item::Test {
                    source,
                    expect,
                    rule,
                    fields,
                    pos,
                })
            }
            _ => self.error("`let`, a rule, `default`, `source` or `test`"),
        }
    }

    /// The rest of a rule after its action word: `[duration] when <condition>`.
    fn rule(
        &mut self,
        word: &str,
        label: Option<(String, Pos)>,
        pos: Pos,
    ) -> Result<Item, ParseError> {
        let action = match word {
            "allow" => ActionAst::Allow,
            "deny" => ActionAst::Deny,
            "log" => ActionAst::Log,
            "send" => match self.peek().clone() {
                Tok::Str(mount) => {
                    self.next();
                    ActionAst::Send(mount)
                }
                _ => {
                    return self
                        .error("the mount to send to, in quotes, such as \"/international.mp3\"");
                }
            },
            "limit" => match self.peek().clone() {
                Tok::Dur(seconds) => {
                    self.next();
                    ActionAst::Limit(seconds)
                }
                _ => return self.error("a session length such as `2h`"),
            },
            _ => match self.peek().clone() {
                Tok::Dur(seconds) => {
                    self.next();
                    ActionAst::Ban(seconds)
                }
                _ => return self.error("a ban duration such as `6h`"),
            },
        };
        if let Tok::Str(name) = self.peek() {
            let hint = format!(
                "labels go in front without quotes, as in `{}: {word} when …`",
                if name.is_empty() {
                    "my_rule"
                } else {
                    name.as_str()
                }
            );
            return Err((self.pos(), hint));
        }
        if !self.keyword("when") {
            return self.error("`when`");
        }
        self.next();
        let cond = self.expr(0)?;
        Ok(Item::Rule {
            action,
            label,
            cond,
            pos,
        })
    }

    fn literal(&mut self) -> Result<Lit, ParseError> {
        let lit = match self.peek().clone() {
            Tok::Str(s) => Lit::Str(s),
            Tok::Num(n) => Lit::Num(n),
            Tok::Dur(d) => Lit::Dur(d),
            Tok::Net(n) => Lit::Net(n),
            Tok::Country(c) => Lit::Country(c),
            Tok::Asn(a) => Lit::Asn(a),
            Tok::Ident(w) if w == "unknown" => Lit::Unknown,
            Tok::Ident(w) if w == "true" => Lit::Bool(true),
            Tok::Ident(w) if w == "false" => Lit::Bool(false),
            Tok::Time(minutes) => Lit::Time(minutes),
            _ => return self.error("a value"),
        };
        self.next();
        Ok(lit)
    }

    fn deeper(&self, depth: usize) -> Result<usize, ParseError> {
        if depth >= MAX_DEPTH {
            Err((
                self.pos(),
                format!("condition nested deeper than {MAX_DEPTH} levels"),
            ))
        } else {
            Ok(depth + 1)
        }
    }
    fn expr(&mut self, depth: usize) -> Result<Expr, ParseError> {
        let depth = self.deeper(depth)?;
        let mut items = vec![self.and(depth)?];
        while *self.peek() == Tok::Or {
            self.next();
            items.push(self.and(depth)?);
        }
        Ok(if items.len() == 1 {
            items.remove(0)
        } else {
            Expr::Or(items)
        })
    }
    fn and(&mut self, depth: usize) -> Result<Expr, ParseError> {
        let mut items = vec![self.unary(depth)?];
        while *self.peek() == Tok::And {
            self.next();
            items.push(self.unary(depth)?);
        }
        Ok(if items.len() == 1 {
            items.remove(0)
        } else {
            Expr::And(items)
        })
    }
    fn unary(&mut self, depth: usize) -> Result<Expr, ParseError> {
        if *self.peek() == Tok::Bang && !matches!(self.peek_at(1), Tok::Ident(w) if w == "in") {
            let pos = self.next().pos;
            let depth = self.deeper(depth)?;
            return Ok(Expr::Not(Box::new(self.unary(depth)?), pos));
        }
        self.compare(depth)
    }
    fn compare(&mut self, depth: usize) -> Result<Expr, ParseError> {
        let left = self.operand(depth)?;
        let pos = self.pos();
        let op = match self.peek() {
            Tok::Eq => CmpOp::Eq,
            Tok::NotEq => CmpOp::NotEq,
            Tok::Gt => CmpOp::Gt,
            Tok::Ge => CmpOp::Ge,
            Tok::Lt => CmpOp::Lt,
            Tok::Le => CmpOp::Le,
            Tok::Ident(w) if w == "in" => CmpOp::In,
            Tok::Bang if matches!(self.peek_at(1), Tok::Ident(w) if w == "in") => {
                self.next();
                CmpOp::NotIn
            }
            _ => return Ok(left),
        };
        self.next();
        let right = self.operand(depth)?;
        Ok(Expr::Cmp {
            left: Box::new(left),
            op,
            right: Box::new(right),
            pos,
        })
    }
    fn operand(&mut self, depth: usize) -> Result<Expr, ParseError> {
        let pos = self.pos();
        let base = match self.peek().clone() {
            Tok::LParen => {
                self.next();
                let inner = self.expr(depth)?;
                self.expect(Tok::RParen, "`)`")?;
                inner
            }
            Tok::LBrack => {
                self.next();
                let mut items = Vec::new();
                while *self.peek() != Tok::RBrack {
                    let item_pos = self.pos();
                    items.push((self.literal()?, item_pos));
                    if *self.peek() == Tok::Comma {
                        self.next();
                    } else if *self.peek() != Tok::RBrack {
                        return self.error("`,` or `]`");
                    }
                }
                self.next();
                Expr::List(items, pos)
            }
            Tok::Ident(word) if word == "load" && *self.peek_at(1) == Tok::LParen => {
                self.next();
                self.next();
                let source = self.string("a file path or URL in quotes")?;
                let mut options = Vec::new();
                while *self.peek() == Tok::Comma {
                    self.next();
                    let (name, option_pos) = self.ident("an option such as `every`")?;
                    self.expect(Tok::Colon, "`:`")?;
                    options.push((name, self.literal()?, option_pos));
                }
                self.expect(Tok::RParen, "`)`")?;
                Expr::Load {
                    source,
                    options,
                    pos,
                }
            }
            Tok::Ident(word)
                if !matches!(word.as_str(), "unknown" | "true" | "false")
                    && *self.peek_at(1) == Tok::LParen =>
            {
                self.next();
                let args = self.args(depth)?;
                Expr::Func {
                    name: word,
                    args,
                    pos,
                }
            }
            Tok::Ident(word) if !matches!(word.as_str(), "unknown" | "true" | "false") => {
                self.next();
                Expr::Name(word, pos)
            }
            _ => Expr::Lit(self.literal()?, pos),
        };
        if *self.peek() == Tok::Dot {
            let pos = self.next().pos;
            let (name, _) =
                self.ident("a method such as `has` or a property such as `listeners`")?;
            if *self.peek() != Tok::LParen {
                return Ok(Expr::Prop {
                    target: Box::new(base),
                    name,
                    pos,
                });
            }
            let args = self.args(depth)?;
            return Ok(Expr::Call {
                target: Box::new(base),
                method: name,
                args,
                pos,
            });
        }
        Ok(base)
    }
    /// `( operand, operand, … )`
    fn args(&mut self, depth: usize) -> Result<Vec<Expr>, ParseError> {
        self.expect(Tok::LParen, "`(`")?;
        let mut args = Vec::new();
        while *self.peek() != Tok::RParen {
            args.push(self.operand(depth)?);
            if *self.peek() == Tok::Comma {
                self.next();
            } else if *self.peek() != Tok::RParen {
                return self.error("`,` or `)`");
            }
        }
        self.next();
        Ok(args)
    }
}

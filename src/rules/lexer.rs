//! Tokens of the rules language. Words are runs of `[A-Za-z0-9_:./]`; a word that
//! is a valid IP or CIDR becomes one, otherwise it is cut at its first `.` or `:` so
//! `ua.has` and `every:1h` lex as separate tokens.
use super::lists::IpRange;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pos {
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Tok {
    Ident(String),
    Str(String),
    Num(u64),
    /// Seconds.
    Dur(u64),
    Net(IpRange),
    Country([u8; 2]),
    Asn(u32),
    LBrack,
    RBrack,
    LBrace,
    RBrace,
    LParen,
    RParen,
    Comma,
    Colon,
    Dot,
    Assign,
    Eq,
    NotEq,
    Gt,
    Ge,
    Lt,
    Le,
    /// A time of day, `22:00`, in minutes after midnight.
    Time(u32),
    /// A UTC offset, `+01:00` or `-05:30`, in minutes.
    Offset(i32),
    And,
    Or,
    Bang,
    Eof,
}
impl Tok {
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Ident(name) => format!("`{name}`"),
            Self::Str(_) => "a string".into(),
            Self::Num(_) => "a number".into(),
            Self::Dur(_) => "a duration".into(),
            Self::Net(_) => "an IP address".into(),
            Self::Country(_) => "a country code".into(),
            Self::Asn(_) => "an ASN".into(),
            Self::LBrack => "`[`".into(),
            Self::RBrack => "`]`".into(),
            Self::LBrace => "`{`".into(),
            Self::RBrace => "`}`".into(),
            Self::LParen => "`(`".into(),
            Self::RParen => "`)`".into(),
            Self::Comma => "`,`".into(),
            Self::Colon => "`:`".into(),
            Self::Dot => "`.`".into(),
            Self::Assign => "`=`".into(),
            Self::Eq => "`==`".into(),
            Self::NotEq => "`!=`".into(),
            Self::Gt => "`>`".into(),
            Self::Ge => "`>=`".into(),
            Self::Lt => "`<`".into(),
            Self::Le => "`<=`".into(),
            Self::Time(_) => "a time such as 22:00".into(),
            Self::Offset(_) => "a UTC offset such as +01:00".into(),
            Self::And => "`&&`".into(),
            Self::Or => "`||`".into(),
            Self::Bang => "`!`".into(),
            Self::Eof => "the end of the file".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub tok: Tok,
    pub pos: Pos,
}

pub(crate) const MAX_STRING_BYTES: usize = 2048;

pub(crate) fn lex(source: &str) -> Result<Vec<Token>, (Pos, String)> {
    let chars: Vec<char> = source
        .strip_prefix('\u{feff}')
        .unwrap_or(source)
        .chars()
        .collect();
    let mut tokens = Vec::new();
    let (mut i, mut line, mut col) = (0usize, 1u32, 1u32);
    macro_rules! advance {
        () => {{
            if chars[i] == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            i += 1;
        }};
    }
    while i < chars.len() {
        let c = chars[i];
        let pos = Pos { line, col };
        if c.is_whitespace() {
            advance!();
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                advance!();
            }
            continue;
        }
        let two = |a: char, b: char| c == a && chars.get(i + 1) == Some(&b);
        let simple = if two('=', '=') {
            Some((Tok::Eq, 2))
        } else if two('!', '=') {
            Some((Tok::NotEq, 2))
        } else if two('&', '&') {
            Some((Tok::And, 2))
        } else if two('|', '|') {
            Some((Tok::Or, 2))
        } else if two('>', '=') {
            Some((Tok::Ge, 2))
        } else if two('<', '=') {
            Some((Tok::Le, 2))
        } else {
            match c {
                '[' => Some((Tok::LBrack, 1)),
                ']' => Some((Tok::RBrack, 1)),
                '{' => Some((Tok::LBrace, 1)),
                '}' => Some((Tok::RBrace, 1)),
                '(' => Some((Tok::LParen, 1)),
                ')' => Some((Tok::RParen, 1)),
                ',' => Some((Tok::Comma, 1)),
                '=' => Some((Tok::Assign, 1)),
                '!' => Some((Tok::Bang, 1)),
                '>' => Some((Tok::Gt, 1)),
                '<' => Some((Tok::Lt, 1)),
                _ => None,
            }
        };
        if let Some((tok, width)) = simple {
            for _ in 0..width {
                advance!();
            }
            tokens.push(Token { tok, pos });
            continue;
        }
        if c == '"' {
            advance!();
            let mut text = String::new();
            loop {
                let Some(&c) = chars.get(i) else {
                    return Err((pos, "unterminated string".into()));
                };
                if c == '"' {
                    advance!();
                    break;
                }
                if c == '\\' {
                    advance!();
                    let escaped = match chars.get(i) {
                        Some('"') => '"',
                        Some('\\') => '\\',
                        Some('n') => '\n',
                        Some('t') => '\t',
                        _ => {
                            return Err((
                                Pos { line, col },
                                "unknown escape; use \\\" \\\\ \\n or \\t".into(),
                            ));
                        }
                    };
                    text.push(escaped);
                    advance!();
                } else if c.is_control() {
                    return Err((
                        Pos { line, col },
                        "strings cannot span lines or hold control characters".into(),
                    ));
                } else {
                    text.push(c);
                    advance!();
                }
                if text.len() > MAX_STRING_BYTES {
                    return Err((pos, format!("string longer than {MAX_STRING_BYTES} bytes")));
                }
            }
            tokens.push(Token {
                tok: Tok::Str(text),
                pos,
            });
            continue;
        }
        if matches!(c, '+' | '-') {
            // A UTC offset: +HH:MM or -HH:MM.
            let text: String = chars[i + 1..].iter().take(5).collect();
            let Some(minutes) = clock(&text).filter(|m| *m <= 14 * 60) else {
                return Err((pos, "expected a UTC offset such as +01:00".into()));
            };
            for _ in 0..6 {
                advance!();
            }
            let sign = if c == '-' { -1 } else { 1 };
            tokens.push(Token {
                tok: Tok::Offset(sign * minutes as i32),
                pos,
            });
            continue;
        }
        let word_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '.' | '/');
        if !word_char(c) {
            return Err((pos, format!("unexpected character {c:?}")));
        }
        let start = i;
        let mut end = i;
        while end < chars.len() && word_char(chars[end]) {
            end += 1;
        }
        let word: String = chars[start..end].iter().collect();
        if word.contains(['.', ':', '/'])
            && let Ok(range) = IpRange::parse(&word)
        {
            while i < end {
                advance!();
            }
            tokens.push(Token {
                tok: Tok::Net(range),
                pos,
            });
            continue;
        }
        if let Some(minutes) = clock(&word) {
            while i < end {
                advance!();
            }
            tokens.push(Token {
                tok: Tok::Time(minutes),
                pos,
            });
            continue;
        }
        // Not an address: take the part before the first `.` / `:`, then the separator.
        let cut = word.find(['.', ':']).unwrap_or(word.len());
        if cut == 0 {
            let tok = if chars[i] == '.' {
                Tok::Dot
            } else {
                Tok::Colon
            };
            advance!();
            tokens.push(Token { tok, pos });
            continue;
        }
        let piece = &word[..cut];
        if word.contains('/')
            || (word.starts_with(|c: char| c.is_ascii_digit()) && word[cut..].starts_with('.'))
        {
            return Err((pos, format!("invalid IP address or range {word:?}")));
        }
        let tok = classify(piece).ok_or_else(|| {
            let hint = if piece.starts_with(|c: char| c.is_ascii_digit()) {
                "names cannot start with a digit"
            } else {
                "names use lowercase letters, digits and `_`"
            };
            (pos, format!("unknown word {piece:?}; {hint}"))
        })?;
        for _ in 0..piece.chars().count() {
            advance!();
        }
        tokens.push(Token { tok, pos });
    }
    tokens.push(Token {
        tok: Tok::Eof,
        pos: Pos { line, col },
    });
    Ok(tokens)
}

/// `HH:MM` (00:00 to 23:59) as minutes after midnight.
fn clock(text: &str) -> Option<u32> {
    let (hours, minutes) = text.split_once(':')?;
    if hours.len() != 2
        || minutes.len() != 2
        || !text.bytes().all(|b| b.is_ascii_digit() || b == b':')
    {
        return None;
    }
    let (hours, minutes): (u32, u32) = (hours.parse().ok()?, minutes.parse().ok()?);
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

fn classify(word: &str) -> Option<Tok> {
    let bytes = word.as_bytes();
    if bytes.iter().all(u8::is_ascii_digit) {
        return word.parse().ok().map(Tok::Num);
    }
    if let Some(digits) = word.strip_prefix("AS")
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
    {
        return digits.parse().ok().filter(|n| *n > 0).map(Tok::Asn);
    }
    if bytes.len() == 2 && bytes.iter().all(u8::is_ascii_uppercase) {
        return crate::access::country_code(word).map(Tok::Country);
    }
    if let Some((unit, digits)) = word
        .chars()
        .last()
        .zip(word.get(..word.len().saturating_sub(1)))
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
    {
        let scale = match unit {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            _ => return None,
        };
        return digits
            .parse::<u64>()
            .ok()
            .and_then(|n| n.checked_mul(scale))
            .map(Tok::Dur);
    }
    let mut chars = word.chars();
    let first = chars.next()?;
    if (first.is_ascii_lowercase() || first == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Some(Tok::Ident(word.to_owned()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn toks(source: &str) -> Vec<Tok> {
        lex(source)
            .map(|t| t.into_iter().map(|t| t.tok).collect())
            .unwrap_or_default()
    }
    #[test]
    fn words_split_into_the_expected_tokens() {
        assert_eq!(
            toks("ua.has(\"curl\") // note"),
            vec![
                Tok::Ident("ua".into()),
                Tok::Dot,
                Tok::Ident("has".into()),
                Tok::LParen,
                Tok::Str("curl".into()),
                Tok::RParen,
                Tok::Eof
            ]
        );
        assert_eq!(
            toks("every:1h"),
            vec![
                Tok::Ident("every".into()),
                Tok::Colon,
                Tok::Dur(3600),
                Tok::Eof
            ]
        );
        assert!(matches!(toks("2001:db8::/32")[0], Tok::Net(_)));
        assert!(matches!(toks("10.0.0.0/8")[0], Tok::Net(_)));
        assert!(matches!(toks("::1")[0], Tok::Net(_)));
        assert_eq!(
            toks("GH AS16509 50 !in != ==")[..4],
            [
                Tok::Country(*b"GH"),
                Tok::Asn(16509),
                Tok::Num(50),
                Tok::Bang
            ]
        );
        assert_eq!(toks("ip: 1.2.3.4")[1], Tok::Colon);
    }
    #[test]
    fn times_offsets_and_comparisons() {
        assert_eq!(
            toks("22:00 +01:00 -05:30 >= > <= <"),
            vec![
                Tok::Time(22 * 60),
                Tok::Offset(60),
                Tok::Offset(-330),
                Tok::Ge,
                Tok::Gt,
                Tok::Le,
                Tok::Lt,
                Tok::Eof
            ]
        );
        // Still an IPv6 address, not a time.
        assert!(matches!(toks("2001:db8::1")[0], Tok::Net(_)));
        assert!(lex("24:00").is_err() || toks("24:00").first() != Some(&Tok::Time(1440)));
    }
    #[test]
    fn bad_input_reports_a_position() {
        for (source, line, col) in [
            ("let x = ZZ", 1, 9),
            ("\n  \"open", 2, 3),
            ("let Bad = 1", 1, 5),
            ("10.0.0.0/33", 1, 1),
            ("x = @", 1, 5),
        ] {
            let Err((pos, _)) = lex(source) else {
                panic!("{source:?} lexed");
            };
            assert_eq!((pos.line, pos.col), (line, col), "{source:?}");
        }
    }
}

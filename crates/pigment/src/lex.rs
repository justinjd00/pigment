//! Tokenizer for the Pigment pipe language.

use crate::{Error, Span};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(i64),
    Str(String),
    Color([u8; 4]),
    LParen,
    RParen,
    Comma,
    Eq,
    Pipe,
    Amp,
    Plus,
    Minus,
    Tilde,
    Newline,
    Eof,
}

impl Tok {
    pub fn describe(&self) -> String {
        match self {
            Tok::Ident(s) => format!("name '{}'", crate::clip(s, 40)),
            Tok::Int(n) => format!("number {n}"),
            Tok::Str(s) => format!("string \"{}\"", crate::clip(s, 40)),
            Tok::Color(_) => "colour".into(),
            Tok::LParen => "'('".into(),
            Tok::RParen => "')'".into(),
            Tok::Comma => "','".into(),
            Tok::Eq => "'='".into(),
            Tok::Pipe => "'|'".into(),
            Tok::Amp => "'&'".into(),
            Tok::Plus => "'+'".into(),
            Tok::Minus => "'-'".into(),
            Tok::Tilde => "'~'".into(),
            Tok::Newline => "end of line".into(),
            Tok::Eof => "end of script".into(),
        }
    }
}

/// Splits `src` into tokens. Comments run from `# ` (hash + space) or a lone `#` to end of line;
/// `#` directly followed by hex digits is a colour literal.
pub fn lex(src: &str) -> Result<Vec<(Tok, Span)>, Error> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let (mut i, mut line, mut col) = (0usize, 1u32, 1u32);
    while i < chars.len() {
        let c = chars[i];
        let span = Span { line, col };
        let start = i;
        match c {
            '\n' => {
                out.push((Tok::Newline, span));
                i += 1;
                line += 1;
                col = 1;
                continue;
            }
            ' ' | '\t' | '\r' => i += 1,
            '#' => {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_ascii_alphanumeric() {
                    j += 1;
                }
                let comment = matches!(chars.get(i + 1), None | Some(' ' | '\t' | '#' | '\r' | '\n'));
                if comment {
                    while i < chars.len() && chars[i] != '\n' {
                        i += 1;
                    }
                } else {
                    // Show at least the one character after '#' when it is not alphanumeric.
                    let lit: String = chars[i + 1..j.max(i + 2)].iter().collect();
                    let rgba = parse_hex_color(&lit).ok_or_else(|| {
                        Error::script(
                            span,
                            format!(
                                "bad colour '#{}'. use #rgb #rgba #rrggbb or #rrggbbaa; comments start with '# '",
                                crate::clip(&lit, 12)
                            ),
                        )
                    })?;
                    out.push((Tok::Color(rgba), span));
                    i = j;
                }
            }
            '(' | ')' | ',' | '=' | '|' | '&' | '+' | '-' | '~' => {
                out.push((
                    match c {
                        '(' => Tok::LParen,
                        ')' => Tok::RParen,
                        ',' => Tok::Comma,
                        '=' => Tok::Eq,
                        '&' => Tok::Amp,
                        '+' => Tok::Plus,
                        '-' => Tok::Minus,
                        '~' => Tok::Tilde,
                        _ => Tok::Pipe,
                    },
                    span,
                ));
                i += 1;
            }
            '"' => {
                let mut s = String::new();
                i += 1;
                loop {
                    match chars.get(i) {
                        None | Some('\n') => {
                            let hint = if s.contains('"') { " (a string ending in \\ needs \\\\ or /)" } else { "" };
                            return Err(Error::script(span, format!("unterminated string{hint}")));
                        }
                        Some('"') => break,
                        // `\"` and `\\` are escapes; any other backslash is kept as is, so
                        // Windows paths like "C:\pages\p07.png" work without doubling.
                        Some('\\') => match chars.get(i + 1) {
                            Some(&e @ ('"' | '\\')) => {
                                s.push(e);
                                i += 2;
                            }
                            _ => {
                                s.push('\\');
                                i += 1;
                            }
                        },
                        Some(&ch) => {
                            s.push(ch);
                            i += 1;
                        }
                    }
                }
                i += 1;
                out.push((Tok::Str(s), span));
            }
            // A leading '-' is its own token; the parser makes `-` + number a negative number.
            '0'..='9' | '.' if decimal_at(&chars, i) => return Err(Error::script(span, DECIMALS.into())),
            '0'..='9' => {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                let text: String = chars[i..j].iter().collect();
                let n = text.parse::<i64>().map_err(|_| Error::script(span, format!("bad number '{text}'")))?;
                out.push((Tok::Int(n), span));
                i = j;
            }
            c if c.is_alphabetic() || c == '_' => {
                let mut j = i + 1;
                while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                out.push((Tok::Ident(chars[i..j].iter().collect()), span));
                i = j;
            }
            _ => return Err(Error::script(span, format!("unexpected character {c:?} (U+{:04X})", c as u32))),
        }
        col += (i - start) as u32;
    }
    out.push((Tok::Eof, Span { line, col }));
    Ok(out)
}

const DECIMALS: &str =
    "decimals are not supported; fractional parameters are in hundredths or percent (gamma=80 is 0.8)";

/// Whether a decimal number (`0.8`, `.5`) starts at `i`: digits, then `.` and a digit.
fn decimal_at(chars: &[char], i: usize) -> bool {
    let j = i + chars[i..].iter().take_while(|c| c.is_ascii_digit()).count();
    chars.get(j) == Some(&'.') && chars.get(j + 1).is_some_and(char::is_ascii_digit)
}

fn parse_hex_color(s: &str) -> Option<[u8; 4]> {
    if !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let nib = |i: usize| u8::from_str_radix(&s[i..i + 1], 16).ok().map(|v| v * 17);
    let byte = |i: usize| u8::from_str_radix(&s[i..i + 2], 16).ok();
    match s.len() {
        3 => Some([nib(0)?, nib(1)?, nib(2)?, 255]),
        4 => Some([nib(0)?, nib(1)?, nib(2)?, nib(3)?]),
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 255]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_comments() {
        let t: Vec<Tok> = lex("a = #7a3b2e # note\n#f0a8").unwrap().into_iter().map(|(t, _)| t).collect();
        assert_eq!(
            t,
            vec![
                Tok::Ident("a".into()),
                Tok::Eq,
                Tok::Color([0x7a, 0x3b, 0x2e, 255]),
                Tok::Newline,
                Tok::Color([0xff, 0x00, 0xaa, 0x88]),
                Tok::Eof
            ]
        );
        assert!(lex("#add").is_ok()); // a valid 3-digit colour, not a comment
        assert!(lex("#xyz").is_err());
        // '#' must be followed by space, '#', end of line, or a colour.
        assert!(lex("# c\n#\n## c\n#").is_ok());
        let e = lex("x = #(oops").unwrap_err().to_string();
        assert!(e.starts_with("error l1 c5: bad colour '#('"), "{e}");
    }

    #[test]
    fn error_positions_and_invisible_characters() {
        let e = lex(r#"x = load("C:\dir\")"#).unwrap_err().to_string();
        assert_eq!(e, r#"error l1 c10: unterminated string (a string ending in \ needs \\ or /)"#);
        let e = lex("x = \u{200b}1").unwrap_err().to_string();
        assert_eq!(e, r"error l1 c5: unexpected character '\u{200b}' (U+200B)");
    }

    #[test]
    fn single_backslashes_stay_in_strings() {
        let t = lex(r#""C:\pages\p07.png" "a\"b" "c\\d""#).unwrap();
        assert_eq!(t[0].0, Tok::Str(r"C:\pages\p07.png".into()));
        assert_eq!(t[1].0, Tok::Str(r#"a"b"#.into()));
        assert_eq!(t[2].0, Tok::Str(r"c\d".into()));
    }

    #[test]
    fn decimals_teach_the_x100_rule() {
        let teach = "decimals are not supported; fractional parameters are in hundredths or percent (gamma=80 is 0.8)";
        for (src, col) in [("levels(gamma=0.8)", 14), ("x = .5", 5), ("blur(img, 12.25)", 11)] {
            assert_eq!(lex(src).unwrap_err().to_string(), format!("error l1 c{col}: {teach}"), "{src}");
        }
        assert_eq!(lex("x = 1.").unwrap_err().to_string(), "error l1 c6: unexpected character '.' (U+002E)");
    }

    #[test]
    fn spans_are_line_and_column() {
        let t = lex("a\n  crop(").unwrap();
        assert_eq!(t[2].1, Span { line: 2, col: 3 });
        assert_eq!(t[3].1, Span { line: 2, col: 7 });
    }
}

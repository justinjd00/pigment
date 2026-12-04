//! Parser: tokens to statements. `a | f(b)` is sugar for `f(a, b)`.

use crate::lex::Tok;
use crate::{Error, Span};

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Int(i64, Span),
    Str(String, Span),
    Color([u8; 4], Span),
    Var(String, Span),
    Call { name: String, span: Span, args: Vec<Arg> },
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Expr::Int(_, s) | Expr::Str(_, s) | Expr::Color(_, s) | Expr::Var(_, s) => *s,
            Expr::Call { span, .. } => *span,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Arg {
    pub name: Option<(String, Span)>,
    pub value: Expr,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Assign { name: String, span: Span, expr: Expr },
    Expr(Expr),
}

/// Parses a token stream. `max_depth` caps nesting (parentheses, calls and pipe stages)
/// so evaluation cannot overflow the stack.
pub fn parse(toks: &[(Tok, Span)], max_depth: usize) -> Result<Vec<Stmt>, Error> {
    let mut p = Parser { toks, pos: 0, depth: 0, max_depth };
    let mut out = Vec::new();
    loop {
        while p.peek() == &Tok::Newline {
            p.pos += 1;
        }
        if p.peek() == &Tok::Eof {
            return Ok(out);
        }
        out.push(p.stmt()?);
        match p.peek() {
            Tok::Newline | Tok::Eof => {}
            t => return Err(Error::script(p.span(), format!("expected end of line, found {}", t.describe()))),
        }
    }
}

struct Parser<'a> {
    toks: &'a [(Tok, Span)],
    pos: usize,
    depth: usize,
    max_depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].0
    }

    fn peek_at(&self, n: usize) -> &Tok {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)].0
    }

    fn span(&self) -> Span {
        self.toks[self.pos].1
    }

    fn next(&mut self) -> (Tok, Span) {
        let t = self.toks[self.pos].clone();
        if t.0 != Tok::Eof {
            self.pos += 1;
        }
        t
    }

    /// Enters one nesting level; fails past `max_depth`.
    fn enter(&mut self, span: Span) -> Result<(), Error> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(Error::script(
                span,
                format!("nested more than {} levels deep (limit max_depth); split it into named steps", self.max_depth),
            ));
        }
        Ok(())
    }

    fn skip_newlines(&mut self) {
        while self.peek() == &Tok::Newline {
            self.pos += 1;
        }
    }

    fn expect(&mut self, want: Tok, what: &str) -> Result<Span, Error> {
        let (t, s) = self.next();
        if t == want { Ok(s) } else { Err(Error::script(s, format!("expected {what}, found {}", t.describe()))) }
    }

    fn stmt(&mut self) -> Result<Stmt, Error> {
        if let (Tok::Ident(name), Tok::Eq) = (self.peek().clone(), self.peek_at(1)) {
            let span = self.span();
            self.pos += 2;
            let expr = self.pipe()?;
            return Ok(Stmt::Assign { name, span, expr });
        }
        Ok(Stmt::Expr(self.pipe()?))
    }

    /// `primary ('|' call)*`; a line that starts with `|` continues the previous pipe.
    fn pipe(&mut self) -> Result<Expr, Error> {
        let start_depth = self.depth;
        let r = self.pipe_stages();
        self.depth = start_depth;
        r
    }

    /// Each stage nests the expression one level deeper, so it counts toward `max_depth`.
    fn pipe_stages(&mut self) -> Result<Expr, Error> {
        let mut lhs = self.primary()?;
        loop {
            let mut n = 0;
            while self.peek_at(n) == &Tok::Newline {
                n += 1;
            }
            if self.peek_at(n) != &Tok::Pipe {
                return Ok(lhs);
            }
            self.pos += n + 1;
            self.skip_newlines();
            self.enter(self.span())?;
            match self.primary()? {
                Expr::Call { name, span, mut args } => {
                    args.insert(0, Arg { name: None, value: lhs });
                    lhs = Expr::Call { name, span, args };
                }
                other => {
                    return Err(Error::script(
                        other.span(),
                        "after '|' expected an op call like crop(0,0,10,10)".into(),
                    ));
                }
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, Error> {
        let (t, span) = self.next();
        Ok(match t {
            Tok::Int(n) => Expr::Int(n, span),
            Tok::Str(s) => Expr::Str(s, span),
            Tok::Color(c) => Expr::Color(c, span),
            Tok::Ident(name) if self.peek() == &Tok::LParen => {
                self.pos += 1;
                self.enter(span)?;
                let args = self.args();
                self.depth -= 1;
                Expr::Call { name, span, args: args? }
            }
            Tok::Ident(name) => Expr::Var(name, span),
            Tok::LParen => {
                self.enter(span)?;
                let e = self.pipe_in_parens();
                self.depth -= 1;
                let e = e?;
                self.skip_newlines();
                self.expect(Tok::RParen, "')'")?;
                e
            }
            t => return Err(Error::script(span, format!("expected a value, found {}", t.describe()))),
        })
    }

    /// Arguments after '(' up to and including ')'. Newlines inside are ignored.
    fn args(&mut self) -> Result<Vec<Arg>, Error> {
        let mut args = Vec::new();
        loop {
            while self.peek() == &Tok::Newline {
                self.pos += 1;
            }
            if self.peek() == &Tok::RParen {
                self.pos += 1;
                return Ok(args);
            }
            let name = match (self.peek().clone(), self.peek_at(1)) {
                (Tok::Ident(n), Tok::Eq) => {
                    let s = self.span();
                    self.pos += 2;
                    Some((n, s))
                }
                _ => None,
            };
            let value = self.pipe_in_parens()?;
            if name.is_none() && args.iter().any(|a: &Arg| a.name.is_some()) {
                return Err(Error::script(value.span(), "positional argument after a named one".into()));
            }
            args.push(Arg { name, value });
            while self.peek() == &Tok::Newline {
                self.pos += 1;
            }
            match self.peek() {
                Tok::Comma => self.pos += 1,
                Tok::RParen => {}
                t => return Err(Error::script(self.span(), format!("expected ',' or ')', found {}", t.describe()))),
            }
        }
    }

    fn pipe_in_parens(&mut self) -> Result<Expr, Error> {
        self.skip_newlines();
        self.pipe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lex::lex;

    /// Parse tree as text with spans removed, to compare shapes.
    fn p(src: &str) -> String {
        let dbg = format!("{:?}", parse(&lex(src).unwrap(), 64).unwrap());
        let mut out = String::new();
        let mut rest = dbg.as_str();
        while let Some(i) = rest.find("Span {") {
            out.push_str(&rest[..i]);
            rest = &rest[i + rest[i..].find('}').unwrap() + 1..];
        }
        out + rest
    }

    #[test]
    fn pipe_desugars_to_first_argument() {
        assert_eq!(p("a | f(1)"), p("f(a, 1)"));
        assert_eq!(p("a\n  | f(1)\n  | g(x=2)"), p("g(f(a, 1), x=2)"));
    }

    #[test]
    fn grouping_parens_ignore_newlines() {
        assert_eq!(
            p("x = (
 load(\"a\")
)"),
            p("x = load(\"a\")")
        );
    }

    #[test]
    fn depth_limit_counts_parens_calls_and_pipe_stages() {
        let ok = |src: &str| parse(&lex(src).unwrap(), 4).is_ok();
        assert!(ok("((((1))))"));
        assert!(!ok("(((((1)))))"));
        assert!(ok("a | f() | f() | f()")); // k stages need k+1 levels: the last call nests once more
        assert!(!ok("a | f() | f() | f() | f()"));
        assert!(ok("f(f(f(f(1))))"));
        assert!(!ok("f(f(f(f(f(1)))))"));
        // Depth is per expression, not per script.
        assert!(ok("((((1))))
((((1))))"));
    }

    #[test]
    fn errors_point_at_the_token() {
        let e = parse(&lex("a = crop(1,\n 2 3)").unwrap(), 64).unwrap_err();
        assert_eq!(e.to_string(), "error l2 c4: expected ',' or ')', found number 3");
    }
}

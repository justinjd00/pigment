//! Parser: tokens to statements.
//!
//! Precedence, loosest first: `|` pipe stages, `+` `-` (union, difference), `&`
//! (intersection), `~` (invert) and `-` before a number. `a | f(b)` calls `f(a, b)`.

use crate::lex::Tok;
use crate::{Error, Span};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    And,
    Or,
    Minus,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::And => "&",
            BinOp::Or => "+",
            BinOp::Minus => "-",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Int(i64, Span),
    Str(String, Span),
    Color([u8; 4], Span),
    Var(String, Span),
    Call(Call),
    /// `head | stage | stage`: each stage gets the previous value as its first argument.
    Pipe {
        head: Box<Expr>,
        stages: Vec<Call>,
    },
    /// `span` is the operator's position.
    Bin {
        op: BinOp,
        span: Span,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Not {
        span: Span,
        inner: Box<Expr>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub name: String,
    pub span: Span,
    pub args: Vec<Arg>,
}

impl Expr {
    /// Where the expression starts.
    pub fn span(&self) -> Span {
        match self {
            Expr::Int(_, s) | Expr::Str(_, s) | Expr::Color(_, s) | Expr::Var(_, s) | Expr::Not { span: s, .. } => *s,
            Expr::Call(c) => c.span,
            Expr::Pipe { head, .. } => head.span(),
            Expr::Bin { lhs, .. } => lhs.span(),
        }
    }

    /// Short source-like text for reports, e.g. `bbox(0, 4, 2, 2)` or `m & (n + m)`.
    pub fn label(&self) -> String {
        crate::clip(&self.text(0), 48)
    }

    /// Binding strength: 0 pipe, 1 `+ -`, 2 `&`, 3 `~`, 4 atoms and calls.
    fn prec(&self) -> u8 {
        match self {
            Expr::Pipe { .. } => 0,
            Expr::Bin { op: BinOp::And, .. } => 2,
            Expr::Bin { .. } => 1,
            Expr::Not { .. } => 3,
            _ => 4,
        }
    }

    /// Source text, in parentheses if it binds looser than `min`.
    fn text(&self, min: u8) -> String {
        let s = match self {
            Expr::Int(n, _) => n.to_string(),
            Expr::Str(s, _) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
            Expr::Color(c, _) => color_text(*c),
            Expr::Var(n, _) => n.clone(),
            Expr::Call(c) => c.label(None),
            Expr::Pipe { head, stages } => {
                let mut s = head.text(1);
                for st in stages {
                    s += &format!(" | {}", st.label(None));
                }
                s
            }
            Expr::Bin { op, lhs, rhs, .. } => {
                let p = self.prec();
                format!("{} {} {}", lhs.text(p), op.symbol(), rhs.text(p + 1))
            }
            Expr::Not { inner, .. } => format!("~{}", inner.text(3)),
        };
        if self.prec() < min { format!("({s})") } else { s }
    }
}

impl Call {
    /// The call as written; `input` is the text of a value piped into it.
    pub fn label(&self, input: Option<&str>) -> String {
        let args: Vec<String> = input
            .map(str::to_string)
            .into_iter()
            .chain(self.args.iter().map(|a| match &a.name {
                Some((n, _)) => format!("{n}={}", a.value.text(0)),
                None => a.value.text(0),
            }))
            .collect();
        crate::clip(&format!("{}({})", self.name, args.join(", ")), 64)
    }
}

/// `#rrggbb`, or `#rrggbbaa` when not opaque.
pub fn color_text(c: [u8; 4]) -> String {
    let rgb = pigment_core::hex([c[0], c[1], c[2]]);
    if c[3] == 255 { rgb } else { format!("{rgb}{:02x}", c[3]) }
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

/// Parses a token stream. `max_depth` caps nesting (parentheses, calls, pipe stages and
/// operators) so evaluation cannot overflow the stack.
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

    /// `alg ('|' call)*`; a line that starts with `|` continues the previous pipe.
    /// Nesting depth is restored afterwards: it counts per expression.
    fn pipe(&mut self) -> Result<Expr, Error> {
        let start_depth = self.depth;
        let r = self.pipe_stages();
        self.depth = start_depth;
        r
    }

    fn pipe_stages(&mut self) -> Result<Expr, Error> {
        let head = self.alg()?;
        let mut stages = Vec::new();
        loop {
            let mut n = 0;
            while self.peek_at(n) == &Tok::Newline {
                n += 1;
            }
            if self.peek_at(n) != &Tok::Pipe {
                break;
            }
            self.pos += n + 1;
            self.skip_newlines();
            self.enter(self.span())?;
            match self.primary()? {
                Expr::Call(c) => stages.push(c),
                other => {
                    return Err(Error::script(
                        other.span(),
                        "after '|' expected an op call like crop(0,0,10,10)".into(),
                    ));
                }
            }
            if matches!(self.peek(), Tok::Amp | Tok::Plus | Tok::Minus) {
                return Err(Error::script(
                    self.span(),
                    "an operator after a pipe stage is ambiguous; use parentheses: (a | f()) & b".into(),
                ));
            }
        }
        Ok(if stages.is_empty() { head } else { Expr::Pipe { head: Box::new(head), stages } })
    }

    /// `term (('+' | '-') term)*`
    fn alg(&mut self) -> Result<Expr, Error> {
        let mut lhs = self.term()?;
        loop {
            let op = match self.peek() {
                Tok::Plus => BinOp::Or,
                Tok::Minus => BinOp::Minus,
                _ => return Ok(lhs),
            };
            let span = self.span();
            self.pos += 1;
            self.enter(span)?;
            let rhs = self.term()?;
            lhs = Expr::Bin { op, span, lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
    }

    /// `unary ('&' unary)*`
    fn term(&mut self) -> Result<Expr, Error> {
        let mut lhs = self.unary()?;
        while self.peek() == &Tok::Amp {
            let span = self.span();
            self.pos += 1;
            self.enter(span)?;
            let rhs = self.unary()?;
            lhs = Expr::Bin { op: BinOp::And, span, lhs: Box::new(lhs), rhs: Box::new(rhs) };
        }
        Ok(lhs)
    }

    /// `'~' unary | '-' number | primary`
    fn unary(&mut self) -> Result<Expr, Error> {
        let span = self.span();
        match self.peek() {
            Tok::Tilde => {
                self.pos += 1;
                self.enter(span)?;
                let inner = self.unary()?;
                Ok(Expr::Not { span, inner: Box::new(inner) })
            }
            Tok::Minus => {
                self.pos += 1;
                match self.next() {
                    (Tok::Int(n), _) => Ok(Expr::Int(-n, span)),
                    (Tok::Ident(_), _) => Err(Error::script(
                        span,
                        "'-' before a name: use ~ to invert a mask, or a - b for a difference".into(),
                    )),
                    (t, _) => Err(Error::script(
                        span,
                        format!("'-' must come before a number or between two masks, found {}", t.describe()),
                    )),
                }
            }
            _ => self.primary(),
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
                Expr::Call(Call { name, span, args: args? })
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
            self.skip_newlines();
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
            self.skip_newlines();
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
    fn pipe_stages_continue_across_lines() {
        assert_eq!(p("a\n  | f(1)\n  | g(x=2)"), p("a | f(1) | g(x=2)"));
    }

    #[test]
    fn precedence_and_negative_numbers() {
        assert_eq!(p("a + b & ~c - d"), p("(a + (b & (~c))) - d"));
        assert_eq!(p("a & b | f()"), p("(a & b) | f()"));
        assert_eq!(p("f(-5, a -b)"), p("f(-5, a - b)"));
        let e = |s: &str| parse(&lex(s).unwrap(), 64).unwrap_err().to_string();
        assert_eq!(e("x = - (a)"), "error l1 c5: '-' must come before a number or between two masks, found '('");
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
        assert!(ok("a + a + a + a + a"));
        assert!(!ok("a + a + a + a + a + a"));
        assert!(ok("~~~~a"));
        assert!(!ok("~~~~~a"));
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

//! 再帰下降パーサ。

use crate::ast::*;
use crate::lexer::{Tok, Token, lex};
use crate::{Error, Pos, Result};

const KEYWORDS: &[&str] = &[
    "PROGRAM",
    "END_PROGRAM",
    "FUNCTION",
    "END_FUNCTION",
    "FUNCTION_BLOCK",
    "END_FUNCTION_BLOCK",
    "VAR",
    "VAR_INPUT",
    "VAR_OUTPUT",
    "END_VAR",
    "IF",
    "THEN",
    "ELSIF",
    "ELSE",
    "END_IF",
    "CASE",
    "OF",
    "END_CASE",
    "FOR",
    "TO",
    "BY",
    "DO",
    "END_FOR",
    "WHILE",
    "END_WHILE",
    "REPEAT",
    "UNTIL",
    "END_REPEAT",
    "EXIT",
    "RETURN",
    "AND",
    "OR",
    "XOR",
    "NOT",
    "MOD",
    "TRUE",
    "FALSE",
];

/// 二項演算子の優先順位表 (弱い順)。
const LEVELS: &[&[(&str, BinOp)]] = &[
    &[("OR", BinOp::Or)],
    &[("XOR", BinOp::Xor)],
    &[("AND", BinOp::And), ("&", BinOp::And)],
    &[("=", BinOp::Eq), ("<>", BinOp::Ne)],
    &[
        ("<", BinOp::Lt),
        ("<=", BinOp::Le),
        (">", BinOp::Gt),
        (">=", BinOp::Ge),
    ],
    &[("+", BinOp::Add), ("-", BinOp::Sub)],
    &[("*", BinOp::Mul), ("/", BinOp::Div), ("MOD", BinOp::Mod)],
];

pub fn parse(src: &str) -> Result<Vec<Pou>> {
    let mut p = Parser {
        toks: lex(src)?,
        i: 0,
        depth: 0,
    };
    let mut pous = Vec::new();
    while p.peek() != &Tok::Eof {
        pous.push(p.pou()?);
    }
    Ok(pous)
}

pub fn parse_expr(src: &str) -> Result<Expr> {
    let mut p = Parser {
        toks: lex(src)?,
        i: 0,
        depth: 0,
    };
    let e = p.expr()?;
    if p.peek() != &Tok::Eof {
        return Err(p.unexpected("end of input"));
    }
    Ok(e)
}

/// 入れ子の上限。深すぎるソースで Rust のスタックが溢れてプロセスが落ちるのを防ぐ。
const MAX_DEPTH: usize = 64;

struct Parser {
    toks: Vec<Token>,
    i: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.i].tok
    }

    fn peek_at(&self, k: usize) -> &Tok {
        &self.toks[(self.i + k).min(self.toks.len() - 1)].tok
    }

    fn pos(&self) -> Pos {
        self.toks[self.i].pos
    }

    fn bump(&mut self) -> Tok {
        let t = self.toks[self.i].tok.clone();
        if self.i < self.toks.len() - 1 {
            self.i += 1;
        }
        t
    }

    /// 記号またはキーワード (大文字小文字無視) が次に来るか。
    fn at(&self, s: &str) -> bool {
        match self.peek() {
            Tok::Sym(x) => *x == s,
            Tok::Ident(x) => x.eq_ignore_ascii_case(s),
            _ => false,
        }
    }

    fn eat(&mut self, s: &str) -> bool {
        let hit = self.at(s);
        if hit {
            self.bump();
        }
        hit
    }

    fn expect(&mut self, s: &str) -> Result<()> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(self.unexpected(&format!("'{s}'")))
        }
    }

    fn unexpected(&self, want: &str) -> Error {
        Error::at(
            self.pos(),
            format!("expected {want}, found {}", self.peek()),
        )
    }

    fn ident(&mut self) -> Result<String> {
        match self.peek() {
            Tok::Ident(s) if !KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(s)) => {
                let s = s.clone();
                self.bump();
                Ok(s)
            }
            _ => Err(self.unexpected("identifier")),
        }
    }

    fn path(&mut self) -> Result<Vec<String>> {
        let mut path = vec![self.ident()?];
        while self.eat(".") {
            path.push(self.ident()?);
        }
        Ok(path)
    }

    // ---- POU / 変数宣言 ----

    fn pou(&mut self) -> Result<Pou> {
        let pos = self.pos();
        let (kind, end) = if self.eat("PROGRAM") {
            (PouKind::Program, "END_PROGRAM")
        } else if self.eat("FUNCTION_BLOCK") {
            (PouKind::FunctionBlock, "END_FUNCTION_BLOCK")
        } else if self.eat("FUNCTION") {
            (PouKind::Function, "END_FUNCTION")
        } else {
            return Err(self.unexpected("PROGRAM, FUNCTION_BLOCK or FUNCTION"));
        };
        let name = self.ident()?;
        let ret = if kind == PouKind::Function {
            self.expect(":")?;
            Some(self.ident()?)
        } else {
            None
        };
        let mut vars = Vec::new();
        loop {
            let section = if self.eat("VAR_INPUT") {
                Section::Input
            } else if self.eat("VAR_OUTPUT") {
                Section::Output
            } else if self.eat("VAR") {
                Section::Local
            } else {
                break;
            };
            while !self.eat("END_VAR") {
                let mut names = vec![(self.pos(), self.ident()?)];
                while self.eat(",") {
                    names.push((self.pos(), self.ident()?));
                }
                self.expect(":")?;
                let ty = self.ident()?;
                let init = if self.eat(":=") {
                    Some(self.expr()?)
                } else {
                    None
                };
                self.expect(";")?;
                for (pos, name) in names {
                    vars.push(VarDecl {
                        name,
                        ty: ty.clone(),
                        init: init.clone(),
                        section,
                        pos,
                    });
                }
            }
        }
        let body = self.block(&[end], false)?;
        self.expect(end)?;
        Ok(Pou {
            kind,
            name,
            ret,
            vars,
            body,
            pos,
        })
    }

    // ---- 文 ----

    /// `ends` のいずれかが来るまで文を読む。`case_arm` なら次の CASE ラベルでも止まる。
    fn block(&mut self, ends: &[&str], case_arm: bool) -> Result<Vec<Stmt>> {
        let mut v = Vec::new();
        loop {
            if ends.iter().any(|e| self.at(e)) {
                return Ok(v);
            }
            if case_arm && matches!(self.peek(), Tok::Int(_) | Tok::Sym("-")) {
                return Ok(v);
            }
            if self.peek() == &Tok::Eof {
                return Err(self.unexpected(&ends.join(" or ")));
            }
            if let Some(s) = self.stmt()? {
                v.push(s);
            }
        }
    }

    fn end_block(&mut self, kw: &str) -> Result<()> {
        self.expect(kw)?;
        self.eat(";");
        Ok(())
    }

    fn stmt(&mut self) -> Result<Option<Stmt>> {
        self.nested(Self::stmt_inner)
    }

    /// 再帰する構文 (文・単項式・括弧) の入れ子の深さを数える。
    fn nested<T>(&mut self, f: fn(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_DEPTH {
            return Err(Error::at(self.pos(), "nesting too deep"));
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    fn stmt_inner(&mut self) -> Result<Option<Stmt>> {
        let pos = self.pos();
        if self.eat(";") {
            return Ok(None);
        }
        let s = if self.eat("IF") {
            let mut arms = Vec::new();
            loop {
                let cond = self.expr()?;
                self.expect("THEN")?;
                arms.push((cond, self.block(&["ELSIF", "ELSE", "END_IF"], false)?));
                if !self.eat("ELSIF") {
                    break;
                }
            }
            let els = if self.eat("ELSE") {
                self.block(&["END_IF"], false)?
            } else {
                vec![]
            };
            self.end_block("END_IF")?;
            Stmt::If { arms, els }
        } else if self.eat("CASE") {
            let sel = self.expr()?;
            self.expect("OF")?;
            let mut arms = Vec::new();
            while !self.at("ELSE") && !self.at("END_CASE") {
                let mut labels = Vec::new();
                loop {
                    let lo = self.case_int()?;
                    labels.push(if self.eat("..") {
                        CaseLabel::Range(lo, self.case_int()?)
                    } else {
                        CaseLabel::One(lo)
                    });
                    if !self.eat(",") {
                        break;
                    }
                }
                self.expect(":")?;
                arms.push((labels, self.block(&["ELSE", "END_CASE"], true)?));
            }
            let els = if self.eat("ELSE") {
                self.block(&["END_CASE"], false)?
            } else {
                vec![]
            };
            self.end_block("END_CASE")?;
            Stmt::Case { sel, arms, els }
        } else if self.eat("FOR") {
            let var = self.ident()?;
            self.expect(":=")?;
            let from = self.expr()?;
            self.expect("TO")?;
            let to = self.expr()?;
            let by = if self.eat("BY") {
                Some(self.expr()?)
            } else {
                None
            };
            self.expect("DO")?;
            let body = self.block(&["END_FOR"], false)?;
            self.end_block("END_FOR")?;
            Stmt::For {
                var,
                from,
                to,
                by,
                body,
                pos,
            }
        } else if self.eat("WHILE") {
            let cond = self.expr()?;
            self.expect("DO")?;
            let body = self.block(&["END_WHILE"], false)?;
            self.end_block("END_WHILE")?;
            Stmt::While { cond, body }
        } else if self.eat("REPEAT") {
            let body = self.block(&["UNTIL"], false)?;
            self.expect("UNTIL")?;
            let cond = self.expr()?;
            self.end_block("END_REPEAT")?;
            Stmt::Repeat { body, cond }
        } else if self.eat("EXIT") {
            self.expect(";")?;
            Stmt::Exit(pos)
        } else if self.eat("RETURN") {
            self.expect(";")?;
            Stmt::Return
        } else {
            let target = self.path()?;
            let s = if self.eat(":=") {
                Stmt::Assign {
                    target,
                    value: self.expr()?,
                    pos,
                }
            } else if self.eat("(") {
                Stmt::Call {
                    target,
                    args: self.args()?,
                    pos,
                }
            } else {
                return Err(self.unexpected("':=' or '('"));
            };
            self.expect(";")?;
            s
        };
        Ok(Some(s))
    }

    fn case_int(&mut self) -> Result<i64> {
        let neg = self.eat("-");
        match *self.peek() {
            Tok::Int(v) => {
                self.bump();
                Ok(if neg { -v } else { v })
            }
            _ => Err(self.unexpected("integer CASE label")),
        }
    }

    /// `(` の直後から `)` までの引数リスト。
    fn args(&mut self) -> Result<Vec<Arg>> {
        let mut v = Vec::new();
        if self.eat(")") {
            return Ok(v);
        }
        loop {
            let pos = self.pos();
            let named = matches!(self.peek(), Tok::Ident(_))
                && matches!(self.peek_at(1), Tok::Sym(":=") | Tok::Sym("=>"));
            let kind = if named {
                let name = self.ident()?;
                if self.eat(":=") {
                    ArgKind::Named(name, self.expr()?)
                } else {
                    self.expect("=>")?;
                    ArgKind::Out(name, self.path()?)
                }
            } else {
                ArgKind::Positional(self.expr()?)
            };
            v.push(Arg { kind, pos });
            if !self.eat(",") {
                self.expect(")")?;
                return Ok(v);
            }
        }
    }

    // ---- 式 ----

    pub fn expr(&mut self) -> Result<Expr> {
        self.binary(0)
    }

    fn binary(&mut self, level: usize) -> Result<Expr> {
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut lhs = self.binary(level + 1)?;
        'outer: loop {
            for &(s, op) in LEVELS[level] {
                if self.at(s) {
                    let pos = self.pos();
                    self.bump();
                    let rhs = self.binary(level + 1)?;
                    lhs = Expr {
                        kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)),
                        pos,
                    };
                    continue 'outer;
                }
            }
            return Ok(lhs);
        }
    }

    fn unary(&mut self) -> Result<Expr> {
        self.nested(Self::unary_inner)
    }

    fn unary_inner(&mut self) -> Result<Expr> {
        let pos = self.pos();
        let op = if self.eat("-") {
            UnOp::Neg
        } else if self.eat("NOT") {
            UnOp::Not
        } else {
            return self.primary();
        };
        Ok(Expr {
            kind: ExprKind::Unary(op, Box::new(self.unary()?)),
            pos,
        })
    }

    fn primary(&mut self) -> Result<Expr> {
        let pos = self.pos();
        let kind = match self.peek().clone() {
            Tok::Int(v) => {
                self.bump();
                ExprKind::Int(v)
            }
            Tok::Real(v) => {
                self.bump();
                ExprKind::Real(v)
            }
            Tok::Time(v) => {
                self.bump();
                ExprKind::Time(v)
            }
            Tok::Sym("(") => {
                self.bump();
                let e = self.expr()?;
                self.expect(")")?;
                return Ok(e);
            }
            Tok::Ident(s) if s.eq_ignore_ascii_case("TRUE") || s.eq_ignore_ascii_case("FALSE") => {
                self.bump();
                ExprKind::Bool(s.eq_ignore_ascii_case("TRUE"))
            }
            Tok::Ident(_) => {
                let name = self.ident()?;
                if self.eat("(") {
                    ExprKind::Call(name, self.args()?)
                } else {
                    let mut path = vec![name];
                    while self.eat(".") {
                        path.push(self.ident()?);
                    }
                    ExprKind::Var(path)
                }
            }
            _ => return Err(self.unexpected("expression")),
        };
        Ok(Expr { kind, pos })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(e: &Expr) -> String {
        match &e.kind {
            ExprKind::Int(v) => v.to_string(),
            ExprKind::Var(p) => p.join("."),
            ExprKind::Unary(op, x) => format!("({op:?} {})", show(x)),
            ExprKind::Binary(op, l, r) => format!("({} {} {})", show(l), op.symbol(), show(r)),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn precedence() {
        let e = parse_expr("a OR b AND NOT c = 1 + 2 * -x").unwrap();
        // IEC 61131-3 では単項 NOT/- が最も強く結合する
        assert_eq!(show(&e), "(a OR (b AND ((Not c) = (1 + (2 * (Neg x))))))");
    }

    #[test]
    fn error_position() {
        let err = parse("PROGRAM P\nVAR x : INT; END_VAR\nx := ;\nEND_PROGRAM").unwrap_err();
        assert_eq!(err.pos, Some(Pos { line: 3, col: 6 }));
    }
}

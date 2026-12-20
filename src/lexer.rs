//! 字句解析。キーワードは識別子として返し、パーサ側で大文字小文字を無視して判定する。

use std::fmt;

use crate::{Error, Pos, Result};

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(i64),
    Real(f64),
    /// TIME リテラル (ミリ秒)
    Time(i64),
    Sym(&'static str),
    Eof,
}

impl fmt::Display for Tok {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Tok::Ident(s) => write!(f, "'{s}'"),
            Tok::Int(v) => write!(f, "'{v}'"),
            Tok::Real(v) => write!(f, "'{v}'"),
            Tok::Time(v) => write!(f, "'T#{v}ms'"),
            Tok::Sym(s) => write!(f, "'{s}'"),
            Tok::Eof => write!(f, "end of file"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub pos: Pos,
}

/// 長いものから順に照合する。
const SYMS: &[&str] = &[
    ":=", "=>", "<=", ">=", "<>", "..", "(", ")", ";", ":", ",", ".", "+", "-", "*", "/", "=", "<",
    ">", "&",
];

struct Lexer {
    c: Vec<char>,
    i: usize,
    line: u32,
    col: u32,
}

pub fn lex(src: &str) -> Result<Vec<Token>> {
    let mut lx = Lexer {
        c: src.chars().collect(),
        i: 0,
        line: 1,
        col: 1,
    };
    let mut out = Vec::new();
    loop {
        let ch = lx.peek(0);
        let pos = lx.pos();
        if lx.i >= lx.c.len() {
            out.push(Token { tok: Tok::Eof, pos });
            return Ok(out);
        }
        if ch.is_whitespace() {
            lx.bump();
            continue;
        }
        match (ch, lx.peek(1)) {
            ('(', '*') => {
                lx.block_comment('*', ')')?;
                continue;
            }
            ('/', '*') => {
                lx.block_comment('*', '/')?;
                continue;
            }
            ('/', '/') => {
                while lx.i < lx.c.len() && lx.peek(0) != '\n' {
                    lx.bump();
                }
                continue;
            }
            _ => {}
        }
        let tok = if ch.is_ascii_digit() {
            lx.number(pos)?
        } else if ch.is_ascii_alphabetic() || ch == '_' {
            let mut s = String::new();
            while lx.peek(0).is_ascii_alphanumeric() || lx.peek(0) == '_' {
                s.push(lx.bump());
            }
            if lx.peek(0) != '#' {
                Tok::Ident(s)
            } else {
                match s.to_ascii_uppercase().as_str() {
                    "T" | "TIME" | "LTIME" => {
                        lx.bump();
                        Tok::Time(lx.duration(pos)?)
                    }
                    // INT#5 などの型付きリテラルは型接頭辞を読み飛ばす
                    "INT" | "DINT" | "LINT" | "SINT" | "REAL" | "LREAL" => {
                        lx.bump();
                        continue;
                    }
                    _ => return Err(Error::at(pos, format!("unsupported typed literal '{s}#'"))),
                }
            }
        } else if let Some(&s) = SYMS
            .iter()
            .find(|s| s.chars().enumerate().all(|(k, c)| lx.peek(k) == c))
        {
            for _ in 0..s.len() {
                lx.bump();
            }
            Tok::Sym(s)
        } else {
            return Err(Error::at(pos, format!("unexpected character '{ch}'")));
        };
        out.push(Token { tok, pos });
    }
}

impl Lexer {
    fn peek(&self, k: usize) -> char {
        self.c.get(self.i + k).copied().unwrap_or('\0')
    }

    fn bump(&mut self) -> char {
        let ch = self.peek(0);
        self.i += 1;
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        ch
    }

    fn pos(&self) -> Pos {
        Pos {
            line: self.line,
            col: self.col,
        }
    }

    fn block_comment(&mut self, a: char, b: char) -> Result<()> {
        let pos = self.pos();
        self.bump();
        self.bump();
        loop {
            if self.i >= self.c.len() {
                return Err(Error::at(pos, "unterminated comment"));
            }
            if self.peek(0) == a && self.peek(1) == b {
                self.bump();
                self.bump();
                return Ok(());
            }
            self.bump();
        }
    }

    fn digits(&mut self, s: &mut String, pred: fn(char) -> bool) {
        while pred(self.peek(0)) || self.peek(0) == '_' {
            let c = self.bump();
            if c != '_' {
                s.push(c);
            }
        }
    }

    fn number(&mut self, pos: Pos) -> Result<Tok> {
        let mut s = String::new();
        self.digits(&mut s, |c| c.is_ascii_digit());
        if self.peek(0) == '#' {
            // 16#FF, 2#1010, 8#17
            self.bump();
            let base: u32 = s.parse().unwrap_or(0);
            if ![2, 8, 16].contains(&base) {
                return Err(Error::at(pos, format!("unsupported number base {s}")));
            }
            let mut d = String::new();
            self.digits(&mut d, |c| c.is_ascii_alphanumeric());
            return i64::from_str_radix(&d, base)
                .map(Tok::Int)
                .map_err(|_| Error::at(pos, format!("invalid base-{base} literal")));
        }
        let mut real = false;
        // `1..5` (CASE の範囲) を実数と誤認しないよう、'.' の次が数字のときだけ小数とみなす
        if self.peek(0) == '.' && self.peek(1).is_ascii_digit() {
            real = true;
            s.push(self.bump());
            self.digits(&mut s, |c| c.is_ascii_digit());
        }
        let (e1, e2) = (self.peek(1), self.peek(2));
        if matches!(self.peek(0), 'e' | 'E')
            && (e1.is_ascii_digit() || (matches!(e1, '+' | '-') && e2.is_ascii_digit()))
        {
            real = true;
            s.push(self.bump());
            s.push(self.bump());
            self.digits(&mut s, |c| c.is_ascii_digit());
        }
        if real {
            s.parse()
                .map(Tok::Real)
                .map_err(|_| Error::at(pos, "invalid real literal"))
        } else {
            s.parse()
                .map(Tok::Int)
                .map_err(|_| Error::at(pos, "integer literal too large"))
        }
    }

    /// `T#` の後ろ: `1h30m`, `1.5s`, `-250ms`, `1d_2h` など。ミリ秒を返す。
    fn duration(&mut self, pos: Pos) -> Result<i64> {
        let neg = self.peek(0) == '-';
        if neg {
            self.bump();
        }
        let mut total = 0.0f64;
        let mut any = false;
        loop {
            let mut num = String::new();
            self.digits(&mut num, |c| c.is_ascii_digit() || c == '.');
            if num.is_empty() {
                break;
            }
            let mut unit = String::new();
            while self.peek(0).is_ascii_alphabetic() {
                unit.push(self.bump().to_ascii_lowercase());
            }
            let scale = match unit.as_str() {
                "d" => 86_400_000.0,
                "h" => 3_600_000.0,
                "m" => 60_000.0,
                "s" => 1_000.0,
                "ms" => 1.0,
                "us" => 0.001,
                "ns" => 0.000_001,
                _ => return Err(Error::at(pos, format!("invalid TIME unit '{unit}'"))),
            };
            let n: f64 = num
                .parse()
                .map_err(|_| Error::at(pos, "malformed TIME literal"))?;
            total += n * scale;
            any = true;
        }
        if !any {
            return Err(Error::at(pos, "malformed TIME literal"));
        }
        Ok((if neg { -total } else { total }).round() as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<Tok> {
        lex(s).unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn literals() {
        assert_eq!(
            toks("16#FF 1_000 2.5 1e3 T#1h2m3s4ms t#-1.5s"),
            vec![
                Tok::Int(255),
                Tok::Int(1000),
                Tok::Real(2.5),
                Tok::Real(1000.0),
                Tok::Time(3_723_004),
                Tok::Time(-1500),
                Tok::Eof
            ]
        );
    }

    #[test]
    fn range_is_not_real() {
        assert_eq!(
            toks("1..5"),
            vec![Tok::Int(1), Tok::Sym(".."), Tok::Int(5), Tok::Eof]
        );
    }

    #[test]
    fn comments_and_positions() {
        let t = lex("(* a\n b *) x // c\n  y").unwrap();
        assert_eq!(t[0].tok, Tok::Ident("x".into()));
        assert_eq!(t[0].pos, Pos { line: 2, col: 7 });
        assert_eq!(t[1].pos, Pos { line: 3, col: 3 });
    }
}

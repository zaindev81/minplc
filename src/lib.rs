//! minplc — IEC 61131-3 Structured Text の最小コンパイラ + スキャンサイクルVM。
//!
//! パイプライン: `lexer` → `parser` (AST) → `compiler` (型検査 + バイトコード生成) → `vm` (実行)。
//! 標準FB (TON, CTU, R_TRIG …) は `stdlib` に ST で書かれており、ユーザコードと一緒にコンパイルされる。

pub mod ast;
pub mod compiler;
pub mod lexer;
pub mod parser;
pub mod stdlib;
pub mod vm;

pub use compiler::{Program, Ty};
pub use vm::{Value, Vm, format_value};

use std::fmt;

/// ソース上の位置 (1 始まり)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub pos: Option<Pos>,
    pub msg: String,
}

impl Error {
    pub fn at(pos: Pos, msg: impl Into<String>) -> Self {
        Error {
            pos: Some(pos),
            msg: msg.into(),
        }
    }
    pub fn new(msg: impl Into<String>) -> Self {
        Error {
            pos: None,
            msg: msg.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.pos {
            Some(p) => write!(f, "{}:{}: {}", p.line, p.col, self.msg),
            None => write!(f, "{}", self.msg),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// ST ソースを標準ライブラリと一緒にコンパイルする。
pub fn compile(src: &str) -> Result<Program> {
    let mut pous = parser::parse(stdlib::PRELUDE)
        .map_err(|e| Error::new(format!("internal error in stdlib: {e}")))?;
    let n_std = pous.len();
    pous.extend(parser::parse(src)?);
    compiler::compile(pous, n_std)
}

/// `TRUE`, `42`, `-1.5`, `T#2s` のようなリテラルを指定型の値に変換する (CLI の `--set` 用)。
pub fn parse_value(s: &str, ty: Ty) -> Result<Value> {
    compiler::const_value(&parser::parse_expr(s)?, ty)
}

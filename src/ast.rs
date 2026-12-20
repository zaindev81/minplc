//! 構文木。識別子は元の綴りのまま保持し、比較は大文字小文字を無視して行う。

use crate::Pos;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PouKind {
    Program,
    FunctionBlock,
    Function,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Input,
    Output,
    Local,
}

/// Program Organization Unit (PROGRAM / FUNCTION_BLOCK / FUNCTION)。
#[derive(Debug, Clone)]
pub struct Pou {
    pub kind: PouKind,
    pub name: String,
    pub ret: Option<String>,
    pub vars: Vec<VarDecl>,
    pub body: Vec<Stmt>,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub struct VarDecl {
    pub name: String,
    pub ty: String,
    pub init: Option<Expr>,
    pub section: Section,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Assign {
        target: Vec<String>,
        value: Expr,
        pos: Pos,
    },
    /// `inst(IN := x, Q => y);` または関数呼び出し文 `f(x);`
    Call {
        target: Vec<String>,
        args: Vec<Arg>,
        pos: Pos,
    },
    If {
        arms: Vec<(Expr, Vec<Stmt>)>,
        els: Vec<Stmt>,
    },
    Case {
        sel: Expr,
        arms: Vec<(Vec<CaseLabel>, Vec<Stmt>)>,
        els: Vec<Stmt>,
    },
    For {
        var: String,
        from: Expr,
        to: Expr,
        by: Option<Expr>,
        body: Vec<Stmt>,
        pos: Pos,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    Repeat {
        body: Vec<Stmt>,
        cond: Expr,
    },
    Exit(Pos),
    Return,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseLabel {
    One(i64),
    Range(i64, i64),
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    Bool(bool),
    Int(i64),
    Real(f64),
    /// ミリ秒
    Time(i64),
    /// `a` や `timer.Q`
    Var(Vec<String>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call(String, Vec<Arg>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Or,
    Xor,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        use BinOp::*;
        match self {
            Or => "OR",
            Xor => "XOR",
            And => "AND",
            Eq => "=",
            Ne => "<>",
            Lt => "<",
            Le => "<=",
            Gt => ">",
            Ge => ">=",
            Add => "+",
            Sub => "-",
            Mul => "*",
            Div => "/",
            Mod => "MOD",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Arg {
    pub kind: ArgKind,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub enum ArgKind {
    /// `f(x)`
    Positional(Expr),
    /// `f(IN := x)`
    Named(String, Expr),
    /// `fb(Q => var)` 出力の受け取り
    Out(String, Vec<String>),
}

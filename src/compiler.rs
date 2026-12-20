//! 意味解析 (名前解決・型検査) とスタックマシン用バイトコードの生成。
//!
//! メモリモデル: 各 POU は固定長のスロット列 (Layout) を持つ。FB インスタンスは親の
//! スロット列の中にインラインで展開されるので、`timer.Q` は「親の先頭からのオフセット」
//! としてコンパイル時に解決できる。FUNCTION のスロットは呼び出しごとに VM が確保する。

use std::collections::HashMap;
use std::fmt;

use crate::ast::*;
use crate::vm::{Builtin, Op, Value, binop};
use crate::{Error, Pos, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ty {
    Bool,
    Int,
    Dint,
    Real,
    /// 実行時はミリ秒の整数
    Time,
    /// 型の決まっていない整数リテラル (文脈で INT/DINT/REAL になる)
    AnyInt,
    Fb(usize),
}

impl Ty {
    pub fn elementary(name: &str) -> Option<Ty> {
        Some(match name.to_ascii_uppercase().as_str() {
            "BOOL" => Ty::Bool,
            "INT" => Ty::Int,
            "DINT" => Ty::Dint,
            "REAL" | "LREAL" => Ty::Real,
            "TIME" => Ty::Time,
            _ => return None,
        })
    }

    pub fn is_int(self) -> bool {
        matches!(self, Ty::Int | Ty::Dint | Ty::AnyInt)
    }

    pub fn is_num(self) -> bool {
        self.is_int() || self == Ty::Real
    }

    pub fn default_value(self) -> Value {
        match self {
            Ty::Bool => Value::Bool(false),
            Ty::Real => Value::Real(0.0),
            _ => Value::Int(0),
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Ty::Bool => "BOOL",
            Ty::Int => "INT",
            Ty::Dint => "DINT",
            Ty::Real => "REAL",
            Ty::Time => "TIME",
            Ty::AnyInt => "integer literal",
            Ty::Fb(_) => "function block",
        })
    }
}

/// 二項演算の両辺を揃える型。整数リテラルは相手に合わせ、INT は DINT に暗黙拡張する。
fn unify(a: Ty, b: Ty) -> Option<Ty> {
    match (a, b) {
        _ if a == b => Some(a),
        (Ty::AnyInt, t) | (t, Ty::AnyInt) if t.is_num() => Some(t),
        (Ty::Int, Ty::Dint) | (Ty::Dint, Ty::Int) => Some(Ty::Dint),
        _ => None,
    }
}

fn assignable(from: Ty, to: Ty) -> bool {
    from == to
        || matches!(
            (from, to),
            (Ty::AnyInt, Ty::Int | Ty::Dint | Ty::Real) | (Ty::Int, Ty::Dint)
        )
}

fn in_range(v: i64, ty: Ty) -> bool {
    match ty {
        Ty::Int => i16::try_from(v).is_ok(),
        Ty::Dint => i32::try_from(v).is_ok(),
        _ => true,
    }
}

fn err<T>(pos: Pos, msg: impl Into<String>) -> Result<T> {
    Err(Error::at(pos, msg))
}

/// 定数式 (リテラルと単項マイナス) を評価する。初期値・FOR の BY・CLI の入力値で使う。
pub fn const_value(e: &Expr, ty: Ty) -> Result<Value> {
    let (neg, inner) = match &e.kind {
        ExprKind::Unary(UnOp::Neg, x) => (true, &**x),
        _ => (false, e),
    };
    let sign = if neg { -1 } else { 1 };
    let v = match (&inner.kind, ty) {
        (ExprKind::Bool(b), Ty::Bool) if !neg => Value::Bool(*b),
        (ExprKind::Int(i), Ty::Int | Ty::Dint) => {
            let i = i * sign;
            if !in_range(i, ty) {
                return err(e.pos, format!("constant {i} is out of range for {ty}"));
            }
            Value::Int(i)
        }
        (ExprKind::Int(i), Ty::Real) => Value::Real((i * sign) as f64),
        (ExprKind::Real(r), Ty::Real) => Value::Real(r * sign as f64),
        (ExprKind::Time(t), Ty::Time) => Value::Int(t * sign),
        _ => return err(e.pos, format!("expected a constant of type {ty}")),
    };
    Ok(v)
}

// ---------------------------------------------------------------------------
// コンパイル結果
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct VarInfo {
    pub name: String,
    pub ty: Ty,
    pub off: u32,
    pub section: Section,
}

#[derive(Debug, Clone, Default)]
pub struct Layout {
    pub vars: Vec<VarInfo>,
    index: HashMap<String, usize>,
    pub size: u32,
    /// インスタンス生成時にコピーされる初期値 (ネストした FB 分も展開済み)
    pub template: Vec<Value>,
}

impl Layout {
    pub fn get(&self, name: &str) -> Option<&VarInfo> {
        self.index
            .get(&name.to_ascii_uppercase())
            .map(|&i| &self.vars[i])
    }

    fn push(&mut self, name: String, ty: Ty, section: Section, vals: Vec<Value>) {
        self.index
            .insert(name.to_ascii_uppercase(), self.vars.len());
        self.vars.push(VarInfo {
            name,
            ty,
            off: self.size,
            section,
        });
        self.size += vals.len() as u32;
        self.template.extend(vals);
    }
}

#[derive(Debug, Clone)]
pub struct CompiledPou {
    pub name: String,
    pub kind: PouKind,
    pub layout: Layout,
    /// VAR_INPUT のオフセット (宣言順)。FUNCTION 呼び出しで VM が引数を格納する先。
    pub inputs: Vec<u32>,
    pub ret: Option<Ty>,
    pub code: Vec<Op>,
    /// 標準ライブラリ由来か
    pub is_std: bool,
}

#[derive(Debug, Clone)]
pub struct Program {
    pub pous: Vec<CompiledPou>,
    by_name: HashMap<String, usize>,
}

impl Program {
    pub fn find(&self, name: &str) -> Option<usize> {
        self.by_name.get(&name.to_ascii_uppercase()).copied()
    }

    /// `"timer.ET"` のようなパスを (オフセット, 型) に解決する。可視性は無視する (デバッグ用)。
    pub fn resolve(&self, pou: usize, path: &str) -> Option<(usize, Ty)> {
        let mut lay = &self.pous[pou].layout;
        let (mut off, mut ty) = (0usize, None);
        for seg in path.split('.') {
            match ty {
                None => {}
                Some(Ty::Fb(id)) => lay = &self.pous[id].layout,
                Some(_) => return None,
            }
            let v = lay.get(seg.trim())?;
            off += v.off as usize;
            ty = Some(v.ty);
        }
        Some((off, ty?))
    }

    pub fn ty_name(&self, t: Ty) -> String {
        match t {
            Ty::Fb(id) => self.pous[id].name.clone(),
            t => t.to_string(),
        }
    }

    /// 人が読める形式のバイトコード一覧。`all` が偽なら標準ライブラリを省く。
    pub fn disassemble(&self, all: bool) -> String {
        use fmt::Write;
        let mut s = String::new();
        for p in self.pous.iter().filter(|p| all || !p.is_std) {
            let kind = match p.kind {
                PouKind::Program => "PROGRAM",
                PouKind::FunctionBlock => "FUNCTION_BLOCK",
                PouKind::Function => "FUNCTION",
            };
            let _ = writeln!(s, "{kind} {} (slots: {})", p.name, p.layout.size);
            for v in &p.layout.vars {
                let _ = writeln!(s, "  @{:<3} {:<12} : {}", v.off, v.name, self.ty_name(v.ty));
            }
            for (i, op) in p.code.iter().enumerate() {
                let text = match *op {
                    Op::CallFb { pou, off } => {
                        format!("CallFb {} @{off}", self.pous[pou as usize].name)
                    }
                    Op::CallFn(pou) => format!("CallFn {}", self.pous[pou as usize].name),
                    op => format!("{op:?}"),
                };
                let _ = writeln!(s, "  {i:04}  {text}");
            }
            s.push('\n');
        }
        s
    }
}

// ---------------------------------------------------------------------------
// コンパイラ本体
// ---------------------------------------------------------------------------

struct Ctx<'a> {
    ast: &'a [Pou],
    by_name: HashMap<String, usize>,
    layouts: Vec<Layout>,
    rets: Vec<Option<Ty>>,
}

pub fn compile(ast: Vec<Pou>, n_std: usize) -> Result<Program> {
    let mut by_name = HashMap::new();
    for (i, p) in ast.iter().enumerate() {
        if by_name.insert(p.name.to_ascii_uppercase(), i).is_some() {
            return err(p.pos, format!("duplicate POU name '{}'", p.name));
        }
    }
    let mut rets = Vec::with_capacity(ast.len());
    for p in &ast {
        rets.push(match &p.ret {
            Some(r) => Some(
                Ty::elementary(r)
                    .ok_or_else(|| Error::at(p.pos, format!("unsupported return type '{r}'")))?,
            ),
            None => None,
        });
    }

    let mut lb = LayoutBuilder {
        ast: &ast,
        by_name: &by_name,
        rets: &rets,
        done: vec![None; ast.len()],
        visiting: vec![false; ast.len()],
    };
    for i in 0..ast.len() {
        lb.build(i)?;
    }
    let layouts: Vec<Layout> = lb
        .done
        .into_iter()
        .map(|l| l.expect("layout built"))
        .collect();

    let cx = Ctx {
        ast: &ast,
        by_name,
        layouts,
        rets,
    };
    let mut codes = Vec::with_capacity(ast.len());
    for (i, p) in ast.iter().enumerate() {
        let mut g = Gen {
            cx: &cx,
            pou: i,
            code: Vec::new(),
            loops: Vec::new(),
            is_std: i < n_std,
        };
        g.stmts(&p.body)?;
        g.code.push(Op::Ret);
        codes.push(g.code);
    }

    let Ctx {
        layouts,
        rets,
        by_name,
        ..
    } = cx;
    let pous = ast
        .iter()
        .zip(layouts)
        .zip(rets)
        .zip(codes)
        .enumerate()
        .map(|(i, (((p, layout), ret), code))| CompiledPou {
            name: p.name.clone(),
            kind: p.kind,
            inputs: layout
                .vars
                .iter()
                .filter(|v| v.section == Section::Input)
                .map(|v| v.off)
                .collect(),
            layout,
            ret,
            code,
            is_std: i < n_std,
        })
        .collect();
    Ok(Program { pous, by_name })
}

struct LayoutBuilder<'a> {
    ast: &'a [Pou],
    by_name: &'a HashMap<String, usize>,
    rets: &'a [Option<Ty>],
    done: Vec<Option<Layout>>,
    visiting: Vec<bool>,
}

impl LayoutBuilder<'_> {
    fn build(&mut self, id: usize) -> Result<()> {
        if self.done[id].is_some() {
            return Ok(());
        }
        let ast = self.ast;
        let p = &ast[id];
        if self.visiting[id] {
            return err(
                p.pos,
                format!("function block '{}' contains itself", p.name),
            );
        }
        self.visiting[id] = true;
        let mut lay = Layout::default();
        // FUNCTION の戻り値は関数名の変数としてスロット 0 に置く
        if let Some(t) = self.rets[id] {
            lay.push(p.name.clone(), t, Section::Local, vec![t.default_value()]);
        }
        for v in &p.vars {
            if lay.get(&v.name).is_some() {
                return err(v.pos, format!("duplicate variable '{}'", v.name));
            }
            let (ty, vals) = if let Some(t) = Ty::elementary(&v.ty) {
                let init = match &v.init {
                    Some(e) => const_value(e, t)?,
                    None => t.default_value(),
                };
                (t, vec![init])
            } else if let Some(&fid) = self.by_name.get(&v.ty.to_ascii_uppercase()) {
                if ast[fid].kind != PouKind::FunctionBlock {
                    return err(v.pos, format!("'{}' is not a function block", v.ty));
                }
                if p.kind == PouKind::Function {
                    return err(v.pos, "a FUNCTION cannot contain function block instances");
                }
                if v.init.is_some() {
                    return err(
                        v.pos,
                        "function block instances cannot have an initial value",
                    );
                }
                self.build(fid)?;
                (
                    Ty::Fb(fid),
                    self.done[fid].as_ref().expect("built").template.clone(),
                )
            } else {
                return err(v.pos, format!("unknown type '{}'", v.ty));
            };
            lay.push(v.name.clone(), ty, v.section, vals);
        }
        self.visiting[id] = false;
        self.done[id] = Some(lay);
        Ok(())
    }
}

/// 1 つの POU 本体のコード生成器。
struct Gen<'a> {
    cx: &'a Ctx<'a>,
    pou: usize,
    code: Vec<Op>,
    /// 各ループの EXIT ジャンプ (後でループ末尾にパッチする)
    loops: Vec<Vec<usize>>,
    /// 標準ライブラリの POU か (内部用組み込み `__NOW` を許可する)
    is_std: bool,
}

impl Gen<'_> {
    fn emit(&mut self, op: Op) -> usize {
        self.code.push(op);
        self.code.len() - 1
    }

    fn here(&self) -> u32 {
        self.code.len() as u32
    }

    fn patch(&mut self, at: usize, target: u32) {
        match &mut self.code[at] {
            Op::Jmp(t) | Op::Jz(t) | Op::Jnz(t) => *t = target,
            _ => unreachable!("patching a non-jump"),
        }
    }

    fn patch_here(&mut self, at: usize) {
        let h = self.here();
        self.patch(at, h);
    }

    fn tn(&self, t: Ty) -> String {
        match t {
            Ty::Fb(id) => self.cx.ast[id].name.clone(),
            t => t.to_string(),
        }
    }

    /// 変数パスを (オフセット, 型) に解決する。外部の FB には入力の書き込みと入出力の読み出しだけ許す。
    fn resolve(&self, path: &[String], pos: Pos, write: bool) -> Result<(u32, Ty)> {
        let cx = self.cx;
        let first = cx.layouts[self.pou]
            .get(&path[0])
            .ok_or_else(|| Error::at(pos, format!("undeclared variable '{}'", path[0])))?;
        let (mut off, mut ty) = (first.off, first.ty);
        let mut name = path[0].clone();
        for seg in &path[1..] {
            let Ty::Fb(id) = ty else {
                return err(pos, format!("'{name}' is not a function block instance"));
            };
            let fb = &cx.ast[id].name;
            let v = cx.layouts[id]
                .get(seg)
                .ok_or_else(|| Error::at(pos, format!("{fb} has no member '{seg}'")))?;
            if v.section == Section::Local {
                return err(pos, format!("'{seg}' is an internal variable of {fb}"));
            }
            if write && v.section == Section::Output {
                return err(pos, format!("cannot assign to output '{seg}' of {fb}"));
            }
            off += v.off;
            ty = v.ty;
            name = format!("{name}.{seg}");
        }
        Ok((off, ty))
    }

    /// 末尾が `Const Neg` / `Const Const Bin` なら定数に畳み込む。
    /// オペランドが Const で終わるのはそれが単一の定数のときだけなので安全。
    /// これにより `-40000` や `40000 - 1` も範囲検査の対象になる。
    fn fold(&mut self, pos: Pos) -> Result<()> {
        let n = self.code.len();
        let folded = match self.code[..] {
            [.., Op::Const(v), Op::Neg] => match v {
                Value::Int(i) => Some((2, Value::Int(i.wrapping_neg()))),
                Value::Real(r) => Some((2, Value::Real(-r))),
                Value::Bool(_) => None,
            },
            [.., Op::Const(v), Op::Not] => match v {
                Value::Bool(b) => Some((2, Value::Bool(!b))),
                Value::Int(i) => Some((2, Value::Int(!i))),
                Value::Real(_) => None,
            },
            [.., Op::Const(l), Op::Const(r), Op::Bin(op)] => {
                let v = binop(op, l, r)
                    .map_err(|m| Error::at(pos, format!("{m} in constant expression")))?;
                Some((3, v))
            }
            _ => None,
        };
        if let Some((k, v)) = folded {
            self.code.truncate(n - k);
            self.emit(Op::Const(v));
        }
        Ok(())
    }

    // ---- 型変換 ----

    /// コード位置 `at` (あるオペランドの直後) に `from` → `to` の変換を差し込む。
    /// 式のコードにはジャンプが無いので、挿入してもアドレスはずれない。
    fn coerce(&mut self, at: usize, from: Ty, to: Ty) {
        if from == Ty::AnyInt && to == Ty::Real {
            if let Op::Const(Value::Int(v)) = self.code[at - 1] {
                // 定数で終わるオペランドはその定数そのもの → 畳み込む
                self.code[at - 1] = Op::Const(Value::Real(v as f64));
            } else {
                self.code.insert(at, Op::Conv(Ty::Real));
            }
        }
    }

    /// スタック先頭の値 (型 `from`) を `to` 型の格納先に入れられる形にする。
    fn coerce_to(&mut self, from: Ty, to: Ty, pos: Pos) -> Result<()> {
        if !assignable(from, to) {
            return err(
                pos,
                format!(
                    "type mismatch: expected {}, found {}",
                    self.tn(to),
                    self.tn(from)
                ),
            );
        }
        if let Some(&Op::Const(Value::Int(v))) = self.code.last()
            && from == Ty::AnyInt
            && !in_range(v, to)
        {
            return err(
                pos,
                format!("constant {v} is out of range for {}", self.tn(to)),
            );
        }
        let at = self.code.len();
        self.coerce(at, from, to);
        // INT/DINT は演算結果を格納時にビット幅へ丸める (オーバーフローはラップ)
        if matches!(to, Ty::Int | Ty::Dint)
            && !matches!(self.code.last(), Some(Op::Load(_) | Op::Const(_)))
        {
            self.emit(Op::Conv(to));
        }
        Ok(())
    }

    fn store_expr(&mut self, value: &Expr, off: u32, ty: Ty) -> Result<()> {
        let t = self.expr(value)?;
        self.coerce_to(t, ty, value.pos)?;
        self.emit(Op::Store(off));
        Ok(())
    }

    fn cond(&mut self, e: &Expr) -> Result<()> {
        let t = self.expr(e)?;
        if t != Ty::Bool {
            return err(
                e.pos,
                format!("condition must be BOOL, found {}", self.tn(t)),
            );
        }
        Ok(())
    }

    // ---- 文 ----

    fn stmts(&mut self, ss: &[Stmt]) -> Result<()> {
        ss.iter().try_for_each(|s| self.stmt(s))
    }

    fn stmt(&mut self, s: &Stmt) -> Result<()> {
        match s {
            Stmt::Assign { target, value, pos } => {
                let (off, ty) = self.resolve(target, *pos, true)?;
                if let Ty::Fb(_) = ty {
                    return err(*pos, "cannot assign to a function block instance");
                }
                self.store_expr(value, off, ty)?;
            }
            Stmt::Call { target, args, pos } => self.call_stmt(target, args, *pos)?,
            Stmt::If { arms, els } => {
                let mut ends = Vec::new();
                for (c, body) in arms {
                    self.cond(c)?;
                    let jz = self.emit(Op::Jz(0));
                    self.stmts(body)?;
                    ends.push(self.emit(Op::Jmp(0)));
                    self.patch_here(jz);
                }
                self.stmts(els)?;
                ends.into_iter().for_each(|j| self.patch_here(j));
            }
            Stmt::Case { sel, arms, els } => {
                // セレクタをスタックに置いたままラベルを順に比較し、腕に入るときに捨てる
                let t = self.expr(sel)?;
                if !t.is_int() {
                    return err(
                        sel.pos,
                        format!("CASE selector must be an integer, found {}", self.tn(t)),
                    );
                }
                let mut ends = Vec::new();
                for (labels, body) in arms {
                    let mut hits = Vec::new();
                    for label in labels {
                        match *label {
                            CaseLabel::One(v) => {
                                self.emit(Op::Dup);
                                self.emit(Op::Const(Value::Int(v)));
                                self.emit(Op::Bin(BinOp::Eq));
                                hits.push(self.emit(Op::Jnz(0)));
                            }
                            CaseLabel::Range(lo, hi) => {
                                self.emit(Op::Dup);
                                self.emit(Op::Const(Value::Int(lo)));
                                self.emit(Op::Bin(BinOp::Ge));
                                let skip = self.emit(Op::Jz(0));
                                self.emit(Op::Dup);
                                self.emit(Op::Const(Value::Int(hi)));
                                self.emit(Op::Bin(BinOp::Le));
                                hits.push(self.emit(Op::Jnz(0)));
                                self.patch_here(skip);
                            }
                        }
                    }
                    let next = self.emit(Op::Jmp(0));
                    hits.into_iter().for_each(|j| self.patch_here(j));
                    self.emit(Op::Pop);
                    self.stmts(body)?;
                    ends.push(self.emit(Op::Jmp(0)));
                    self.patch_here(next);
                }
                self.emit(Op::Pop);
                self.stmts(els)?;
                ends.into_iter().for_each(|j| self.patch_here(j));
            }
            Stmt::For {
                var,
                from,
                to,
                by,
                body,
                pos,
            } => {
                let (off, ty) = self.resolve(std::slice::from_ref(var), *pos, true)?;
                if !matches!(ty, Ty::Int | Ty::Dint) {
                    return err(*pos, "FOR control variable must be INT or DINT");
                }
                let step = match by {
                    Some(e) => match const_value(e, Ty::Dint) {
                        Ok(Value::Int(i)) => i,
                        _ => return err(e.pos, "FOR step (BY) must be an integer constant"),
                    },
                    None => 1,
                };
                if step == 0 {
                    return err(*pos, "FOR step must not be zero");
                }
                self.store_expr(from, off, ty)?;
                let top = self.here();
                self.emit(Op::Load(off));
                let tt = self.expr(to)?;
                if !unify(tt, ty).is_some_and(Ty::is_int) {
                    return err(
                        to.pos,
                        format!("FOR bound must be an integer, found {}", self.tn(tt)),
                    );
                }
                if let Some(&Op::Const(Value::Int(v))) = self.code.last()
                    && !in_range(v, ty)
                {
                    return err(
                        to.pos,
                        format!("FOR bound {v} is out of range for {}", self.tn(ty)),
                    );
                }
                self.emit(Op::Bin(if step > 0 { BinOp::Le } else { BinOp::Ge }));
                let exit = self.emit(Op::Jz(0));
                self.loops.push(Vec::new());
                self.stmts(body)?;
                // i + step が型の範囲を超えるならここで抜ける (ラップして無限ループになるのを防ぐ)
                let (min, max) = if ty == Ty::Int {
                    (i16::MIN as i64, i16::MAX as i64)
                } else {
                    (i32::MIN as i64, i32::MAX as i64)
                };
                self.emit(Op::Load(off));
                if step > 0 {
                    self.emit(Op::Const(Value::Int(max - step)));
                    self.emit(Op::Bin(BinOp::Gt));
                } else {
                    self.emit(Op::Const(Value::Int(min - step)));
                    self.emit(Op::Bin(BinOp::Lt));
                }
                let overflow = self.emit(Op::Jnz(0));
                self.emit(Op::Load(off));
                self.emit(Op::Const(Value::Int(step)));
                self.emit(Op::Bin(BinOp::Add));
                self.emit(Op::Conv(ty));
                self.emit(Op::Store(off));
                self.emit(Op::Jmp(top));
                self.patch_here(exit);
                self.patch_here(overflow);
                self.close_loop();
            }
            Stmt::While { cond, body } => {
                let top = self.here();
                self.cond(cond)?;
                let exit = self.emit(Op::Jz(0));
                self.loops.push(Vec::new());
                self.stmts(body)?;
                self.emit(Op::Jmp(top));
                self.patch_here(exit);
                self.close_loop();
            }
            Stmt::Repeat { body, cond } => {
                let top = self.here();
                self.loops.push(Vec::new());
                self.stmts(body)?;
                self.cond(cond)?;
                self.emit(Op::Jz(top));
                self.close_loop();
            }
            Stmt::Exit(pos) => {
                let j = self.emit(Op::Jmp(0));
                match self.loops.last_mut() {
                    Some(l) => l.push(j),
                    None => return err(*pos, "EXIT outside of a loop"),
                }
            }
            Stmt::Return => {
                self.emit(Op::Ret);
            }
        }
        Ok(())
    }

    fn close_loop(&mut self) {
        let exits = self.loops.pop().expect("loop context");
        exits.into_iter().for_each(|j| self.patch_here(j));
    }

    /// `inst(IN := x, Q => y);` または関数呼び出し文。
    fn call_stmt(&mut self, target: &[String], args: &[Arg], pos: Pos) -> Result<()> {
        let cx = self.cx;
        let local = cx.layouts[self.pou].get(&target[0]).map(|v| v.ty);
        let is_fn = cx.by_name.contains_key(&target[0].to_ascii_uppercase());
        if target.len() == 1 && (local.is_none() || (is_fn && !matches!(local, Some(Ty::Fb(_))))) {
            self.call_expr(&target[0], args, pos)?;
            self.emit(Op::Pop);
            return Ok(());
        }
        let (base, ty) = self.resolve(target, pos, false)?;
        let Ty::Fb(fid) = ty else {
            return err(
                pos,
                format!("'{}' is not a function block instance", target.join(".")),
            );
        };
        let lay = &cx.layouts[fid];
        let fb = &cx.ast[fid].name;
        let inputs: Vec<&VarInfo> = lay
            .vars
            .iter()
            .filter(|v| v.section == Section::Input)
            .collect();
        let mut outs = Vec::new();
        let mut seen = Vec::new();
        let mut npos = 0;
        for a in args {
            let (v, e) = match &a.kind {
                ArgKind::Positional(e) => {
                    npos += 1;
                    let v = inputs
                        .get(npos - 1)
                        .ok_or_else(|| Error::at(a.pos, format!("too many arguments for {fb}")))?;
                    (*v, e)
                }
                ArgKind::Named(n, e) => {
                    let v = lay
                        .get(n)
                        .filter(|v| v.section == Section::Input)
                        .ok_or_else(|| Error::at(a.pos, format!("{fb} has no input '{n}'")))?;
                    (v, e)
                }
                ArgKind::Out(n, path) => {
                    let v = lay
                        .get(n)
                        .filter(|v| v.section == Section::Output)
                        .ok_or_else(|| Error::at(a.pos, format!("{fb} has no output '{n}'")))?;
                    outs.push((v, path, a.pos));
                    continue;
                }
            };
            if seen.contains(&v.off) {
                return err(a.pos, format!("input '{}' given more than once", v.name));
            }
            seen.push(v.off);
            self.store_expr(e, base + v.off, v.ty)?;
        }
        self.emit(Op::CallFb {
            pou: fid as u32,
            off: base,
        });
        for (v, path, apos) in outs {
            let (off, ty) = self.resolve(path, apos, true)?;
            self.emit(Op::Load(base + v.off));
            self.coerce_to(v.ty, ty, apos)?;
            self.emit(Op::Store(off));
        }
        Ok(())
    }

    // ---- 式 ----

    /// 式を評価するコードを出し、その型を返す。
    fn expr(&mut self, e: &Expr) -> Result<Ty> {
        Ok(match &e.kind {
            ExprKind::Bool(b) => {
                self.emit(Op::Const(Value::Bool(*b)));
                Ty::Bool
            }
            ExprKind::Int(i) => {
                self.emit(Op::Const(Value::Int(*i)));
                Ty::AnyInt
            }
            ExprKind::Real(r) => {
                self.emit(Op::Const(Value::Real(*r)));
                Ty::Real
            }
            ExprKind::Time(t) => {
                self.emit(Op::Const(Value::Int(*t)));
                Ty::Time
            }
            ExprKind::Var(path) => {
                let (off, ty) = self.resolve(path, e.pos, false)?;
                if let Ty::Fb(_) = ty {
                    return err(
                        e.pos,
                        format!(
                            "function block instance '{}' cannot be used as a value",
                            path.join(".")
                        ),
                    );
                }
                self.emit(Op::Load(off));
                ty
            }
            ExprKind::Unary(op, x) => {
                let t = self.expr(x)?;
                let ok = match op {
                    UnOp::Neg => t.is_num() || t == Ty::Time,
                    UnOp::Not => t == Ty::Bool || t.is_int(),
                };
                if !ok {
                    return err(
                        e.pos,
                        format!("operator {op:?} cannot be applied to {}", self.tn(t)),
                    );
                }
                self.emit(if *op == UnOp::Neg { Op::Neg } else { Op::Not });
                self.fold(e.pos)?;
                t
            }
            ExprKind::Binary(op, l, r) => self.binary(*op, l, r, e.pos)?,
            ExprKind::Call(name, args) => self.call_expr(name, args, e.pos)?,
        })
    }

    fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr, pos: Pos) -> Result<Ty> {
        use BinOp::*;
        let lt = self.expr(l)?;
        let lend = self.code.len();
        let rt = self.expr(r)?;
        let rend = self.code.len();
        let mismatch = || {
            Error::at(
                pos,
                format!(
                    "operator {} cannot be applied to {} and {}",
                    op.symbol(),
                    self.tn(lt),
                    self.tn(rt)
                ),
            )
        };
        let unified =
            |pred: fn(Ty) -> bool| unify(lt, rt).filter(|&t| pred(t)).ok_or_else(mismatch);
        let (operand, result) = match op {
            Add | Sub if lt == Ty::Time && rt == Ty::Time => (None, Ty::Time),
            Mul | Div if lt == Ty::Time && rt.is_int() => (None, Ty::Time),
            Mul if lt.is_int() && rt == Ty::Time => (None, Ty::Time),
            Add | Sub | Mul | Div => {
                let t = unified(Ty::is_num)?;
                (Some(t), t)
            }
            Mod => {
                let t = unified(Ty::is_int)?;
                (Some(t), t)
            }
            Eq | Ne => (Some(unified(|t| !matches!(t, Ty::Fb(_)))?), Ty::Bool),
            Lt | Le | Gt | Ge => (Some(unified(|t| t.is_num() || t == Ty::Time)?), Ty::Bool),
            And | Or | Xor => {
                let t = unified(|t| t == Ty::Bool || t.is_int())?;
                (Some(t), t)
            }
        };
        if let Some(t) = operand {
            // 右を先に変換する (左に挿入すると右のコード位置がずれるため)
            self.coerce(rend, rt, t);
            self.coerce(lend, lt, t);
        }
        self.emit(Op::Bin(op));
        self.fold(pos)?;
        Ok(result)
    }

    fn call_expr(&mut self, name: &str, args: &[Arg], pos: Pos) -> Result<Ty> {
        let cx = self.cx;
        if let Some(&id) = cx.by_name.get(&name.to_ascii_uppercase()) {
            if cx.ast[id].kind != PouKind::Function {
                return err(
                    pos,
                    format!("'{name}' is not a function; declare an instance and call that"),
                );
            }
            return self.call_function(id, args);
        }
        self.call_builtin(name, args, pos)
    }

    fn call_function(&mut self, id: usize, args: &[Arg]) -> Result<Ty> {
        let cx = self.cx;
        let lay = &cx.layouts[id];
        let fname = &cx.ast[id].name;
        let inputs: Vec<&VarInfo> = lay
            .vars
            .iter()
            .filter(|v| v.section == Section::Input)
            .collect();
        let mut slots: Vec<Option<&Expr>> = vec![None; inputs.len()];
        let mut npos = 0;
        for a in args {
            let (i, e) = match &a.kind {
                ArgKind::Positional(e) => {
                    npos += 1;
                    (npos - 1, e)
                }
                ArgKind::Named(n, e) => {
                    let i = inputs.iter().position(|v| v.name.eq_ignore_ascii_case(n));
                    (
                        i.ok_or_else(|| Error::at(a.pos, format!("{fname} has no input '{n}'")))?,
                        e,
                    )
                }
                ArgKind::Out(..) => {
                    return err(a.pos, "'=>' is only allowed in function block calls");
                }
            };
            match slots.get_mut(i) {
                None => return err(a.pos, format!("too many arguments for {fname}")),
                Some(Some(_)) => return err(a.pos, "input given more than once"),
                Some(slot) => *slot = Some(e),
            }
        }
        for (v, slot) in inputs.iter().zip(slots) {
            match slot {
                Some(e) => {
                    let t = self.expr(e)?;
                    self.coerce_to(t, v.ty, e.pos)?;
                }
                // 省略された入力は宣言時の初期値
                None => {
                    self.emit(Op::Const(lay.template[v.off as usize]));
                }
            }
        }
        self.emit(Op::CallFn(id as u32));
        Ok(cx.rets[id].expect("function has a return type"))
    }

    fn call_builtin(&mut self, name: &str, args: &[Arg], pos: Pos) -> Result<Ty> {
        let key = name.to_ascii_uppercase();
        let mut es = Vec::with_capacity(args.len());
        for a in args {
            match &a.kind {
                ArgKind::Positional(e) => es.push(e),
                _ => return err(a.pos, format!("{name} takes positional arguments only")),
            }
        }
        let arity = |n: usize| {
            if es.len() == n {
                Ok(())
            } else {
                err(
                    pos,
                    format!("{name} expects {n} argument(s), got {}", es.len()),
                )
            }
        };

        // 型変換関数 X_TO_Y
        if let Some((a, b)) = key.split_once("_TO_")
            && let (Some(from), Some(to)) = (Ty::elementary(a), Ty::elementary(b))
        {
            arity(1)?;
            let t = self.expr(es[0])?;
            self.coerce_to(t, from, es[0].pos)?;
            self.emit(Op::Conv(to));
            return Ok(to);
        }

        use Builtin::*;
        let b = match key.as_str() {
            "ABS" => Abs,
            "SQRT" => Sqrt,
            "LN" => Ln,
            "EXP" => Exp,
            "SIN" => Sin,
            "COS" => Cos,
            "TRUNC" => Trunc,
            "MIN" => Min,
            "MAX" => Max,
            "LIMIT" => Limit,
            "SEL" => Sel,
            "__NOW" if self.is_std => Now,
            _ => return err(pos, format!("unknown function '{name}'")),
        };
        let ty = match b {
            Abs => {
                arity(1)?;
                let t = self.expr(es[0])?;
                if !t.is_num() {
                    return err(
                        es[0].pos,
                        format!("ABS expects a number, found {}", self.tn(t)),
                    );
                }
                t
            }
            Sqrt | Ln | Exp | Sin | Cos | Trunc => {
                arity(1)?;
                let t = self.expr(es[0])?;
                self.coerce_to(t, Ty::Real, es[0].pos)?;
                if b == Trunc { Ty::Dint } else { Ty::Real }
            }
            Min | Max => {
                arity(2)?;
                self.unified_args(&es, pos, |t| t.is_num() || t == Ty::Time)?
            }
            Limit => {
                arity(3)?;
                self.unified_args(&es, pos, |t| t.is_num() || t == Ty::Time)?
            }
            Sel => {
                arity(3)?;
                self.cond(es[0])?;
                self.unified_args(&es[1..], pos, |_| true)?
            }
            Now => {
                arity(0)?;
                Ty::Time
            }
        };
        self.emit(Op::Builtin(b));
        Ok(ty)
    }

    /// 全引数を出して共通の型に揃える (MIN/MAX/LIMIT/SEL 用)。
    fn unified_args(&mut self, es: &[&Expr], pos: Pos, pred: fn(Ty) -> bool) -> Result<Ty> {
        let mut tys = Vec::with_capacity(es.len());
        let mut ends = Vec::with_capacity(es.len());
        for e in es {
            tys.push(self.expr(e)?);
            ends.push(self.code.len());
        }
        let mut t = tys[0];
        for &u in &tys[1..] {
            t = unify(t, u).ok_or_else(|| {
                Error::at(
                    pos,
                    format!(
                        "incompatible argument types {} and {}",
                        self.tn(t),
                        self.tn(u)
                    ),
                )
            })?;
        }
        if !pred(t) {
            return err(pos, format!("invalid argument type {}", self.tn(t)));
        }
        for i in (0..es.len()).rev() {
            self.coerce(ends[i], tys[i], t);
        }
        Ok(t)
    }
}

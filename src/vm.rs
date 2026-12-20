//! スタックマシン VM。`scan()` 1 回が PLC の 1 スキャンサイクル。

use crate::ast::{BinOp, PouKind};
use crate::compiler::{Program, Ty};
use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Bool(bool),
    /// INT / DINT / TIME(ms)
    Int(i64),
    Real(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Abs,
    Sqrt,
    Ln,
    Exp,
    Sin,
    Cos,
    Trunc,
    Min,
    Max,
    Limit,
    Sel,
    /// 現在時刻 (標準 FB のタイマ用)
    Now,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Const(Value),
    /// フレーム基準 (bp) からの相対スロット
    Load(u32),
    Store(u32),
    Pop,
    Dup,
    Bin(BinOp),
    Neg,
    Not,
    /// 型変換 (INT/DINT ではビット幅へのラップも行う)
    Conv(Ty),
    Jmp(u32),
    /// 先頭の BOOL を取り出し、偽ならジャンプ
    Jz(u32),
    /// 先頭の BOOL を取り出し、真ならジャンプ
    Jnz(u32),
    /// FB インスタンス (bp + off) を新しい bp として本体を実行
    CallFb {
        pou: u32,
        off: u32,
    },
    /// 引数をスタックから取り出し、新しいフレームで FUNCTION を実行
    CallFn(u32),
    Builtin(Builtin),
    Ret,
}

const MAX_CALL_DEPTH: usize = 256;

pub struct Vm<'p> {
    pub prog: &'p Program,
    /// 静的領域 (PROGRAM インスタンス) + FUNCTION 呼び出しフレーム
    pub mem: Vec<Value>,
    stack: Vec<Value>,
    /// 仮想時計 (ms)。`__NOW()` が返す。
    pub now_ms: i64,
    /// 1 スキャンで実行できる命令数の上限 (ウォッチドッグ)
    pub max_ops: u64,
    main: usize,
}

impl<'p> Vm<'p> {
    /// `name` を省略するとユーザ定義の最初の PROGRAM を実行対象にする。
    pub fn new(prog: &'p Program, name: Option<&str>) -> Result<Self> {
        let main = match name {
            Some(n) => prog
                .find(n)
                .filter(|&i| prog.pous[i].kind == PouKind::Program)
                .ok_or_else(|| Error::new(format!("no PROGRAM named '{n}'")))?,
            None => prog
                .pous
                .iter()
                .position(|p| p.kind == PouKind::Program && !p.is_std)
                .ok_or_else(|| Error::new("no PROGRAM found"))?,
        };
        Ok(Vm {
            prog,
            mem: prog.pous[main].layout.template.clone(),
            stack: Vec::new(),
            now_ms: 0,
            max_ops: 10_000_000,
            main,
        })
    }

    pub fn main_pou(&self) -> usize {
        self.main
    }

    /// `"count"` や `"timer.ET"` の現在値。
    pub fn get(&self, path: &str) -> Option<(Value, Ty)> {
        match self.prog.resolve(self.main, path)? {
            (_, Ty::Fb(_)) => None,
            (off, ty) => Some((self.mem[off], ty)),
        }
    }

    pub fn set(&mut self, path: &str, v: Value) -> Result<()> {
        match self.prog.resolve(self.main, path) {
            Some((off, ty)) if !matches!(ty, Ty::Fb(_)) => {
                // 型の合わない値で VM の不変条件を壊さないよう、ここで検査・丸めを行う
                let ok = match (ty, v) {
                    (Ty::Bool, Value::Bool(_))
                    | (Ty::Real, Value::Real(_))
                    | (Ty::Time, Value::Int(_)) => true,
                    (Ty::Int | Ty::Dint, Value::Int(_)) => convert(v, ty) == v,
                    _ => false,
                };
                if !ok {
                    return Err(Error::new(format!(
                        "{v:?} is not a valid {ty} value for '{path}'"
                    )));
                }
                self.mem[off] = v;
                Ok(())
            }
            _ => Err(Error::new(format!("unknown variable '{path}'"))),
        }
    }

    /// 現在時刻で 1 スキャン実行し、時計を `dt_ms` 進める。
    pub fn cycle(&mut self, dt_ms: i64) -> Result<()> {
        self.scan()?;
        self.now_ms = self.now_ms.saturating_add(dt_ms);
        Ok(())
    }

    /// PROGRAM 本体を 1 回実行する。
    pub fn scan(&mut self) -> Result<()> {
        let static_len = self.prog.pous[self.main].layout.size as usize;
        let res = self.run();
        // エラー時も次のスキャンに備えて実行時状態を片付ける
        self.stack.clear();
        self.mem.truncate(static_len);
        res.map_err(|e| Error::new(format!("runtime error {e}")))
    }

    fn run(&mut self) -> std::result::Result<(), String> {
        let prog = self.prog;
        let mut frames: Vec<(usize, usize, usize)> = Vec::new();
        let (mut pou, mut pc, mut bp) = (self.main, 0usize, 0usize);
        for _ in 0..self.max_ops {
            let op = prog.pous[pou].code[pc];
            // 制御命令は pou/pc を書き換えるので、エラー位置は実行前に控えておく
            let (epou, epc) = (pou, pc);
            pc += 1;
            let r: std::result::Result<(), String> = match op {
                Op::Const(v) => {
                    self.stack.push(v);
                    Ok(())
                }
                Op::Load(o) => {
                    self.stack.push(self.mem[bp + o as usize]);
                    Ok(())
                }
                Op::Store(o) => self.pop().map(|v| self.mem[bp + o as usize] = v),
                Op::Pop => self.pop().map(drop),
                Op::Dup => self.top().map(|v| self.stack.push(v)),
                Op::Bin(b) => self
                    .pop2()
                    .and_then(|(l, r)| binop(b, l, r))
                    .map(|v| self.stack.push(v)),
                Op::Neg => self
                    .pop()
                    .and_then(|v| match v {
                        Value::Int(i) => Ok(Value::Int(i.wrapping_neg())),
                        Value::Real(r) => Ok(Value::Real(-r)),
                        v => Err(format!("cannot negate {v:?}")),
                    })
                    .map(|v| self.stack.push(v)),
                Op::Not => self
                    .pop()
                    .and_then(|v| match v {
                        Value::Bool(b) => Ok(Value::Bool(!b)),
                        Value::Int(i) => Ok(Value::Int(!i)),
                        v => Err(format!("cannot apply NOT to {v:?}")),
                    })
                    .map(|v| self.stack.push(v)),
                Op::Conv(t) => self.pop().map(|v| self.stack.push(convert(v, t))),
                Op::Builtin(b) => self.builtin(b).map(|v| self.stack.push(v)),
                Op::Jmp(t) => {
                    pc = t as usize;
                    Ok(())
                }
                Op::Jz(t) | Op::Jnz(t) => self.pop().and_then(|v| match v {
                    Value::Bool(b) => {
                        if b == matches!(op, Op::Jnz(_)) {
                            pc = t as usize;
                        }
                        Ok(())
                    }
                    v => Err(format!("expected BOOL, found {v:?}")),
                }),
                Op::CallFb { pou: p, off } => {
                    frames.push((pou, pc, bp));
                    pou = p as usize;
                    pc = 0;
                    bp += off as usize;
                    Ok(())
                }
                Op::CallFn(p) => {
                    let f = &prog.pous[p as usize];
                    let nbp = self.mem.len();
                    self.mem.extend_from_slice(&f.layout.template);
                    let mut r = Ok(());
                    for &o in f.inputs.iter().rev() {
                        match self.pop() {
                            Ok(v) => self.mem[nbp + o as usize] = v,
                            Err(e) => {
                                r = Err(e);
                                break;
                            }
                        }
                    }
                    frames.push((pou, pc, bp));
                    if frames.len() > MAX_CALL_DEPTH {
                        r = Err("call stack overflow".into());
                    }
                    pou = p as usize;
                    pc = 0;
                    bp = nbp;
                    r
                }
                Op::Ret => {
                    if prog.pous[pou].kind == PouKind::Function {
                        let r = self.mem[bp];
                        self.mem.truncate(bp);
                        self.stack.push(r);
                    }
                    match frames.pop() {
                        Some((p, c, b)) => {
                            pou = p;
                            pc = c;
                            bp = b;
                        }
                        None => return Ok(()),
                    }
                    Ok(())
                }
            };
            r.map_err(|e| format!("in {} at {epc:04}: {e}", prog.pous[epou].name))?;
        }
        Err(format!(
            "watchdog: scan exceeded {} instructions",
            self.max_ops
        ))
    }

    fn top(&self) -> std::result::Result<Value, String> {
        self.stack
            .last()
            .copied()
            .ok_or_else(|| "stack underflow".to_string())
    }

    fn pop2(&mut self) -> std::result::Result<(Value, Value), String> {
        let r = self.pop()?;
        Ok((self.pop()?, r))
    }

    fn pop(&mut self) -> std::result::Result<Value, String> {
        self.stack
            .pop()
            .ok_or_else(|| "stack underflow".to_string())
    }

    fn builtin(&mut self, b: Builtin) -> std::result::Result<Value, String> {
        use Value::*;
        Ok(match b {
            Builtin::Abs => match self.pop()? {
                Int(i) => Int(i.wrapping_abs()),
                Real(r) => Real(r.abs()),
                v => v,
            },
            Builtin::Sqrt
            | Builtin::Ln
            | Builtin::Exp
            | Builtin::Sin
            | Builtin::Cos
            | Builtin::Trunc => {
                let Real(x) = self.pop()? else {
                    return Err("expected REAL".into());
                };
                match b {
                    Builtin::Sqrt => Real(x.sqrt()),
                    Builtin::Ln => Real(x.ln()),
                    Builtin::Exp => Real(x.exp()),
                    Builtin::Sin => Real(x.sin()),
                    Builtin::Cos => Real(x.cos()),
                    _ => Int(x.trunc() as i64 as i32 as i64),
                }
            }
            Builtin::Min | Builtin::Max => {
                let y = self.pop()?;
                let x = self.pop()?;
                if less(x, y) == (b == Builtin::Min) {
                    x
                } else {
                    y
                }
            }
            Builtin::Limit => {
                let mx = self.pop()?;
                let x = self.pop()?;
                let mn = self.pop()?;
                if less(x, mn) {
                    mn
                } else if less(mx, x) {
                    mx
                } else {
                    x
                }
            }
            Builtin::Sel => {
                let in1 = self.pop()?;
                let in0 = self.pop()?;
                match self.pop()? {
                    Bool(g) => {
                        if g {
                            in1
                        } else {
                            in0
                        }
                    }
                    v => return Err(format!("SEL expects BOOL, found {v:?}")),
                }
            }
            Builtin::Now => Int(self.now_ms),
        })
    }
}

fn less(a: Value, b: Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x < y,
        (Value::Real(x), Value::Real(y)) => x < y,
        _ => false,
    }
}

pub(crate) fn binop(op: BinOp, l: Value, r: Value) -> std::result::Result<Value, String> {
    use BinOp::*;
    use Value::*;
    Ok(match (l, r) {
        (Int(a), Int(b)) => match op {
            Add => Int(a.wrapping_add(b)),
            Sub => Int(a.wrapping_sub(b)),
            Mul => Int(a.wrapping_mul(b)),
            Div | Mod if b == 0 => return Err("division by zero".into()),
            Div => Int(a.wrapping_div(b)),
            Mod => Int(a.wrapping_rem(b)),
            Eq => Bool(a == b),
            Ne => Bool(a != b),
            Lt => Bool(a < b),
            Le => Bool(a <= b),
            Gt => Bool(a > b),
            Ge => Bool(a >= b),
            And => Int(a & b),
            Or => Int(a | b),
            Xor => Int(a ^ b),
        },
        (Real(a), Real(b)) => match op {
            Add => Real(a + b),
            Sub => Real(a - b),
            Mul => Real(a * b),
            Div => Real(a / b),
            Eq => Bool(a == b),
            Ne => Bool(a != b),
            Lt => Bool(a < b),
            Le => Bool(a <= b),
            Gt => Bool(a > b),
            Ge => Bool(a >= b),
            _ => return Err(format!("operator {} is not defined for REAL", op.symbol())),
        },
        (Bool(a), Bool(b)) => match op {
            And => Bool(a && b),
            Or => Bool(a || b),
            Xor | Ne => Bool(a != b),
            Eq => Bool(a == b),
            _ => return Err(format!("operator {} is not defined for BOOL", op.symbol())),
        },
        _ => return Err(format!("type error: {l:?} {} {r:?}", op.symbol())),
    })
}

fn convert(v: Value, ty: Ty) -> Value {
    let as_int = |v: Value| match v {
        Value::Bool(b) => b as i64,
        Value::Int(i) => i,
        Value::Real(r) => r.round() as i64,
    };
    match ty {
        Ty::Bool => Value::Bool(match v {
            Value::Bool(b) => b,
            Value::Int(i) => i != 0,
            Value::Real(r) => r != 0.0,
        }),
        Ty::Real => Value::Real(match v {
            Value::Real(r) => r,
            v => as_int(v) as f64,
        }),
        Ty::Int => Value::Int(as_int(v) as i16 as i64),
        Ty::Dint => Value::Int(as_int(v) as i32 as i64),
        Ty::Time | Ty::AnyInt => Value::Int(as_int(v)),
        Ty::Fb(_) => v,
    }
}

/// 型に応じた表示 (`TRUE`, `42`, `1.5`, `T#1s500ms`)。
pub fn format_value(v: Value, ty: Ty) -> String {
    match (v, ty) {
        (Value::Bool(b), _) => if b { "TRUE" } else { "FALSE" }.into(),
        (Value::Int(ms), Ty::Time) => format_time(ms),
        (Value::Int(i), _) => i.to_string(),
        (Value::Real(r), _) if r.is_finite() && r.fract() == 0.0 => format!("{r:.1}"),
        (Value::Real(r), _) => r.to_string(),
    }
}

fn format_time(ms: i64) -> String {
    if ms == 0 {
        return "T#0ms".into();
    }
    let mut s = String::from(if ms < 0 { "T#-" } else { "T#" });
    let mut rest = ms.unsigned_abs();
    for (unit, size) in [
        ("d", 86_400_000),
        ("h", 3_600_000),
        ("m", 60_000),
        ("s", 1_000),
        ("ms", 1),
    ] {
        if rest >= size {
            s += &format!("{}{unit}", rest / size);
            rest %= size;
        }
    }
    s
}

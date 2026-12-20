use std::process::ExitCode;

use minplc::{Program, Ty, Vm, compile, format_value, parse_value};

const USAGE: &str = "\
minplc — minimal IEC 61131-3 Structured Text compiler + VM

usage:
  minplc check <file.st>              構文・型チェックのみ
  minplc dump  <file.st> [--all]      バイトコードを表示 (--all で標準FBも)
  minplc run   <file.st> [options]    スキャンサイクルを実行

run options:
  --program NAME     実行する PROGRAM (既定: 最初の PROGRAM)
  --cycles N         スキャン回数 (既定: 10)
  --cycle-ms MS      1 スキャンあたりの仮想時間 (既定: 100)
  --set [N:]VAR=VAL  N 回目のスキャン前に変数へ値を入れる (既定 N=0, 複数可)
  --watch a,b.c      表示する変数 (既定: PROGRAM の全変数)
  --trace            毎スキャン表示する (既定: 最後だけ)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some((cmd, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    if cmd == "-h" || cmd == "--help" {
        println!("{USAGE}");
        return Ok(());
    }
    let file = rest.first().ok_or(USAGE)?;
    let src = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    let prog = compile(&src).map_err(|e| format!("{file}:{e}"))?;
    match cmd.as_str() {
        "check" => {
            let n = prog.pous.iter().filter(|p| !p.is_std).count();
            println!("{file}: OK ({n} POU)");
        }
        "dump" => print!(
            "{}",
            prog.disassemble(rest[1..].iter().any(|a| a == "--all"))
        ),
        "run" => run_cmd(&prog, &rest[1..])?,
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

struct Set {
    cycle: u64,
    var: String,
    val: String,
}

fn run_cmd(prog: &Program, args: &[String]) -> Result<(), String> {
    let (mut program, mut cycles, mut cycle_ms) = (None, 10u64, 100i64);
    let (mut sets, mut watch, mut trace) = (Vec::new(), None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--program" => program = Some(val()?.clone()),
            "--cycles" => cycles = val()?.parse().map_err(|_| "--cycles: invalid number")?,
            "--cycle-ms" => cycle_ms = val()?.parse().map_err(|_| "--cycle-ms: invalid number")?,
            "--watch" => {
                watch = Some(
                    val()?
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .collect::<Vec<_>>(),
                )
            }
            "--trace" => trace = true,
            "--set" => {
                let s = val()?;
                let (lhs, v) = s
                    .split_once('=')
                    .ok_or_else(|| format!("--set {s}: expected VAR=VALUE"))?;
                let (cycle, var) = match lhs.split_once(':') {
                    Some((n, var)) => (
                        n.parse().map_err(|_| format!("--set {s}: invalid cycle"))?,
                        var,
                    ),
                    None => (0, lhs),
                };
                sets.push(Set {
                    cycle,
                    var: var.trim().into(),
                    val: v.trim().into(),
                });
            }
            other => return Err(format!("unknown option '{other}'\n\n{USAGE}")),
        }
    }

    let mut vm = Vm::new(prog, program.as_deref()).map_err(|e| e.to_string())?;
    let main = vm.main_pou();
    let watch: Vec<String> = watch.unwrap_or_else(|| {
        prog.pous[main]
            .layout
            .vars
            .iter()
            .filter(|v| !matches!(v.ty, Ty::Fb(_)))
            .map(|v| v.name.clone())
            .collect()
    });
    for w in &watch {
        if vm.get(w).is_none() {
            return Err(format!("--watch: unknown variable '{w}'"));
        }
    }
    // 値は実行前にすべて検証しておく
    let mut parsed = Vec::with_capacity(sets.len());
    for s in &sets {
        let (_, ty) = prog
            .resolve(main, &s.var)
            .filter(|(_, t)| !matches!(t, Ty::Fb(_)))
            .ok_or_else(|| format!("--set: unknown variable '{}'", s.var))?;
        let v =
            parse_value(&s.val, ty).map_err(|e| format!("--set {}={}: {}", s.var, s.val, e.msg))?;
        if s.cycle >= cycles {
            eprintln!(
                "warning: --set {}:{} is never applied (only {cycles} cycles)",
                s.cycle, s.var
            );
        }
        parsed.push((s.cycle, s.var.as_str(), v));
    }

    for k in 0..cycles {
        for &(_, var, v) in parsed.iter().filter(|(c, _, _)| *c == k) {
            vm.set(var, v).map_err(|e| e.to_string())?;
        }
        let t = vm.now_ms;
        vm.cycle(cycle_ms).map_err(|e| format!("cycle {k}: {e}"))?;
        if trace || k + 1 == cycles {
            let vals: Vec<String> = watch
                .iter()
                .map(|w| {
                    let (v, ty) = vm.get(w).expect("checked above");
                    format!("{w}={}", format_value(v, ty))
                })
                .collect();
            println!("[{k:>4}] t={t:>6}ms  {}", vals.join("  "));
        }
    }
    Ok(())
}

use minplc::{Value, Vm, compile, format_value};

fn program(vars: &str, body: &str) -> String {
    format!("PROGRAM Main\nVAR\n{vars}\nEND_VAR\n{body}\nEND_PROGRAM\n")
}

/// コンパイルして `cycles` 回スキャンし、指定変数の表示文字列を返す。
fn run(src: &str, cycles: u64, cycle_ms: i64, vars: &[&str]) -> Vec<String> {
    let prog = compile(src).unwrap_or_else(|e| panic!("compile error: {e}\n{src}"));
    let mut vm = Vm::new(&prog, None).unwrap();
    for _ in 0..cycles {
        vm.cycle(cycle_ms).unwrap_or_else(|e| panic!("{e}"));
    }
    vars.iter()
        .map(|v| {
            let (val, ty) = vm.get(v).unwrap_or_else(|| panic!("no variable {v}"));
            format_value(val, ty)
        })
        .collect()
}

fn compile_err(src: &str) -> String {
    compile(src)
        .expect_err("expected a compile error")
        .to_string()
}

#[test]
fn arithmetic_and_precedence() {
    let src = program(
        "a : INT; b : DINT; r : REAL; m : INT; q : REAL; t : TIME;",
        "a := 2 + 3 * 4 - -1;
         b := a * 1000;
         r := 7 / 2.0;
         m := 17 MOD 5;
         q := 5 / 2;            (* 整数同士は整数除算 *)
         t := T#1s * 3 - T#500ms;",
    );
    assert_eq!(
        run(&src, 1, 100, &["a", "b", "r", "m", "q", "t"]),
        ["15", "15000", "3.5", "2", "2.0", "T#2s500ms"]
    );
}

#[test]
fn int_overflow_wraps() {
    let src = program(
        "x : INT := 32767; y : DINT := 2147483647;",
        "x := x + 1; y := y + 1;",
    );
    assert_eq!(run(&src, 1, 100, &["x", "y"]), ["-32768", "-2147483648"]);
}

#[test]
fn control_flow() {
    let src = program(
        "i, sum, evens, w, rep : INT; c1, c2, c3 : INT; s : INT := 7;",
        "FOR i := 1 TO 10 DO
             sum := sum + i;
             IF i MOD 2 = 0 THEN evens := evens + 1; END_IF;
         END_FOR;
         WHILE TRUE DO
             w := w + 1;
             IF w >= 5 THEN EXIT; END_IF;
         END_WHILE;
         REPEAT rep := rep + 2; UNTIL rep > 7 END_REPEAT;
         CASE s OF
             1, 2: c1 := 1;
             5..8: c1 := 2;
         ELSE c1 := 3;
         END_CASE;
         CASE -1 OF -3..-1: c2 := 9; END_CASE;
         CASE 100 OF 1: c3 := 1; ELSE c3 := 4; END_CASE;
         FOR i := 10 TO 1 BY -3 DO
             IF i = 4 THEN EXIT; END_IF;
         END_FOR;",
    );
    assert_eq!(
        run(
            &src,
            1,
            100,
            &["sum", "evens", "w", "rep", "c1", "c2", "c3", "i"]
        ),
        ["55", "5", "5", "8", "2", "9", "4", "4"]
    );
}

#[test]
fn exit_inside_case_inside_loop() {
    // CASE のセレクタがスタックに残ったまま EXIT しないこと
    let src = program(
        "i, n : INT;",
        "FOR i := 0 TO 100 DO
             CASE i OF
                 3: EXIT;
             ELSE n := n + 1;
             END_CASE;
         END_FOR;",
    );
    assert_eq!(run(&src, 1, 100, &["n", "i"]), ["3", "3"]);
}

#[test]
fn functions_with_named_and_default_args() {
    let src = "
        FUNCTION Clamp : INT
        VAR_INPUT x : INT; lo : INT := 0; hi : INT := 100; END_VAR
        IF x < lo THEN Clamp := lo; RETURN; END_IF;
        Clamp := MIN(x, hi);
        END_FUNCTION

        FUNCTION Fact : DINT
        VAR_INPUT n : DINT; END_VAR
        IF n <= 1 THEN Fact := 1; ELSE Fact := n * Fact(n - 1); END_IF;
        END_FUNCTION

        PROGRAM Main
        VAR a, b, c, d : INT; f : DINT; END_VAR
        a := Clamp(150);
        b := Clamp(-5, lo := -2);
        c := Clamp(hi := 10, x := 42);
        d := Clamp(7) + Clamp(8);
        f := Fact(10);
        END_PROGRAM";
    assert_eq!(
        run(src, 1, 100, &["a", "b", "c", "d", "f"]),
        ["100", "-2", "10", "15", "3628800"]
    );
}

#[test]
fn user_function_block_keeps_state() {
    let src = "
        FUNCTION_BLOCK Acc
        VAR_INPUT step : INT := 1; END_VAR
        VAR_OUTPUT total : INT; END_VAR
        total := total + step;
        END_FUNCTION_BLOCK

        FUNCTION_BLOCK Pair
        VAR_OUTPUT sum : INT; END_VAR
        VAR a, b : Acc; END_VAR
        a();
        b(step := 10);
        sum := a.total + b.total;
        END_FUNCTION_BLOCK

        PROGRAM Main
        VAR p1, p2 : Pair; s1, s2 : INT; END_VAR
        p1();
        IF p1.sum > 20 THEN p2(); END_IF;
        s1 := p1.sum;
        s2 := p2.sum;
        END_PROGRAM";
    // p2 は p1.sum > 20 になった 2 スキャン目から動く
    assert_eq!(run(src, 3, 100, &["s1", "s2"]), ["33", "22"]);
}

#[test]
fn ton_timer() {
    let src = program(
        "t : TON; q : BOOL; et : TIME;",
        "t(IN := TRUE, PT := T#300ms, Q => q, ET => et);",
    );
    assert_eq!(run(&src, 3, 100, &["q", "et"]), ["FALSE", "T#200ms"]);
    assert_eq!(run(&src, 4, 100, &["q", "et"]), ["TRUE", "T#300ms"]);
    assert_eq!(run(&src, 9, 100, &["q", "et"]), ["TRUE", "T#300ms"]);
}

#[test]
fn tof_and_tp() {
    let src = program(
        "inp : BOOL := TRUE; off : TOF; pulse : TP; n : INT;",
        "IF n = 2 THEN inp := FALSE; END_IF;
         off(IN := inp, PT := T#300ms);
         pulse(IN := inp, PT := T#200ms);
         n := n + 1;",
    );
    // 入力は 0,1 スキャン目で TRUE、2 スキャン目 (t=200) から FALSE
    assert_eq!(run(&src, 2, 100, &["off.Q", "pulse.Q"]), ["TRUE", "TRUE"]);
    assert_eq!(
        run(&src, 3, 100, &["pulse.Q", "pulse.ET"]),
        ["FALSE", "T#200ms"]
    );
    assert_eq!(
        run(&src, 4, 100, &["pulse.Q", "pulse.ET"]),
        ["FALSE", "T#0ms"]
    );
    assert_eq!(run(&src, 5, 100, &["off.Q", "off.ET"]), ["TRUE", "T#200ms"]);
    assert_eq!(
        run(&src, 6, 100, &["off.Q", "off.ET"]),
        ["FALSE", "T#300ms"]
    );
    assert_eq!(run(&src, 1, 100, &["pulse.Q"]), ["TRUE"]);
}

#[test]
fn edge_trigger_and_counter_via_api() {
    let src = program(
        "btn : BOOL; edge : R_TRIG; cnt : CTU; ",
        "edge(CLK := btn); cnt(CU := edge.Q, PV := 2);",
    );
    let prog = compile(&src).unwrap();
    let mut vm = Vm::new(&prog, None).unwrap();
    for b in [true, true, false, true, false, false, true] {
        vm.set("btn", Value::Bool(b)).unwrap();
        vm.cycle(100).unwrap();
    }
    assert_eq!(vm.get("cnt.CV").unwrap().0, Value::Int(3));
    assert_eq!(vm.get("cnt.Q").unwrap().0, Value::Bool(true));
}

#[test]
fn builtins_and_conversions() {
    let src = program(
        "a : INT; b : REAL; c : DINT; d : TIME; e : INT; f : BOOL; g : REAL; h : INT;",
        "a := ABS(-7);
         b := SQRT(16);
         c := TRUNC(-2.7);
         d := LIMIT(T#1s, T#5s, T#3s);
         e := REAL_TO_INT(2.5) + SEL(TRUE, 10, 20);
         f := INT_TO_BOOL(3);
         g := INT_TO_REAL(a) / 2;
         h := MAX(3, a);",
    );
    assert_eq!(
        run(&src, 1, 100, &["a", "b", "c", "d", "e", "f", "g", "h"]),
        ["7", "4.0", "-2", "T#3s", "23", "TRUE", "3.5", "7"]
    );
}

#[test]
fn case_insensitive_identifiers_and_keywords() {
    let src = "program main var Counter : int; end_var counter := COUNTER + 1; end_program";
    assert_eq!(run(src, 4, 100, &["counter"]), ["4"]);
}

#[test]
fn compile_errors_are_reported_with_positions() {
    let e = compile_err(&program("x : INT;", "y := 1;"));
    assert!(e.starts_with("5:1: undeclared variable 'y'"), "{e}");

    let e = compile_err(&program("x : INT; b : BOOL;", "b := x;"));
    assert!(e.contains("type mismatch: expected BOOL, found INT"), "{e}");

    let e = compile_err(&program("x : INT; r : REAL;", "x := r;"));
    assert!(e.contains("expected INT, found REAL"), "{e}");

    let e = compile_err(&program("t : TON;", "t(IN := TRUE, FOO := 1);"));
    assert!(e.contains("TON has no input 'FOO'"), "{e}");

    let e = compile_err(&program("t : TON; x : BOOL;", "x := t.running;"));
    assert!(e.contains("internal variable"), "{e}");

    let e = compile_err(&program("x : INT;", "EXIT;"));
    assert!(e.contains("EXIT outside of a loop"), "{e}");

    let e = compile_err(&program("x : INT;", "x := 40000;"));
    assert!(e.contains("out of range for INT"), "{e}");

    let e = compile_err(&program("x : INT;", "IF x THEN x := 1; END_IF;"));
    assert!(e.contains("condition must be BOOL"), "{e}");

    let e = compile_err("FUNCTION_BLOCK A VAR x : A; END_VAR END_FUNCTION_BLOCK");
    assert!(e.contains("contains itself"), "{e}");

    let e = compile_err(&program("x : Unknown;", ""));
    assert!(e.contains("unknown type 'Unknown'"), "{e}");
}

#[test]
fn runtime_errors_do_not_corrupt_state() {
    let src = program(
        "d : INT; x : INT := 10; n : INT;",
        "n := n + 1; x := x / d;",
    );
    let prog = compile(&src).unwrap();
    let mut vm = Vm::new(&prog, None).unwrap();
    let e = vm.scan().unwrap_err().to_string();
    assert!(e.contains("division by zero"), "{e}");
    vm.set("d", Value::Int(2)).unwrap();
    vm.scan().unwrap();
    assert_eq!(vm.get("x").unwrap().0, Value::Int(5));
    assert_eq!(vm.get("n").unwrap().0, Value::Int(2));
}

#[test]
fn watchdog_stops_infinite_loops() {
    let src = program("x : INT;", "WHILE TRUE DO x := x + 1; END_WHILE;");
    let prog = compile(&src).unwrap();
    let mut vm = Vm::new(&prog, None).unwrap();
    vm.max_ops = 10_000;
    let e = vm.scan().unwrap_err().to_string();
    assert!(e.contains("watchdog"), "{e}");
}

// ---- レビュー指摘の回帰テスト ----

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let deep = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
    let e = compile_err(&program("x : INT;", &format!("x := {deep};")));
    assert!(e.contains("nesting too deep"), "{e}");
    let e = compile_err(&program(
        "x : INT;",
        &format!("x := {}1;", "-".repeat(200_000)),
    ));
    assert!(e.contains("nesting too deep"), "{e}");
    let ifs = "IF TRUE THEN ".repeat(10_000);
    let e = compile_err(&program("x : INT;", &ifs));
    assert!(e.contains("nesting too deep"), "{e}");
    // 常識的な深さは通る
    let ok = format!("{}1{}", "(".repeat(50), ")".repeat(50));
    assert_eq!(
        run(&program("x : INT;", &format!("x := {ok};")), 1, 100, &["x"]),
        ["1"]
    );
}

#[test]
fn for_loop_up_to_type_max_terminates() {
    let src = program(
        "i, n : INT; j : DINT; m : INT;",
        "FOR i := 32765 TO 32767 DO n := n + 1; END_FOR;
         FOR j := -2147483646 TO -2147483648 BY -1 DO m := m + 1; END_FOR;",
    );
    assert_eq!(run(&src, 1, 100, &["n", "m"]), ["3", "3"]);
    let e = compile_err(&program("i : INT;", "FOR i := 1 TO 40000 DO END_FOR;"));
    assert!(e.contains("FOR bound 40000 is out of range for INT"), "{e}");
}

#[test]
fn constant_expressions_are_range_checked_and_folded() {
    for body in ["x := -40000;", "x := 40000 - 1;", "x := 200 * 200;"] {
        let e = compile_err(&program("x : INT;", body));
        assert!(e.contains("out of range for INT"), "{body}: {e}");
    }
    let e = compile_err(&program("x : INT;", "x := 1 / 0;"));
    assert!(e.contains("division by zero in constant expression"), "{e}");
    let src = program("x : INT; r : REAL;", "x := -32768; r := 1 + 2 * 3;");
    assert_eq!(run(&src, 1, 100, &["x", "r"]), ["-32768", "7.0"]);
    let prog = compile(&src).unwrap();
    let main = &prog.pous[prog.find("Main").unwrap()];
    assert!(
        main.code.contains(&minplc::vm::Op::Const(Value::Real(7.0))),
        "{:?}",
        main.code
    );
}

#[test]
fn call_stack_overflow_is_a_runtime_error() {
    let src = "FUNCTION F : INT VAR_INPUT x : INT; END_VAR F := F(x + 1); END_FUNCTION
               PROGRAM P VAR r : INT; END_VAR r := F(1); END_PROGRAM";
    let prog = compile(src).unwrap();
    let mut vm = Vm::new(&prog, None).unwrap();
    let e = vm.scan().unwrap_err().to_string();
    assert!(
        e.contains("call stack overflow") && e.contains("in F at"),
        "{e}"
    );
}

#[test]
fn clock_does_not_overflow() {
    let src = program("x : INT;", "x := 1;");
    let prog = compile(&src).unwrap();
    let mut vm = Vm::new(&prog, None).unwrap();
    for _ in 0..3 {
        vm.cycle(i64::MAX).unwrap();
    }
    assert_eq!(vm.now_ms, i64::MAX);
}

#[test]
fn fb_call_and_member_access_rules() {
    let e = compile_err(&program("t : TON;", "t(IN := TRUE, IN := FALSE);"));
    assert!(e.contains("given more than once"), "{e}");
    let e = compile_err(&program("t : TON;", "t(TRUE, IN := FALSE);"));
    assert!(e.contains("given more than once"), "{e}");
    let e = compile_err(&program("t : TON;", "t.Q := TRUE;"));
    assert!(e.contains("cannot assign to output 'Q' of TON"), "{e}");
    let e = compile_err(&program("t : TON; b : BOOL;", "t(IN := TRUE, ET => t.Q);"));
    assert!(e.contains("cannot assign to output"), "{e}");
    let e = compile_err(&program("t : TIME;", "t := __NOW();"));
    assert!(e.contains("unknown function '__NOW'"), "{e}");
    // 入力への外部書き込みは可
    let src = program(
        "t : TON; q : BOOL;",
        "t.IN := TRUE; t.PT := T#100ms; t(); q := t.Q;",
    );
    assert_eq!(run(&src, 2, 100, &["q"]), ["TRUE"]);
}

#[test]
fn sel_accepts_any_type_and_function_can_call_itself_as_statement() {
    let src = "
        FUNCTION Count : INT
        VAR_INPUT n : INT; END_VAR
        IF n > 0 THEN Count(n - 1); END_IF;
        Count := n;
        END_FUNCTION
        PROGRAM Main
        VAR b : BOOL; c : INT; END_VAR
        b := SEL(TRUE, FALSE, TRUE);
        c := Count(3);
        END_PROGRAM";
    assert_eq!(run(src, 1, 100, &["b", "c"]), ["TRUE", "3"]);
}

#[test]
fn vm_set_rejects_ill_typed_values() {
    let src = program("x : INT; b : BOOL; r : REAL;", "");
    let prog = compile(&src).unwrap();
    let mut vm = Vm::new(&prog, None).unwrap();
    assert!(vm.set("x", Value::Bool(true)).is_err());
    assert!(vm.set("x", Value::Int(40000)).is_err());
    assert!(vm.set("r", Value::Int(1)).is_err());
    assert!(vm.set("nope", Value::Int(1)).is_err());
    vm.set("x", Value::Int(-5)).unwrap();
    vm.set("b", Value::Bool(true)).unwrap();
    assert_eq!(vm.get("x").unwrap().0, Value::Int(-5));
}

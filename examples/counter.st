(* ボタンの立ち上がりを数え、3 回で満杯。アナログ値のスケーリングも行う *)
FUNCTION Scale : REAL
VAR_INPUT
    raw : INT;
    lo : REAL := 0.0;
    hi : REAL := 100.0;
END_VAR
Scale := lo + INT_TO_REAL(raw) * (hi - lo) / 27648.0;
END_FUNCTION

FUNCTION_BLOCK Average
VAR_INPUT x : REAL; END_VAR
VAR_OUTPUT avg : REAL; END_VAR
VAR sum : REAL; n : DINT; END_VAR
sum := sum + x;
n := n + 1;
avg := sum / DINT_TO_REAL(n);
END_FUNCTION_BLOCK

PROGRAM Main
VAR
    button : BOOL;
    raw : INT := 13824;
    edge : R_TRIG;
    cnt : CTU;
    count : INT;
    full : BOOL;
    level : REAL;
    mean : Average;
    avg : REAL;
END_VAR

edge(CLK := button);
cnt(CU := edge.Q, PV := 3, Q => full, CV => count);
level := Scale(raw, hi := 200.0);
mean(x := level, avg => avg);
END_PROGRAM

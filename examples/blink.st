(* 500ms 周期で点滅するランプ *)
PROGRAM Blink
VAR
    lamp : BOOL;
    t_on, t_off : TON;
END_VAR

t_on(IN := NOT t_off.Q, PT := T#500ms);
t_off(IN := t_on.Q, PT := T#500ms);
lamp := t_on.Q;
END_PROGRAM

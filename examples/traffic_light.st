(* 信号機: 青 3s → 黄 1s → 赤 2s を繰り返す *)
PROGRAM TrafficLight
VAR
    state : INT := 0;
    duration : TIME;
    timer : TON;
    green, yellow, red : BOOL;
END_VAR

CASE state OF
    0: duration := T#3s;
    1: duration := T#1s;
    2: duration := T#2s;
END_CASE;

timer(IN := TRUE, PT := duration);
IF timer.Q THEN
    state := (state + 1) MOD 3;
    timer(IN := FALSE);   (* リセットして *)
    timer(IN := TRUE);    (* 同じスキャンで再スタート (1 スキャン遅れを防ぐ) *)
END_IF;

green  := state = 0;
yellow := state = 1;
red    := state = 2;
END_PROGRAM

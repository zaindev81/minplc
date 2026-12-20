# minplc

IEC 61131-3 Structured Text (ST) の最小コンパイラ + スキャンサイクル VM。
[ironplc](https://github.com/ironplc/ironplc) を参考に、依存クレートなし・約 2,900 行に絞ったもの。

```
ST ソース ─ lexer ─▶ tokens ─ parser ─▶ AST ─ compiler ─▶ bytecode ─ vm ─▶ scan() × N
                                              (名前解決/型検査)
```

| ファイル | 役割 |
|---|---|
| `src/lexer.rs` | 字句解析 (`T#1h30m`, `16#FF`, `(* *)` コメント等) |
| `src/parser.rs` / `src/ast.rs` | 再帰下降パーサと構文木 |
| `src/compiler.rs` | メモリ配置・型検査・バイトコード生成 |
| `src/vm.rs` | スタックマシン。`scan()` 1 回 = 1 スキャン |
| `src/stdlib.rs` | 標準 FB を **ST で** 記述したプレリュード |
| `src/main.rs` | CLI |

## 使い方

```sh
cargo run -- check examples/counter.st
cargo run -- dump  examples/blink.st
cargo run -- run   examples/traffic_light.st --cycles 9 --cycle-ms 1000 --trace
cargo run -- run   examples/counter.st --trace --cycles 6 \
    --set 1:button=TRUE --set 2:button=FALSE --set 3:button=TRUE
```

`--set N:VAR=VAL` は N 回目のスキャンの前に入力を書き換える (擬似 I/O)。時間は仮想時計なので結果は決定的。

## 対応範囲

- POU: `PROGRAM` / `FUNCTION_BLOCK` / `FUNCTION`、`VAR` / `VAR_INPUT` / `VAR_OUTPUT`、定数の初期値
- 型: `BOOL`, `INT`(16bit), `DINT`(32bit), `REAL`/`LREAL`(f64), `TIME`(ms)
- 文: `:=`, `IF/ELSIF/ELSE`, `CASE`(値・範囲・複数ラベル), `FOR ... BY`, `WHILE`, `REPEAT`, `EXIT`, `RETURN`
- 式: `OR XOR AND & = <> < <= > >= + - * / MOD NOT`、単項マイナス
- 呼び出し: 位置/名前付き引数、省略時は宣言の初期値、FB の出力受け取り `Q => var`
- 標準 FB: `TON TOF TP R_TRIG F_TRIG CTU CTD CTUD SR RS`
- 組み込み関数: `ABS SQRT LN EXP SIN COS TRUNC MIN MAX LIMIT SEL`、`X_TO_Y` 型変換
- 型検査: 未宣言変数・型不一致・範囲外定数・FB 内部変数への外部アクセス等をコンパイル時に検出
- 実行時: ゼロ除算・再帰の深すぎる呼び出しはエラー、無限ループはウォッチドッグ (命令数上限) で停止
- 定数式は畳み込み、範囲外 (`x := 40000 - 1` 等) はコンパイルエラー

### 割り切っている挙動

- INT/DINT は実行時は 64bit で計算し、**変数へ格納するときに** 16/32bit へラップする。
  そのため `a + 1 > 32767` のような途中式は実機 (16bit 演算) と結果が異なり得る。
- `FOR` の `BY` は定数のみ。`TO` は毎回評価する。カウンタが型の最大値を超える手前で必ず抜ける。
- FB の出力への外部からの代入、内部変数 (`VAR`) への外部アクセスはエラー。入力への代入は可。
- 文・式の入れ子は 64 段まで (深いソースでスタックが溢れないように)。

## 設計メモ

- **FB インスタンスのインライン配置**: FB 型の変数は親のスロット列の中に展開される。`timer.Q` は
  「親先頭からのオフセット」に静的解決され、呼び出しは `CallFb { pou, off }` でフレーム基準を
  ずらすだけ。ヒープも参照もない。
- **FUNCTION** は呼び出しのたびに静的領域の上にフレームを確保し、戻り値はスロット 0 (関数名の変数)。
- **整数リテラルの型** は文脈で決まる (`r := 1 + x` の `1` は REAL)。式のコードにはジャンプが無いので、
  必要な変換命令を後から挿入している (`compiler.rs` の `coerce`)。
- **標準 FB は ST で書いてある**ので、Rust 側に FB ごとの特別扱いは無い。タイマは `__NOW()` のみ使う。

## 未対応 (ironplc との差)

配列・構造体・文字列・列挙型、`VAR_IN_OUT` / `VAR_GLOBAL` / `CONFIGURATION` / `TASK`、
`AT %IX0.0` の直接アドレス、LSP / エディタ連携、バイトコードのファイル出力。

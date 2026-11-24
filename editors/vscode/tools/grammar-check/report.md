# Henosis TextMate 语法校验报告

> 本文件由 `node tools/grammar-check/run.mjs` 生成，请勿手改。

| 项 | 值 |
|---|---|
| 语法文件 | `syntaxes/henosis.tmLanguage.json`（scopeName `source.henosis`，fileTypes `["henosis"]`） |
| 语料目录 | `examples/`（相对仓库根） |
| 示例文件 | 65 个 `.henosis`，共 1356 行 |
| token | 9321 个；无 scope 3214 个（34.5%）；空白 token 不计入清单 |
| 断言 | 96 条：PASS 96 / FAIL 0 |
| 语法结构自检 | 15 项：PASS 15 / FAIL 0 |
| 语料 tokenize | 全部通过，无异常 |
| 语料命中 scope | 44 个（设计表 45 个） |

## 1. 语法文件结构自检

| # | 检查项 | 结果 |
|---|---|---|
| 1 | scopeName 是 source.henosis | PASS |
| 2 | fileTypes 含 henosis | PASS |
| 3 | 顶层 include 有 18 条且以 #comment / #string 开头 | PASS |
| 4 | #macro-call 存在、begin/end 都是 \$\$，且排在 #ident 之前 | PASS |
| 5 | #main-declaration 排在 #function-name 与 #ident 之前 | PASS |
| 6 | marker / number / function-name 都排在通用 #keyword 之前 | PASS |
| 7 | #namespace 排在 #keyword 之前（@ 路径优先） | PASS |
| 8 | #keyword 排在 #ident 之前，且 #ident 是最后一条兜底 | PASS |
| 9 | 三引号规则排在双引号规则之前 | PASS |
| 10 | 字符串里 escape 排在 interpolation 之前 | PASS |
| 11 | 运算符 ... 排在 .. 之前 | PASS |
| 12 | namespace 的路径规则排在注解规则之前 | PASS |
| 13 | 数字的小数部分写作 \.[0-9]（1...9 不会被吃成小数） | PASS |
| 14 | Oniguruma 兼容：lookbehind 只有固定长度 (?<![\w-]) | PASS |
| 15 | 32b 的单位后缀用捕获组单独染色（不把后缀当标识符） | PASS |

## 2. 断言结果（片段 → 期望 scope）

| # | 断言 | 位置 | 结果 |
|---|---|---|---|
| 1 | 整数分隔符 1_000_000 → constant.numeric | basic/02-arithmetic.henosis:12 | PASS |
| 2 | 小数 1.5 → constant.numeric | basic/02-arithmetic.henosis:6 | PASS |
| 3 | 指数 1e-5 → constant.numeric（整段），不得拆出运算符 | 内联片段 | PASS |
| 4 | 十六进制 0xFFFF_FFFF → constant.numeric.hex | basic/13-numerics-and-decorators.henosis:16 | PASS |
| 5 | 单位后缀 32b 拆成 32(numeric) + b(keyword.other.unit) | basic/13-numerics-and-decorators.henosis:10 | PASS |
| 6 | 范围 1...9 必须是 1 + ... + 9（不得是 1. + .. + 9） | demos/01-prettier-loop.henosis:8 | PASS |
| 7 | 范围 1...10 必须是 1 + ... + 10 | basic/03-bindings.henosis:8 | PASS |
| 8 | 减法 x - 1：- 是 keyword.operator | basic/14-naming.henosis:45 | PASS |
| 9 | x-1 整体是单个无 scope 标识符，行内不得出现 numeric | basic/14-naming.henosis:46 | PASS |
| 10 | let type2 = type：type2 与第二个 type 都不得命中类型声明关键字 | basic/14-naming.henosis:50 | PASS |
| 11 | 反引号包裹的 type 整体是词法逃逸 → string.unquoted.backtick | basic/14-naming.henosis:49 | PASS |
| 12 | 反引号千分位 1,000,000：整段 constant.numeric，不得拆成 1 / ,000 | basic/14-naming.henosis:51 | PASS |
| 13 | fn add( ：fn → storage.type.function，add → entity.name.function | basic/06-functions.henosis:5 | PASS |
| 14 | fn square 行：-> 与 => 各自是 keyword.operator | basic/06-functions.henosis:9 | PASS |
| 15 | type Shape2D = …：type → storage.type.class | basic/10-inheritance.henosis:26 | PASS |
| 16 | record Order：record → storage.type.class | basic/12-data-and-processing.henosis:5 | PASS |
| 17 | class Circle(：class → storage.type.class，implements → storage.modifier | basic/10-inheritance.henosis:12 | PASS |
| 18 | interface Shape：interface → storage.type.class | basic/10-inheritance.henosis:5 | PASS |
| 19 | decoration-set：storage.type.class + @decorations/numbers → namespace | basic/13-numerics-and-decorators.henosis:19 | PASS |
| 20 | type Integer implements …：type 后接 PascalCase 才算类型声明 | basic/13-numerics-and-decorators.henosis:28 | PASS |
| 21 | extend User：extend → storage.modifier | basic/11-composition-and-extension.henosis:20 | PASS |
| 22 | with 32b, unsigned：with → contextual，unsigned → decorator | basic/13-numerics-and-decorators.henosis:10 | PASS |
| 23 | not-zero 整体是 decorator，行内不得命中 keyword.operator.word | basic/13-numerics-and-decorators.henosis:15 | PASS |
| 24 | positive-only → entity.name.tag.decorator | basic/13-numerics-and-decorators.henosis:13 | PASS |
| 25 | preferred-binary-format（含连字符的修饰器）→ decorator | basic/13-numerics-and-decorators.henosis:16 | PASS |
| 26 | for(i) => 命中 keyword.control.marker.loop，i → variable.parameter.loop | demos/01-prettier-loop.henosis:40 | PASS |
| 27 | 注释行里的 for(x) => 不得命中 marker，也不得出现代码 token | demos/01-prettier-loop.henosis:20 | PASS |
| 28 | for (index, value) in … 不是标记，for 仍是 keyword.control | basic/05-collections.henosis:18 | PASS |
| 29 | // intent: 里的 intent 是 keyword.other.header-tag（且仍属 comment） | basic/14-naming.henosis:1 | PASS |
| 30 | 注释里的代码不得回退成代码 token（注释里的 var count = 0 一行） | basic/07-closures.henosis:12 | PASS |
| 31 | hello, {name}!：外层 string + {name} 命中 meta.interpolation | basic/04-strings.henosis:6 | PASS |
| 32 | 反斜杠 + { 写成 escape，其后的 } 不得开启插值 | basic/04-strings.henosis:7 | PASS |
| 33 | 三引号三行块整体 string.quoted.triple（起始、内容、结束行） | basic/04-strings.henosis:9 | PASS |
| 34 | 三引号块内的 {x} 与反斜杠转义写法都不当作插值/转义（与 lexer.rs 一致） | 内联片段 | PASS |
| 35 | url 字符串里的 // 不得开启行注释（外层仍是 string） | basic/15-modules.henosis:12 | PASS |
| 36 | 幂 2 ** 10：** → keyword.operator | basic/02-arithmetic.henosis:11 | PASS |
| 37 | 管道 |> → keyword.operator | basic/08-chain-and-pipeline.henosis:9 | PASS |
| 38 | ?? 空值合并 → keyword.operator.null-coalescing | basic/09-error-handling.henosis:38 | PASS |
| 39 | ?. 可选链 → keyword.operator.null-conditional（名字仍算 member） | basic/09-error-handling.henosis:39 | PASS |
| 40 | 复合赋值 += → keyword.operator | basic/03-bindings.henosis:9 | PASS |
| 41 | 范围 .. → keyword.operator（不得被 ... 抢走） | demos/01-prettier-loop.henosis:29 | PASS |
| 42 | 比较 == 与 assert → operator / test 关键字 | basic/16-testing.henosis:6 | PASS |
| 43 | .filter(u => u.age >= 18)：filter → member，=> 与 >= → operator | basic/08-chain-and-pipeline.henosis:6 | PASS |
| 44 | 行首链式 .map（换行后）也是 variable.other.member | basic/08-chain-and-pipeline.henosis:7 | PASS |
| 45 | hello.count(.inGrapheme)：count → member，inGrapheme → enummember | basic/04-strings.henosis:15 | PASS |
| 46 | name.to(.upper)：前导点 .upper → variable.other.enummember | basic/04-strings.henosis:17 | PASS |
| 47 | @std/core/io → entity.name.namespace；import / from → import 关键字 | basic/15-modules.henosis:5 | PASS |
| 48 | import @std/web/http as http：as → import 关键字，路径 → namespace | basic/15-modules.henosis:6 | PASS |
| 49 | @shared（不含 /）→ storage.modifier.annotation | basic/12-data-and-processing.henosis:32 | PASS |
| 50 | let items: List<String>：List / String → support.type | basic/14-naming.henosis:17 | PASS |
| 51 | Integer? ：可空标记 ? 与类型名各归其位 | basic/09-error-handling.henosis:37 | PASS |
| 52 | main() {} 省略 fn：main → entity.name.function | 内联片段 | PASS |
| 53 | main 出现在表达式里不误染（mainValue 不是 main） | 内联片段 | PASS |
| 54 | namespace / using / xor / filled 都按关键字着色 | 内联片段 | PASS |
| 55 | 位运算词形 bitand / bitor / bitxor / bitshl / bitshr / bitnot | 内联片段 | PASS |
| 56 | Text / float：新的内建类型名与别名 | 内联片段 | PASS |
| 57 | test "adds"：test → keyword.other.test | basic/16-testing.henosis:5 | PASS |
| 58 | expect error 整体 → keyword.control（不得拆成两个字面量） | basic/16-testing.henosis:10 | PASS |
| 59 | by ref when：by ref 整体 → keyword.control，when 也是 keyword.control | demos/01-prettier-loop.henosis:30 | PASS |
| 60 | macro unless(…)：macro → storage.type.meta | basic/17-metaprogramming.henosis:6 | PASS |
| 61 | quote { 与 .replace(：quote → meta，replace → member | basic/17-metaprogramming.henosis:13 | PASS |
| 62 | override fn describe()：override/fn/describe/super 与插值各归其位 | basic/10-inheritance.henosis:19 | PASS |
| 63 | let 绑定 → storage.type；Integer → support.type；+ → operator | basic/02-arithmetic.henosis:5 | PASS |
| 64 | 词运算符 and：1 < 2 and 2 <= 2 → keyword.operator.word | basic/02-arithmetic.henosis:17 | PASS |
| 65 | is not null：is / not → 词运算符，null → constant.language.null | basic/09-error-handling.henosis:41 | PASS |
| 66 | 布尔字面量 true → constant.language.boolean | basic/14-naming.henosis:16 | PASS |
| 67 | record 字段默认 null → constant.language.null（DateTime 仍是 support.type） | scenarios/01-web-api.henosis:21 | PASS |
| 68 | switch 的 _ 分支 → variable.language.wildcard | scenarios/01-web-api.henosis:70 | PASS |
| 69 | builtIn → support.variable，.modules → member | basic/15-modules.henosis:18 | PASS |
| 70 | view ReportPage：view → storage.type.class | basic/08-chain-and-pipeline.henosis:21 | PASS |
| 71 | function greet：function 与 fn 等价，都染声明关键字与函数名 | basic/06-functions.henosis:13 | PASS |
| 72 | type ConfigResult = Result<Config, Error>：PascalCase 类型名 → entity.name.type | basic/09-error-handling.henosis:18 | PASS |
| 73 | 链式 .sorted()：sorted → variable.other.member | basic/08-chain-and-pipeline.henosis:8 | PASS |
| 74 | 块注释 /* … */ → comment.block（语料无样本，内联补测） | 内联片段 | PASS |
| 75 | switch 分支 Attack => ：Attack → entity.name.type，=> → operator | scenarios/03-little-game.henosis:44 | PASS |
| 76 | 元组模式 (false, true) => ：布尔字面量与 => 各归其位 | scenarios/03-little-game.henosis:76 | PASS |
| 77 | 10 mod 3：mod → keyword.operator.word（% 另有 operator） | basic/02-arithmetic.henosis:15 | PASS |
| 78 | lambda (x: Integer) -> Integer => x * 2：-> 与 => 都是 operator | basic/06-functions.henosis:23 | PASS |
| 79 | const MAX_RETRIES：const → storage.type | basic/14-naming.henosis:40 | PASS |
| 80 | 表达式层 then（a then b）→ keyword.control，不得落到无 scope 的标识符 | 内联片段 | PASS |
| 81 | if 条件里的 then 仍是 keyword.control（位置互斥，scope 相同） | 内联片段 | PASS |
| 82 | A then B when C：then 与 when 都是 keyword.control | 内联片段 | PASS |
| 83 | get-primes( 整段一个标识符（不是 get + - + primes） | 内联片段 | PASS |
| 84 | is-composite(n)：连字符标识符整段一个 token，参数仍是普通标识符 | 内联片段 | PASS |
| 85 | filled with：filled / with 都是 keyword.other.contextual，初值仍是 numeric | 内联片段 | PASS |
| 86 | break when cond：break 与 when 都是 keyword.control | 内联片段 | PASS |
| 87 | return 值：return → keyword.control，返回值仍是 numeric | 内联片段 | PASS |
| 88 | 裸 return：return → keyword.control（不是无 scope 的标识符） | 内联片段 | PASS |
| 89 | 可读数字 `10,000,010`：整段 constant.numeric，不被 10 / ,000 切开 | 内联片段 | PASS |
| 90 | 反引号包裹的关键字 `return` 仍是 string.unquoted.backtick，不得有 numeric | 内联片段 | PASS |
| 91 | quote { … }：quote → storage.type.meta | 内联片段 | PASS |
| 92 | comptime { … }：comptime → storage.type.meta | 内联片段 | PASS |
| 93 | $$twice(3)$$：整段 meta.macro-call，定界符与宏名各有 scope | 内联片段 | PASS |
| 94 | Math.Constants.Pi：Constants → entity.name.namespace（不是变量），Pi → member | 内联片段 | PASS |
| 95 | Time.Constants.Iso8601：Constants → entity.name.namespace | 内联片段 | PASS |
| 96 | Math.pi：普通成员仍是 variable.other.member，不被 Constants 规则波及 | 内联片段 | PASS |

## 3. 每个示例的 token 概况

| 文件 | 行 | token | 有 scope | 无 scope |
|---|---:|---:|---:|---:|
| `basic/01-hello-world.henosis` | 12 | 35 | 24 | 11 |
| `basic/02-arithmetic.henosis` | 19 | 183 | 161 | 22 |
| `basic/03-bindings.henosis` | 18 | 77 | 55 | 22 |
| `basic/04-strings.henosis` | 20 | 128 | 96 | 32 |
| `basic/05-collections.henosis` | 20 | 158 | 97 | 61 |
| `basic/06-functions.henosis` | 26 | 231 | 150 | 81 |
| `basic/07-closures.henosis` | 20 | 100 | 71 | 29 |
| `basic/08-chain-and-pipeline.henosis` | 27 | 117 | 63 | 54 |
| `basic/09-error-handling.henosis` | 52 | 239 | 139 | 100 |
| `basic/10-inheritance.henosis` | 34 | 198 | 134 | 64 |
| `basic/11-composition-and-extension.henosis` | 25 | 108 | 66 | 42 |
| `basic/12-data-and-processing.henosis` | 33 | 154 | 80 | 74 |
| `basic/13-numerics-and-decorators.henosis` | 31 | 156 | 130 | 26 |
| `basic/14-naming.henosis` | 51 | 169 | 135 | 34 |
| `basic/15-modules.henosis` | 20 | 88 | 54 | 34 |
| `basic/16-testing.henosis` | 33 | 142 | 72 | 70 |
| `basic/17-metaprogramming.henosis` | 28 | 107 | 58 | 49 |
| `bench/heavy/00-noop.henosis` | 2 | 6 | 5 | 1 |
| `bench/heavy/01-fib.henosis` | 5 | 39 | 18 | 21 |
| `bench/heavy/02-loop.henosis` | 6 | 25 | 13 | 12 |
| `bench/heavy/03-list.henosis` | 6 | 31 | 15 | 16 |
| `bench/light/00-noop.henosis` | 2 | 6 | 5 | 1 |
| `bench/light/01-fib.henosis` | 5 | 39 | 18 | 21 |
| `bench/light/02-loop.henosis` | 6 | 25 | 13 | 12 |
| `bench/light/03-list.henosis` | 6 | 31 | 15 | 16 |
| `demos/01-prettier-loop.henosis` | 71 | 381 | 260 | 121 |
| `demos/02-some-candies.henosis` | 14 | 67 | 39 | 28 |
| `modules/demo/math.henosis` | 6 | 36 | 19 | 17 |
| `modules/main.henosis` | 7 | 30 | 10 | 20 |
| `network/19-net.henosis` | 22 | 164 | 99 | 65 |
| `runnable/01-hello.henosis` | 3 | 14 | 11 | 3 |
| `runnable/02-fib.henosis` | 11 | 48 | 23 | 25 |
| `runnable/03-sum.henosis` | 7 | 29 | 18 | 11 |
| `runnable/04-countdown.henosis` | 8 | 31 | 19 | 12 |
| `runnable/05-enumerate.henosis` | 6 | 38 | 24 | 14 |
| `runnable/06-collections.henosis` | 7 | 66 | 35 | 31 |
| `runnable/07-records.henosis` | 10 | 45 | 20 | 25 |
| `runnable/08-switch.henosis` | 15 | 64 | 38 | 26 |
| `runnable/09-lambdas.henosis` | 15 | 105 | 43 | 62 |
| `runnable/10-classes.henosis` | 10 | 64 | 34 | 30 |
| `runnable/11-result.henosis` | 22 | 127 | 70 | 57 |
| `runnable/12-interfaces.henosis` | 24 | 108 | 63 | 45 |
| `runnable/13-tests.henosis` | 14 | 81 | 51 | 30 |
| `runnable/14-maps.henosis` | 11 | 61 | 31 | 30 |
| `runnable/15-stdlib.henosis` | 11 | 87 | 49 | 38 |
| `runnable/16-regex-json.henosis` | 17 | 131 | 76 | 55 |
| `runnable/17-time.henosis` | 16 | 103 | 41 | 62 |
| `runnable/18-fs.henosis` | 35 | 239 | 120 | 119 |
| `runnable/19-raw-strings.henosis` | 14 | 94 | 52 | 42 |
| `runnable/20-log.henosis` | 9 | 72 | 49 | 23 |
| `runnable/21-iter.henosis` | 13 | 116 | 49 | 67 |
| `runnable/22-property.henosis` | 15 | 82 | 41 | 41 |
| `runnable/23-fill.henosis` | 10 | 58 | 28 | 30 |
| `runnable/24-alias.henosis` | 12 | 57 | 24 | 33 |
| `runnable/25-slist.henosis` | 10 | 61 | 33 | 28 |
| `runnable/26-maps-null.henosis` | 12 | 90 | 45 | 45 |
| `runnable/27-metaprogramming.henosis` | 14 | 65 | 32 | 33 |
| `runnable/28-macros.henosis` | 26 | 97 | 53 | 44 |
| `runnable/29-cells.henosis` | 10 | 65 | 24 | 41 |
| `runnable/30-overloads.henosis` | 25 | 117 | 49 | 68 |
| `scenarios/01-web-api.henosis` | 118 | 719 | 356 | 363 |
| `scenarios/02-cli-tool.henosis` | 67 | 433 | 224 | 209 |
| `scenarios/03-little-game.henosis` | 81 | 400 | 243 | 157 |
| `scenarios/algorithms/01-unite.henosis` | 27 | 146 | 54 | 92 |
| `scenarios/algorithms/02-primes.henosis` | 24 | 128 | 61 | 67 |

## 4. 未命中任何 scope 的 token 清单

中性兜底是允许的（拿不准就不染色），但必须可见，方便人工判断是不是漏染。
下面是每个示例里「除根 scope 外一层都没有」的 token，按行列出（纯空白 token 已略过）。

### basic/01-hello-world.henosis

- L5: `() {`
- L6: `message` `: `
- L7: `print` `(` `message` `)`
- L8: `}`
- L12: `print` `(` `)`

### basic/02-arithmetic.henosis

- L5: `a` `: `
- L6: `b` `: `
- L7: `c`
- L8: `d` ` (` `) `
- L9: `e`
- L10: `f`
- L11: `g`
- L12: `h`
- L13: `i`
- L14: `j`
- L15: `k`
- L16: `m` `a`
- L17: `cmp` `: `
- L19: `print` `(` `)`

### basic/03-bindings.henosis

- L5: `name` `:  `
- L6: `total` `: `
- L8: `n` ` {                       `
- L9: `total` `n`
- L10: `}`
- L12: `print` `(` `)`
- L17: `counter` `(` `)`
- L18: `counter` `.` `(` `counter` `.` `() ` `)`

### basic/04-strings.henosis

- L5: `name` `: `
- L6: `greeting`
- L7: `escaped`
- L9: `paragraph`
- L14: `hello` `: `
- L15: `n` `: ` `hello` `.` `(.` `)               `
- L16: `first` `hello` `.` `(` `)                      `
- L17: `upper` `name` `.` `(.` `)                        `
- L18: `bytes` `: ` `hello` `.` `(.` `)                   `
- L20: `print` `(` `)`

### basic/05-collections.henosis

- L5: `xs` `: ` ` [` `, ` `, ` `, ` `, ` `]`
- L6: `m` `:  ` `, ` ` { ` `: ` `, ` `: ` ` }`
- L8: `doubled` `xs`
- L9: `.` `(` `x` `x` `)`
- L10: `.` `(` `x` `x` `)`
- L11: `.` `(.` `)                              `
- L13: `lookup` `: ` `m` `.` `(` `key` `: ` `)                  `
- L14: `missing` `m` `.` `(` `key` `: ` `) `
- L16: `print` `(` `)`
- L18: ` (` `index` `, ` `value` `) ` `xs` `.` `() {`
- L19: `print` `(` `)`
- L20: `}`

### basic/06-functions.henosis

- L5: `(` `a` `: ` `, ` `b` `: ` `) ` ` {             `
- L6: `a` `b`
- L7: `}`
- L9: `(` `n` `: ` `) ` `n` `n`
- L11: `add2` `(` `a` `: ` `, ` `b` `: ` `) ` `a` `b`
- L13: `(` `name` `: ` `, ` `punct` `: ` `) `
- L15: `f` `add`
- L16: `v` `f` `(` `, ` `)                         `
- L17: `named` `add` `(` `a` `: ` `, ` `b` `: ` `)                 `
- L18: `d` `greet` `(` `name` `: ` `)              `
- L21: `l1` `x` `x`
- L22: `l2` ` (` `x` `) ` `x`
- L23: `l3` ` (` `x` `: ` `) ` `x`
- L24: `l4` ` (` `x` `: ` `) ` ` { ` `x` ` }`
- L26: `print` `(` `)`

### basic/07-closures.henosis

- L5: `factor`
- L6: `scale` `x` `x` `factor`
- L8: `base`
- L9: `addBase` `x` `x` `base`
- L15: `counter` `(` `)`
- L16: `bump` ` () ` `counter` `.` `(` `counter` `.` `() ` `)              `
- L17: `bump` `()`
- L18: `bump` `()`
- L20: `print` `(` `)   `

### basic/08-chain-and-pipeline.henosis

- L5: `adultNames` `: ` `users`
- L6: `.` `(` `u` `u` `.` `)`
- L7: `.` `(` `u` `u` `.` `)`
- L8: `.` `()`
- L9: `.` `()      `
- L11: `report` `users`
- L12: `filterAdults`
- L13: `toNames`
- L15: ` {`
- L16: `title` `:       `
- L17: `generatedAt` `: `
- L18: `items` `:       `
- L19: `}`
- L21: `(` `report` `: ` `) {`
- L22: `heading` `report` `.`
- L23: `table` `(` `report` `.` `) {`
- L24: `column` `item` `.`
- L25: `column` `item` `.` `.` `(` `)`
- L26: `    }`
- L27: `}`

### basic/09-error-handling.henosis

- L6: ` {`
- L7: `() `
- L8: `}`
- L10: `(` `path` `: ` `) ` ` {`
- L11: `() `
- L12: `}`
- L14: `(` `detail` `: ` `) ` ` {`
- L15: `() `
- L16: `}`
- L18: `, `
- L21: `(` `path` `: ` `) ` ` {`
- L22: `text` `read` `(` `path` `)`
- L23: `parsed` `parse` `(` `text` `)`
- L24: `parsed` `.` `()`
- L25: `}`
- L28: `config` `loadConfig` `(` `) {`
- L29: `(` `c` `)  ` `c`
- L30: `(` `e` `) ` ` {`
- L31: `log` `(` `e` `.` `())`
- L32: `defaultConfig` `()`
- L33: `    }`
- L34: `}`
- L37: `port` `: ` `config` `.`
- L38: `actualPort` `port`
- L39: `host` `config` `.` `(.` `)`
- L41: `port` ` {`
- L42: `fine` `port`
- L43: `}`
- L46: ` {`
- L47: `fromBalance` `getBalance` `(` `)`
- L48: `toBalance` `getBalance` `(` `to` `)`
- L49: `transfer` `(` `, ` `to` `, ` `amount` `)`
- L50: `} ` ` (` `e` `) ` ` {`
- L51: `log` `(` `)`
- L52: `}`

### basic/10-inheritance.henosis

- L5: ` {`
- L6: `() `
- L7: `() `
- L9: `() `
- L10: `}`
- L12: `(` `radius` `: ` `) ` ` {`
- L13: `() `
- L14: `() ` `radius` `radius`
- L15: `}`
- L17: `(` `color` `: ` `, ` `radius` `: ` `) ` `(` `radius` `) {`
- L18: `() `
- L19: `() `
- L20: `}`
- L22: `s` `: ` `(` `color` `: ` `, ` `radius` `: ` `)`
- L23: `print` `(` `s` `.` `())`
- L26: ` | `
- L28: `(` `shape` `: ` `) ` `shape` ` {`
- L29: `(` `c` `) ` `c` `.` `c` `.`
- L30: `(` `s` `) ` `s` `.` `s` `.`
- L31: `}`

### basic/11-composition-and-extension.henosis

- L5: `(` `url` `: ` `) {`
- L6: `() ` `(` `url` `)`
- L7: `}`
- L9: ` {`
- L10: `prv_pool` `:   `
- L11: `prv_logger` `: `
- L12: `prv_cache` `:  ` `, `
- L14: `(` `id` `: ` `) ` ` {`
- L15: `cached` `prv_cache` `.` `(` `key` `: ` `id` `)`
- L16: `cached` `fetchFrom` `(` `prv_pool` `, ` `id` `)`
- L17: `    }`
- L18: `}`
- L20: ` {`
- L21: `() `
- L22: `}`

### basic/12-data-and-processing.henosis

- L5: ` {`
- L6: `id` `:    `
- L7: `items` `: `
- L8: `total` `: `
- L9: `}`
- L11: `order` `(` `id` `: ` `, ` `items` `: [], ` `total` `: ` `)`
- L12: `copy` `order` `.` `()               `
- L13: `same` `order`
- L15: `(` `o` `: ` `) ` ` {`
- L16: `o` `.` `.` `(` `i` `i` `.` `i` `.` `)` `.` `()`
- L17: `}`
- L19: `LINE_LIMIT`
- L21: `(` `message` `: ` `) ` ` {               `
- L22: `print` `(` `message` `)`
- L23: `}`
- L26: `ops` `: ` ` [` `totalOf` `, ` `o` `o` `.` `]`
- L27: `first` `ops` `[` `](` `order` `)`
- L30: ` {`
- L31: `id` `: `
- L32: `prv_pool` `: `
- L33: `}`

### basic/13-numerics-and-decorators.henosis

- L5: `big` `:   `
- L6: `ratio` `: `
- L7: `money` `: `
- L9: `a` `: `
- L10: `b` `: ` `, `
- L13: `age` `:   `
- L14: `delta` `: `
- L15: `count` `: `
- L16: `raw` `:   ` `, ` `, `
- L19: ` {`
- L26: `}`
- L31: `print` `(` `)`

### basic/14-naming.henosis

- L13: `title` `: `
- L14: `count` `: `
- L15: `ratio` `: `
- L16: `ok` `:    `
- L17: `items` `: ` ` []`
- L28: `() `
- L29: `n1` `getName` `()              `
- L31: `() `
- L32: `n2` `()              `
- L35: ` {`
- L36: `prv_balance` `: `
- L37: `owner` `:       `
- L38: `}`
- L40: `MAX_RETRIES`
- L43: `user-count`
- L44: `x`
- L45: `subtracted` `x`
- L46: `named` `x-1`
- L50: `type2` `type`
- L51: `million`

### basic/15-modules.henosis

- L5: ` { ` `read` `, ` `write` `, ` `exists` ` } `
- L6: `http`
- L7: `json`
- L8: `user`
- L11: `() {`
- L12: `body` `http` `.` `(` `)` `()            `
- L13: `config` `json` `.` `(` `body` `)`
- L14: `write` `(` `, ` `body` `)`
- L15: `}`
- L18: `.` `.` `(` `, ` `)`

### basic/16-testing.henosis

- L5: ` {`
- L6: `add` `(` `, ` `) `
- L7: `}`
- L9: ` {`
- L10: ` { ` `(` `age` `: ` `) }`
- L11: `}`
- L13: ` [`
- L14: `    (` `items` `: [], ` `total` `: ` `),`
- L15: `    (` `items` `: [` `one` `], ` `total` `: ` `),`
- L16: `] {`
- L17: `order` `.`
- L18: `}`
- L20: ` {`
- L21: `((` `a` `: ` `, ` `b` `: ` `) ` `add` `(` `a` `, ` `b` `) ` `add` `(` `b` `, ` `a` `))`
- L22: `}`
- L24: ` {`
- L25: `render` `(` `report` `)`
- L26: `}`
- L29: ` {`
- L30: `.` `.` `(` `, ` `()) {`
- L31: `.` `(` `) `
- L32: `    }`
- L33: `}`

### basic/17-metaprogramming.henosis

- L6: `unless` `(` `condition` `: ` `, ` `body` `: ` `) ` ` {`
- L7: `condition` ` { ` `body` ` }`
- L8: `}`
- L10: `logCalls` `(` `fnDef` `: ` `) ` ` {`
- L11: `fnDef` `.` `(` `node` ` {`
- L12: `node` ` {`
- L13: `node` `.` `(` ` {`
- L14: `print` `(` `)`
- L15: `node`
- L16: `            })`
- L17: `        }`
- L18: `    })`
- L19: `}`
- L22: `() ` ` {`
- L23: `json` `.` `(` `build` `.` `(` `))`
- L24: `}`

### bench/heavy/00-noop.henosis

- L2: `x`

### bench/heavy/01-fib.henosis

- L2: `(` `n` `: ` `) ` ` {`
- L3: `n` `n` `fib` `(` `n` `) ` `fib` `(` `n` `)`
- L4: `}`
- L5: `print` `(` `fib` `(` `))`

### bench/heavy/02-loop.henosis

- L2: `total` `: `
- L3: `i` ` {`
- L4: `total` `total` `i`
- L5: `}`
- L6: `print` `(` `total` `)`

### bench/heavy/03-list.henosis

- L2: `xs` ` [ ` ` ]`
- L3: `i` ` {`
- L4: `xs` `[` `i` `] ` `i`
- L5: `}`
- L6: `print` `(` `xs` `.` `())`

### bench/light/00-noop.henosis

- L2: `x`

### bench/light/01-fib.henosis

- L2: `(` `n` `: ` `) ` ` {`
- L3: `n` `n` `fib` `(` `n` `) ` `fib` `(` `n` `)`
- L4: `}`
- L5: `print` `(` `fib` `(` `))`

### bench/light/02-loop.henosis

- L2: `total` `: `
- L3: `i` ` {`
- L4: `total` `total` `i`
- L5: `}`
- L6: `print` `(` `total` `)`

### bench/light/03-list.henosis

- L2: `xs` ` [ ` ` ]`
- L3: `i` ` {`
- L4: `xs` `[` `i` `] ` `i`
- L5: `}`
- L6: `print` `(` `xs` `.` `())`

### demos/01-prettier-loop.henosis

- L8: `x` `y` `x` ` {`
- L9: `write` `(` `)`
- L10: `write` `(` `y` `x` `)`
- L11: `}`
- L16: `x` `y` `x` ` {`
- L17: `write` `(` `, ` `y` `x` `)      `
- L18: `}`
- L28: `(` `arr` `: ` `) ` ` {`
- L29: `i` `arr` `.` `j` `(` `arr` `.` `i` `) {`
- L30: `swap` `(` `arr` `[` `j` `], ` `arr` `[` `j` `]) ` `arr` `[` `j` `] ` `arr` `[` `j` `]`
- L31: `    }`
- L32: `arr`
- L33: `}`
- L38: `(` `arr` `: ` `) ` ` {`
- L39: `i` `(` `arr` `.` `) ` `j` ` (` `i` `)` `arr` `.` ` {`
- L40: `(` `)` `minIndex` `i`
- L41: `minIndex` `j` `arr` `[` `j` `] ` `arr` `[` `minIndex` `]                `
- L42: `(` `)` `swap` `(` `arr` `[` `i` `], ` `arr` `[` `minIndex` `]) `
- L43: `    }`
- L44: `arr`
- L45: `}`
- L69: `data` ` [` `, ` `, ` `, ` `, ` `, ` `, ` `, ` `]`
- L70: `print` `(` `)`
- L71: `print` `(` `)`

### demos/02-some-candies.henosis

- L6: `arr` ` [` `, ` `, ` `, ` `, ` `, ` `, ` `, ` `, ` `]`
- L7: `sum` ` [ , , ]`
- L10: `i` `, ` `x` `arr` ` {`
- L11: `sum` `[` `i` `] ` `x`
- L12: `}`
- L14: `print` `(` `sum` `)                              `

### modules/demo/math.henosis

- L2: `demo` `.`
- L4: `(` `a` `: ` `, ` `b` `: ` `) ` `a` `b`
- L6: `(` `n` `: ` `) ` `n` `n`

### modules/main.henosis

- L2: `demo` `.`
- L4: `demo` `.` `math` `show` `add` `, ` `square`
- L6: `print` `(` `add` `(` `, ` `))`
- L7: `print` `(` `square` `(` `))`

### network/19-net.henosis

- L4: `base` `.` `(` `) `
- L6: `path`
- L7: `.` `(` `, {}) {`
- L8: `(` `response` `) ` ` {`
- L9: `print` `(` `response` `.` `)`
- L10: `print` `(` `response` `.` `())`
- L11: `print` `(` `response` `.` `.` `(` `))`
- L12: `    }`
- L13: `(` `e` `) ` `print` `(` `)`
- L14: `}`
- L16: `payload`
- L17: `.` `(` `, {}, ` `payload` `) {`
- L18: `(` `response` `) ` `print` `(` `response` `.` `.` `(` `))`
- L19: `(` `e` `) ` `print` `(` `)`
- L20: `}`
- L22: `print` `(` `.` `(` `))`

### runnable/01-hello.henosis

- L3: `print` `(` `)`

### runnable/02-fib.henosis

- L3: `(` `n` `: ` `) ` ` {`
- L4: `n` ` {`
- L5: `n`
- L6: `    } ` ` {`
- L7: `fib` `(` `n` `) ` `fib` `(` `n` `)`
- L8: `    }`
- L9: `}`
- L11: `print` `(` `fib` `(` `))`

### runnable/03-sum.henosis

- L3: `total` `: `
- L4: `n` ` {`
- L5: `total` `n`
- L6: `}`
- L7: `print` `(` `total` `)`

### runnable/04-countdown.henosis

- L3: `n`
- L4: `n` ` {`
- L5: `print` `(` `n` `)`
- L6: `n`
- L7: `}`
- L8: `print` `(` `)`

### runnable/05-enumerate.henosis

- L3: `xs` ` [` `, ` `, ` `]`
- L4: `i` `, ` `x` `xs` ` {`
- L5: `print` `(` `)`
- L6: `}`

### runnable/06-collections.henosis

- L3: `xs` ` [` `, ` `, ` `]`
- L4: `print` `(` `xs` `.` `()` `.` `(` `))`
- L5: `print` `(` `xs` `.` `())`
- L6: `print` `(` `.` `(.` `))`
- L7: `print` `(` `.` `(` `)` `.` `(` `))`

### runnable/07-records.henosis

- L3: ` {`
- L4: `x` `: `
- L5: `y` `: `
- L6: `}`
- L8: `p` `(` `x` `: ` `, ` `y` `: ` `)`
- L9: `print` `(` `p` `)`
- L10: `print` `(` `p` `.` `p` `.` `)`

### runnable/08-switch.henosis

- L3: ` | ` ` | `
- L5: `(` `action` `: ` `) ` ` {`
- L6: `action` ` {`
- L10: `    }`
- L11: `}`
- L13: `print` `(` `describe` `(` `))`
- L14: `print` `(` `describe` `(` `))`
- L15: `print` `(` `describe` `(` `))`

### runnable/09-lambdas.henosis

- L3: `xs` ` [` `, ` `, ` `, ` `]`
- L5: `doubled` `xs` `.` `(` `x` `x` `)`
- L6: `print` `(` `doubled` `)`
- L8: `evens` `xs` `.` `(` `x` `x` `)`
- L9: `print` `(` `evens` `)`
- L11: `total` `xs` `.` `(` `, (` `acc` `, ` `x` `) ` `acc` `x` `)`
- L12: `print` `(` `total` `)`
- L14: `add` ` (` `a` `: ` `, ` `b` `: ` `) ` ` { ` `a` `b` ` }`
- L15: `print` `(` `add` `(` `, ` `))`

### runnable/10-classes.henosis

- L3: `(` `radius` `: ` `) {`
- L4: `() ` `radius` `radius`
- L5: `(` `factor` `: ` `) ` `radius` `factor`
- L6: `}`
- L8: `c` `(` `radius` `: ` `)`
- L9: `print` `(` `c` `.` `())`
- L10: `print` `(` `c` `.` `(` `))`

### runnable/11-result.henosis

- L3: `(` `raw` `: ` `) ` `, ` ` {`
- L4: `raw` ` {`
- L5: `(` `)`
- L6: `    } ` ` {`
- L7: `(` `)`
- L8: `    }`
- L9: `}`
- L11: `(` `raw` `: ` `) ` `, ` ` {`
- L12: `value` `parseNumber` `(` `raw` `)`
- L13: `(` `value` `)`
- L14: `}`
- L16: `print` `(` `doubled` `(` `))`
- L17: `print` `(` `doubled` `(` `))`
- L19: `doubled` `(` `) {`
- L20: `(` `v` `) ` `print` `(` `)`
- L21: `(` `e` `) ` `print` `(` `)`
- L22: `}`

### runnable/12-interfaces.henosis

- L3: ` {`
- L4: `() `
- L5: `() `
- L6: `}`
- L8: `(` `radius` `: ` `) ` ` {`
- L9: `() ` `radius` `radius`
- L10: `}`
- L12: ` {`
- L13: `name` `: `
- L14: `}`
- L16: ` {`
- L17: `() `
- L18: `}`
- L20: `c` `(` `radius` `: ` `)`
- L21: `print` `(` `c` `.` `())`
- L22: `print` `(` `c` `.` `())`
- L23: `u` `(` `name` `: ` `)`
- L24: `print` `(` `u` `.` `())`

### runnable/13-tests.henosis

- L3: `(` `a` `: ` `, ` `b` `: ` `) ` `a` `b`
- L5: ` {`
- L6: `add` `(` `, ` `) `
- L7: `add` `(` `, ` `) `
- L8: `}`
- L10: ` {`
- L11: `word`
- L12: `word` `.` `(.` `) `
- L13: `word` `.` `(.` `) `
- L14: `}`

### runnable/14-maps.henosis

- L3: `scores` ` {`
- L4: `: `
- L5: `: `
- L6: `}`
- L8: `print` `(` `scores` `.` `)`
- L9: `print` `(` `scores` `.` `()` `.` `())`
- L10: `print` `(` `scores` `.` `(` `))`
- L11: `print` `(` `scores` `.` `(` `) ` `)`

### runnable/15-stdlib.henosis

- L3: `.` `(` `) {`
- L4: `(` `v` `) ` `print` `(` `)`
- L5: `(` `e` `) ` `print` `(` `)`
- L6: `}`
- L8: `print` `(` `.` `(` `) ` `)`
- L9: `print` `(` `.` `(` `))`
- L10: `print` `(` `.` `(` `))`
- L11: `print` `(` `.` `(` `, ` `))`

### runnable/16-regex-json.henosis

- L4: `.` `(` `) {`
- L5: `(` `re` `) ` ` {`
- L6: `print` `(` `re` `.` `(` `))`
- L7: `print` `(` `re` `.` `(` `))`
- L8: `print` `(` `re` `.` `(` `, ` `))`
- L9: `    }`
- L10: `(` `e` `) ` `print` `(` `)`
- L11: `}`
- L13: `wire`
- L14: `.` `(` `wire` `) {`
- L15: `(` `doc` `) ` `print` `(` `.` `(` `doc` `))`
- L16: `(` `e` `) ` `print` `(` `)`
- L17: `}`

### runnable/17-time.henosis

- L3: `stamp` `.` `(` `)`
- L4: `stamp` ` {`
- L5: `(` `t` `) ` ` {`
- L6: `print` `(` `t` `.` `())`
- L7: `print` `(` `t` `.` `())`
- L8: `print` `(` `t` `.` `())`
- L9: `print` `(` `t` `.` `())`
- L10: `later` `t` `.` `(` `.` `(` `, ` `))`
- L11: `print` `(` `later` `.` `())`
- L12: `gap` `t` `.` `(` `later` `)`
- L13: `print` `(` `gap` `.` `())`
- L14: `    }`
- L15: `(` `e` `) ` `print` `(` `)`
- L16: `}`

### runnable/18-fs.henosis

- L3: `dir`
- L4: `.` `(` `dir` `) {`
- L5: `(` `) ` `print` `(` `)`
- L6: `(` `e` `) ` `print` `(` `)`
- L7: `}`
- L9: `file` `.` `(` `dir` `, ` `)`
- L10: `.` `(` `file` `, ` `) {`
- L11: `(` `) ` `print` `(` `)`
- L12: `(` `e` `) ` `print` `(` `)`
- L13: `}`
- L15: `.` `(` `file` `) {`
- L16: `(` `text` `) ` `print` `(` `)`
- L17: `(` `e` `) ` `print` `(` `)`
- L18: `}`
- L20: `print` `(` `.` `(` `file` `))`
- L22: `.` `(` `dir` `) {`
- L23: `(` `names` `) ` `print` `(` `names` `)`
- L24: `(` `e` `) ` `print` `(` `)`
- L25: `}`
- L27: `print` `(` `.` `(` `file` `))`
- L28: `print` `(` `.` `(` `file` `))`
- L29: `print` `(` `.` `())`
- L30: `print` `(` `.` `(` `) ` `)`
- L32: `.` `(` `file` `) {`
- L33: `(` `) ` `print` `(` `)`
- L34: `(` `e` `) ` `print` `(` `)`
- L35: `}`

### runnable/19-raw-strings.henosis

- L3: `json` `r` `#` `#`
- L4: `print` `(` `json` `)`
- L5: `print` `(` `.` `(` `json` `))`
- L7: `pattern` `r`
- L8: `.` `(` `pattern` `) {`
- L9: `(` `re` `) ` `print` `(` `re` `.` `(` `))`
- L10: `(` `e` `) ` `print` `(` `)`
- L11: `}`
- L13: `braces` `r`
- L14: `print` `(` `braces` `)`

### runnable/20-log.henosis

- L4: `.` `(` `)`
- L5: `.` `(` `)`
- L6: `.` `(` `)`
- L7: `.` `(` `, {` `: ` `})`
- L8: `.` `(` `, {` `: ` `})`
- L9: `print` `(` `.` `())`

### runnable/21-iter.henosis

- L3: `xs` ` [` `, ` `, ` `, ` `, ` `, ` `]`
- L5: `squares` `xs` `.` `()` `.` `(` `x` `x` `x` `)` `.` `(` `x` `x` `)` `.` `(` `)` `.` `(.` `)`
- L6: `print` `(` `squares` `)`
- L8: `print` `(` `.` `(` `)` `.` `(` `)` `.` `(.` `))`
- L9: `print` `(` `xs` `.` `()` `.` `(` `)` `.` `(.` `))`
- L11: `block` `xs` `.` `()` `.` `(` `) {`
- L12: `print` `(` `block` `)`
- L13: `}`

### runnable/22-property.henosis

- L3: `(` `a` `: ` `, ` `b` `: ` `) ` `a` `b`
- L5: ` {`
- L6: `((` `a` `: ` `, ` `b` `: ` `) ` `add` `(` `a` `, ` `b` `) ` `add` `(` `b` `, ` `a` `))`
- L7: `}`
- L9: ` {`
- L10: `add` `(` `, ` `) `
- L11: `}`
- L13: ` {`
- L14: `print` `(` `)`
- L15: `}`

### runnable/23-fill.henosis

- L3: `n`
- L4: `xs` ` [ ` `n` ` ]`
- L5: `i` `n` ` {`
- L6: `xs` `[` `i` `] ` `i` `i`
- L7: `}`
- L8: `print` `(` `xs` `)`
- L9: `print` `(` `xs` `.` `)`
- L10: `print` `(` `) ` `xs` `[` `] `

### runnable/24-alias.henosis

- L3: `r` ` [` `, ` `, ` `]`
- L4: `alias` `r`
- L5: `alias` `[` `] `
- L6: `print` `(` `r` `)`
- L7: `print` `(` `alias` `)`
- L9: `copy` `r` `.` `()`
- L10: `copy` `[` `] `
- L11: `print` `(` `r` `)`
- L12: `print` `(` `copy` `)`

### runnable/25-slist.henosis

- L3: `.` `(` `)`
- L4: `print` `(` `)`
- L5: `print` `(` `.` `())`
- L6: `print` `(` `.` `()` `.` `(` `))`
- L7: `print` `(` `.` `)`
- L9: `copy` `.` `()`
- L10: `print` `(` `copy` `)`

### runnable/26-maps-null.henosis

- L3: `m` ` {`
- L4: `: `
- L5: `: `
- L6: `}`
- L7: `print` `(` `m` `.` `)`
- L8: `print` `(` `m` `.` `()` `.` `())`
- L9: `print` `(` `m` `.` `(` `) ` `)`
- L10: `print` `(` `m` `.` `(` `) ` `)`
- L11: `print` `(` `m` `.` `(` `) ` `)`
- L12: `print` `(` `m` `.` `(` `) ` `)`

### runnable/27-metaprogramming.henosis

- L3: `snippet` ` { ` `a` `b` ` }`
- L4: `print` `(` `snippet` `)`
- L6: `table` ` { ` ` }`
- L7: `print` `(` `table` `)`
- L9: `runs`
- L10: `i` ` {`
- L11: `v` ` { ` `runs` `runs` ` }`
- L12: `print` `(` `v` `)`
- L13: `}`
- L14: `print` `(` `runs` `)`

### runnable/28-macros.henosis

- L3: `twice` `(` `expr` `) {`
- L4: `expr` `expr`
- L5: `}`
- L6: `print` `(` `)`
- L9: `withLocal` `(` `expr` `) {`
- L10: `tmp`
- L11: `expr` `expr` `tmp`
- L12: `}`
- L13: `tmp`
- L14: `print` `(` `)`
- L17: `twiceCall` `(` `c` `) {`
- L18: `c` `c`
- L19: `}`
- L20: `calls`
- L21: `() ` ` {`
- L22: `calls` `calls`
- L23: `calls`
- L24: `}`
- L25: `print` `(` `)`
- L26: `print` `(` `calls` `)`

### runnable/29-cells.henosis

- L3: `i` `(` `)`
- L4: `print` `(` `i` `.` `(.` `))`
- L5: `print` `(` `i` `.` `)`
- L6: `print` `(` `i` `.` `(.` `))`
- L7: `print` `(` `i` `.` `(.` `, ` `))`
- L8: `print` `(` `i` `.` `)`
- L9: `i` `.` `(` `)`
- L10: `print` `(` `i` `.` `)`

### runnable/30-overloads.henosis

- L3: `(` `value` `: ` `) ` ` {`
- L4: `value`
- L5: `}`
- L7: `(` `value` `: ` `) ` ` {`
- L8: `value`
- L9: `}`
- L11: `(` `a` `: ` `, ` `b` `: ` `) ` ` {`
- L12: `a` `b`
- L13: `}`
- L15: `print` `(` `show` `(` `))`
- L16: `print` `(` `show` `(` `))`
- L17: `print` `(` `show` `(` `, ` `))`
- L19: `n` `: `
- L20: `print` `(` `show` `(` `n` `))`
- L22: `label` `: `
- L23: `print` `(` `show` `(` `label` `))`
- L25: `print` `(` `show` `(` `show` `(` `)) ` `show` `(` `, ` `))`

### scenarios/01-web-api.henosis

- L6: ` { ` `, ` `, ` `, ` `, ` `middleware` ` } `
- L7: `json`
- L8: `db`
- L9: `log`
- L11: `SELECT_ALL`
- L12: `SELECT_ONE`
- L13: `INSERT_ONE`
- L14: `MARK_DONE`
- L16: ` {`
- L17: `id` `:             `
- L18: `title` `:          `
- L19: `createdAt` `:      ` `.` `()`
- L20: `done` `:           `
- L21: `completionTime` `: `
- L22: `}`
- L24: `(` `detail` `: ` `) ` ` {`
- L25: `() ` `detail`
- L26: `}`
- L28: `(` `row` `: ` `db` `.` `) ` ` {`
- L29: `(`
- L30: `id` `:             ` `row` `.` `(` `),`
- L31: `title` `:          ` `row` `.` `(` `),`
- L32: `createdAt` `:      ` `row` `.` `(` `),`
- L33: `done` `:           ` `row` `.` `(` `),`
- L34: `completionTime` `: ` `row` `.` `(` `),`
- L35: `    )`
- L36: `}`
- L38: ` {`
- L39: `prv_conn` `: ` `db` `.`
- L41: `() ` `, ` ` {`
- L42: `prv_conn` `.` `(` `SELECT_ALL` `)`
- L43: `.` `(` `todoFrom` `)`
- L44: `.` `(.` `)`
- L45: `    }`
- L47: `(` `id` `: ` `) ` `, ` ` {`
- L48: `prv_conn` `.` `(` `SELECT_ONE` `, ` `id` `)`
- L49: `.` `(` `todoFrom` `)`
- L50: `.` `(` `(` `))`
- L51: `    }`
- L53: `(` `title` `: ` `) ` `, ` ` {`
- L54: `validateTitle` `(` `title` `)`
- L55: `now` `.` `()`
- L56: `id` `prv_conn` `.` `(` `INSERT_ONE` `, ` `title` `, ` `now` `)`
- L57: `(` `(` `id` `: ` `id` `, ` `title` `: ` `title` `, ` `createdAt` `: ` `now` `, ` `done` `: ` `))`
- L58: `    }`
- L60: `(` `id` `: ` `) ` `, ` ` {`
- L61: `prv_conn` `.` `(` `MARK_DONE` `, ` `.` `(), ` `id` `)`
- L62: `findById` `(` `id` `)`
- L63: `    }`
- L64: `}`
- L66: `(` `title` `: ` `) ` `, ` ` {`
- L67: `title` `.` `(.` `) {`
- L68: `(` `(` `))`
- L69: `(` `)`
- L70: `(` `(` `))`
- L71: `    }`
- L72: `}`
- L74: `(` `req` `: ` `) ` `, ` ` {`
- L75: `(` `.` `(` `store` `.` `()` `))`
- L76: `}`
- L78: `(` `req` `: ` `) ` `, ` ` {`
- L79: `body` `json` `.` `(` `req` `.` `())`
- L80: `(` `.` `(` `store` `.` `(` `body` `.` `)` `, ` `status` `: ` `))`
- L81: `}`
- L83: `(` `req` `: ` `) ` `, ` ` {`
- L84: `(` `.` `(` `store` `.` `(` `req` `.` `(` `)` `)` `))`
- L85: `}`
- L87: `store` `(` `prv_conn` `: ` `db` `.` `(` `environment` `.` `(` `) ` `))`
- L89: `() {`
- L90: `(`
- L91: `()`
- L92: `.` `(` `, ` `listTodos` `)`
- L93: `.` `(` `, ` `createTodo` `)`
- L94: `.` `(` `, ` `checkTodo` `),`
- L95: `    )`
- L96: `.` `(` `middleware` `.` `(` `level` `: .` `))`
- L97: `.` `(` `middleware` `.` `(` `origins` `: [` `]))`
- L98: `.` `(` `port` `: ` `environment` `.` `(` `) ` `)`
- L99: `}`
- L101: ` {`
- L102: `result` `store` `.` `(` `)`
- L103: `result` ` {`
- L104: `(` `) `
- L105: `(` `) `
- L106: `    }`
- L107: `}`
- L109: ` {`
- L110: `created` `store` `.` `(` `)`
- L111: `store` `.` `(` `created` `.` `)`
- L112: `}`
- L114: ` {`
- L115: `created` `store` `.` `(` `)`
- L116: `checked` `store` `.` `(` `created` `.` `)`
- L117: `checked` `.` `checked` `.`
- L118: `}`

### scenarios/02-cli-tool.henosis

- L6: ` { ` ` } `
- L7: ` { ` `readText` `, ` `listFiles` ` } `
- L8: `regex`
- L10: `APP_NAME`
- L12: `MAX_PRINT`
- L14: ` {`
- L15: `pattern` `: `
- L16: `target` `:  `
- L17: `dryRun` `:  `
- L18: `verbose` `: `
- L19: `}`
- L21: `cli` `(` `name` `: ` `APP_NAME` `, ` `version` `: ` `)`
- L22: `.` `(` `, ` `help` `: ` `)`
- L23: `.` `(` `, ` `default` `: ` `)`
- L24: `.` `(` `, ` `short` `: ` `, ` `help` `: ` `)`
- L25: `.` `(` `, ` `short` `: ` `, ` `help` `: ` `)`
- L27: `(` `opts` `: ` `) ` `, ` ` {`
- L28: `hits` `: ` ` []`
- L29: `file` `listFiles` `(` `opts` `.` `)` ` {`
- L30: `lines` `readText` `(` `file` `)` `(` `)`
- L31: ` (` `index` `, ` `line` `) ` `lines` `.` `() {`
- L32: `hits` `.` `(` `) ` `regex` `.` `(` `opts` `.` `, ` `line` `)`
- L33: `        }`
- L34: `    }`
- L35: `(` `hits` `)`
- L36: `}`
- L38: `(` `opts` `: ` `) ` ` {`
- L39: `collect` `(` `opts` `) {`
- L40: `(` `hits` `) ` ` {`
- L41: `hits` `.` `(` `MAX_PRINT` `)` `.` `(` `hit` `print` `(` `hit` `)) ` `opts` `.`
- L42: `print` `(` `) ` `opts` `.`
- L43: `hits` `.` `() `
- L44: `        }`
- L45: `(` `e` `) ` ` {`
- L46: `print` `(` `)`
- L48: `        }`
- L49: `    }`
- L50: `}`
- L52: `() ` ` {`
- L53: `cli` `.` `(` `args` `: ` `environment` `.` `) {`
- L54: `(` `opts` `) ` `run` `(` `opts` `)`
- L55: `(` `e` `) ` ` {`
- L56: `print` `(` `)`
- L57: `print` `(` `cli` `.` `())`
- L59: `        }`
- L60: `    }`
- L61: `}`
- L63: ` {`
- L64: `opts` `(` `pattern` `: ` `, ` `target` `: ` `, ` `dryRun` `: ` `, ` `verbose` `: ` `)`
- L65: `hits` `collect` `(` `opts` `)`
- L66: `hits` `.`
- L67: `}`

### scenarios/03-little-game.henosis

- L6: `random`
- L7: `term`
- L10: ` | ` ` | ` ` | `
- L12: ` {`
- L13: `name` `:    `
- L14: `hp` `:      `
- L15: `potions` `: `
- L16: `}`
- L18: `(` `input` `: ` `) ` ` {`
- L19: `input` `.` `()` `.` `(.` `) {`
- L20: `, `
- L21: `, `
- L22: `, `
- L23: `, `
- L25: `    }`
- L26: `}`
- L28: `() {`
- L29: `hero` `(` `name` `: ` `, ` `hp` `: ` `, ` `potions` `: ` `)`
- L30: `heroHp` `hero` `.`
- L31: `potions` `hero` `.`
- L32: `enemyHp`
- L33: `round`
- L34: `defending`
- L36: `heroHp` `enemyHp` ` {`
- L37: `round`
- L38: `defending`
- L39: `print` `(` `)`
- L41: `action` `parseAction` `(` `term` `.` `(` `prompt` `: ` `)) `
- L43: `action` ` {`
- L44: ` {`
- L45: `damage` `random` `.` `(` `)`
- L46: `enemyHp` `damage`
- L47: `print` `(` `)`
- L48: `            }`
- L49: ` {`
- L50: `defending`
- L51: `print` `(` `)`
- L52: `            }`
- L53: ` {`
- L54: `potions` ` {`
- L55: `potions`
- L56: `heroHp`
- L57: `print` `(` `)`
- L58: `                } ` ` {`
- L59: `print` `(` `)`
- L60: `                }`
- L61: `            }`
- L62: ` {`
- L63: `print` `(` `)`
- L65: `            }`
- L66: `        }`
- L68: `enemyHp` ` {`
- L69: `damage` `random` `.` `(` `) ` ` (` `defending` `)`
- L70: `heroHp` `damage`
- L71: `print` `(` `)`
- L72: `        }`
- L73: `    }`
- L75: ` (` `heroHp` `, ` `enemyHp` `) {`
- L76: `        (` `, ` `) ` `print` `(` `)`
- L77: `        (` `, ` `) ` `print` `(` `)`
- L78: `        (` `, ` `) ` `print` `(` `)`
- L79: `        (` `, ` `) ` `print` `(` `)`
- L80: `    }`
- L81: `}`

### scenarios/algorithms/01-unite.henosis

- L1: `prv_n`
- L2: `parent` ` [ ` `prv_n` ` ]`
- L4: `(` `n` `: ` `) ` ` {`
- L5: `i` `n`
- L6: `parent` `[` `i` `] ` `i`
- L7: `}`
- L9: `(` `x` `: ` `) ` ` {`
- L10: `parent` `[` `x` `] ` `x` `x` `parent` `[` `x` `] ` `find` `(` `parent` `[` `x` `])`
- L11: `}`
- L13: `(` `x` `: ` `, ` `y` `: ` `) ` ` {`
- L14: `rootX` `find` `(` `x` `)`
- L15: `rootY` `find` `(` `y` `)`
- L16: `parent` `[` `rootX` `] ` `rootY` `rootX` `rootY`
- L17: `}`
- L19: `() {`
- L20: `init` `(` `)`
- L22: `unite` `(` `, ` `)`
- L23: `unite` `(` `, ` `)`
- L24: `unite` `(` `, ` `)`
- L26: `print` `(` `) ` `find` `(` `) ` `find` `(` `)`
- L27: `}`

### scenarios/algorithms/02-primes.henosis

- L3: `prv_capacity`
- L4: `prv_n`
- L6: `primes` ` [ ` `prv_capacity` ` ]`
- L7: `count`
- L8: `is-composite` ` [ ` `prv_capacity` ` ] `
- L10: `(` `n` `: ` `) ` ` {`
- L11: `i` `n` ` {`
- L12: `primes` `[` `count` `] ` `i` `count` `is-composite` `[` `i` `]`
- L13: `j` `primes` `[` `j` `] ` `i` `n` ` {`
- L14: `is-composite` `[` `primes` `[` `j` `] ` `i` `] `
- L15: `i` `primes` `[` `j` `] `
- L16: `j`
- L17: `        }`
- L18: `    }`
- L19: `primes`
- L20: `}`
- L22: `() {`
- L23: `print` `(` `get-primes` `(` `prv_n` `)` `.` `(` `count` `))`
- L24: `}`

## 5. 设计表 45 个 scope 的覆盖

「语料命中」= 该 scope 在示例语料里实际出现过；「断言覆盖」= 断言表里有条目钉住它。

| # | scope | 说明 | 语料命中 | 断言覆盖 |
|---|---|---|---|---|
| 1 | `storage.type.henosis` | 绑定声明 let/var/const | 是 | 是 |
| 2 | `storage.type.function.henosis` | 函数声明关键字 | 是 | 是 |
| 3 | `entity.name.function.henosis` | 函数名 | 是 | 是 |
| 4 | `storage.type.class.henosis` | 类型声明 class/record/interface/view/type/decoration-set | 是 | 是 |
| 5 | `storage.type.meta.henosis` | 元编程 macro/comptime/quote | 是 | 是 |
| 6 | `storage.modifier.henosis` | 修饰词 implements/extends/extend/override | 是 | 是 |
| 7 | `keyword.control.henosis` | 控制流与多词关键字 | 是 | 是 |
| 8 | `keyword.other.test.henosis` | 测试 test/snapshot/assert/property | 是 | 是 |
| 9 | `keyword.control.import.henosis` | 模块导入 import/from/as | 是 | 是 |
| 10 | `keyword.other.contextual.henosis` | 上下文关键字 with/parts | 是 | 是 |
| 11 | `keyword.operator.word.henosis` | 词运算符 and/or/not/mod/is | 是 | 是 |
| 12 | `constant.language.boolean.henosis` | 布尔字面量 | 是 | 是 |
| 13 | `constant.language.null.henosis` | null | 是 | 是 |
| 14 | `support.type.primitive.henosis` | 基础类型简写 | 是 | 是 |
| 15 | `support.type.henosis` | 内建类型全名 | 是 | 是 |
| 16 | `entity.name.type.henosis` | 用户类型（PascalCase） | 是 | 是 |
| 17 | `constant.numeric.henosis` | 数字 | 是 | 是 |
| 18 | `constant.numeric.hex.henosis` | 十六进制 | 是 | 是 |
| 19 | `keyword.other.unit.henosis` | 数字单位后缀 | 是 | 是 |
| 20 | `string.quoted.double.henosis` | 双引号字符串 | 是 | 是 |
| 21 | `string.quoted.triple.henosis` | 三引号多行字符串 | 是 | 是 |
| 22 | `meta.interpolation.henosis` | 字符串插值 | 是 | 是 |
| 23 | `constant.character.escape.henosis` | 字符串转义 | 是 | 是 |
| 24 | `string.unquoted.backtick.henosis` | 反引号词法逃逸 | 是 | 是 |
| 25 | `comment.line.double-slash.henosis` | 行注释 | 是 | 是 |
| 26 | `punctuation.definition.comment.henosis` | 注释定界符 | 是 | 是 |
| 27 | `keyword.other.header-tag.henosis` | 文件头注释标记 intent:/shows:/open:/compare: | 是 | 是 |
| 28 | `comment.block.henosis` | 块注释 | — | 是 |
| 29 | `keyword.operator.henosis` | 运算符 | 是 | 是 |
| 30 | `keyword.operator.null-coalescing.henosis` | ?? 空值合并 | 是 | 是 |
| 31 | `keyword.operator.null-conditional.henosis` | ?. 可选链 | 是 | 是 |
| 32 | `variable.other.enummember.henosis` | 前导点隐式成员 | 是 | 是 |
| 33 | `variable.other.member.henosis` | 普通成员 | 是 | 是 |
| 34 | `entity.name.tag.decorator.henosis` | 修饰器名 | 是 | 是 |
| 35 | `keyword.control.marker.loop.henosis` | for(i) 标记 | 是 | 是 |
| 36 | `variable.parameter.loop.henosis` | 标记里的循环变量 | 是 | 是 |
| 37 | `entity.name.namespace.henosis` | 模块路径 | 是 | 是 |
| 38 | `storage.modifier.annotation.henosis` | @ 注解 | 是 | 是 |
| 39 | `variable.language.henosis` | this/super | 是 | 是 |
| 40 | `variable.language.wildcard.henosis` | _ 通配 | 是 | 是 |
| 41 | `support.variable.henosis` | builtIn | 是 | 是 |
| 42 | `meta.macro-call.henosis` | 宏调用 $$…$$ 整段 | 是 | 是 |
| 43 | `punctuation.definition.macro.begin.henosis` | $$ 开始定界符 | 是 | 是 |
| 44 | `punctuation.definition.macro.end.henosis` | $$ 结束定界符 | 是 | 是 |
| 45 | `entity.name.function.macro.henosis` | 宏名 | 是 | 是 |

`comment.block.henosis` 属于设计表里就注明「corpus 未使用」的一项：块注释没有示例样本，
但 grammar 里保留了规则，词法器也支持（lexer.rs），不因缺样本判失败。


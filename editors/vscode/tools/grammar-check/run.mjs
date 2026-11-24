#!/usr/bin/env node
/**
 * Henosis TextMate 语法离线校验器
 * =====================================================================
 * 不需要 VS Code、不需要 GUI：用 vscode-oniguruma 的 wasm 引擎 +
 * vscode-textmate 的 Registry 在 Node 里直接加载 syntaxes/henosis.tmLanguage.json。
 *
 * 做四件事：
 *   1. 语法文件结构自检（scopeName / fileTypes / include 顺序 / Oniguruma 兼容性）；
 *   2. 对 examples/ 下全部 .henosis 逐行 tokenize（ruleStack 跨行传递，多行字符串才算得对）；
 *   3. 跑下面的断言表：片段 → 期望 scope，逐条 PASS/FAIL；
 *   4. 生成 report.md：每个示例的 token 概况 + 未命中任何 scope 的 token 清单。
 *
 * 判定口径：
 *   - token 的 scope 链去掉根 source.henosis 之后，只要有一层等于期望 scope，
 *     或以「期望 scope + .」开头，就算命中；
 *   - 「无 scope」（中性兜底）指除根 scope 外一层都没有；
 *   - 片段按 token 原文精确匹配，nth 指定第几次出现（0 基）。
 *
 * 用法：node tools/grammar-check/run.mjs
 * 环境变量：HENOSIS_EXAMPLES=<目录> 覆盖语料目录（默认 <仓库根>/examples）。
 */

import { readFileSync, writeFileSync, readdirSync, existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const vsctm = require('vscode-textmate');
const oniguruma = require('vscode-oniguruma');

const HERE = path.dirname(fileURLToPath(import.meta.url));
const EXT_ROOT = path.resolve(HERE, '..', '..');
const GRAMMAR_PATH = path.join(EXT_ROOT, 'syntaxes', 'henosis.tmLanguage.json');
const EXAMPLES_DIR = process.env.HENOSIS_EXAMPLES
  ? path.resolve(process.env.HENOSIS_EXAMPLES)
  : path.resolve(EXT_ROOT, '..', '..', 'examples');
const REPORT_PATH = path.join(HERE, 'report.md');
// 报告与终端输出只用仓库相对路径，避免把本机绝对路径写进版本库。
const REPO_ROOT = path.resolve(EXT_ROOT, '..', '..');
const examplesDisplay = path.relative(REPO_ROOT, EXAMPLES_DIR).split(path.sep).join('/') || '.';
const SCOPE_NAME = 'source.henosis';

// ---------------------------------------------------------------------------
// 断言表（片段 → 期望 scope）
// 每条断言在「示例文件里的一行」或「内联片段」上做：
//   probes    = 期望命中（token 原文精确匹配；seq 表示连续 token 序列）；
//   absent    = 该行不允许出现的 scope；
//   allScoped = 整行每个 token 都必须带这个 scope（用来钉住多行字符串）。
// ---------------------------------------------------------------------------
const ASSERTIONS = [
  // ——— 数字：分隔符 / 小数 / 指数 / 十六进制 / 单位后缀 ———
  {
    desc: '整数分隔符 1_000_000 → constant.numeric',
    file: 'basic/02-arithmetic.henosis',
    find: 'let h',
    probes: [
      { text: 'let', scope: 'storage.type.henosis' },
      { text: '1_000_000', scope: 'constant.numeric.henosis' },
    ],
  },
  {
    desc: '小数 1.5 → constant.numeric',
    file: 'basic/02-arithmetic.henosis',
    find: 'let b: Number',
    probes: [{ text: '1.5', scope: 'constant.numeric.henosis' }],
  },
  {
    // 语料里没有指数写法，用内联片段；指数里的 - 必须算进数字而不是运算符
    desc: '指数 1e-5 → constant.numeric（整段），不得拆出运算符',
    code: 'let tiny = 1e-5',
    probes: [{ text: '1e-5', scope: 'constant.numeric.henosis' }],
  },
  {
    desc: '十六进制 0xFFFF_FFFF → constant.numeric.hex',
    file: 'basic/13-numerics-and-decorators.henosis',
    find: '0xFFFF_FFFF',
    probes: [{ text: '0xFFFF_FFFF', scope: 'constant.numeric.hex.henosis' }],
  },
  {
    // lexer.rs 把单位后缀并进 Number；这里要求切成 32 + b 两个 token
    desc: '单位后缀 32b 拆成 32(numeric) + b(keyword.other.unit)',
    file: 'basic/13-numerics-and-decorators.henosis',
    find: 'let b: int with 32b',
    probes: [
      {
        seq: [
          { text: '32', scope: 'constant.numeric.henosis' },
          { text: 'b', scope: 'keyword.other.unit.henosis' },
        ],
      },
      { text: '4_294_967_295', scope: 'constant.numeric.henosis' },
    ],
  },
  {
    // 数字的小数点必须写成 \.[0-9]，否则 1...9 会被吃成 1. + .. + 9
    desc: '范围 1...9 必须是 1 + ... + 9（不得是 1. + .. + 9）',
    file: 'demos/01-prettier-loop.henosis',
    find: 'for x in 1...9 for y in 1...x',
    probes: [
      {
        seq: [
          { text: '1', scope: 'constant.numeric.henosis' },
          { text: '...', scope: 'keyword.operator.henosis' },
          { text: '9', scope: 'constant.numeric.henosis' },
        ],
      },
    ],
  },
  {
    desc: '范围 1...10 必须是 1 + ... + 10',
    file: 'basic/03-bindings.henosis',
    find: 'for n in 1...10',
    probes: [
      {
        seq: [
          { text: '1', scope: 'constant.numeric.henosis' },
          { text: '...', scope: 'keyword.operator.henosis' },
          { text: '10', scope: 'constant.numeric.henosis' },
        ],
      },
    ],
  },

  // ——— 标识符 vs 运算符：x-1 与 x - 1 ———
  {
    desc: '减法 x - 1：- 是 keyword.operator',
    file: 'basic/14-naming.henosis',
    find: 'let subtracted',
    probes: [
      { text: '-', scope: 'keyword.operator.henosis' },
      { text: '1', scope: 'constant.numeric.henosis' },
    ],
  },
  {
    // kebab 名字把连字符和数字都算进标识符（lexer.rs），不得拆出 number
    desc: 'x-1 整体是单个无 scope 标识符，行内不得出现 numeric',
    file: 'basic/14-naming.henosis',
    find: 'let named',
    probes: [{ text: 'x-1', unscoped: true }],
    absent: [{ scope: 'constant.numeric.henosis' }],
  },
  {
    desc: 'let type2 = type：type2 与第二个 type 都不得命中类型声明关键字',
    file: 'basic/14-naming.henosis',
    find: 'let type2',
    probes: [
      { text: 'type2', unscoped: true },
      { text: 'type', unscoped: true },
    ],
    absent: [{ scope: 'storage.type.class.henosis' }],
  },
  {
    desc: '反引号包裹的 type 整体是词法逃逸 → string.unquoted.backtick',
    file: 'basic/14-naming.henosis',
    find: 'let `type`',
    probes: [{ text: 'type', scope: 'string.unquoted.backtick.henosis' }],
  },
  {
    // lexer.rs 的 clean_number_literal：反引号可读数字是 Number 字面量（`10,000,010`），
    // 整段一个 token，定界符仍是反引号 scope；不得拆成 1 / ,000 两截。
    desc: '反引号千分位 1,000,000：整段 constant.numeric，不得拆成 1 / ,000',
    file: 'basic/14-naming.henosis',
    find: 'let million',
    probes: [
      { text: '1,000,000', scope: 'string.unquoted.backtick.henosis' },
      { text: '1,000,000', scope: 'constant.numeric.henosis' },
    ],
  },

  // ——— 声明关键字 ———
  {
    desc: 'fn add( ：fn → storage.type.function，add → entity.name.function',
    file: 'basic/06-functions.henosis',
    find: 'fn add(a: Integer',
    probes: [
      { text: 'fn', scope: 'storage.type.function.henosis' },
      { text: 'add', scope: 'entity.name.function.henosis' },
    ],
  },
  {
    desc: 'fn square 行：-> 与 => 各自是 keyword.operator',
    file: 'basic/06-functions.henosis',
    find: 'fn square',
    probes: [
      { text: '->', scope: 'keyword.operator.henosis' },
      { text: '=>', scope: 'keyword.operator.henosis' },
    ],
  },
  {
    desc: 'type Shape2D = …：type → storage.type.class',
    file: 'basic/10-inheritance.henosis',
    find: 'type Shape2D',
    probes: [{ text: 'type', scope: 'storage.type.class.henosis' }],
  },
  {
    desc: 'record Order：record → storage.type.class',
    file: 'basic/12-data-and-processing.henosis',
    find: 'record Order {',
    probes: [{ text: 'record', scope: 'storage.type.class.henosis' }],
  },
  {
    desc: 'class Circle(：class → storage.type.class，implements → storage.modifier',
    file: 'basic/10-inheritance.henosis',
    find: 'class Circle(',
    probes: [
      { text: 'class', scope: 'storage.type.class.henosis' },
      { text: 'implements', scope: 'storage.modifier.henosis' },
    ],
  },
  {
    desc: 'interface Shape：interface → storage.type.class',
    file: 'basic/10-inheritance.henosis',
    find: 'interface Shape {',
    probes: [{ text: 'interface', scope: 'storage.type.class.henosis' }],
  },
  {
    desc: 'decoration-set：storage.type.class + @decorations/numbers → namespace',
    file: 'basic/13-numerics-and-decorators.henosis',
    find: 'decoration-set @decorations/numbers',
    probes: [
      { text: 'decoration-set', scope: 'storage.type.class.henosis' },
      { text: '@decorations/numbers', scope: 'entity.name.namespace.henosis' },
    ],
  },
  {
    desc: 'type Integer implements …：type 后接 PascalCase 才算类型声明',
    file: 'basic/13-numerics-and-decorators.henosis',
    find: 'type Integer implements',
    probes: [
      { text: 'type', scope: 'storage.type.class.henosis' },
      { text: 'implements', scope: 'storage.modifier.henosis' },
      { text: '@decorations/numbers', scope: 'entity.name.namespace.henosis' },
    ],
  },
  {
    desc: 'extend User：extend → storage.modifier',
    file: 'basic/11-composition-and-extension.henosis',
    find: 'extend User {',
    probes: [{ text: 'extend', scope: 'storage.modifier.henosis' }],
  },

  // ——— 上下文关键字 / 修饰器 ———
  {
    desc: 'with 32b, unsigned：with → contextual，unsigned → decorator',
    file: 'basic/13-numerics-and-decorators.henosis',
    find: 'let b: int with 32b',
    probes: [
      { text: 'int', scope: 'support.type.primitive.henosis' },
      { text: 'with', scope: 'keyword.other.contextual.henosis' },
      { text: 'unsigned', scope: 'entity.name.tag.decorator.henosis' },
    ],
  },
  {
    // 关键字边界必须是 (?<![\w-])/(?![\w-])；只写 \b 会让 not-zero 里的 not 中招
    desc: 'not-zero 整体是 decorator，行内不得命中 keyword.operator.word',
    file: 'basic/13-numerics-and-decorators.henosis',
    find: 'with not-zero',
    probes: [{ text: 'not-zero', scope: 'entity.name.tag.decorator.henosis' }],
    absent: [{ scope: 'keyword.operator.word.henosis' }],
  },
  {
    desc: 'positive-only → entity.name.tag.decorator',
    file: 'basic/13-numerics-and-decorators.henosis',
    find: 'positive-only',
    probes: [{ text: 'positive-only', scope: 'entity.name.tag.decorator.henosis' }],
  },
  {
    desc: 'preferred-binary-format（含连字符的修饰器）→ decorator',
    file: 'basic/13-numerics-and-decorators.henosis',
    find: '0xFFFF_FFFF',
    probes: [{ text: 'preferred-binary-format', scope: 'entity.name.tag.decorator.henosis' }],
  },

  // ——— for(i) 标记 vs 注释里的 for(x) ———
  {
    desc: 'for(i) => 命中 keyword.control.marker.loop，i → variable.parameter.loop',
    file: 'demos/01-prettier-loop.henosis',
    find: 'for(i) => var minIndex',
    probes: [
      { text: 'for', scope: 'keyword.control.marker.loop.henosis' },
      { text: 'i', scope: 'variable.parameter.loop.henosis' },
    ],
  },
  {
    // 注释整体被 comment 规则吃掉，内部只跑 header-tag；代码 token 不得漏出来
    desc: '注释行里的 for(x) => 不得命中 marker，也不得出现代码 token',
    file: 'demos/01-prettier-loop.henosis',
    find: '// 若要用首段标记加行号',
    probes: [{ text: '//', scope: 'comment.line.double-slash.henosis' }],
    absent: [
      { scope: 'keyword.control.marker.loop.henosis' },
      { scope: 'meta.interpolation.henosis' },
      { scope: 'string.quoted.double.henosis' },
    ],
  },
  {
    desc: 'for (index, value) in … 不是标记，for 仍是 keyword.control',
    file: 'basic/05-collections.henosis',
    find: 'for (index, value) in',
    probes: [{ text: 'for', scope: 'keyword.control.henosis' }],
    absent: [{ scope: 'keyword.control.marker.loop.henosis' }],
  },

  // ——— 注释与文件头标记 ———
  {
    desc: '// intent: 里的 intent 是 keyword.other.header-tag（且仍属 comment）',
    file: 'basic/14-naming.henosis',
    find: '// intent:',
    probes: [
      { text: 'intent:', scope: 'keyword.other.header-tag.henosis' },
      { text: 'intent:', scope: 'comment.line.double-slash.henosis' },
      { text: '//', scope: 'punctuation.definition.comment.henosis' },
    ],
  },
  {
    desc: '注释里的代码不得回退成代码 token（注释里的 var count = 0 一行）',
    file: 'basic/07-closures.henosis',
    find: '// var count = 0',
    probes: [{ text: '//', scope: 'comment.line.double-slash.henosis' }],
    absent: [{ scope: 'storage.type.henosis' }, { scope: 'constant.numeric.henosis' }],
  },

  // ——— 字符串：插值 / 转义 / 三引号 ———
  {
    desc: 'hello, {name}!：外层 string + {name} 命中 meta.interpolation',
    file: 'basic/04-strings.henosis',
    find: 'let greeting',
    probes: [
      { text: 'hello, ', scope: 'string.quoted.double.henosis' },
      { text: '{', scope: 'meta.interpolation.henosis' },
      { text: 'name', scope: 'meta.interpolation.henosis' },
    ],
  },
  {
    // 转义规则必须排在插值之前，否则 \{ 会开启插值区域
    desc: '反斜杠 + { 写成 escape，其后的 } 不得开启插值',
    file: 'basic/04-strings.henosis',
    find: 'let escaped',
    probes: [
      { text: '\\{', scope: 'constant.character.escape.henosis' },
      { text: ' not interpolation }', scope: 'string.quoted.double.henosis' },
    ],
    absent: [{ scope: 'meta.interpolation.henosis' }],
  },
  {
    desc: '三引号三行块整体 string.quoted.triple（起始、内容、结束行）',
    file: 'basic/04-strings.henosis',
    find: 'let paragraph = """',
    lineSpan: 4,
    probes: [
      { line: 0, text: '"""', scope: 'string.quoted.triple.henosis' },
      { line: 1, allScoped: 'string.quoted.triple.henosis' },
      { line: 2, allScoped: 'string.quoted.triple.henosis' },
      { line: 3, text: '"""', scope: 'string.quoted.triple.henosis' },
    ],
    absent: [
      { line: 1, scope: 'meta.interpolation.henosis' },
      { line: 2, scope: 'meta.interpolation.henosis' },
    ],
  },
  {
    // lexer.rs 的事实：三引号内部不再处理转义与插值，块内 { } \ 都是原文。
    // 这里把它钉住，防止以后给三引号加回转义/插值规则（与词法器不一致，还可能把结束符吃掉）。
    desc: '三引号块内的 {x} 与反斜杠转义写法都不当作插值/转义（与 lexer.rs 一致）',
    code: 'let s = """\n{x} and \\{y}\n"""',
    probes: [{ line: 1, allScoped: 'string.quoted.triple.henosis' }],
    absent: [
      { line: 1, scope: 'meta.interpolation.henosis' },
      { line: 1, scope: 'constant.character.escape.henosis' },
    ],
  },
  {
    desc: 'url 字符串里的 // 不得开启行注释（外层仍是 string）',
    file: 'basic/15-modules.henosis',
    find: 'http.get("https://example.com")',
    probes: [
      { text: 'https://example.com', scope: 'string.quoted.double.henosis' },
      { text: '?.', scope: 'keyword.operator.null-conditional.henosis' },
      { text: 'text', scope: 'variable.other.member.henosis' },
    ],
  },

  // ——— 运算符 ———
  {
    desc: '幂 2 ** 10：** → keyword.operator',
    file: 'basic/02-arithmetic.henosis',
    find: 'let g',
    probes: [{ text: '**', scope: 'keyword.operator.henosis' }],
  },
  {
    desc: '管道 |> → keyword.operator',
    file: 'basic/08-chain-and-pipeline.henosis',
    find: '|> List.distinct()',
    probes: [{ text: '|>', scope: 'keyword.operator.henosis' }],
  },
  {
    desc: '?? 空值合并 → keyword.operator.null-coalescing',
    file: 'basic/09-error-handling.henosis',
    find: 'let actualPort',
    probes: [{ text: '??', scope: 'keyword.operator.null-coalescing.henosis' }],
  },
  {
    desc: '?. 可选链 → keyword.operator.null-conditional（名字仍算 member）',
    file: 'basic/09-error-handling.henosis',
    find: 'let host',
    probes: [
      { text: '?.', scope: 'keyword.operator.null-conditional.henosis' },
      { text: 'to', scope: 'variable.other.member.henosis' },
      { text: 'upper', scope: 'variable.other.enummember.henosis' },
    ],
  },
  {
    desc: '复合赋值 += → keyword.operator',
    file: 'basic/03-bindings.henosis',
    find: 'total += n',
    probes: [{ text: '+=', scope: 'keyword.operator.henosis' }],
  },
  {
    desc: '范围 .. → keyword.operator（不得被 ... 抢走）',
    file: 'demos/01-prettier-loop.henosis',
    find: 'for i in 0..arr.length',
    probes: [{ text: '..', scope: 'keyword.operator.henosis' }],
  },
  {
    desc: '比较 == 与 assert → operator / test 关键字',
    file: 'basic/16-testing.henosis',
    find: 'assert add(1, 1) == 2',
    probes: [
      { text: '==', scope: 'keyword.operator.henosis' },
      { text: 'assert', scope: 'keyword.other.test.henosis' },
    ],
  },
  {
    desc: '.filter(u => u.age >= 18)：filter → member，=> 与 >= → operator',
    file: 'basic/08-chain-and-pipeline.henosis',
    find: '.filter(u => u.age >= 18)',
    probes: [
      { text: 'filter', scope: 'variable.other.member.henosis' },
      { text: '=>', scope: 'keyword.operator.henosis' },
      { text: '>=', scope: 'keyword.operator.henosis' },
    ],
  },
  {
    desc: '行首链式 .map（换行后）也是 variable.other.member',
    file: 'basic/08-chain-and-pipeline.henosis',
    find: '.map(u => u.name)',
    probes: [{ text: 'map', scope: 'variable.other.member.henosis' }],
  },
  {
    desc: 'hello.count(.inGrapheme)：count → member，inGrapheme → enummember',
    file: 'basic/04-strings.henosis',
    find: 'hello.count(.inGrapheme)',
    probes: [
      { text: 'count', scope: 'variable.other.member.henosis' },
      { text: 'inGrapheme', scope: 'variable.other.enummember.henosis' },
    ],
  },
  {
    // 这一行同时有 let upper 与 .upper 实参，取第 2 次出现的 upper（nth: 1）
    desc: 'name.to(.upper)：前导点 .upper → variable.other.enummember',
    file: 'basic/04-strings.henosis',
    find: 'name.to(.upper)',
    probes: [
      { text: 'to', scope: 'variable.other.member.henosis' },
      { text: 'upper', scope: 'variable.other.enummember.henosis', nth: 1 },
    ],
  },

  // ——— 模块路径 / 注解 / 内建类型 ———
  {
    desc: '@std/core/io → entity.name.namespace；import / from → import 关键字',
    file: 'basic/15-modules.henosis',
    find: 'import { read, write, exists } from @std/core/io',
    probes: [
      { text: '@std/core/io', scope: 'entity.name.namespace.henosis' },
      { text: 'import', scope: 'keyword.control.import.henosis' },
      { text: 'from', scope: 'keyword.control.import.henosis' },
    ],
  },
  {
    desc: 'import @std/web/http as http：as → import 关键字，路径 → namespace',
    file: 'basic/15-modules.henosis',
    find: 'import @std/web/http as http',
    probes: [
      { text: 'as', scope: 'keyword.control.import.henosis' },
      { text: '@std/web/http', scope: 'entity.name.namespace.henosis' },
    ],
  },
  {
    desc: '@shared（不含 /）→ storage.modifier.annotation',
    file: 'basic/12-data-and-processing.henosis',
    find: '@shared prv_pool',
    probes: [{ text: '@shared', scope: 'storage.modifier.annotation.henosis' }],
  },
  {
    desc: 'let items: List<String>：List / String → support.type',
    file: 'basic/14-naming.henosis',
    find: 'let items: List<String>',
    probes: [
      { text: 'List', scope: 'support.type.henosis' },
      { text: 'String', scope: 'support.type.henosis' },
    ],
  },
  {
    desc: 'Integer? ：可空标记 ? 与类型名各归其位',
    file: 'basic/09-error-handling.henosis',
    find: 'let port: Integer?',
    probes: [
      { text: 'Integer', scope: 'support.type.henosis' },
      { text: '?', scope: 'keyword.operator.henosis' },
    ],
  },

  // ——— 测试 / 多词关键字 / 元编程 / 其他 ———
  {
    // 0004：只有 main 允许省 fn。省略时不染色，入口函数看起来就和普通调用一样。
    desc: 'main() {} 省略 fn：main → entity.name.function',
    code: 'main() {\n    print("hi")\n}',
    probes: [{ text: 'main', scope: 'entity.name.function.henosis' }],
  },
  {
    // 不能把普通调用也当成声明：main 必须是「名字 + (」，而不是出现在别处的标识符
    desc: 'main 出现在表达式里不误染（mainValue 不是 main）',
    code: 'let mainValue = 1',
    probes: [{ text: 'mainValue', scope: null }],
  },
  {
    // henosis describe --json 导出的关键字：namespace / using / xor / filled 等
    desc: 'namespace / using / xor / filled 都按关键字着色',
    code: 'namespace app\nusing Todo\nlet a = 1 xor 2\nlet b = [ ... 3 ] filled with 0',
    probes: [
      { text: 'namespace', scope: 'storage.type.class.henosis' },
      { line: 1, text: 'using', scope: 'keyword.control.import.henosis' },
      { line: 2, text: 'xor', scope: 'keyword.operator.word.henosis' },
      { line: 3, text: 'filled', scope: 'keyword.other.contextual.henosis' },
    ],
  },
  {
    desc: '位运算词形 bitand / bitor / bitxor / bitshl / bitshr / bitnot',
    code: 'let m = 1 bitand 2 bitor 3 bitxor 4 bitshl 5 bitshr 6 bitnot 7',
    probes: [
      { text: 'bitand', scope: 'keyword.operator.word.henosis' },
      { text: 'bitnot', scope: 'keyword.operator.word.henosis' },
    ],
  },
  {
    desc: 'Text / float：新的内建类型名与别名',
    code: 'let t: Text = "a"\nlet f: float = 1.5',
    probes: [
      { text: 'Text', scope: 'support.type.henosis' },
      { line: 1, text: 'float', scope: 'support.type.primitive.henosis' },
    ],
  },
  {
    desc: 'test "adds"：test → keyword.other.test',
    file: 'basic/16-testing.henosis',
    find: 'test "adds"',
    probes: [{ text: 'test', scope: 'keyword.other.test.henosis' }],
  },
  {
    desc: 'expect error 整体 → keyword.control（不得拆成两个字面量）',
    file: 'basic/16-testing.henosis',
    find: 'expect error',
    probes: [{ text: 'expect error', scope: 'keyword.control.henosis' }],
  },
  {
    desc: 'by ref when：by ref 整体 → keyword.control，when 也是 keyword.control',
    file: 'demos/01-prettier-loop.henosis',
    find: 'by ref when',
    probes: [
      { text: 'by ref', scope: 'keyword.control.henosis' },
      { text: 'when', scope: 'keyword.control.henosis' },
    ],
  },
  {
    desc: 'macro unless(…)：macro → storage.type.meta',
    file: 'basic/17-metaprogramming.henosis',
    find: 'macro unless',
    probes: [{ text: 'macro', scope: 'storage.type.meta.henosis' }],
  },
  {
    desc: 'quote { 与 .replace(：quote → meta，replace → member',
    file: 'basic/17-metaprogramming.henosis',
    find: 'node.replace(quote {',
    probes: [
      { text: 'quote', scope: 'storage.type.meta.henosis' },
      { text: 'replace', scope: 'variable.other.member.henosis' },
    ],
  },
  {
    desc: 'override fn describe()：override/fn/describe/super 与插值各归其位',
    file: 'basic/10-inheritance.henosis',
    find: 'override fn describe',
    probes: [
      { text: 'override', scope: 'storage.modifier.henosis' },
      { text: 'fn', scope: 'storage.type.function.henosis' },
      { text: 'describe', scope: 'entity.name.function.henosis' },
      { text: 'super', scope: 'variable.language.henosis' },
      { text: '{', scope: 'meta.interpolation.henosis' },
    ],
  },

  // ——— 补齐设计表里其余 scope 的覆盖 ———
  {
    desc: 'let 绑定 → storage.type；Integer → support.type；+ → operator',
    file: 'basic/02-arithmetic.henosis',
    find: 'let a: Integer',
    probes: [
      { text: 'let', scope: 'storage.type.henosis' },
      { text: 'Integer', scope: 'support.type.henosis' },
      { text: '+', scope: 'keyword.operator.henosis' },
    ],
  },
  {
    desc: '词运算符 and：1 < 2 and 2 <= 2 → keyword.operator.word',
    file: 'basic/02-arithmetic.henosis',
    find: 'let cmp: Boolean',
    probes: [
      { text: 'and', scope: 'keyword.operator.word.henosis' },
      { text: '<', scope: 'keyword.operator.henosis' },
      { text: 'Boolean', scope: 'support.type.henosis' },
    ],
  },
  {
    desc: 'is not null：is / not → 词运算符，null → constant.language.null',
    file: 'basic/09-error-handling.henosis',
    find: 'if port is not null',
    probes: [
      { text: 'is', scope: 'keyword.operator.word.henosis' },
      { text: 'not', scope: 'keyword.operator.word.henosis' },
      { text: 'null', scope: 'constant.language.null.henosis' },
    ],
  },
  {
    desc: '布尔字面量 true → constant.language.boolean',
    file: 'basic/14-naming.henosis',
    find: 'let ok:',
    probes: [{ text: 'true', scope: 'constant.language.boolean.henosis' }],
  },
  {
    desc: 'record 字段默认 null → constant.language.null（DateTime 仍是 support.type）',
    file: 'scenarios/01-web-api.henosis',
    find: 'completionTime: DateTime? = null',
    probes: [
      { text: 'null', scope: 'constant.language.null.henosis' },
      { text: 'DateTime', scope: 'support.type.henosis' },
    ],
  },
  {
    desc: 'switch 的 _ 分支 → variable.language.wildcard',
    file: 'scenarios/01-web-api.henosis',
    find: '_ => Err(TodoError',
    probes: [{ text: '_', scope: 'variable.language.wildcard.henosis' }],
  },
  {
    desc: 'builtIn → support.variable，.modules → member',
    file: 'basic/15-modules.henosis',
    find: 'builtIn.modules.replace',
    probes: [
      { text: 'builtIn', scope: 'support.variable.henosis' },
      { text: 'modules', scope: 'variable.other.member.henosis' },
    ],
  },
  {
    desc: 'view ReportPage：view → storage.type.class',
    file: 'basic/08-chain-and-pipeline.henosis',
    find: 'view ReportPage',
    probes: [{ text: 'view', scope: 'storage.type.class.henosis' }],
  },
  {
    desc: 'function greet：function 与 fn 等价，都染声明关键字与函数名',
    file: 'basic/06-functions.henosis',
    find: 'function greet',
    probes: [
      { text: 'function', scope: 'storage.type.function.henosis' },
      { text: 'greet', scope: 'entity.name.function.henosis' },
    ],
  },
  {
    desc: 'type ConfigResult = Result<Config, Error>：PascalCase 类型名 → entity.name.type',
    file: 'basic/09-error-handling.henosis',
    find: 'type ConfigResult',
    probes: [
      { text: 'ConfigResult', scope: 'entity.name.type.henosis' },
      { text: 'Result', scope: 'support.type.henosis' },
    ],
  },
  {
    desc: '链式 .sorted()：sorted → variable.other.member',
    file: 'basic/08-chain-and-pipeline.henosis',
    find: '.sorted()',
    probes: [{ text: 'sorted', scope: 'variable.other.member.henosis' }],
  },
  {
    // 语料里没有块注释样本（textmate.md §2 注明「corpus 未使用」），这里补一个内联片段
    desc: '块注释 /* … */ → comment.block（语料无样本，内联补测）',
    code: '/* 块注释 */ let x = 1',
    probes: [
      { text: '/*', scope: 'comment.block.henosis' },
      { text: '/*', scope: 'punctuation.definition.comment.henosis' },
      { text: 'let', scope: 'storage.type.henosis' },
    ],
  },
  {
    // textmate.md §6 最后一项：switch 的枚举分支 Attack => 与 lambda 同色属预期，不猜语义
    desc: 'switch 分支 Attack => ：Attack → entity.name.type，=> → operator',
    file: 'scenarios/03-little-game.henosis',
    find: 'Attack => {',
    probes: [
      { text: 'Attack', scope: 'entity.name.type.henosis' },
      { text: '=>', scope: 'keyword.operator.henosis' },
    ],
  },
  {
    desc: '元组模式 (false, true) => ：布尔字面量与 => 各归其位',
    file: 'scenarios/03-little-game.henosis',
    find: '(false, true) => print(',
    probes: [
      { text: 'false', scope: 'constant.language.boolean.henosis' },
      { text: 'true', scope: 'constant.language.boolean.henosis' },
      { text: '=>', scope: 'keyword.operator.henosis' },
    ],
  },
  {
    // textmate.md §6 第 1 项：词运算符 mod 与 % 并存
    desc: '10 mod 3：mod → keyword.operator.word（% 另有 operator）',
    file: 'basic/02-arithmetic.henosis',
    find: 'let k',
    probes: [
      { text: 'mod', scope: 'keyword.operator.word.henosis' },
      { text: '10', scope: 'constant.numeric.henosis' },
    ],
  },
  {
    // textmate.md §6 第 3 项：四种 lambda 里的带类型注解形态
    desc: 'lambda (x: Integer) -> Integer => x * 2：-> 与 => 都是 operator',
    file: 'basic/06-functions.henosis',
    find: 'let l3',
    probes: [
      { text: '->', scope: 'keyword.operator.henosis' },
      { text: '=>', scope: 'keyword.operator.henosis' },
      { text: 'Integer', scope: 'support.type.henosis' },
    ],
  },
  {
    // textmate.md §6 第 6 项：常量声明用 const（SCREAMING_SNAKE 目前无专属 scope，属已知局限）
    desc: 'const MAX_RETRIES：const → storage.type',
    file: 'basic/14-naming.henosis',
    find: 'const MAX_RETRIES',
    probes: [{ text: 'const', scope: 'storage.type.henosis' }],
  },

  // ——— 0028 / 近期语法：then 序列、连字符标识符、filled with、break when、可读数字、元编程、二级命名空间 ———
  {
    // 语句层的 then 早就有断言（demos/01 的 `by ref when`）；这里钉表达式层：
    // `a then b` 的 then 是序列器，不是 if 的 then，但两者都必须是 keyword.control。
    desc: '表达式层 then（a then b）→ keyword.control，不得落到无 scope 的标识符',
    code: 'let r = a then b',
    probes: [{ text: 'then', scope: 'keyword.control.henosis' }],
  },
  {
    desc: 'if 条件里的 then 仍是 keyword.control（位置互斥，scope 相同）',
    code: 'let r = if a then b else c',
    probes: [
      { text: 'if', scope: 'keyword.control.henosis' },
      { text: 'then', scope: 'keyword.control.henosis' },
      { text: 'else', scope: 'keyword.control.henosis' },
    ],
  },
  {
    // 0028：A then B when C 的 when 守整条链；两个词都必须是 keyword.control
    desc: 'A then B when C：then 与 when 都是 keyword.control',
    code: 'let r = A then B when C',
    probes: [
      { text: 'then', scope: 'keyword.control.henosis' },
      { text: 'when', scope: 'keyword.control.henosis' },
    ],
  },
  {
    // 词法器把连字符并进标识符（x-1）；调用位置的 get-primes 必须整段一个 token，
    // 否则 - 会被 operator 规则吃成减法。
    desc: 'get-primes( 整段一个标识符（不是 get + - + primes）',
    code: 'get-primes(10)',
    probes: [
      { text: 'get-primes', unscoped: true },
      { text: '10', scope: 'constant.numeric.henosis' },
    ],
    absent: [{ scope: 'keyword.operator.henosis' }],
  },
  {
    desc: 'is-composite(n)：连字符标识符整段一个 token，参数仍是普通标识符',
    code: 'is-composite(n)',
    probes: [
      { text: 'is-composite', unscoped: true },
      { text: 'n', unscoped: true },
    ],
    absent: [{ scope: 'keyword.operator.henosis' }],
  },
  {
    // 0028：定长列表带初值 `[ ... n ] filled with v`；filled 与 with 各是一个上下文关键字
    desc: 'filled with：filled / with 都是 keyword.other.contextual，初值仍是 numeric',
    code: 'let b = [ ... 3 ] filled with 0',
    probes: [
      { text: 'filled', scope: 'keyword.other.contextual.henosis' },
      { text: 'with', scope: 'keyword.other.contextual.henosis' },
      { text: '0', scope: 'constant.numeric.henosis' },
    ],
  },
  {
    desc: 'break when cond：break 与 when 都是 keyword.control',
    code: 'break when i > 3',
    probes: [
      { text: 'break', scope: 'keyword.control.henosis' },
      { text: 'when', scope: 'keyword.control.henosis' },
      { text: '>', scope: 'keyword.operator.henosis' },
    ],
  },
  {
    desc: 'return 值：return → keyword.control，返回值仍是 numeric',
    code: 'return 42',
    probes: [
      { text: 'return', scope: 'keyword.control.henosis' },
      { text: '42', scope: 'constant.numeric.henosis' },
    ],
  },
  {
    desc: '裸 return：return → keyword.control（不是无 scope 的标识符）',
    code: 'return',
    probes: [{ text: 'return', scope: 'keyword.control.henosis' }],
  },
  {
    // 语料里 02-arithmetic 的 `1,000,000` 也走同一条规则；这里用题目里的 `10,000,010` 直接钉住。
    desc: '可读数字 `10,000,010`：整段 constant.numeric，不被 10 / ,000 切开',
    code: 'let n = `10,000,010`',
    probes: [
      { text: '10,000,010', scope: 'constant.numeric.henosis' },
      { text: '10,000,010', scope: 'string.unquoted.backtick.henosis' },
    ],
  },
  {
    // 反引号不是数字时必须退回词法逃逸，不能被数字规则误伤
    desc: '反引号包裹的关键字 `return` 仍是 string.unquoted.backtick，不得有 numeric',
    code: 'let `return` = 1',
    probes: [{ text: 'return', scope: 'string.unquoted.backtick.henosis' }],
    absent: [{ scope: 'keyword.control.henosis' }],
  },
  {
    desc: 'quote { … }：quote → storage.type.meta',
    code: 'let q = quote { 1 + 2 }',
    probes: [{ text: 'quote', scope: 'storage.type.meta.henosis' }],
  },
  {
    desc: 'comptime { … }：comptime → storage.type.meta',
    code: 'comptime { print(1) }',
    probes: [{ text: 'comptime', scope: 'storage.type.meta.henosis' }],
  },
  {
    // describe --json 把 $$ 声明为定界符对；整段必须落在 meta.macro-call 里
    desc: '$$twice(3)$$：整段 meta.macro-call，定界符与宏名各有 scope',
    code: 'let v = $$twice(3)$$',
    probes: [
      { text: '$$', scope: 'punctuation.definition.macro.begin.henosis' },
      { text: 'twice', scope: 'entity.name.function.macro.henosis' },
      { text: '$$', scope: 'punctuation.definition.macro.end.henosis', nth: 1 },
      { text: '3', scope: 'meta.macro-call.henosis' },
    ],
  },
  {
    desc: 'Math.Constants.Pi：Constants → entity.name.namespace（不是变量），Pi → member',
    code: 'let p = Math.Constants.Pi',
    probes: [
      { text: 'Math', scope: 'entity.name.type.henosis' },
      { text: 'Constants', scope: 'entity.name.namespace.henosis' },
      { text: 'Constants', noScope: 'variable.other.member.henosis' },
      { text: 'Pi', scope: 'variable.other.member.henosis' },
    ],
  },
  {
    desc: 'Time.Constants.Iso8601：Constants → entity.name.namespace',
    code: 'let t = Time.Constants.Iso8601',
    probes: [
      { text: 'Constants', scope: 'entity.name.namespace.henosis' },
      { text: 'Iso8601', scope: 'variable.other.member.henosis' },
    ],
  },
  {
    // 只有「.Constants.」这一截是二级命名空间；普通成员不受影响
    desc: 'Math.pi：普通成员仍是 variable.other.member，不被 Constants 规则波及',
    code: 'let p = Math.pi',
    probes: [{ text: 'pi', scope: 'variable.other.member.henosis' }],
  },
];

// ---------------------------------------------------------------------------
// 设计表里的 scope（docs/ecosystem/textmate.md §2 + 0.4.3 新增的宏调用 4 个），用于报告里的覆盖统计。
// ---------------------------------------------------------------------------
const DESIGN_SCOPES = [
  ['storage.type.henosis', '绑定声明 let/var/const'],
  ['storage.type.function.henosis', '函数声明关键字'],
  ['entity.name.function.henosis', '函数名'],
  ['storage.type.class.henosis', '类型声明 class/record/interface/view/type/decoration-set'],
  ['storage.type.meta.henosis', '元编程 macro/comptime/quote'],
  ['storage.modifier.henosis', '修饰词 implements/extends/extend/override'],
  ['keyword.control.henosis', '控制流与多词关键字'],
  ['keyword.other.test.henosis', '测试 test/snapshot/assert/property'],
  ['keyword.control.import.henosis', '模块导入 import/from/as'],
  ['keyword.other.contextual.henosis', '上下文关键字 with/parts'],
  ['keyword.operator.word.henosis', '词运算符 and/or/not/mod/is'],
  ['constant.language.boolean.henosis', '布尔字面量'],
  ['constant.language.null.henosis', 'null'],
  ['support.type.primitive.henosis', '基础类型简写'],
  ['support.type.henosis', '内建类型全名'],
  ['entity.name.type.henosis', '用户类型（PascalCase）'],
  ['constant.numeric.henosis', '数字'],
  ['constant.numeric.hex.henosis', '十六进制'],
  ['keyword.other.unit.henosis', '数字单位后缀'],
  ['string.quoted.double.henosis', '双引号字符串'],
  ['string.quoted.triple.henosis', '三引号多行字符串'],
  ['meta.interpolation.henosis', '字符串插值'],
  ['constant.character.escape.henosis', '字符串转义'],
  ['string.unquoted.backtick.henosis', '反引号词法逃逸'],
  ['comment.line.double-slash.henosis', '行注释'],
  ['punctuation.definition.comment.henosis', '注释定界符'],
  ['keyword.other.header-tag.henosis', '文件头注释标记 intent:/shows:/open:/compare:'],
  ['comment.block.henosis', '块注释'],
  ['keyword.operator.henosis', '运算符'],
  ['keyword.operator.null-coalescing.henosis', '?? 空值合并'],
  ['keyword.operator.null-conditional.henosis', '?. 可选链'],
  ['variable.other.enummember.henosis', '前导点隐式成员'],
  ['variable.other.member.henosis', '普通成员'],
  ['entity.name.tag.decorator.henosis', '修饰器名'],
  ['keyword.control.marker.loop.henosis', 'for(i) 标记'],
  ['variable.parameter.loop.henosis', '标记里的循环变量'],
  ['entity.name.namespace.henosis', '模块路径'],
  ['storage.modifier.annotation.henosis', '@ 注解'],
  ['variable.language.henosis', 'this/super'],
  ['variable.language.wildcard.henosis', '_ 通配'],
  ['support.variable.henosis', 'builtIn'],
  ['meta.macro-call.henosis', '宏调用 $$…$$ 整段'],
  ['punctuation.definition.macro.begin.henosis', '$$ 开始定界符'],
  ['punctuation.definition.macro.end.henosis', '$$ 结束定界符'],
  ['entity.name.function.macro.henosis', '宏名'],
];

// ---------------------------------------------------------------------------
// 基础设施
// ---------------------------------------------------------------------------
let GRAMMAR = null;

async function loadGrammarAndEngine() {
  const wasmPath = require.resolve('vscode-oniguruma/release/onig.wasm');
  const wasmBuf = readFileSync(wasmPath);
  await oniguruma.loadWASM(
    wasmBuf.buffer.slice(wasmBuf.byteOffset, wasmBuf.byteOffset + wasmBuf.byteLength),
  );
  const onigLib = Promise.resolve({
    createOnigScanner: (patterns) => new oniguruma.OnigScanner(patterns),
    createOnigString: (s) => new oniguruma.OnigString(s),
  });

  const rawText = readFileSync(GRAMMAR_PATH, 'utf8');
  const json = JSON.parse(rawText); // JSON 合法性就在这里炸
  const registry = new vsctm.Registry({
    onigLib,
    loadGrammar: async (scopeName) =>
      scopeName === SCOPE_NAME ? vsctm.parseRawGrammar(rawText, GRAMMAR_PATH) : null,
  });
  const grammar = await registry.loadGrammar(SCOPE_NAME);
  if (!grammar) throw new Error('registry.loadGrammar 返回 null：scopeName 不匹配？');
  return { json, grammar };
}

/** 逐行 tokenize；ruleStack 跨行传递，多行字符串状态才正确。 */
function tokenizeLines(sourceLines) {
  let stack = vsctm.INITIAL;
  const out = [];
  for (const text of sourceLines) {
    const result = GRAMMAR.tokenizeLine(text, stack);
    stack = result.ruleStack;
    // vscode-textmate 会在行尾补一个虚拟换行，最后一个 token 的 endIndex 可能是 len + 1；
    // 这里夹到行尾，并丢掉零长度 token（空行会被补出 [0,1) 这样的空 token）。
    const tokens = result.tokens
      .map((t) => ({
        start: t.startIndex,
        end: Math.min(t.endIndex, text.length),
        text: text.slice(t.startIndex, Math.min(t.endIndex, text.length)),
        // 去掉根 scope：这样「无 scope」才是真正的中性兜底
        scopes: t.scopes.filter((s) => s !== SCOPE_NAME),
      }))
      .filter((t) => t.end > t.start);
    // 完整性：token 必须首尾相接并覆盖整行，否则说明规则有空洞或越界
    let cursor = 0;
    for (const token of tokens) {
      if (token.start !== cursor) {
        throw new Error('token 不连续：' + JSON.stringify(text) + ' @' + token.start);
      }
      cursor = token.end;
    }
    if (cursor !== text.length) {
      throw new Error('token 未覆盖整行：' + JSON.stringify(text));
    }
    out.push({ text, tokens });
  }
  return out;
}

const hasScope = (token, scope) =>
  token.scopes.some((s) => s === scope || s.startsWith(scope + '.'));

function listExampleFiles(dir) {
  const out = [];
  const walk = (current) => {
    for (const entry of readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.name.endsWith('.henosis')) {
        out.push(path.relative(dir, full).split(path.sep).join('/'));
      }
    }
  };
  walk(dir);
  return out.sort();
}

// ---------------------------------------------------------------------------
// 语法文件结构自检
// ---------------------------------------------------------------------------
function collectStrings(value, acc = []) {
  if (typeof value === 'string') acc.push(value);
  else if (Array.isArray(value)) value.forEach((v) => collectStrings(v, acc));
  else if (value && typeof value === 'object') Object.values(value).forEach((v) => collectStrings(v, acc));
  return acc;
}

function buildStructureChecks(json) {
  const top = json.patterns.map((p) => p.include);
  const at = (name) => top.indexOf(name);
  const repo = json.repository || {};
  const stringPatterns = (repo.string && repo.string.patterns) || [];
  const triple = stringPatterns[0] || {};
  const double = stringPatterns[1] || {};
  const doubleIncludes = (double.patterns || []).map((p) => p.include);
  const operatorMatch = ((repo.operator && repo.operator.patterns) || [])
    .map((p) => p.match || '')
    .join('|');
  const namespacePatterns = (repo.namespace && repo.namespace.patterns) || [];
  const numberPatterns = (repo.number && repo.number.patterns) || [];

  return [
    {
      desc: 'scopeName 是 source.henosis',
      run: () => (json.scopeName === SCOPE_NAME ? null : '实际 ' + String(json.scopeName)),
    },
    {
      desc: 'fileTypes 含 henosis',
      run: () =>
        Array.isArray(json.fileTypes) && json.fileTypes.includes('henosis')
          ? null
          : '实际 ' + JSON.stringify(json.fileTypes),
    },
    {
      desc: '顶层 include 有 18 条且以 #comment / #string 开头',
      run: () =>
        top.length === 18 && top[0] === '#comment' && top[1] === '#string'
          ? null
          : '实际 ' + JSON.stringify(top),
    },
    {
      // $$ … $$ 是 describe --json 里声明的定界符对（pairs），必须排在 #ident 兜底之前
      desc: '#macro-call 存在、begin/end 都是 \\$\\$，且排在 #ident 之前',
      run: () => {
        const macro = repo['macro-call'] || {};
        const ok =
          macro.name === 'meta.macro-call.henosis' &&
          macro.begin === '\\$\\$' &&
          macro.end === '\\$\\$' &&
          at('#macro-call') >= 0 &&
          at('#macro-call') < at('#ident');
        return ok ? null : 'macro-call 规则缺失或顺序不对：' + JSON.stringify({ begin: macro.begin, end: macro.end, at: at('#macro-call') });
      },
    },
    {
      // 0004：只有 main 允许省略 fn 关键字。省略时不染色会让入口函数看起来像普通标识符。
      desc: '#main-declaration 排在 #function-name 与 #ident 之前',
      run: () => {
        const atMain = top.indexOf('#main-declaration');
        const atFn = top.indexOf('#function-name');
        const atIdent = top.indexOf('#ident');
        return atMain >= 0 && atMain < atFn && atMain < atIdent
          ? null
          : '顺序 ' + JSON.stringify({ atMain, atFn, atIdent });
      },
    },
    {
      desc: 'marker / number / function-name 都排在通用 #keyword 之前',
      run: () => {
        const wrong = ['#marker', '#number', '#function-name'].filter(
          (name) => at(name) < 0 || at(name) > at('#keyword'),
        );
        return wrong.length ? wrong.join(', ') + ' 不在 #keyword 之前' : null;
      },
    },
    {
      desc: '#namespace 排在 #keyword 之前（@ 路径优先）',
      run: () => (at('#namespace') >= 0 && at('#namespace') < at('#keyword') ? null : '顺序不对'),
    },
    {
      desc: '#keyword 排在 #ident 之前，且 #ident 是最后一条兜底',
      run: () => (at('#keyword') < at('#ident') && at('#ident') === top.length - 1 ? null : '顺序不对'),
    },
    {
      desc: '三引号规则排在双引号规则之前',
      run: () =>
        triple.name === 'string.quoted.triple.henosis' &&
        triple.begin === '"""' &&
        double.name === 'string.quoted.double.henosis' &&
        double.begin === '"'
          ? null
          : 'string.patterns 顺序不对',
    },
    {
      desc: '字符串里 escape 排在 interpolation 之前',
      run: () => {
        const i = doubleIncludes.indexOf('#escape');
        const j = doubleIncludes.indexOf('#interpolation');
        return i >= 0 && j >= 0 && i < j ? null : '实际 ' + JSON.stringify(doubleIncludes);
      },
    },
    {
      desc: '运算符 ... 排在 .. 之前',
      run: () => {
        // 备选之间用 | 分隔；被转义的竖线（反斜杠加 |）先换成占位符再切，直接 indexOf 会命中 ... 里的子串
        const alts = operatorMatch.replace(/\\\|/g, '\u0001').split('|');
        const i = alts.indexOf('\\.\\.\\.');
        const j = alts.indexOf('\\.\\.');
        return i >= 0 && j > i ? null : '实际 ' + operatorMatch;
      },
    },
    {
      desc: 'namespace 的路径规则排在注解规则之前',
      run: () =>
        namespacePatterns[0] &&
        namespacePatterns[0].name === 'entity.name.namespace.henosis' &&
        namespacePatterns[0].match.includes('/') &&
        namespacePatterns[1] &&
        namespacePatterns[1].name === 'storage.modifier.annotation.henosis'
          ? null
          : 'namespace.patterns 顺序不对',
    },
    {
      desc: '数字的小数部分写作 \\.[0-9]（1...9 不会被吃成小数）',
      run: () => {
        const numeric = numberPatterns.find(
          (p) => p.name === 'constant.numeric.henosis' && p.match && p.match.includes('\\d'),
        );
        return numeric && numeric.match.includes('\\.[0-9]')
          ? null
          : '数字规则里找不到固定的 \\.[0-9]';
      },
    },
    {
      desc: 'Oniguruma 兼容：lookbehind 只有固定长度 (?<![\\w-])',
      run: () => {
        const bad = [];
        for (const s of collectStrings(json)) {
          for (const m of s.matchAll(/\(\?<[=!][^)]*\)/g)) {
            if (m[0] !== '(?<![\\w-])') bad.push(m[0]);
          }
        }
        return bad.length ? '出现变长/非标准 lookbehind：' + [...new Set(bad)].join(', ') : null;
      },
    },
    {
      desc: '32b 的单位后缀用捕获组单独染色（不把后缀当标识符）',
      run: () => {
        const unit = numberPatterns.find(
          (p) => p.captures && p.captures['2'] && p.captures['2'].name === 'keyword.other.unit.henosis',
        );
        return unit ? null : '找不到 keyword.other.unit 的捕获组';
      },
    },
  ];
}

// ---------------------------------------------------------------------------
// 断言执行
// ---------------------------------------------------------------------------
function describeToken(token) {
  return token.scopes.length ? token.scopes.join(' | ') : '（无 scope）';
}

function findToken(tokens, text, nth) {
  let seen = 0;
  for (const token of tokens) {
    if (token.text === text) {
      if (seen === nth) return token;
      seen += 1;
    }
  }
  return null;
}

function checkSeq(tokens, seq) {
  for (let i = 0; i + seq.length <= tokens.length; i += 1) {
    let ok = true;
    for (let k = 0; k < seq.length; k += 1) {
      const token = tokens[i + k];
      const want = seq[k];
      if (token.text !== want.text) ok = false;
      else if (want.scope && !hasScope(token, want.scope)) ok = false;
      if (!ok) break;
    }
    if (ok) return null;
  }
  return (
    '期望连续 token 序列 ' +
    seq.map((s) => JSON.stringify(s.text)).join(' + ') +
    '，实际 ' +
    tokens.map((t) => JSON.stringify(t.text)).join(' ')
  );
}

function runProbe(probe, lineObj) {
  if (probe.allScoped !== undefined) {
    for (const token of lineObj.tokens) {
      if (!hasScope(token, probe.allScoped)) {
        return (
          '整行都应是 ' +
          probe.allScoped +
          '，但 token ' +
          JSON.stringify(token.text) +
          ' 实际 ' +
          describeToken(token)
        );
      }
    }
    return null;
  }
  if (probe.seq) return checkSeq(lineObj.tokens, probe.seq);

  const token = findToken(lineObj.tokens, probe.text, probe.nth ?? 0);
  if (!token) {
    return (
      '找不到 token ' +
      JSON.stringify(probe.text) +
      '（第 ' +
      ((probe.nth ?? 0) + 1) +
      ' 次出现）；该行 token：' +
      lineObj.tokens.map((t) => JSON.stringify(t.text)).join(' ')
    );
  }
  if (probe.unscoped && token.scopes.length !== 0) {
    return 'token ' + JSON.stringify(probe.text) + ' 期望「无 scope」，实际 ' + describeToken(token);
  }
  if (probe.scope && !hasScope(token, probe.scope)) {
    return 'token ' + JSON.stringify(probe.text) + ' 期望 ' + probe.scope + '，实际 ' + describeToken(token);
  }
  if (probe.noScope && hasScope(token, probe.noScope)) {
    return 'token ' + JSON.stringify(probe.text) + ' 不应有 ' + probe.noScope + '，实际 ' + describeToken(token);
  }
  return null;
}

function runAbsent(scope, lineObj) {
  const hit = lineObj.tokens.find((t) => hasScope(t, scope));
  return hit
    ? '不应出现 ' + scope + '，但 token ' + JSON.stringify(hit.text) + ' 命中（' + describeToken(hit) + '）'
    : null;
}

function evalAssertion(assertion, corpus) {
  let lines;
  let position;

  if (assertion.file) {
    const entry = corpus.get(assertion.file);
    if (!entry) return { ok: false, position: assertion.file, failures: ['语料里没有 ' + assertion.file] };
    const index = entry.lines.findIndex((l) => l.text.includes(assertion.find));
    if (index < 0) {
      return { ok: false, position: assertion.file, failures: ['找不到锚点 ' + JSON.stringify(assertion.find)] };
    }
    const span = assertion.lineSpan ?? 1;
    lines = entry.lines.slice(index, index + span);
    position = assertion.file + ':' + (index + 1);
  } else {
    lines = tokenizeLines(assertion.code.split('\n'));
    position = '内联片段';
  }

  const failures = [];
  for (const probe of assertion.probes || []) {
    const line = lines[probe.line ?? 0];
    if (!line) {
      failures.push('第 ' + ((probe.line ?? 0) + 1) + ' 行不存在');
      continue;
    }
    const problem = runProbe(probe, line);
    if (problem) failures.push('第 ' + ((probe.line ?? 0) + 1) + ' 行：' + problem);
  }
  for (const probe of assertion.absent || []) {
    const line = lines[probe.line ?? 0];
    if (!line) {
      failures.push('第 ' + ((probe.line ?? 0) + 1) + ' 行不存在（absent 检查）');
      continue;
    }
    const problem = runAbsent(probe.scope, line);
    if (problem) failures.push('第 ' + ((probe.line ?? 0) + 1) + ' 行：' + problem);
  }

  return { ok: failures.length === 0, position, failures };
}

// ---------------------------------------------------------------------------
// 报告
// ---------------------------------------------------------------------------
function pct(part, total) {
  return total === 0 ? '0%' : ((part / total) * 100).toFixed(1) + '%';
}

function buildReport({ structureResults, assertionResults, corpus, corpusFiles, stats, scopesUsed }) {
  const out = [];
  const push = (s = '') => out.push(s);

  const failedAssertions = assertionResults.filter((r) => !r.ok);
  const failedStructure = structureResults.filter((r) => !r.ok);
  const assertScopes = new Set();
  for (const assertion of ASSERTIONS) {
    for (const probe of assertion.probes || []) {
      if (probe.scope) assertScopes.add(probe.scope);
      if (probe.allScoped) assertScopes.add(probe.allScoped);
      if (probe.seq) probe.seq.forEach((s) => s.scope && assertScopes.add(s.scope));
    }
  }

  push('# Henosis TextMate 语法校验报告');
  push();
  push('> 本文件由 `node tools/grammar-check/run.mjs` 生成，请勿手改。');
  push();
  push('| 项 | 值 |');
  push('|---|---|');
  push('| 语法文件 | `syntaxes/henosis.tmLanguage.json`（scopeName `' + SCOPE_NAME + '`，fileTypes `["henosis"]`） |');
  push('| 语料目录 | `' + examplesDisplay + '/`（相对仓库根） |');
  push('| 示例文件 | ' + corpusFiles.length + ' 个 `.henosis`，共 ' + stats.lines + ' 行 |');
  push('| token | ' + stats.tokens + ' 个；无 scope ' + stats.unscoped + ' 个（' + pct(stats.unscoped, stats.tokens) + '）；空白 token 不计入清单 |');
  push('| 断言 | ' + assertionResults.length + ' 条：PASS ' + (assertionResults.length - failedAssertions.length) + ' / FAIL ' + failedAssertions.length + ' |');
  push('| 语法结构自检 | ' + structureResults.length + ' 项：PASS ' + (structureResults.length - failedStructure.length) + ' / FAIL ' + failedStructure.length + ' |');
  push('| 语料 tokenize | ' + (stats.errors === 0 ? '全部通过，无异常' : stats.errors + ' 处异常') + ' |');
  push('| 语料命中 scope | ' + scopesUsed.size + ' 个（设计表 ' + DESIGN_SCOPES.length + ' 个） |');
  push();

  push('## 1. 语法文件结构自检');
  push();
  push('| # | 检查项 | 结果 |');
  push('|---|---|---|');
  structureResults.forEach((r, i) => {
    push('| ' + (i + 1) + ' | ' + r.desc + ' | ' + (r.ok ? 'PASS' : 'FAIL：' + r.detail) + ' |');
  });
  push();

  push('## 2. 断言结果（片段 → 期望 scope）');
  push();
  push('| # | 断言 | 位置 | 结果 |');
  push('|---|---|---|---|');
  assertionResults.forEach((r, i) => {
    push('| ' + (i + 1) + ' | ' + r.desc + ' | ' + r.position + ' | ' + (r.ok ? 'PASS' : 'FAIL') + ' |');
  });
  push();

  if (failedAssertions.length) {
    push('### 失败明细');
    push();
    failedAssertions.forEach((r, i) => {
      push((i + 1) + '. `' + r.position + '` — ' + r.desc);
      r.failures.forEach((f) => push('   - ' + f));
    });
    push();
  }

  push('## 3. 每个示例的 token 概况');
  push();
  push('| 文件 | 行 | token | 有 scope | 无 scope |');
  push('|---|---:|---:|---:|---:|');
  for (const file of corpusFiles) {
    const entry = corpus.get(file);
    let scoped = 0;
    let unscoped = 0;
    for (const line of entry.lines) {
      for (const token of line.tokens) {
        if (token.scopes.length) scoped += 1;
        else if (token.text.trim() !== '') unscoped += 1;
      }
    }
    push('| `' + file + '` | ' + entry.lines.length + ' | ' + (scoped + unscoped) + ' | ' + scoped + ' | ' + unscoped + ' |');
  }
  push();

  push('## 4. 未命中任何 scope 的 token 清单');
  push();
  push('中性兜底是允许的（拿不准就不染色），但必须可见，方便人工判断是不是漏染。');
  push('下面是每个示例里「除根 scope 外一层都没有」的 token，按行列出（纯空白 token 已略过）。');
  push();
  for (const file of corpusFiles) {
    const entry = corpus.get(file);
    const rows = [];
    entry.lines.forEach((line, index) => {
      const bare = line.tokens
        .filter((t) => t.scopes.length === 0 && t.text.trim() !== '')
        .map((t) => '`' + t.text + '`');
      if (bare.length) rows.push('- L' + (index + 1) + ': ' + bare.join(' '));
    });
    push('### ' + file);
    push();
    if (rows.length === 0) {
      push('- （没有无 scope 的 token）');
    } else {
      rows.slice(0, 600).forEach((r) => push(r));
      if (rows.length > 600) push('- （共 ' + rows.length + ' 行，上面只列前 600 行）');
    }
    push();
  }

  push('## 5. 设计表 ' + DESIGN_SCOPES.length + ' 个 scope 的覆盖');
  push();
  push('「语料命中」= 该 scope 在示例语料里实际出现过；「断言覆盖」= 断言表里有条目钉住它。');
  push();
  push('| # | scope | 说明 | 语料命中 | 断言覆盖 |');
  push('|---|---|---|---|---|');
  DESIGN_SCOPES.forEach(([scope, text], i) => {
    push(
      '| ' +
        (i + 1) +
        ' | `' +
        scope +
        '` | ' +
        text +
        ' | ' +
        (scopesUsed.has(scope) ? '是' : '—') +
        ' | ' +
        (assertScopes.has(scope) ? '是' : '—') +
        ' |',
    );
  });
  push();
  push('`comment.block.henosis` 属于设计表里就注明「corpus 未使用」的一项：块注释没有示例样本，');
  push('但 grammar 里保留了规则，词法器也支持（lexer.rs），不因缺样本判失败。');
  push();

  return out.join('\n') + '\n';
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------
async function main() {
  console.log('Henosis TextMate 语法校验');
  console.log('语法文件：' + path.relative(REPO_ROOT, GRAMMAR_PATH).split(path.sep).join('/'));
  console.log('语料目录：' + examplesDisplay + '/（相对仓库根）');
  console.log('');

  let json;
  try {
    const loaded = await loadGrammarAndEngine();
    json = loaded.json;
    GRAMMAR = loaded.grammar;
  } catch (error) {
    console.error('加载失败：' + ((error && error.message) || error));
    process.exitCode = 1;
    return;
  }
  console.log('grammar 已加载：scopeName=' + SCOPE_NAME + '（vscode-textmate + vscode-oniguruma wasm）');
  console.log('');

  const structureResults = buildStructureChecks(json).map((check) => {
    let detail = null;
    try {
      detail = check.run();
    } catch (error) {
      detail = String((error && error.message) || error);
    }
    return { desc: check.desc, ok: detail === null, detail };
  });
  console.log('—— 语法结构自检 ——');
  structureResults.forEach((r) => {
    console.log((r.ok ? 'PASS' : 'FAIL') + '  ' + r.desc + (r.ok ? '' : '  → ' + r.detail));
  });
  console.log('');

  if (!existsSync(EXAMPLES_DIR)) {
    console.error('语料目录不存在：' + EXAMPLES_DIR);
    console.error('可通过环境变量 HENOSIS_EXAMPLES=<目录> 指定语料目录。');
    process.exitCode = 1;
    return;
  }

  const corpusFiles = listExampleFiles(EXAMPLES_DIR);
  const corpus = new Map();
  const stats = { lines: 0, tokens: 0, unscoped: 0, errors: 0 };
  const scopesUsed = new Set();
  for (const file of corpusFiles) {
    const rawText = readFileSync(path.join(EXAMPLES_DIR, file), 'utf8');
    const rawLines = rawText.split('\n').map((l) => l.replace(/\r$/, ''));
    if (rawLines.length && rawLines[rawLines.length - 1] === '') rawLines.pop();
    let tokenized;
    try {
      tokenized = tokenizeLines(rawLines);
    } catch (error) {
      stats.errors += 1;
      console.error('FAIL  ' + file + ' tokenize 异常：' + ((error && error.message) || error));
      corpus.set(file, { lines: [] });
      continue;
    }
    for (const line of tokenized) {
      stats.lines += 1;
      for (const token of line.tokens) {
        stats.tokens += 1;
        if (token.scopes.length) {
          token.scopes.forEach((s) => scopesUsed.add(s));
        } else if (token.text.trim() !== '') {
          stats.unscoped += 1;
        }
      }
    }
    corpus.set(file, { lines: tokenized });
  }
  console.log(
    '语料：' +
      corpusFiles.length +
      ' 个 .henosis，' +
      stats.lines +
      ' 行，' +
      stats.tokens +
      ' 个 token，无 scope ' +
      stats.unscoped +
      ' 个',
  );
  console.log('');

  const assertionResults = ASSERTIONS.map((assertion) => {
    const result = evalAssertion(assertion, corpus);
    return { ...result, desc: assertion.desc };
  });
  console.log('—— 断言表 ——');
  assertionResults.forEach((r, i) => {
    const no = String(i + 1).padStart(2, '0');
    if (r.ok) {
      console.log('PASS  #' + no + ' ' + r.desc + '  (' + r.position + ')');
    } else {
      console.log('FAIL  #' + no + ' ' + r.desc + '  (' + r.position + ')');
      r.failures.forEach((f) => console.log('        ' + f));
    }
  });
  console.log('');

  const failedAssertions = assertionResults.filter((r) => !r.ok).length;
  const failedStructure = structureResults.filter((r) => !r.ok).length;
  console.log('—— 汇总 ——');
  console.log(
    '断言 ' +
      assertionResults.length +
      ' 条：PASS ' +
      (assertionResults.length - failedAssertions) +
      ' / FAIL ' +
      failedAssertions,
  );
  console.log(
    '结构自检 ' + structureResults.length + ' 项：PASS ' + (structureResults.length - failedStructure) + ' / FAIL ' + failedStructure,
  );
  console.log('语料 ' + corpusFiles.length + ' 个文件：' + (stats.errors === 0 ? '全部 tokenize 无异常' : stats.errors + ' 个异常'));
  console.log(
    '设计表 ' +
      DESIGN_SCOPES.length +
      ' 个 scope：语料命中 ' +
      DESIGN_SCOPES.filter(([s]) => scopesUsed.has(s)).length +
      ' 个（详见 report.md 第 5 节）',
  );

  const report = buildReport({ structureResults, assertionResults, corpus, corpusFiles, stats, scopesUsed });
  writeFileSync(REPORT_PATH, report, 'utf8');
  console.log('报告：' + path.relative(REPO_ROOT, REPORT_PATH).split(path.sep).join('/'));

  if (failedAssertions || failedStructure || stats.errors) {
    process.exitCode = 1;
    console.log('结果：FAIL');
  } else {
    console.log('结果：PASS');
  }
}

await main();

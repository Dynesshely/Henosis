#!/usr/bin/env node
/**
 * Henosis 扩展：**补全回归**的离线冒烟测试（纯 Node，不需要 VS Code）。
 *
 * 直接 spawn `<henosis> lsp --stdio`，走真实 stdio + JSON-RPC，对若干「用户真的会敲」
 * 的场景发 `textDocument/completion`，按**包含式**断言判定：
 *
 *   - 服务端新增成员**不算失败**（只要求表里的那些还在）；
 *   - 缺了 / 退化了（例如前置点闭合集又混进了 hex）才算失败。
 *
 * 这不是补全规则的第二套实现：断言的期望值来自 README「补全能补什么」，
 * 规则本身只在 `henosis` 可执行文件里。这条脚本的价值是：服务端能力变化时
 * 扩展这边能自动发现「编辑器里补全坏了」。
 *
 * 用法：
 *   node tools/completion-smoke/run.mjs [--exe <路径>]
 * 也可用环境变量 HENOSIS_EXE。默认 `<repo>/target/debug/henosis(.exe)`。
 */
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');
const REPO_ROOT = path.resolve(extensionRoot, '..', '..');
const DEFAULT_EXE = path.join(REPO_ROOT, 'target', 'debug', process.platform === 'win32' ? 'henosis.exe' : 'henosis');

const results = [];
function record(name, ok, summary) {
  results.push({ name, ok });
  console.log((ok ? 'PASS  ' : 'FAIL  ') + name + (summary === undefined ? '' : '  — ' + summary));
}

function parseArgs(argv) {
  const options = { exe: '' };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === '--exe') {
      options.exe = argv[index + 1] ?? '';
      index += 1;
    } else if (arg.startsWith('--exe=')) {
      options.exe = arg.slice('--exe='.length);
    } else if (arg === '--help' || arg === '-h') {
      console.log('用法：node tools/completion-smoke/run.mjs [--exe <henosis 可执行文件>]');
      process.exit(0);
    } else {
      console.error('未知参数：' + arg);
      process.exit(1);
    }
  }
  return options;
}

function pickExe(fromArg) {
  const candidates = [];
  if (fromArg !== '') candidates.push({ source: '--exe', value: fromArg });
  if (process.env.HENOSIS_EXE) candidates.push({ source: 'HENOSIS_EXE', value: process.env.HENOSIS_EXE });
  if (existsSync(DEFAULT_EXE)) candidates.push({ source: '默认本机路径', value: DEFAULT_EXE });
  if (candidates.length === 0) {
    console.error('找不到 henosis 可执行文件：请用 --exe <路径> 或环境变量 HENOSIS_EXE 指定。');
    process.exit(1);
  }
  const chosen = candidates[0];
  if (!existsSync(chosen.value)) {
    console.error('henosis 可执行文件不存在：' + chosen.value + '（来自 ' + chosen.source + '）');
    process.exit(1);
  }
  return chosen.value;
}

/** 极简 LSP 客户端：只做 Content-Length 分帧，够用来问补全。 */
class LspProbe {
  constructor(exe, cwd) {
    this.messages = [];
    this.stderr = '';
    this.buffer = Buffer.alloc(0);
    this.nextId = 1;
    this.child = spawn(exe, ['lsp', '--stdio'], { stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true, cwd });
    this.child.stdout.on('data', (chunk) => this.#onData(chunk));
    this.child.stderr.on('data', (chunk) => {
      this.stderr += chunk.toString('utf8');
      if (this.stderr.length > 64 * 1024) this.stderr = this.stderr.slice(-64 * 1024);
    });
    this.exited = new Promise((resolve) => {
      this.child.on('exit', (code, signal) => resolve({ code, signal }));
    });
  }

  #onData(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    for (;;) {
      const headerEnd = this.buffer.indexOf('\r\n\r\n');
      if (headerEnd < 0) return;
      const header = this.buffer.subarray(0, headerEnd).toString('ascii');
      const match = /Content-Length:\s*(\d+)/i.exec(header);
      if (match === null) {
        this.buffer = this.buffer.subarray(headerEnd + 4);
        continue;
      }
      const length = Number(match[1]);
      const bodyStart = headerEnd + 4;
      if (this.buffer.length < bodyStart + length) return;
      const body = this.buffer.subarray(bodyStart, bodyStart + length).toString('utf8');
      this.buffer = this.buffer.subarray(bodyStart + length);
      try {
        this.messages.push(JSON.parse(body));
      } catch {
        // 非 JSON 的帧直接忽略。
      }
    }
  }

  send(message) {
    const body = JSON.stringify({ jsonrpc: '2.0', ...message });
    this.child.stdin.write('Content-Length: ' + Buffer.byteLength(body, 'utf8') + '\r\n\r\n' + body);
  }

  request(method, params) {
    const id = this.nextId++;
    const promise = this.waitFor((message) => message.id === id, 20_000);
    this.send({ id, method, params });
    return promise;
  }

  notify(method, params) {
    this.send({ method, params });
  }

  waitFor(predicate, timeoutMs = 20_000) {
    return new Promise((resolve) => {
      const started = Date.now();
      const timer = setInterval(() => {
        for (const message of this.messages) {
          if (predicate(message)) {
            clearInterval(timer);
            resolve(message);
            return;
          }
        }
        if (Date.now() - started > timeoutMs) {
          clearInterval(timer);
          resolve(undefined);
        }
      }, 25);
    });
  }

  async close() {
    try {
      this.child.stdin.end();
    } catch {
      // 忽略
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
    if (this.child.exitCode === null) {
      this.child.kill();
    }
    return this.exited;
  }
}

/**
 * 场景表。`includes` / `excludes` 都是**精确 label 匹配**：
 * 新增成员不会让断言失败，缺了或退化了才会。
 */
const SCENARIOS = [
  {
    name: 'record Todo 的成员（todo.）',
    text:
      'record Todo {\n' +
      '    id: Integer\n' +
      '    title: String\n' +
      '    done: Boolean\n' +
      '}\n' +
      '\n' +
      'let todo = Todo(id: 1, title: "x", done: false)\n' +
      'todo.',
    includes: ['id', 'title', 'done'],
    excludes: ['let', 'fn', 'if', 'while', 'return', 'record', 'import', 'type'],
  },
  {
    name: '标准库门面（Regex.）',
    text: 'let re = Regex.',
    includes: ['compile', 'isMatch', 'replace'],
  },
  {
    name: '前置点闭合选项集（name.to(.）',
    text: 'fn greet(name: String) {\n    let lower = name.to(.',
    includes: ['upper', 'lower', 'title'],
    excludes: ['hex'],
  },
  {
    name: '命名实参（greet(）',
    text: 'fn greet(name: String, punct: String) {\n}\n\ngreet(',
    includes: ['name', 'punct'],
    // 命名实参现在也插入 snippet tabstop：`name: ${1}`。
    insertTextSuffix: { labels: ['name', 'punct'], suffix: ': ${1}' },
  },
  {
    name: '函数补全 snippet（gre）',
    text: 'fn greet(name: String, age: Integer) {\n}\n\ngre',
    includes: ['greet(name: String, age: Integer)'],
    expectItems: [
      {
        label: 'greet(name: String, age: Integer)',
        insertText: 'greet(${1:name}, ${2:age})',
        insertTextFormat: 2,
        filterText: 'greet',
      },
    ],
  },
  {
    name: '修饰器（let a: int with ）',
    text: 'let a: int with ',
    includes: [
      'positive-only',
      'negative-only',
      'signed',
      'unsigned',
      'not-zero',
      'preferred-binary-format',
      '32b',
      '64b',
    ],
  },
  {
    // 层名即模块路径第一段（0032 D4）：@ 之后先给层名，再给该层下的模块名。
    // 期望值对应 docs/stdlib/**/*.md 的机械投影（src/stdlib_members.rs 的 STD_MODULES）。
    name: 'import 层名（import @）',
    text: 'import @',
    includes: ['core', 'std'],
    excludes: ['web', 'data', 'db', 'random', 'term', 'text'],
  },
  {
    name: 'import std 层模块名（import @std/）',
    text: 'import @std/',
    includes: ['fs', 'net', 'process', 'test'],
    excludes: ['core', 'web', 'data', 'db', 'random', 'term', 'text'],
  },
  {
    name: 'import core 层模块名（import @core/）',
    text: 'import @core/',
    includes: ['integer', 'iter', 'text', 'time'],
  },
  {
    // 前缀过滤同样按表：@st 只剩层名 std（@std/ 之下没有以 st 开头的模块）。
    name: 'import 层名前缀（import @st）',
    text: 'import @st',
    includes: ['std'],
    excludes: ['core'],
  },
  {
    name: 'import 项目命名空间无索引（import @app/）',
    text: 'import @app/',
    excludes: ['core', 'std', 'fs', 'net'],
  },
  {
    // 内建也是可调用项：必须带括号与参数占位（不能只有裸名字）。
    name: '内建函数前缀（pri）',
    text: 'pri',
    includes: ['print'],
    expectItems: [
      { label: 'print', insertText: 'print(${1:value})', insertTextFormat: 2 },
    ],
  },
  {
    // 用户实测缺口：定长空列表 [ ... n ] 之后接 filled with <expr>（0028）。
    name: '定长列表后的 filled with（[ ... n ] fi）',
    text: 'fn f(n: Integer) {\n    let arr = [ ... n ] fi',
    includes: ['filled with expression'],
    expectItems: [
      {
        label: 'filled with expression',
        insertText: 'filled with ${1:expression}',
        insertTextFormat: 2,
      },
    ],
  },
  {
    name: '后置 when（print(1) wh）',
    text: 'fn f() {\n    print(1) wh',
    includes: ['when condition'],
    expectItems: [
      { label: 'when condition', insertText: 'when ${1:condition}', insertTextFormat: 2 },
    ],
  },
  {
    name: '引用传参（swap(a, b) by）',
    text: 'fn f(a: Integer, b: Integer) {\n    swap(a, b) by',
    includes: ['by ref', 'by value'],
    expectItems: [{ label: 'by ref', insertText: 'by ref', insertTextFormat: 2 }],
  },
  {
    name: '分区循环（for i, x in arr wi）',
    text: 'fn f(arr: List<Integer>) {\n    for i, x in arr wi',
    includes: ['with count parts'],
    expectItems: [
      {
        label: 'with count parts',
        insertText: 'with ${1:count} parts',
        insertTextFormat: 2,
      },
    ],
  },
  {
    name: '补偿子句（} on）',
    text: 'transaction {\n    step(1)\n}\non',
    includes: ['on fail'],
    expectItems: [
      {
        label: 'on fail',
        insertText: 'on fail (${1:error}) => {\n\t${2}\n}',
        insertTextFormat: 2,
      },
    ],
  },
  {
    name: '错误断言（exp）',
    text: 'fn f() {\n    exp',
    includes: ['expect error'],
    expectItems: [
      { label: 'expect error', insertText: 'expect error { ${1:expression} }', insertTextFormat: 2 },
    ],
  },
  {
    // 标准库静态函数的实参位置：按签名给命名实参占位。
    // Math.abs 已收录进 docs 生成表（math.md：`Math.abs(x: T) -> T`），所以参数名是 x。
    // 这里曾经期望 value——那是 Math 库还没写进文档时的占位名。
    name: '标准库实参（Math.abs(）',
    text: 'let x = Math.abs(',
    includes: ['x'],
    expectItems: [
      { label: 'x', insertText: 'x: ${1}', insertTextFormat: 2 },
    ],
  },
  {
    name: 'while 结构（while）',
    text: 'fn f() {\n    while',
    includes: ['while'],
    expectItems: [
      {
        label: 'while',
        insertText: 'while ${1:condition} {\n\t${2}\n}',
        insertTextFormat: 2,
      },
    ],
  },

  // ——— 近期新增语法（0028 起的 then / filled with / 元编程 / 二级命名空间）的补全 ———
  {
    name: '表达式 then（let a = 1 th）',
    text: 'fn f() {\n    let a = 1 th',
    includes: ['then ...'],
    expectItems: [{ label: 'then ...', insertText: 'then ${1:}', insertTextFormat: 2 }],
  },
  {
    // 曾经的服务端缺口：return / break / continue 不在 KEYWORD_SNIPPETS 里；现已补齐。
    name: 'return 关键字（ret）',
    text: 'fn f() {\n    ret',
    includes: ['return'],
    expectItems: [
      { label: 'return', insertText: 'return ${1:expression}', insertTextFormat: 2 },
    ],
  },
  {
    name: 'break 关键字（bre）',
    text: 'fn f() {\n    bre',
    includes: ['break'],
    expectItems: [
      { label: 'break', insertText: 'break when ${1:condition}', insertTextFormat: 2 },
    ],
  },
  {
    name: 'break when（break wh）',
    text: 'fn f(i: Integer) {\n    break wh',
    includes: ['when condition'],
    expectItems: [{ label: 'when condition', insertText: 'when ${1:condition}', insertTextFormat: 2 }],
  },
  {
    name: 'comptime（com，语句起始）',
    text: 'fn f() {\n    com',
    includes: ['comptime'],
  },
  {
    name: 'quote（quo，语句起始）',
    text: 'fn f() {\n    quo',
    includes: ['quote'],
  },
  {
    // quote / comptime 也是表达式（let q = quote { … }）：表达式位置同样要给候选。
    name: 'quote 在表达式位置（let q = quo）',
    text: 'fn f() {\n    let q = quo',
    includes: ['quote'],
    expectItems: [
      { label: 'quote', insertText: 'quote {\n\t${1}\n}', insertTextFormat: 2 },
    ],
  },
  {
    name: '二级命名空间 Math.Constants. 前缀',
    text: 'let p = Math.Constants.',
    includes: ['Pi', 'E'],
  },
  {
    name: '二级命名空间 Time.Constants. 前缀',
    text: 'let t = Time.Constants.',
    includes: ['Iso8601'],
  },
];

/** 完成结果可能是 CompletionItem[] 或 CompletionList（{ items }）。 */
function normaliseItems(result) {
  if (Array.isArray(result)) {
    return result;
  }
  if (result !== null && typeof result === 'object' && Array.isArray(result.items)) {
    return result.items;
  }
  return undefined;
}

function positionOf(scenario) {
  if (scenario.position !== undefined) {
    return scenario.position;
  }
  const lines = scenario.text.split('\n');
  return { line: lines.length - 1, character: lines[lines.length - 1].length };
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const exe = pickExe(options.exe);
  // 场景表的期望值对应的是「扩展自己的设置解析」，环境变量 HENOSIS_EXE 在这里已经被
  // pickExe 消费掉了；不删掉会让扩展侧（run-with-lsp 等）被环境变量改写。
  delete process.env.HENOSIS_EXE;

  console.log('henosis CLI：' + exe);
  console.log('');
  console.log('场景 ' + SCENARIOS.length + ' 个（包含式断言：新增成员不算失败）');
  console.log('');

  const probe = new LspProbe(exe, REPO_ROOT);
  try {
    const init = await probe.request('initialize', {
      processId: process.pid,
      rootUri: 'file:///' + REPO_ROOT.replace(/\\/g, '/').replace(/^\/+/, ''),
      capabilities: { textDocument: { synchronization: { dynamicRegistration: false } } },
      workspaceFolders: [],
    });
    if (init === undefined || init.error !== undefined) {
      throw new Error('initialize 失败：' + JSON.stringify(init?.error ?? '没有响应'));
    }
    probe.notify('initialized', {});

    const uri = 'file:///henosis-completion-smoke/smoke.henosis';
    const first = SCENARIOS[0];
    probe.notify('textDocument/didOpen', {
      textDocument: { uri, languageId: 'henosis', version: 1, text: first.text },
    });

    let version = 1;
    for (let index = 0; index < SCENARIOS.length; index += 1) {
      const scenario = SCENARIOS[index];
      // 每个场景都用独立的 didChange 重置整篇文档，避免上一个场景的声明污染这一个。
      version += 1;
      probe.notify('textDocument/didChange', {
        textDocument: { uri, version },
        contentChanges: [{ text: scenario.text }],
      });
      await new Promise((resolve) => setTimeout(resolve, 30));

      const position = positionOf(scenario);
      const response = await probe.request('textDocument/completion', {
        textDocument: { uri },
        position,
        context: { triggerKind: 1 },
      });
      const items = normaliseItems(response?.result);
      const problems = [];
      if (response === undefined) {
        problems.push('没有响应');
      } else if (response.error !== undefined) {
        problems.push('协议错误 ' + JSON.stringify(response.error));
      } else if (items === undefined) {
        problems.push('返回值不是 CompletionItem[] / CompletionList：' + JSON.stringify(response.result));
      }

      const labels = items === undefined ? [] : items.map((item) => String(item.label));
      const labelSet = new Set(labels);
      for (const expected of scenario.includes ?? []) {
        if (!labelSet.has(expected)) {
          problems.push('缺少 ' + expected);
        }
      }
      for (const forbidden of scenario.excludes ?? []) {
        if (labelSet.has(forbidden)) {
          problems.push('不该出现 ' + forbidden);
        }
      }
      for (const expected of scenario.expectItems ?? []) {
        const item = items === undefined
          ? undefined
          : items.find((candidate) => String(candidate.label) === expected.label);
        if (item === undefined) {
          problems.push('缺少 ' + expected.label);
          continue;
        }
        for (const key of ['insertText', 'insertTextFormat', 'filterText']) {
          if (expected[key] !== undefined && item[key] !== expected[key]) {
            problems.push(
              expected.label + ' 的 ' + key + ' 期望 ' + JSON.stringify(expected[key]) +
                '（实际 ' + JSON.stringify(item[key]) + '）',
            );
          }
        }
      }
      if (scenario.insertTextSuffix !== undefined && items !== undefined) {
        for (const label of scenario.insertTextSuffix.labels) {
          const item = items.find((candidate) => String(candidate.label) === label);
          const insertText = item === undefined ? undefined : item.insertText;
          const text = typeof insertText === 'string' ? insertText : label;
          if (!text.endsWith(scenario.insertTextSuffix.suffix)) {
            problems.push(label + ' 的 insertText 不是以 ' + JSON.stringify(scenario.insertTextSuffix.suffix) + ' 结尾（实际 ' + JSON.stringify(text) + '）');
          }
        }
      }

      record(
        '场景 ' + (index + 1) + '：' + scenario.name,
        problems.length === 0,
        problems.length === 0
          ? labels.length + ' 个候选（' + labels.slice(0, 8).join(' ') + (labels.length > 8 ? ' …' : '') + '）'
          : problems.join('；'),
      );
    }
  } finally {
    if (probe.child.exitCode === null) {
      await probe.close();
    }
    if (probe.stderr.trim() !== '') {
      console.log('');
      console.log('服务端 stderr（截断到 2000 字符）：');
      console.log(probe.stderr.trim().slice(0, 2_000));
    }
  }

  console.log('');
  const failed = results.filter((item) => !item.ok);
  console.log('汇总：' + (results.length - failed.length) + ' / ' + results.length + ' 项通过');

  process.exitCode = failed.length === 0 ? 0 : 1;
}

main().catch((error) => {
  console.error('校验脚本自身异常：' + (error instanceof Error ? error.stack : String(error)));
  process.exitCode = 1;
});

#!/usr/bin/env node
/**
 * Henosis 扩展：hover 的内置词法契约检查（纯 Node，不需要 VS Code）。
 *
 * 直接 spawn `<henosis 可执行文件> lsp --stdio`，按 Content-Length 分帧收发 JSON-RPC，
 * 对 docs/ecosystem/lsp.md 里「悬停」一行的 5 类内置词法各断言一条：
 *
 *   1. 绑定关键字 `var`（可变量）—— 必须注明可变
 *   2. 控制关键字 `then` —— 必须提到 0028，且说明值取左侧
 *   3. 内建类型 `Integer` —— 说明 + 别名（别名来自 describe --json 的 type_aliases）
 *   4. 内建函数 `print` —— 带签名
 *   5. 选项集成员 `.warn` —— 日志级别，且顺序写清
 *
 * 另有一组**声明符号**（函数签名 / 泛型类型 / record 字段表 / 重载 / 字段）：
 * 这些是 `symbols.rs` 的符号表 + `lsp.rs` 的渲染契约，断了就退化成
 * `fn add: Integer`、`xs: List`、`record P` 这种「只给外层名」的旧形态。
 *
 * 还有一组**多词固定搭配**（`filled with` / `by ref` / `on fail` / …）：
 * 搭配里的每个实词都必须拿到**同一条**说明，且 `range` 精确覆盖整条搭配
 * （起点是第一个词的起点、终点是最后一个词的终点）—— 被拆成两条独立 hover 就是错的。
 *
 * 内容断言一律**包含式**：内容里出现关键签名/关键词即通过，不逐字锁文案
 * （文案会随文档改，锁死会让这里天天红）。多词搭配另加**精确**的 range 断言，
 * 因为「一条说明盖住整串」才是这次要保的行为。
 *
 * 用法：
 *   node editors/vscode/tools/hover-check/run.mjs [--exe <henosis 可执行文件>]
 * 也可用环境变量 HENOSIS_EXE。
 */
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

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
      console.log('用法：node editors/vscode/tools/hover-check/run.mjs [--exe <路径>]');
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
  if (fromArg !== '') candidates.push({ source: '命令行参数', value: fromArg });
  if (process.env.HENOSIS_EXE) candidates.push({ source: 'HENOSIS_EXE', value: process.env.HENOSIS_EXE });
  if (existsSync(DEFAULT_EXE)) candidates.push({ source: '默认本机路径', value: DEFAULT_EXE });
  if (candidates.length === 0) {
    console.error('找不到 henosis 可执行文件：请用 --exe 或环境变量 HENOSIS_EXE 指定。');
    process.exit(1);
  }
  const chosen = candidates[0];
  if (!existsSync(chosen.value)) {
    console.error('henosis 可执行文件不存在：' + chosen.value + '（来自 ' + chosen.source + '）');
    process.exit(1);
  }
  return chosen.value;
}

// ---- 传输层：与 tools/lsp-smoke/run.mjs 同一套 Content-Length 分帧，直接沿用 ----

/** 极简 LSP 客户端：只做 Content-Length 分帧，够用来验证契约。 */
class LspProbe {
  constructor(exe, cwd) {
    this.messages = [];
    this.stderr = '';
    this.buffer = Buffer.alloc(0);
    this.nextId = 1;
    this.child = spawn(exe, ['lsp', '--stdio'], {
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
      cwd,
    });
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
        // 头部不可解析：丢掉这一段，避免死循环。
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
    const promise = this.#waitFor((message) => message.id === id, 15_000);
    this.send({ id, method, params });
    return promise;
  }

  notify(method, params) {
    this.send({ method, params });
  }

  /** 等待一条满足条件的消息；超时返回 undefined。 */
  #waitFor(predicate, timeoutMs) {
    const seen = this.messages.length;
    return new Promise((resolve) => {
      const started = Date.now();
      const timer = setInterval(() => {
        for (let index = 0; index < this.messages.length; index += 1) {
          const message = this.messages[index];
          if (predicate(message)) {
            clearInterval(timer);
            resolve(message);
            return;
          }
        }
        if (this.messages.length === seen && Date.now() - started > timeoutMs) {
          clearInterval(timer);
          resolve(undefined);
        } else if (Date.now() - started > timeoutMs) {
          clearInterval(timer);
          resolve(undefined);
        }
      }, 25);
    });
  }

  waitFor(predicate, timeoutMs = 15_000) {
    return this.#waitFor(predicate, timeoutMs);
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
 * 固定的探针文档：每类词法各占一行，列号由 findPosition 现算（不手数列号）。
 * 全部 ASCII，列号即 UTF-16 列，免换算。
 */
const DOC = [
  'var counter = 1',
  'let c = (counter then counter)',
  'fn f(n: Integer) -> Integer {',
  '    print(n)',
  '    log("start", level: .warn)',
  '    return n',
  '}',
  'fn g(n: Integer) -> List<Integer> {',
  '    let xs = [ ... n ] filled with 0',
  '    swap(a, b) by ref',
  '    swap(a, b) by value',
  '    transaction { print(1) } on fail (e) => { print(2) }',
  '    expect error { g(-1) }',
  '    assert counter is not null',
  '    for i, x in xs with 3 parts {',
  '        print(i then x)',
  '    }',
  '    return xs',
  '}',
  // ---- 声明符号：函数签名 / 泛型 / record 字段表 / 重载（见 SYMBOLS）----
  'fn add(a: Integer, b: Integer) -> Integer {',
  '    return a + b',
  '}',
  'fn pick(xs: List<Integer>) -> Map<Text, Integer> {',
  '    return { "k": 1 }',
  '}',
  'record Point {',
  '    px: Integer',
  '    py: Text?',
  '}',
  'record Wide {',
  '    w1: Integer',
  '    w2: Integer',
  '    w3: Integer',
  '    w4: Integer',
  '    w5: Integer',
  '    w6: Integer',
  '    w7: Integer',
  '    w8: Integer',
  '    w9: Integer',
  '}',
  'fn over(a: Integer) -> Integer => a',
  'fn over(b: Text) -> Text => b',
  'let ys: List<Integer> = [1, 2]',
  'let mp: Map<Text, Integer> = { "a": 1 }',
].join('\n') + '\n';

/** 在 DOC 里找 needle 首次出现的 (line, character)。 */
function findPosition(needle, occurrence = 1) {
  let seen = 0;
  for (let line = 0; line < DOC.split('\n').length; line += 1) {
    const text = DOC.split('\n')[line];
    let from = 0;
    for (;;) {
      const index = text.indexOf(needle, from);
      if (index < 0) break;
      seen += 1;
      if (seen === occurrence) return { line, character: index };
      from = index + 1;
    }
  }
  throw new Error('探针文档里找不到 ' + needle + '：\n' + DOC);
}

/** 5 类词法各一条断言；expect 是包含式判据（全部出现即通过）。 */
const CASES = [
  {
    label: '1. 绑定关键字 var（注明可变）',
    needle: 'var',
    expect: ['关键字', 'var', '可变'],
  },
  {
    label: '2. 控制关键字 then（提到 0028，值取左侧）',
    needle: 'then',
    expect: ['0028', '左侧'],
  },
  {
    label: '3. 内建类型 Integer（说明 + 别名）',
    needle: 'Integer',
    expect: ['Integer', 'int'],
  },
  {
    label: '4. 内建函数 print（带签名）',
    needle: 'print',
    expect: ['print(...) -> None'],
  },
  {
    label: '5. 选项集成员 .warn（日志级别与顺序）',
    needle: 'warn',
    expect: ['trace < debug < info < warn < error'],
  },
];

/**
 * 声明符号：这些断言把 hover 从「只剩外层名」拉回完整形态。
 *
 * `forbid` 是**反向判据**（出现即失败）：旧形态的文案必须彻底消失，
 * 否则「补了参数但还留着旧串」的半吊子实现也会绿。
 * `offset` 从 needle 起点再右移几列（用于把光标放到 `fn over` 的 `over` 上）。
 */
const SYMBOLS = [
  {
    label: '13. 函数 hover 显示完整签名（参数名 + 类型 + 返回类型）',
    needle: 'add',
    expect: ['fn add(a: Integer, b: Integer) -> Integer'],
    forbid: ['fn add: Integer'],
  },
  {
    label: '14. 泛型类型保留参数（List<Integer>）',
    needle: 'ys',
    expect: ['binding ys: List<Integer>'],
    forbid: ['binding ys: List\n'],
  },
  {
    label: '15. 多参数泛型保留参数（Map<Text, Integer>）',
    needle: 'mp',
    expect: ['binding mp: Map<Text, Integer>'],
  },
  {
    label: '16. record hover 显示字段表（名字 + 类型）',
    needle: 'Point',
    expect: ['record Point {', 'px: Integer', 'py: Text?'],
    forbid: ['record Point\n'],
  },
  {
    label: '17. record 字段多于 8 个时截断并注明剩余数',
    needle: 'Wide',
    expect: ['record Wide {', 'w1: Integer', 'w8: Integer', '… 另有 1 个'],
    forbid: ['w9: Integer'],
  },
  {
    label: '18. 重载只显示当前这条并注明另有几条',
    needle: 'fn over',
    occurrence: 2,
    offset: 3,
    expect: ['fn over(b: Text) -> Text', '另有 1 个重载'],
    forbid: ['fn over(a: Integer)'],
  },
  {
    label: '19. 普通变量保持 kind + 名字（不加类型时不编造类型）',
    needle: 'counter',
    expect: ['binding counter'],
    forbid: ['binding counter:'],
  },
];

/**
 * 多词固定搭配：`words` 里的每个实词各探一次，必须拿到同一条说明，
 * 且 range 精确覆盖 `phrase`（起点 = 第一个词的起点，终点 = 最后一个词的终点）。
 * `with 3 parts` 的计数是通配槽，不在探针词表里。
 */
const PHRASES = [
  { label: '6. 固定搭配 filled with（定长列表初值）', phrase: 'filled with', words: ['filled', 'with'], expect: ['定长列表'] },
  { label: '7. 固定搭配 by ref（按引用传参）', phrase: 'by ref', words: ['by', 'ref'], expect: ['引用传参'] },
  { label: '8. 固定搭配 by value（按值传参）', phrase: 'by value', words: ['by', 'value'], expect: ['值传参'] },
  { label: '9. 固定搭配 on fail（补偿子句）', phrase: 'on fail', words: ['on', 'fail'], expect: ['补偿'] },
  { label: '10. 固定搭配 expect error（错误断言）', phrase: 'expect error', words: ['expect', 'error'], expect: ['错误断言'] },
  { label: '11. 固定搭配 is not（可空判定）', phrase: 'is not', words: ['is', 'not'], expect: ['可空判定'] },
  {
    label: '12. 固定搭配 with N parts（分区循环）',
    phrase: 'with 3 parts',
    words: ['with', 'parts'],
    // 0031 §5.1 的四条事实：段号、P1 顺序执行、体内禁用项、跨段共享写。
    expect: ['分区', '段号', 'P1 仍顺序执行', '编译期错误', 'Cell'],
  },
];

/** hover 响应的正文：contents 可能是 MarkupContent、字符串，或 MarkedString 数组。 */
function hoverText(result) {
  const contents = result?.contents;
  if (typeof contents === 'string') return contents;
  if (Array.isArray(contents)) {
    return contents
      .map((item) => (typeof item === 'string' ? item : item?.value ?? ''))
      .join('\n');
  }
  return contents?.value ?? '';
}

/** 便于 fail 信息里读的 "行:列–行:列"，range 缺失时明说。 */
function formatRange(range) {
  if (range === undefined || range === null) return '（缺 range）';
  const start = range.start ?? {};
  const end = range.end ?? {};
  return start.line + ':' + start.character + '–' + end.line + ':' + end.character;
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const exe = pickExe(options.exe);
  console.log('henosis CLI：' + exe);
  console.log('探针文档：' + DOC.length + ' 字符，' + DOC.split('\n').length + ' 行');
  console.log('');

  const probe = new LspProbe(exe, REPO_ROOT);
  try {
    const init = await probe.request('initialize', {
      processId: process.pid,
      rootUri: pathToFileURL(REPO_ROOT).toString(),
      capabilities: { textDocument: { hover: { contentFormat: ['markdown', 'plaintext'] } } },
      workspaceFolders: [{ uri: pathToFileURL(REPO_ROOT).toString(), name: 'henosis' }],
    });
    if (init === undefined || init.error !== undefined) {
      throw new Error('initialize 失败：' + JSON.stringify(init?.error ?? null));
    }
    if (init.result?.capabilities?.hoverProvider !== true) {
      record('0. initialize 声明 hoverProvider', false, '服务端没声明 hoverProvider');
      throw new Error('hoverProvider 未声明，后续断言无法进行');
    }
    probe.notify('initialized', {});

    const uri = 'file:///henosis-hover-check/probe.henosis';
    probe.notify('textDocument/didOpen', {
      textDocument: { uri, languageId: 'henosis', version: 1, text: DOC },
    });

    for (const testCase of CASES) {
      const position = findPosition(testCase.needle);
      const response = await probe.request('textDocument/hover', {
        textDocument: { uri },
        position,
      });
      const text = hoverText(response?.result);
      if (response === undefined) {
        record(testCase.label, false, '没有收到 hover 响应');
        continue;
      }
      if (text === '') {
        record(testCase.label, false, 'hover 返回空（定位 " ' + testCase.needle + '" @ ' + position.line + ':' + position.character + '）');
        continue;
      }
      const missing = testCase.expect.filter((part) => !text.includes(part));
      const summary = missing.length === 0
        ? JSON.stringify(text.split('\n').filter((line) => line.trim() !== '').slice(0, 2).join(' / '))
        : '缺 ' + missing.map((part) => JSON.stringify(part)).join(', ');
      record(testCase.label, missing.length === 0, summary);
      if (missing.length > 0) {
        console.log('      实际：' + JSON.stringify(text));
      }
    }

    // 声明符号：函数签名 / 泛型 / record 字段表 / 重载。
    for (const symbolCase of SYMBOLS) {
      const at = findPosition(symbolCase.needle, symbolCase.occurrence ?? 1);
      const position = { line: at.line, character: at.character + (symbolCase.offset ?? 0) };
      const response = await probe.request('textDocument/hover', {
        textDocument: { uri },
        position,
      });
      if (response === undefined) {
        record(symbolCase.label, false, '没有收到 hover 响应');
        continue;
      }
      const text = hoverText(response.result);
      if (text === '') {
        record(symbolCase.label, false, 'hover 返回空（' + position.line + ':' + position.character + '）');
        continue;
      }
      const missing = symbolCase.expect.filter((part) => !text.includes(part));
      const found = (symbolCase.forbid ?? []).filter((part) => text.includes(part));
      if (missing.length > 0 || found.length > 0) {
        const reasons = [];
        if (missing.length > 0) reasons.push('缺 ' + missing.map((p) => JSON.stringify(p)).join(', '));
        if (found.length > 0) reasons.push('不该出现 ' + found.map((p) => JSON.stringify(p)).join(', '));
        record(symbolCase.label, false, reasons.join('；'));
        console.log('      实际：' + JSON.stringify(text));
        continue;
      }
      const size = response.result?.range === undefined || response.result?.range === null;
      if (size) {
        record(symbolCase.label, false, '缺 range');
        continue;
      }
      record(symbolCase.label, true, JSON.stringify(text.split('\n').filter((line) => line.trim() !== '').slice(0, 3).join(' / ')));
    }

    // 多词固定搭配：每个**实词**各断言一条 —— 内容包含式，range 精确。
    // 一条搭配被拆成两条独立 hover、或 range 只盖住一个词，都会在这里红。
    for (const phraseCase of PHRASES) {
      const at = findPosition(phraseCase.phrase);
      const expectedRange = {
        start: { line: at.line, character: at.character },
        end: { line: at.line, character: at.character + phraseCase.phrase.length },
      };
      for (const word of phraseCase.words) {
        const label = phraseCase.label + ' · 光标在 ' + word + ' 上';
        const position = { line: at.line, character: at.character + phraseCase.phrase.indexOf(word) };
        const response = await probe.request('textDocument/hover', {
          textDocument: { uri },
          position,
        });
        if (response === undefined) {
          record(label, false, '没有收到 hover 响应');
          continue;
        }
        const text = hoverText(response.result);
        if (text === '') {
          record(label, false, 'hover 返回空（' + position.line + ':' + position.character + '）');
          continue;
        }
        const missing = phraseCase.expect.filter((part) => !text.includes(part));
        if (missing.length > 0) {
          record(label, false, '缺 ' + missing.map((part) => JSON.stringify(part)).join(', '));
          console.log('      实际：' + JSON.stringify(text));
          continue;
        }
        const range = response.result?.range;
        const rangeOk = range?.start?.line === expectedRange.start.line
          && range?.start?.character === expectedRange.start.character
          && range?.end?.line === expectedRange.end.line
          && range?.end?.character === expectedRange.end.character;
        record(
          label,
          rangeOk,
          rangeOk
            ? 'range ' + formatRange(range) + ' 覆盖整条 ' + JSON.stringify(phraseCase.phrase)
            : 'range 不符：实际 ' + formatRange(range) + '，期望 ' + formatRange(expectedRange),
        );
        if (!rangeOk) console.log('      实际：' + JSON.stringify(text));
      }
    }
  } finally {
    if (probe.child.exitCode === null) {
      await probe.close();
    }
  }

  const failed = results.filter((item) => !item.ok);
  console.log('');
  console.log('断言 ' + results.length + ' 条，通过 ' + (results.length - failed.length) + ' 条，失败 ' + failed.length + ' 条');
  if (failed.length > 0) {
    console.log('stderr（服务端）：' + (probe.stderr.trim() || '（空）'));
    process.exit(1);
  }
  process.exit(0);
}

main().catch((error) => {
  console.error('hover-check 异常：' + (error instanceof Error ? error.message : String(error)));
  process.exit(1);
});

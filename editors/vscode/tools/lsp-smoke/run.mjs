#!/usr/bin/env node
/**
 * Henosis 扩展：语言服务器契约的离线冒烟测试（纯 Node，不需要 VS Code）。
 *
 * 直接 spawn `<henosis 可执行文件> lsp --stdio`，按 LSP 的 Content-Length 分帧收发 JSON-RPC，
 * 断言阶段二契约（docs/ecosystem/lsp.md）里声明过的能力真的可用：
 *
 *   1. initialize 的 capabilities：键集合与 `crates/henosis/src/lsp.rs` 的声明一致，且名单里每一项
 *      都由**真服务端**声明、形状正确 —— 名单派生自 `src/capabilities.ts` 与 `lsp.rs`，本文件不手写第二份；
 *   2. didOpen 后收到 textDocument/publishDiagnostics（同一 uri）
 *   3. semanticTokens/full 返回非空 data，且长度是 5 的倍数
 *   4. 服务端声明的 triggerCharacters 不被客户端篡改（只允许服务端给的那些）
 *   5. 文档符号 + 格式化 + hover + definition + references + rename/prepareRename 能返回结果
 *      （不要求内容正确，只要求不报错、形状对；内容正确性由 lsp.rs 的 inline 用例负责）
 *   6. 格式化与 CLI 逐字一致：默认 = `format --stdin`，initializationOptions.format.reindent = true = `format --stdin --reindent`
 *   7. 语义 token 审计：近期新增的 7 类语法（then / 连字符标识符 / filled with /
 *      break when / 可读数字 / quote·comptime·$$...$$ / Math.Constants.Pi）不被误标成 variable；
 *      以及曾经的服务端缺口（return 关键字、Math / Time 接收者、两级常量修饰符、macro 声明名）
 *      都是正式断言——缺口退回去就 FAIL，没有 WARN 放行；
 *   8. shutdown / exit 正常收尾，进程退出码 0
 *
 * 用法：
 *   node tools/lsp-smoke/run.mjs [--exe <henosis 可执行文件>] [--examples <示例目录>]
 * 也可用环境变量 HENOSIS_EXE / HENOSIS_EXAMPLES_DIR。
 */
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, promises as fs, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');
const REPO_ROOT = path.resolve(extensionRoot, '..', '..');
const DEFAULT_EXE = path.join(REPO_ROOT, 'target', 'debug', process.platform === 'win32' ? 'henosis.exe' : 'henosis');
const DEFAULT_EXAMPLES = path.join(REPO_ROOT, 'examples');

const results = [];
function record(name, ok, summary) {
  results.push({ name, ok });
  console.log((ok ? 'PASS  ' : 'FAIL  ') + name + (summary === undefined ? '' : '  — ' + summary));
}

function parseArgs(argv) {
  const options = { exe: '', examples: '' };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === '--exe') {
      options.exe = argv[index + 1] ?? '';
      index += 1;
    } else if (arg.startsWith('--exe=')) {
      options.exe = arg.slice('--exe='.length);
    } else if (arg === '--examples') {
      options.examples = argv[index + 1] ?? '';
      index += 1;
    } else if (arg.startsWith('--examples=')) {
      options.examples = arg.slice('--examples='.length);
    } else if (arg === '--help' || arg === '-h') {
      console.log('用法：node tools/lsp-smoke/run.mjs [--exe <路径>] [--examples <目录>]');
      process.exit(0);
    } else {
      console.error('未知参数：' + arg);
      process.exit(1);
    }
  }
  return options;
}

function pickPath(fromArg, envName, fallback, label) {
  const candidates = [];
  if (fromArg !== '') candidates.push({ source: '命令行参数', value: fromArg });
  if (process.env[envName]) candidates.push({ source: envName, value: process.env[envName] });
  if (existsSync(fallback)) candidates.push({ source: '默认本机路径', value: fallback });
  if (candidates.length === 0) {
    console.error('找不到' + label + '：请用参数或环境变量 ' + envName + ' 指定。');
    process.exit(1);
  }
  const chosen = candidates[0];
  if (!existsSync(chosen.value)) {
    console.error(label + '不存在：' + chosen.value + '（来自 ' + chosen.source + '）');
    process.exit(1);
  }
  return chosen.value;
}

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
 * 选一个「有顶层 fn / type 声明」的示例：documentSymbol 断言才有意义
 * （纯 let 语句的示例本来就不产生文档符号）。
 */
async function pickSample(examplesDir) {
  const hasDeclarations = (text) => /^(fn|type)\s/m.test(text);
  const entries = await fs.readdir(examplesDir, { recursive: true, withFileTypes: true });
  const files = [];
  for (const entry of entries) {
    if (entry.isFile() && entry.name.endsWith('.henosis')) {
      files.push(path.join(entry.parentPath ?? entry.path, entry.name));
    }
  }
  files.sort();
  if (files.length === 0) {
    throw new Error('examples 目录下没有 .henosis 文件：' + examplesDir);
  }
  const preferred = ['basic/06-functions.henosis', 'basic/09-error-handling.henosis', 'demos/01-prettier-loop.henosis']
    .map((relative) => path.join(examplesDir, ...relative.split('/')))
    .filter((candidate) => files.includes(candidate));
  for (const candidate of [...preferred, ...files]) {
    const text = await fs.readFile(candidate, 'utf8');
    if (hasDeclarations(text)) {
      return { file: candidate, text, name: path.relative(examplesDir, candidate).split(path.sep).join('/') };
    }
  }
  const fallback = files[0];
  const text = await fs.readFile(fallback, 'utf8');
  return { file: fallback, text, name: path.relative(examplesDir, fallback).split(path.sep).join('/') };
}

// ---- 服务端能力契约（对着真服务端断言）----
//
// 期望名单**不在这里手写**：那是同一件事的第 N 份拷贝，过去就是这样漂移的。两处派生：
//
//   1. `src/capabilities.ts` 的 `CAPABILITY_PROVIDERS` —— 扩展要展示哪些能力（客户端期待的唯一事实源）；
//   2. `crates/henosis/src/lsp.rs` 的 `initialize` 分支 —— 服务端**源码里**声明了哪些键。
//
// 两者互相独立，缺一不可：只从 `lsp.rs` 派生的话，删掉一个 Provider 声明时期望值会跟着消失，
// 断言仍然绿（这正是要补的盲区）；只有客户端那份名单才能把「服务端忘了声明」钉成红。
//
// 反过来，`capabilities.ts` 会**故意**列出还没实现的能力（好让用户看到缺什么），
// 所以那几项要显式登记在 NOT_DECLARED_YET 里，断言不能替服务端撒谎。

const LSP_RS_PATH = path.join(REPO_ROOT, 'crates', 'henosis', 'src', 'lsp.rs');
const CAPABILITIES_TS_PATH = path.join(extensionRoot, 'src', 'capabilities.ts');
/** 扩展状态栏「推断类型」的提取正则所在文件（与 check:typeui 同一个事实源）。 */
const TYPE_AT_CURSOR_TS_PATH = path.join(extensionRoot, 'src', 'typeAtCursor.ts');

const isPlainObject = (value) => typeof value === 'object' && value !== null && !Array.isArray(value);

const isNonEmptyStringArray = (value) =>
  Array.isArray(value) && value.length > 0 && value.every((item) => typeof item === 'string' && item !== '');

/** 把能力取值压成一行，供 PASS/FAIL 摘要使用。 */
function describeCapabilityValue(value) {
  const text = value === undefined ? '未声明' : JSON.stringify(value);
  return text.length > 120 ? text.slice(0, 117) + '…' : text;
}

/**
 * 服务端**还没**声明（或按设计不声明）的能力 → 原因。
 *
 * 这些项在 `capabilities.ts` 里是故意列出来的，断言必须把它们排除；
 * 一旦服务端真的声明了其中某一项，脚本会打一行 SKIP 提醒把它从这里删掉，免得登记表烂掉。
 */
const NOT_DECLARED_YET = new Map([
  ['diagnosticProvider', '服务端用 push 诊断（textDocument/publishDiagnostics），lsp.rs 不声明该 Provider'],
]);

/**
 * 形状断言：返回 `undefined` 表示通过，否则返回一句人话。
 * 不在表里的能力一律要求 `=== true`（LSP 里绝大多数 Provider 的简写形式）。
 */
const CAPABILITY_SHAPES = {
  completionProvider(value) {
    if (!isPlainObject(value)) return '期望对象（带 triggerCharacters），实际 ' + describeCapabilityValue(value);
    return isNonEmptyStringArray(value.triggerCharacters)
      ? undefined
      : 'triggerCharacters 必须是非空字符串数组，实际 ' + describeCapabilityValue(value.triggerCharacters);
  },
  semanticTokensProvider(value) {
    if (!isPlainObject(value)) return '期望对象（带 legend），实际 ' + describeCapabilityValue(value);
    const legend = value.legend;
    if (!isPlainObject(legend)) return '缺少 legend';
    if (!isNonEmptyStringArray(legend.tokenTypes)) return 'legend.tokenTypes 必须是非空字符串数组';
    if (!isNonEmptyStringArray(legend.tokenModifiers)) return 'legend.tokenModifiers 必须是非空字符串数组';
    if (value.full !== true && !isPlainObject(value.full)) return '没有声明 full';
    return undefined;
  },
  codeActionProvider(value) {
    if (!isPlainObject(value)) return '期望对象（带 codeActionKinds），实际 ' + describeCapabilityValue(value);
    return isNonEmptyStringArray(value.codeActionKinds) && value.codeActionKinds.includes('quickfix')
      ? undefined
      : 'codeActionKinds 必须含 quickfix，实际 ' + describeCapabilityValue(value.codeActionKinds);
  },
  renameProvider(value) {
    // 服务端声明成对象（带 prepareProvider），不是裸 true：客户端据此知道可以问
    // "这里能不能改" 并拿到占位符（docs/ecosystem/lsp.md 的 references / rename 约定）。
    if (!isPlainObject(value)) return '期望对象（带 prepareProvider），实际 ' + describeCapabilityValue(value);
    return value.prepareProvider === true
      ? undefined
      : 'prepareProvider 必须是 true，实际 ' + describeCapabilityValue(value.prepareProvider);
  },
  inlayHintProvider(value) {
    // 服务端一次就把 label 拼好返回（不用 resolve 往返），所以 resolveProvider 必须是 false。
    if (!isPlainObject(value)) return '期望对象（带 resolveProvider），实际 ' + describeCapabilityValue(value);
    return value.resolveProvider === false
      ? undefined
      : 'resolveProvider 必须是 false（一次返回完整 label），实际 ' + describeCapabilityValue(value.resolveProvider);
  },
  signatureHelpProvider(value) {
    if (!isPlainObject(value)) return '期望对象（带 triggerCharacters），实际 ' + describeCapabilityValue(value);
    if (!isNonEmptyStringArray(value.triggerCharacters)) return 'triggerCharacters 必须是非空字符串数组';
    if (value.retriggerCharacters !== undefined && !isNonEmptyStringArray(value.retriggerCharacters)) {
      return 'retriggerCharacters 存在时必须是非空字符串数组';
    }
    return undefined;
  },
};

const describeBooleanProvider = (value) =>
  value === true ? undefined : '期望 === true，实际 ' + describeCapabilityValue(value);

/**
 * 从 `lsp.rs` 里抽出 `initialize` 的 capabilities 对象的**顶层键**。
 *
 * 扫描时跳过字符串字面量与注释：`"("` 这类触发字符本身含括号，不跳过就会把深度数乱。
 * 只收「深度 = 2」的键 —— 深度 1 是 capabilities 的 `vec![`，2 是一层 `("键".into(), 值)` 元组，
 * 更深的对象（legend / triggerCharacters）不是顶层键。
 */
function parseCapabilityKeys(source) {
  const anchor = source.indexOf('"capabilities".into(),');
  if (anchor < 0) return { keys: [], error: '找不到 "capabilities".into(), 锚点' };
  const objectStart = source.indexOf('Json::Obj(vec![', anchor);
  if (objectStart < 0) return { keys: [], error: '找不到 capabilities 的对象起始' };
  const open = source.indexOf('[', objectStart);
  if (open < 0) return { keys: [], error: '找不到 capabilities 的数组起始' };
  const keys = [];
  let depth = 0;
  let index = open;
  while (index < source.length) {
    const char = source[index];
    if (char === '/' && source[index + 1] === '/') {
      const newline = source.indexOf('\n', index);
      index = newline < 0 ? source.length : newline + 1;
      continue;
    }
    if (char === '/' && source[index + 1] === '*') {
      const end = source.indexOf('*/', index + 2);
      index = end < 0 ? source.length : end + 2;
      continue;
    }
    if (char === '"') {
      const end = source.indexOf('"', index + 1);
      if (end < 0) break;
      if (depth === 2 && /^\s*\.into\(\)/.test(source.slice(end + 1, end + 12))) {
        keys.push(source.slice(index + 1, end));
      }
      index = end + 1;
      continue;
    }
    if (char === '[' || char === '(' || char === '{') {
      depth += 1;
    } else if (char === ']' || char === ')' || char === '}') {
      depth -= 1;
      if (depth === 0) break;
    }
    index += 1;
  }
  return { keys, error: undefined };
}

/** `src/capabilities.ts` 的 CAPABILITY_PROVIDERS —— 扩展侧唯一的能力名单。 */
async function loadExpectedProviders() {
  const source = await fs.readFile(CAPABILITIES_TS_PATH, 'utf8');
  const block = /export const CAPABILITY_PROVIDERS\s*=\s*\[([\s\S]*?)\]\s*as const;/.exec(source);
  if (block === null) {
    throw new Error('无法从 ' + CAPABILITIES_TS_PATH + ' 解析 CAPABILITY_PROVIDERS（导出写法变了？）');
  }
  const names = [...block[1].matchAll(/'([A-Za-z]+)'/g)].map((match) => match[1]);
  if (names.length === 0) throw new Error('CAPABILITY_PROVIDERS 解析出 0 项');
  return names;
}

/**
 * 扩展状态栏的「推断类型」提取正则（唯一实现：`src/typeAtCursor.ts` 的 `INFERRED_TYPE_PATTERN`）。
 *
 * 状态栏的类型是**解析服务端 hover Markdown** 得到的，服务端改了那一行的形态，扩展就会
 * 静默失效。所以这里把正则从扩展源码里抽出来、对着**真服务端**的 hover 断言：
 * 任何一边改了格式，`check:lsp` 都会红。
 */
function loadInferredTypePattern() {
  const source = readFileSync(TYPE_AT_CURSOR_TS_PATH, 'utf8');
  const block = /export const INFERRED_TYPE_PATTERN\s*=\s*\/(.+)\/;/.exec(source);
  if (block === null) {
    throw new Error('无法从 ' + TYPE_AT_CURSOR_TS_PATH + ' 解析 INFERRED_TYPE_PATTERN（导出写法变了？）');
  }
  return new RegExp(block[1]);
}

/** `lsp.rs` 的 initialize 分支里声明的 capabilities 顶层键。 */
async function loadSourceDeclaredKeys() {
  const { keys, error } = parseCapabilityKeys(await fs.readFile(LSP_RS_PATH, 'utf8'));
  if (error !== undefined || keys.length === 0) {
    throw new Error('无法从 ' + LSP_RS_PATH + ' 解析 capabilities 的键：' + (error ?? '解析出 0 项'));
  }
  return keys;
}

/** 故意写乱的样例：只有重排版才会改变缩进与运算符空格。 */
// 故意不带结尾换行：默认格式化（format_source）至少会补上它，
// 因此即使不做重排版也能拿到 TextEdit；重排版则会进一步改缩进与运算符空格。
const MESSY = 'fn   add( a:Integer,b:Integer ) {\nlet m = -a\nif m == 1 {\nprint( m )\n}\n}';

/** 字节偏移 → LSP position（UTF-16 码元）。 */
function positionAtByte(text, byte) {
  const before = text.slice(0, byte);
  const line = before.split('\n').length - 1;
  const lineStart = before.lastIndexOf('\n') + 1;
  const character = [...text.slice(lineStart, byte)].reduce(
    (units, ch) => units + (ch.codePointAt(0) > 0xffff ? 2 : 1),
    0,
  );
  return { line, character };
}

/** LSP position（UTF-16 码元）→ 字节偏移。 */
function byteAtPosition(text, position) {
  let line = 0;
  let index = 0;
  while (index < text.length && line < position.line) {
    if (text[index] === '\n') line += 1;
    index += 1;
  }
  let units = 0;
  while (index < text.length && units < position.character) {
    const width = (text.codePointAt(index) ?? 0) > 0xffff ? 2 : 1;
    units += width;
    index += width;
  }
  return index;
}

/**
 * 一个名字作为**独立标识符**在源码里出现的次数（rename 的断言用）。
 * 标识符只含字母 / 数字 / 下划线 / 连字符，没有正则元字符，直接拼进模式即可。
 */
function countIdentifier(text, name) {
  const pattern = new RegExp('(^|[^A-Za-z0-9_-])' + name + '(?![A-Za-z0-9_-])', 'g');
  return (text.match(pattern) ?? []).length;
}

/** 直接跑 CLI（stdin 管线），作为 LSP 输出的对照。 */
function runCli(exe, args, input) {
  const result = spawnSync(exe, args, {
    input,
    encoding: 'utf8',
    windowsHide: true,
    timeout: 60_000,
    maxBuffer: 32 * 1024 * 1024,
  });
  if (result.error) {
    throw new Error('直接调用 CLI 失败：' + result.error.message);
  }
  if (result.status !== 0) {
    throw new Error('直接调用 CLI 退出码 ' + result.status + '：' + String(result.stderr));
  }
  return result.stdout;
}

/**
 * 用一个独立的 LSP 会话请求整篇格式化。
 * 独立会话便于对比「不带 initializationOptions」与「reindent=true」两种情况。
 */
async function formatViaLsp(exe, text, initializationOptions) {
  const probe = new LspProbe(exe, REPO_ROOT);
  try {
    const params = {
      processId: process.pid,
      rootUri: pathToFileURL(REPO_ROOT).toString(),
      capabilities: { textDocument: { synchronization: { dynamicRegistration: false } } },
      workspaceFolders: [{ uri: pathToFileURL(REPO_ROOT).toString(), name: 'henosis' }],
    };
    if (initializationOptions !== undefined) {
      params.initializationOptions = initializationOptions;
    }
    const init = await probe.request('initialize', params);
    if (init === undefined || init.error !== undefined) {
      throw new Error('初始化失败');
    }
    probe.notify('initialized', {});
    const uri = 'file:///henosis-smoke/messy.henosis';
    probe.notify('textDocument/didOpen', {
      textDocument: { uri, languageId: 'henosis', version: 1, text },
    });
    return await probe.request('textDocument/formatting', {
      textDocument: { uri },
      options: { tabSize: 4, insertSpaces: true },
    });
  } finally {
    if (probe.child.exitCode === null) {
      await probe.close();
    }
  }
}

/**
 * 语义高亮审计用的合成文档：只覆盖近期新增的 7 类语法，全部 ASCII（列号 = UTF-16 列，免换算）。
 * 行号在下面的断言里按 0 基引用，改动时请同步 SEMANTIC_EXPECT。
 */
const SEMANTIC_DOC = [
  'macro twice(expr) {',
  '    expr + expr',
  '}',
  '',
  'fn is-composite(n: Integer) -> Boolean {',
  '    return false',
  '}',
  '',
  'fn get-primes(n: Integer) -> List<Integer> {',
  '    let primes: List<Integer> = [ ... n ] filled with 0',
  '    let big = `10,000,010`',
  '    let sum = (1 then 2)',
  '    let q = quote { 1 + 2 }',
  '    let c = comptime { 1 + 2 }',
  '    let d = $$twice(3)$$',
  '    let pi = Math.Constants.Pi',
  '    let iso = Time.Constants.Iso8601',
  '    let delta = n-1',
  '    let prime = is-composite(n)',
  '    return primes',
  '}',
  '',
  'fn scan(i: Integer) {',
  '    break when i > 3',
  '    return',
  '}',
].join('\n') + '\n';

/** 把 semanticTokens/full 的 data 解成 { line, start, text, type, modifiers }（UTF-16 列）。 */
function decodeSemanticTokens(data, text, legend) {
  const lines = text.split('\n');
  const out = [];
  let line = 0;
  let start = 0;
  for (let index = 0; index + 4 < data.length; index += 5) {
    const deltaLine = data[index];
    const deltaStart = data[index + 1];
    const length = data[index + 2];
    const typeIndex = data[index + 3];
    const modifierBits = data[index + 4];
    line += deltaLine;
    start = deltaLine === 0 ? start + deltaStart : deltaStart;
    const modifiers = legend.tokenModifiers.filter((_, bit) => ((modifierBits >> bit) & 1) === 1);
    out.push({
      line,
      start,
      text: (lines[line] ?? '').slice(start, start + length),
      type: legend.tokenTypes[typeIndex] ?? '#' + typeIndex,
      modifiers,
    });
  }
  return out;
}

/**
 * 7 类语法的语义期望（0 基行号）。`type` 是想看到的 type，`modifiers` 是文档
 * （docs/ecosystem/semantic-tokens.md §3）要求的修饰符集合。
 */
const SEMANTIC_EXPECT = [
  { line: 11, text: 'then', type: 'keyword', label: '表达式层 then' },
  { line: 9, text: 'filled', type: 'keyword', label: 'filled' },
  { line: 9, text: 'with', type: 'keyword', label: 'filled with 的 with' },
  { line: 23, text: 'break', type: 'keyword', label: 'break' },
  { line: 23, text: 'when', type: 'keyword', label: 'break when 的 when' },
  { line: 12, text: 'quote', type: 'keyword', label: 'quote' },
  { line: 13, text: 'comptime', type: 'keyword', label: 'comptime' },
  { line: 8, text: 'get-primes', type: 'function', label: 'fn get-primes 声明' },
  { line: 18, text: 'is-composite', type: 'function', label: 'is-composite 引用' },
  { line: 17, text: 'n-1', type: 'variable', label: 'x-1 连字符标识符' },
  { line: 14, text: 'twice', type: 'function', label: '$$...$$ 里的宏名' },
  { line: 15, text: 'Constants', type: 'property', label: 'Math.Constants 的 Constants' },
  { line: 15, text: 'Pi', type: 'property', label: 'Math.Constants.Pi 的 Pi' },
  { line: 16, text: 'Iso8601', type: 'property', label: 'Time.Constants.Iso8601 的 Iso8601' },
];

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const exe = pickPath(options.exe, 'HENOSIS_EXE', DEFAULT_EXE, 'henosis 可执行文件');
  const examplesDir = pickPath(options.examples, 'HENOSIS_EXAMPLES_DIR', DEFAULT_EXAMPLES, 'examples 目录');
  const sample = await pickSample(examplesDir);

  console.log('henosis CLI：' + exe);
  console.log('示例文件：' + sample.name + '（' + sample.text.length + ' 字符）');
  console.log('');

  const probe = new LspProbe(exe, REPO_ROOT);
  try {
    // 1. initialize
    const init = await probe.request('initialize', {
      processId: process.pid,
      rootUri: pathToFileURL(REPO_ROOT).toString(),
      capabilities: { textDocument: { synchronization: { dynamicRegistration: false } } },
      workspaceFolders: [{ uri: pathToFileURL(REPO_ROOT).toString(), name: 'henosis' }],
    });
    const capabilities = init?.result?.capabilities ?? {};

    // 1. 键集合：lsp.rs 源码里声明的键与 initialize 实际返回的键必须一一对应。
    // 两个方向都抓 —— 源码有而返回缺（真服务端漏声明）、返回有而源码无（源码与实现分叉）。
    let sourceKeys = [];
    let sourceError = '';
    try {
      sourceKeys = await loadSourceDeclaredKeys();
    } catch (error) {
      sourceError = error instanceof Error ? error.message : String(error);
    }
    const responseKeys = isPlainObject(capabilities) ? Object.keys(capabilities) : [];
    const missingKeys = sourceKeys.filter((name) => !responseKeys.includes(name));
    const unexpectedKeys = responseKeys.filter((name) => !sourceKeys.includes(name));
    record(
      '1. initialize 返回 capabilities，且键集合与 crates/henosis/src/lsp.rs 的声明一致',
      init !== undefined &&
        init.error === undefined &&
        isPlainObject(capabilities) &&
        sourceError === '' &&
        missingKeys.length === 0 &&
        unexpectedKeys.length === 0,
      init === undefined
        ? '没有收到 initialize 响应'
        : init.error !== undefined
          ? '返回错误：' + JSON.stringify(init.error)
          : sourceError !== ''
            ? sourceError
            : missingKeys.length > 0 || unexpectedKeys.length > 0
              ? '源码有而返回缺：' +
                (missingKeys.join(', ') || '无') +
                '；返回有而源码无：' +
                (unexpectedKeys.join(', ') || '无')
              : 'serverInfo ' + JSON.stringify(init.result.serverInfo ?? {}) + '，' + String(responseKeys.length) + ' 个键',
    );
    if (init === undefined || init.error !== undefined) {
      throw new Error('initialize 失败，后续断言无法进行');
    }

    // 1a…：名单里每一项都必须由**真服务端**声明、且形状正确。
    // 名单来自 src/capabilities.ts（客户端期待）而不是本文件；删掉 lsp.rs 的声明会让这里变红。
    const expectedProviders = await loadExpectedProviders();
    for (const [index, name] of expectedProviders.entries()) {
      const label = '1' + String.fromCharCode('a'.charCodeAt(0) + index);
      const pending = NOT_DECLARED_YET.get(name);
      if (pending !== undefined) {
        console.log(
          'SKIP  ' +
            label +
            '. ' +
            name +
            '  —  ' +
            pending +
            (capabilities[name] === undefined
              ? ''
              : '（服务端已声明，请把它从 NOT_DECLARED_YET 删掉并补形状断言）'),
        );
        continue;
      }
      const shape = CAPABILITY_SHAPES[name] ?? describeBooleanProvider;
      const problem = shape(capabilities[name]);
      record(
        label + '. ' + name + ' 由真服务端声明且形状正确',
        problem === undefined,
        problem ?? describeCapabilityValue(capabilities[name]),
      );
    }

    // 扩展是按键取值的：版本门禁读 api，didOpen/didChange 按整文档同步处理。
    const serverApiVersion = capabilities.experimental?.henosis?.api;
    record(
      '1y. experimental.henosis.api 是正整数（扩展版本门禁依赖它）',
      Number.isInteger(serverApiVersion) && serverApiVersion >= 1,
      describeCapabilityValue(serverApiVersion),
    );
    record(
      '1z. textDocumentSync === 1（扩展按整文档同步处理 didOpen / didChange）',
      capabilities.textDocumentSync === 1,
      describeCapabilityValue(capabilities.textDocumentSync),
    );

    // 记录 triggerCharacters，第 4 项断言用。
    const serverTriggers = capabilities.completionProvider?.triggerCharacters ?? [];
    probe.notify('initialized', {});

    // 2. didOpen → publishDiagnostics
    const uri = pathToFileURL(sample.file).toString();
    probe.notify('textDocument/didOpen', {
      textDocument: { uri, languageId: 'henosis', version: 1, text: sample.text },
    });
    const diagnostics = await probe.waitFor(
      (message) =>
        message.method === 'textDocument/publishDiagnostics' && message.params?.uri === uri,
      15_000,
    );
    record(
      '2. didOpen 后收到 textDocument/publishDiagnostics',
      diagnostics !== undefined,
      diagnostics === undefined
        ? '15s 内没有收到推送'
        : (diagnostics.params.diagnostics?.length ?? 0) + ' 条诊断',
    );

    // 3. semanticTokens/full
    const tokens = await probe.request('textDocument/semanticTokens/full', {
      textDocument: { uri },
    });
    const data = tokens?.result?.data;
    const tokensOk =
      tokens !== undefined &&
      tokens.error === undefined &&
      Array.isArray(data) &&
      data.length > 0 &&
      data.length % 5 === 0;
    record(
      '3. semanticTokens/full 返回非空 data',
      tokensOk,
      tokens === undefined
        ? '没有响应'
        : tokens.error !== undefined
          ? '错误：' + JSON.stringify(tokens.error)
          : (data?.length ?? 0) + ' 个整数（' + (data?.length ?? 0) / 5 + ' 个 token）',
    );

    // 4. triggerCharacters 只来自服务端声明
    const triggersOk =
      Array.isArray(serverTriggers) &&
      serverTriggers.every((value) => typeof value === 'string' && value.length > 0);
    record(
      '4. completionProvider.triggerCharacters 由服务端声明',
      triggersOk,
      JSON.stringify(serverTriggers),
    );

    // 5. documentSymbol / formatting / hover / definition
    const symbols = await probe.request('textDocument/documentSymbol', { textDocument: { uri } });
    const symbolsOk =
      symbols !== undefined &&
      symbols.error === undefined &&
      Array.isArray(symbols.result) &&
      symbols.result.length > 0;
    record(
      '5. documentSymbol 返回符号',
      symbolsOk,
      symbols === undefined ? '没有响应' : (symbols.result?.length ?? 0) + ' 个顶层符号',
    );

    // 6. 默认（未传 initializationOptions）必须与 CLI `format --stdin` 完全一致。
    // 用独立会话 + 乱写的文档，避免 corpus 本身已格式化导致返回空编辑。
    const cliDefault = runCli(exe, ['format', '--stdin'], MESSY);
    const defaultFormatting = await formatViaLsp(exe, MESSY, undefined);
    const defaultText = defaultFormatting?.result?.[0]?.newText;
    const formattingOk =
      defaultFormatting !== undefined &&
      defaultFormatting.error === undefined &&
      Array.isArray(defaultFormatting.result) &&
      defaultFormatting.result.length > 0 &&
      typeof defaultText === 'string';
    record(
      '6. 默认格式化为 TextEdit[] 且与 CLI format --stdin 逐字一致',
      formattingOk && defaultText === cliDefault,
      defaultFormatting === undefined
        ? '没有响应'
        : defaultFormatting.error !== undefined
          ? '错误：' + JSON.stringify(defaultFormatting.error)
          : formattingOk
            ? (defaultText === cliDefault ? 'newText ' + defaultText.length + ' 字符，与 CLI 一致' : '与 CLI 输出不一致')
            : '没有返回 newText',
    );

    // 7. reindent=true 必须与 CLI `format --stdin --reindent` 一致，且确实做了重排版。
    const cliReindent = runCli(exe, ['format', '--stdin', '--reindent'], MESSY);
    const reindentFormatting = await formatViaLsp(exe, MESSY, { format: { reindent: true } });
    const reindentText = reindentFormatting?.result?.[0]?.newText;
    const reindentOk =
      reindentFormatting !== undefined &&
      reindentFormatting.error === undefined &&
      typeof reindentText === 'string' &&
      reindentText === cliReindent &&
      reindentText !== defaultText &&
      reindentText.includes('= -a') &&
      !reindentText.includes('=- a');
    record(
      '7. reindent=true 时与 CLI format --stdin --reindent 逐字一致',
      reindentOk,
      reindentFormatting === undefined
        ? '没有响应'
        : reindentFormatting.error !== undefined
          ? '错误：' + JSON.stringify(reindentFormatting.error)
          : typeof reindentText !== 'string'
            ? '没有返回 newText'
            : reindentText === cliReindent
              ? (reindentText === defaultText ? '与默认输出相同（未发生重排版）' : 'newText ' + reindentText.length + ' 字符，且一元符号未被破坏')
              : '与 CLI --reindent 输出不一致',
    );

    // 定义只要求不返回协议错误（解析器允许返回空结果）。
    const definition = await probe.request('textDocument/definition', {
      textDocument: { uri },
      position: { line: 0, character: 0 },
    });
    record(
      '8. textDocument/definition 不返回协议错误',
      definition !== undefined && definition.error === undefined,
      definition === undefined ? '没有响应' : 'ok',
    );

    // 8a. references（单文件）：形状必须是 Location[]，且不返回协议错误。
    // 内容正确性由 crates/henosis/src/lsp.rs 的 inline 用例与真 stdio 探针负责；
    // 这里只钉住「声明了能力就要真的应答」。
    const references = await probe.request('textDocument/references', {
      textDocument: { uri },
      position: { line: 0, character: 0 },
      context: { includeDeclaration: true },
    });
    record(
      '8a. textDocument/references 返回 Location[] 且不返回协议错误',
      references !== undefined && references.error === undefined && Array.isArray(references.result),
      references === undefined
        ? '没有响应'
        : references.error !== undefined
          ? '错误：' + JSON.stringify(references.error)
          : Array.isArray(references.result)
            ? references.result.length + ' 个位置'
            : '结果不是数组',
    );

    // 8b–8d. rename（单文件）：prepareRename 给出可改名区间与占位符；rename 返回
    // 可应用的 WorkspaceEdit；非法新名字走 RequestFailed 拒绝。
    // 内容正确性（按节点改、同名不同符号、注释/字符串不动、重载、UTF-16）由
    // crates/henosis/src/lsp.rs 的 rename_tests 负责；这里钉住「声明了能力就要真的应答」。
    const declaration = /^fn\s+([A-Za-z_][A-Za-z0-9_-]*)/m.exec(sample.text);
    if (declaration === null) {
      record('8b. textDocument/prepareRename 返回可改名区间', false, '样例里找不到 fn 声明');
    } else {
      const name = declaration[1];
      const nameByte = declaration.index + declaration[0].length - name.length;
      const namePosition = positionAtByte(sample.text, nameByte);
      // 8b. prepareRename：占位符就是当前写法，range 正好盖住名字本身
      const prepare = await probe.request('textDocument/prepareRename', {
        textDocument: { uri },
        position: namePosition,
      });
      const prepared = prepare?.result;
      const prepareOk =
        prepare !== undefined &&
        prepare.error === undefined &&
        isPlainObject(prepared) &&
        prepared.placeholder === name &&
        isPlainObject(prepared.range) &&
        byteAtPosition(sample.text, prepared.range.start) === nameByte &&
        byteAtPosition(sample.text, prepared.range.end) === nameByte + name.length;
      record(
        '8b. textDocument/prepareRename 返回可改名区间与占位符',
        prepareOk,
        prepare === undefined
          ? '没有响应'
          : prepare.error !== undefined
            ? '错误：' + JSON.stringify(prepare.error)
            : prepareOk
              ? name + ' @ ' + JSON.stringify(prepared.range)
              : JSON.stringify(prepared),
      );

      // 8c. rename：返回 WorkspaceEdit（changes[uri]），按它改完这个名字必须真的变了。
      const newName = name + '-renamed';
      const rename = await probe.request('textDocument/rename', {
        textDocument: { uri },
        position: namePosition,
        newName,
      });
      const changes = isPlainObject(rename?.result?.changes) ? rename.result.changes[uri] : undefined;
      const editsOk =
        rename !== undefined &&
        rename.error === undefined &&
        Array.isArray(changes) &&
        changes.length > 0 &&
        changes.every((edit) => isPlainObject(edit.range) && edit.newText === newName) &&
        changes.some((edit) => byteAtPosition(sample.text, edit.range.start) === nameByte);
      let applied = '';
      let appliedOk = false;
      if (editsOk) {
        const spans = changes
          .map((edit) => ({
            start: byteAtPosition(sample.text, edit.range.start),
            end: byteAtPosition(sample.text, edit.range.end),
            newText: edit.newText,
          }))
          .sort((a, b) => a.start - b.start);
        let cursor = 0;
        for (const span of spans) {
          applied += sample.text.slice(cursor, span.start) + span.newText;
          cursor = span.end;
        }
        applied += sample.text.slice(cursor);
        appliedOk =
          applied.includes('fn ' + newName + '(') &&
          countIdentifier(applied, name) === 0 &&
          applied.length === sample.text.length + spans.length * (newName.length - name.length);
      }
      record(
        '8c. textDocument/rename 返回可应用的 WorkspaceEdit',
        editsOk && appliedOk,
        rename === undefined
          ? '没有响应'
          : rename.error !== undefined
            ? '错误：' + JSON.stringify(rename.error)
            : !Array.isArray(changes)
              ? 'changes[' + uri + '] 不是数组：' + JSON.stringify(rename.result)
              : editsOk && appliedOk
                ? changes.length + ' 处编辑，' + name + ' → ' + newName + ' 改完不再有旧名'
                : '编辑形状或应用结果不对：' + JSON.stringify(changes).slice(0, 120),
      );

      // 8d. 非法新名字：必须是 RequestFailed（-32803），而不是悄悄按字面插进去。
      const rejected = await probe.request('textDocument/rename', {
        textDocument: { uri },
        position: namePosition,
        newName: '1bad name',
      });
      record(
        '8d. 非法新名字被拒绝（-32803 RequestFailed）',
        rejected?.error?.code === -32803,
        rejected === undefined
          ? '没有响应'
          : rejected.error !== undefined
            ? 'code ' + rejected.error.code + '：' + String(rejected.error.message).slice(0, 80)
            : '没有拒绝，返回了 ' + JSON.stringify(rejected.result).slice(0, 120),
      );
    }

    // 8e. inlayHint：只返回请求范围内的类型灰字，且形状符合契约
    // （label 自带冒号、kind = 1 Type、paddingLeft = false）。
    // 内容正确性（两类位置、已注解 / 未知不显示）由 crates/henosis/tests/lsp_stdio.rs 覆盖；
    // 这里钉住「声明了能力就要真的应答」与「range 真的生效」。
    const hintUri = 'file:///henosis-smoke/inlay.henosis';
    const hintDoc =
      [
        'record User {',
        '    name: Text',
        '}',
        '',
        'fn takes(x) -> Integer => x',
        '',
        'let ada = User(name: "ada")',
        'let n: Integer = 1',
        'let empty = []',
        'print(takes(42))',
      ].join('\n') + '\n';
    probe.notify('textDocument/didOpen', {
      textDocument: { uri: hintUri, languageId: 'henosis', version: 1, text: hintDoc },
    });
    await probe.waitFor(
      (message) => message.method === 'textDocument/publishDiagnostics' && message.params?.uri === hintUri,
      15_000,
    );
    const hintRange = {
      start: positionAtByte(hintDoc, hintDoc.indexOf('let ada')),
      end: positionAtByte(hintDoc, hintDoc.indexOf('let n:')),
    };
    const hintResponse = await probe.request('textDocument/inlayHint', {
      textDocument: { uri: hintUri },
      range: hintRange,
    });
    const hintItems = Array.isArray(hintResponse?.result) ? hintResponse.result : [];
    const hintProblems = [];
    if (hintResponse === undefined || hintResponse.error !== undefined) {
      hintProblems.push('没有响应或返回协议错误');
    }
    const hintStart = byteAtPosition(hintDoc, hintRange.start);
    const hintEnd = byteAtPosition(hintDoc, hintRange.end);
    if (hintItems.length !== 1) {
      hintProblems.push('期望恰好 1 条（只有 ada），实际 ' + hintItems.length + ' 条');
    }
    for (const item of hintItems) {
      const byte = byteAtPosition(hintDoc, item.position ?? {});
      if (!(byte > hintStart && byte < hintEnd)) {
        hintProblems.push('位置 ' + JSON.stringify(item.position) + ' 落在请求范围之外');
      }
      if (item.label !== ': User') hintProblems.push('label 期望 ": User"，实际 ' + JSON.stringify(item.label));
      if (item.kind !== 1) hintProblems.push('kind 期望 1（Type），实际 ' + JSON.stringify(item.kind));
      if (item.paddingLeft !== false) hintProblems.push('paddingLeft 期望 false，实际 ' + JSON.stringify(item.paddingLeft));
    }
    record(
      '8e. textDocument/inlayHint 只返回请求范围内的类型灰字',
      hintProblems.length === 0,
      hintProblems.length === 0
        ? hintItems.map((item) => item.label + ' @ ' + JSON.stringify(item.position)).join('；') +
            '（范围内 1 条；已注解的 n、空列表 empty 都不显示）'
        : hintProblems.join('；'),
    );
    // 8f. hover 的「推断类型」行必须仍能被扩展的提取正则拿到。
    // 扩展的状态栏不请求结构化数据，而是解析服务端 Markdown；服务端改格式不能被静默放过。
    let inferredError = '';
    let inferredMatch;
    try {
      const pattern = loadInferredTypePattern();
      const hoverResponse = await probe.request('textDocument/hover', {
        textDocument: { uri: hintUri },
        position: positionAtByte(hintDoc, hintDoc.indexOf('let ada') + 4),
      });
      const contents = hoverResponse?.result?.contents;
      const markdown =
        typeof contents === 'string'
          ? contents
          : typeof contents?.value === 'string'
            ? contents.value
            : Array.isArray(contents)
              ? contents.map((item) => (typeof item === 'string' ? item : item?.value ?? '')).join('\n')
              : '';
      inferredMatch = pattern.exec(markdown);
      if (inferredMatch === null) {
        inferredError = 'hover 里没有匹配扩展正则的「推断类型」行：' + markdown.slice(0, 200);
      } else if (inferredMatch[1] !== 'User') {
        inferredError = '提取到的类型期望 User，实际 ' + JSON.stringify(inferredMatch[1]);
      }
    } catch (error) {
      inferredError = error instanceof Error ? error.message : String(error);
    }
    record(
      '8f. hover 的「推断类型」行仍能被扩展的正则提取（服务端改格式这里会红）',
      inferredError === '' && inferredMatch !== null && inferredMatch !== undefined,
      inferredError === '' ? '提取出 ' + JSON.stringify(inferredMatch?.[1]) : inferredError,
    );
    // 8g / 8h. 阶段 5 的两个标准能力：对着**真服务端**断言形状与语义要点。
    //
    // documentHighlight 的「包含声明」是规范要求，且**没有** includeDeclaration 开关
    // （与 references 的默认值不同）；typeDefinition 对泛型（内建 List<Integer>）必须返回 null，
    // 不能猜一个近似目标。内容正确性由 crates/henosis/src/lsp.rs 的单元测试与
    // crates/henosis/tests/lsp_stdio.rs 覆盖，这里钉住「声明了能力就要真的应答」。
    const stage5Doc =
      [
        'record User {',
        '    name: Text',
        '}',
        '',
        'fn greet(u: User) -> Text => u.name',
        '',
        'fn main() {',
        '    let ada = User(name: "ada")',
        '    let xs: List<Integer> = [1, 2]',
        '    print(greet(ada))',
        '    print(xs)',
        '}',
      ].join('\n') + '\n';
    const stage5Uri = 'file:///henosis-smoke/stage5.henosis';
    probe.notify('textDocument/didOpen', {
      textDocument: { uri: stage5Uri, languageId: 'henosis', version: 1, text: stage5Doc },
    });
    await probe.waitFor(
      (message) => message.method === 'textDocument/publishDiagnostics' && message.params?.uri === stage5Uri,
      15_000,
    );
    const adaByte = stage5Doc.indexOf('let ada') + 'let '.length;
    const userByte = stage5Doc.indexOf('record User') + 'record '.length;

    const highlight = await probe.request('textDocument/documentHighlight', {
      textDocument: { uri: stage5Uri },
      position: positionAtByte(stage5Doc, adaByte),
    });
    const highlightItems = Array.isArray(highlight?.result) ? highlight.result : [];
    const highlightProblems = [];
    if (highlight === undefined || highlight.error !== undefined) {
      highlightProblems.push('没有响应或返回协议错误');
    }
    if (highlightItems.length < 2) {
      highlightProblems.push('期望至少 2 条（声明 + 一处引用），实际 ' + highlightItems.length + ' 条');
    }
    if (!highlightItems.some((item) => byteAtPosition(stage5Doc, item.range?.start ?? {}) === adaByte)) {
      highlightProblems.push('结果里没有声明位置（documentHighlight 必须含声明）');
    }
    for (const item of highlightItems) {
      if (!isPlainObject(item.range)) highlightProblems.push('缺少 range');
      if (![1, 2, 3].includes(item.kind)) {
        highlightProblems.push('kind 必须是 1/2/3，实际 ' + JSON.stringify(item.kind));
      }
    }
    record(
      '8g. textDocument/documentHighlight 返回 DocumentHighlight[] 且含声明',
      highlightProblems.length === 0,
      highlightProblems.length === 0
        ? highlightItems.length + ' 条（含声明 ada @ ' + JSON.stringify(positionAtByte(stage5Doc, adaByte)) + '）'
        : highlightProblems.join('；'),
    );

    const typeDef = await probe.request('textDocument/typeDefinition', {
      textDocument: { uri: stage5Uri },
      position: positionAtByte(stage5Doc, adaByte),
    });
    const typeDefRange = typeDef?.result?.range;
    const typeDefOk =
      typeDef !== undefined &&
      typeDef.error === undefined &&
      isPlainObject(typeDefRange) &&
      byteAtPosition(stage5Doc, typeDefRange.start) === userByte &&
      byteAtPosition(stage5Doc, typeDefRange.end) === userByte + 'User'.length;
    const genericTypeDef = await probe.request('textDocument/typeDefinition', {
      textDocument: { uri: stage5Uri },
      position: positionAtByte(stage5Doc, stage5Doc.indexOf('let xs') + 'let '.length),
    });
    const genericOk =
      genericTypeDef !== undefined &&
      genericTypeDef.error === undefined &&
      genericTypeDef.result === null;
    record(
      '8h. textDocument/typeDefinition 跳到 record User；内建泛型返回 null',
      typeDefOk && genericOk,
      typeDefOk && genericOk
        ? 'ada → record User @ ' + JSON.stringify(typeDefRange.start) + '；List<Integer> → null'
        : (typeDefOk ? '' : 'ada 没有跳到 record User：' + JSON.stringify(typeDef?.result)) +
          (genericOk ? '' : '；List<Integer> 期望 null，实际 ' + JSON.stringify(genericTypeDef?.result)),
    );
    probe.notify('textDocument/didClose', { textDocument: { uri: stage5Uri } });

    probe.notify('textDocument/didClose', { textDocument: { uri: hintUri } });

    // 9. 故意制造语法错误：诊断必须非空，且带 source / severity / range
    const brokenUri = 'file:///henosis-smoke/broken.henosis';
    probe.notify('textDocument/didOpen', {
      textDocument: { uri: brokenUri, languageId: 'henosis', version: 1, text: 'fn broken( {\n' },
    });
    const brokenDiagnostics = await probe.waitFor(
      (message) =>
        message.method === 'textDocument/publishDiagnostics' && message.params?.uri === brokenUri,
      15_000,
    );
    const reported = brokenDiagnostics?.params?.diagnostics ?? [];
    const wellFormed = reported.every(
      (item) =>
        item.range !== undefined &&
        item.range.start?.line !== undefined &&
        typeof item.message === 'string' &&
        item.message.length > 0 &&
        typeof item.severity === 'number' &&
        item.source === 'henosis',
    );
    record(
      '9. 语法错误文档产生带 range/severity/source 的诊断',
      reported.length > 0 && wellFormed,
      reported.length === 0 ? '没有诊断' : reported.length + ' 条，首条：' + reported[0].message.slice(0, 80),
    );
    probe.notify('textDocument/didClose', { textDocument: { uri: brokenUri } });

    // 11. 语义 token 审计：近期 7 类新语法不得被误标成 variable
    const semanticUri = 'file:///henosis-smoke/semantics.henosis';
    probe.notify('textDocument/didOpen', {
      textDocument: { uri: semanticUri, languageId: 'henosis', version: 1, text: SEMANTIC_DOC },
    });
    const semanticDiagnostics = await probe.waitFor(
      (message) =>
        message.method === 'textDocument/publishDiagnostics' && message.params?.uri === semanticUri,
      15_000,
    );
    // linter 的 warning（未使用变量等）不影响语义 token；这里只要求没有 Error 级语法错误。
    const semanticDiagnosticsList = semanticDiagnostics?.params?.diagnostics;
    const semanticErrors = (semanticDiagnosticsList ?? []).filter((item) => item.severity === 1);
    const semanticDiagnosticsCount = Array.isArray(semanticDiagnosticsList) ? semanticErrors.length : -1;
    const semanticLegend = capabilities.semanticTokensProvider?.legend;
    const semanticProblems = [];
    let semanticRows = [];
    if (semanticLegend === undefined) {
      semanticProblems.push('initialize 没有返回 semanticTokensProvider.legend');
    } else {
      const semanticResponse = await probe.request('textDocument/semanticTokens/full', {
        textDocument: { uri: semanticUri },
      });
      if (semanticResponse === undefined || semanticResponse.error !== undefined) {
        semanticProblems.push('semanticTokens/full 没有响应或返回错误');
      } else {
        semanticRows = decodeSemanticTokens(semanticResponse.result?.data ?? [], SEMANTIC_DOC, semanticLegend);
      }
    }
    if (semanticDiagnosticsCount !== 0) {
      semanticProblems.push(
        '合成文档不应有语法错误，实际 ' +
          (semanticDiagnosticsCount < 0 ? '没有收到 publishDiagnostics' : semanticDiagnosticsCount + ' 条 Error 级诊断'),
      );
    }
    if (semanticRows.length === 0) {
      semanticProblems.push('语义 token 为空（按契约，解析有错时不发送）');
    }
    const tokenOn = (line, text) => semanticRows.find((row) => row.line === line && row.text === text);
    for (const expect of SEMANTIC_EXPECT) {
      const row = tokenOn(expect.line, expect.text);
      if (row === undefined) {
        semanticProblems.push(
          expect.label + '：第 ' + (expect.line + 1) + ' 行找不到 token ' + JSON.stringify(expect.text),
        );
      } else if (row.type !== expect.type) {
        semanticProblems.push(
          expect.label + '：' + JSON.stringify(expect.text) + ' 期望 ' + expect.type + '，实际 ' + row.type,
        );
      }
    }
    record(
      '11. 语义 token：7 类新语法没有被误标成 variable',
      semanticProblems.length === 0,
      semanticProblems.length === 0
        ? semanticRows.length + ' 个语义 token，' + SEMANTIC_EXPECT.length + ' 条期望全部命中'
        : semanticProblems.join('；'),
    );

    // 曾经的服务端缺口（return 关键字、Math / Time 接收者、两级常量修饰符、macro 声明名）
    // 已经修好；这里转成正式断言，退回去就 FAIL，不再有 WARN 放行。
    const returnRows = semanticRows.filter((row) => row.text === 'return');
    const badReturns = returnRows.filter((row) => row.type !== 'keyword');
    record(
      '11a. return（含裸 return）是 keyword',
      returnRows.length === 3 && badReturns.length === 0,
      returnRows.length === 0
        ? '第 6 / 20 / 25 行都找不到 return token'
        : badReturns.length > 0
          ? '非 keyword：' +
            badReturns.map((row) => '第 ' + (row.line + 1) + ' 行是 ' + row.type).join('、')
          : returnRows.length + ' 个 return，全部 keyword',
    );

    const facadeRows = [[15, 'Math'], [16, 'Time']].map(([line, text]) => ({ text, row: tokenOn(line, text) }));
    const badFacades = facadeRows.filter(
      (entry) =>
        entry.row === undefined ||
        !['type', 'namespace'].includes(entry.row.type) ||
        !entry.row.modifiers.includes('defaultLibrary'),
    );
    record(
      '11b. Math / Time 接收者是 type / namespace + defaultLibrary',
      badFacades.length === 0,
      badFacades.length === 0
        ? facadeRows
            .map(
              (entry) => entry.text + ' → ' + entry.row.type + ' [' + entry.row.modifiers.join(', ') + ']',
            )
            .join('；')
        : badFacades
            .map(
              (entry) =>
                entry.text +
                (entry.row === undefined
                  ? ' 找不到 token'
                  : ' → ' + entry.row.type + ' [' + entry.row.modifiers.join(', ') + ']'),
            )
            .join('；'),
    );

    const constantRows = [tokenOn(15, 'Constants'), tokenOn(15, 'Pi'), tokenOn(16, 'Iso8601')].filter(
      (row) => row !== undefined,
    );
    const missingModifiers = constantRows.filter(
      (row) => !['static', 'readonly', 'defaultLibrary'].every((name) => row.modifiers.includes(name)),
    );
    record(
      '11c. 两级常量的 property 带 static / readonly / defaultLibrary',
      constantRows.length === 3 && missingModifiers.length === 0,
      missingModifiers.length === 0 && constantRows.length === 3
        ? constantRows
            .map((row) => row.text + ' [' + row.modifiers.join(', ') + ']')
            .join('；')
        : '常量 token 缺失，或修饰符不全：' +
          missingModifiers
            .map((row) => row.text + ' 实际 [' + row.modifiers.join(', ') + ']')
            .join('、'),
    );

    const macroName = tokenOn(0, 'twice');
    record(
      '11d. macro 声明名 twice 带 declaration / definition',
      macroName !== undefined &&
        macroName.type === 'function' &&
        ['declaration', 'definition'].every((name) => macroName.modifiers.includes(name)),
      macroName === undefined
        ? '第 1 行找不到 twice token'
        : macroName.type + ' [' + macroName.modifiers.join(', ') + ']',
    );
    probe.notify('textDocument/didClose', { textDocument: { uri: semanticUri } });

    // 12. shutdown / exit
    const shutdown = await probe.request('shutdown', null);
    probe.notify('exit', null);
    const exit = await probe.exited;
    record(
      '12. shutdown / exit 正常收尾',
      shutdown !== undefined && shutdown.error === undefined && exit.code === 0,
      '退出码 ' + exit.code,
    );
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

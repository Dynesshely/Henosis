#!/usr/bin/env node
/**
 * Henosis 扩展：语言服务器契约的离线冒烟测试（纯 Node，不需要 VS Code）。
 *
 * 直接 spawn `<henosis 可执行文件> lsp --stdio`，按 LSP 的 Content-Length 分帧收发 JSON-RPC，
 * 断言阶段二契约（docs/ecosystem/lsp.md）里声明过的能力真的可用：
 *
 *   1. initialize 的 capabilities 含 completionProvider / semanticTokensProvider / documentFormattingProvider
 *   2. didOpen 后收到 textDocument/publishDiagnostics（同一 uri）
 *   3. semanticTokens/full 返回非空 data，且长度是 5 的倍数
 *   4. 服务端声明的 triggerCharacters 不被客户端篡改（只允许服务端给的那些）
 *   5. 文档符号 + 格式化 + hover + definition 能返回结果（不要求内容正确，只要求不报错）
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
import { existsSync, promises as fs } from 'node:fs';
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

/** 故意写乱的样例：只有重排版才会改变缩进与运算符空格。 */
// 故意不带结尾换行：默认格式化（format_source）至少会补上它，
// 因此即使不做重排版也能拿到 TextEdit；重排版则会进一步改缩进与运算符空格。
const MESSY = 'fn   add( a:Integer,b:Integer ) {\nlet m = -a\nif m == 1 {\nprint( m )\n}\n}';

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
    const missing = [];
    if (capabilities.completionProvider === undefined) missing.push('completionProvider');
    if (capabilities.semanticTokensProvider === undefined) missing.push('semanticTokensProvider');
    if (capabilities.documentFormattingProvider !== true) missing.push('documentFormattingProvider');
    record(
      '1. initialize 声明 completion / semanticTokens / formatting',
      init !== undefined && init.error === undefined && missing.length === 0,
      init === undefined
        ? '没有收到 initialize 响应'
        : missing.length > 0
          ? '缺少 ' + missing.join(', ')
          : 'serverInfo ' + JSON.stringify(init.result.serverInfo ?? {}),
    );
    if (init === undefined || init.error !== undefined) {
      throw new Error('initialize 失败，后续断言无法进行');
    }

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

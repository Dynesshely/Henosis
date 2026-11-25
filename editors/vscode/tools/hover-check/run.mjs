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
 * 断言一律**包含式**：内容里出现关键签名/关键词即通过，不逐字锁文案
 * （文案会随文档改，锁死会让这里天天红）。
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

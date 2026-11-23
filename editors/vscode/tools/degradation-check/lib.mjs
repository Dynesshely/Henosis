// 语言服务器崩溃/重连校验的公共设施（不需要 VS Code GUI）。
//
// 关键点：不伪造进程，而是**真的 spawn** 一个假语言服务器——
// 用一份 `process.execPath`（node）的副本当"可执行文件"，让它执行假目录里的
// `lsp` 脚本。这样既能验证「从副本启动」（spawn 路径 ≠ 源路径），
// 又能真跑一遍 JSON-RPC initialize 握手。
import Module, { createRequire } from 'node:module';
import { build } from 'esbuild';
import { mkdirSync, mkdtempSync, writeFileSync, readFileSync, existsSync, chmodSync, statSync, copyFileSync } from 'node:fs';
import * as os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
export const extensionRoot = path.resolve(here, '..', '..');
export const stubPath = path.join(here, 'vscode-stub', 'index.cjs');

/** 让 `require('vscode')` 落到替身上。必须在 require bundle 之前调用。 */
export function redirectVscode() {
  const resolveFilename = Module._resolveFilename;
  Module._resolveFilename = function (request, ...rest) {
    if (request === 'vscode') {
      return stubPath;
    }
    return resolveFilename.call(this, request, ...rest);
  };
}

export function requireStubVscode() {
  redirectVscode();
  const require = createRequire(import.meta.url);
  return require('vscode');
}

/** 把某个 src 入口打成临时 CJS，返回路径（便于直接 require 到类）。 */
export async function bundleSource(entry, outName) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'henosis-bundle-'));
  const outfile = path.join(dir, outName);
  await build({
    entryPoints: [path.join(extensionRoot, 'src', entry)],
    outfile,
    bundle: true,
    platform: 'node',
    format: 'cjs',
    target: 'node18',
    logLevel: 'silent',
    external: ['vscode'],
  });
  return outfile;
}

/**
 * vscode-languageclient 在「initialize 进行中进程就死掉」时会自己 reject 两个内部 promise
 * （Pending response rejected / Client is not running and can't be stopped）。真实宿主里它们
 * 只会进日志，但 Node 24 默认把未处理的 rejection 当致命错误——离线校验里需要装一个
 * 过滤器，否则测的不是我们的代码而是库的噪声。未匹配的 rejection 仍然会抛出。
 */
export function ignoreLibraryRejections(patterns = [
  'Pending response rejected since connection got disposed',
  "Client is not running and can't be stopped",
]) {
  process.on('unhandledRejection', (reason) => {
    const message = reason instanceof Error ? reason.message : String(reason);
    if (patterns.some((pattern) => message.includes(pattern))) {
      return;
    }
    console.error('未处理的 rejection：' + message);
    process.exitCode = 1;
  });
}

/** 打一份 src/client.ts（含 supervisor / serverCopy）到临时目录并可 require。 */
export async function buildFakeServerBundle() {
  redirectVscode();
  const outfile = await bundleSource('client.ts', 'client.cjs');
  const require = createRequire(import.meta.url);
  return require(outfile);
}

/**
 * 可注入的时钟：退避与「稳定存活 60s」全部由测试推进，无需真等。
 */
export class ManualClock {
  constructor() {
    this.t = 1_700_000_000_000;
    this.timers = [];
    this.seq = 0;
  }

  now() {
    return this.t;
  }

  setTimeout(handler, timeoutMs) {
    const handle = { id: ++this.seq, at: this.t + Math.max(0, timeoutMs), handler };
    this.timers.push(handle);
    return handle;
  }

  clearTimeout(handle) {
    this.timers = this.timers.filter((item) => item !== handle);
  }

  get pendingTimers() {
    return this.timers.length;
  }

  /** 推进时钟并按到期顺序触发定时器，每次触发后让出事件循环。 */
  async advance(ms) {
    const target = this.t + ms;
    for (;;) {
      const due = this.timers.filter((item) => item.at <= target).sort((a, b) => a.at - b.at)[0];
      if (due === undefined) {
        break;
      }
      this.timers = this.timers.filter((item) => item !== due);
      this.t = due.at;
      due.handler();
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    this.t = target;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

/** 轮询等待条件成立（真实时间，只用于等进程事件 / 握手）。 */
export async function waitFor(predicate, timeoutMs = 5000, label = 'condition') {
  const startedAt = Date.now();
  while (Date.now() - startedAt < timeoutMs) {
    if (predicate()) {
      return true;
    }
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  throw new Error('等待超时：' + label);
}

export const PASS = [];
export const FAIL = [];
export function record(name, ok, summary) {
  (ok ? PASS : FAIL).push(name);
  console.log((ok ? 'PASS  ' : 'FAIL  ') + name + (summary === undefined ? '' : '  — ' + summary));
}

export function summarize() {
  const total = PASS.length + FAIL.length;
  console.log('');
  console.log('汇总：' + PASS.length + ' / ' + total + ' 项通过');
  return FAIL.length === 0;
}

const SERVER_SCRIPT = String.raw`
const fs = require('fs');
const path = require('path');
const dir = __dirname;
const planFile = path.join(dir, 'plan.json');
const launchesFile = path.join(dir, 'launches.jsonl');
const plan = JSON.parse(fs.readFileSync(planFile, 'utf8'));
const launch = fs.existsSync(launchesFile) ? fs.readFileSync(launchesFile, 'utf8').split('\n').filter(Boolean).length + 1 : 1;
fs.appendFileSync(
  launchesFile,
  JSON.stringify({
    launch,
    argv: process.argv.slice(2),
    exe: process.argv[0],
    script: process.argv[1],
    cwd: process.cwd(),
    pid: process.pid,
    at: Date.now(),
  }) + '\n',
);
if (launch <= (plan.crashLaunches ?? 0)) {
  // 故意写足够的 stderr 行来验证环形缓冲只保留末 N 行。
  for (let i = 1; i <= (plan.stderrLines ?? 60); i += 1) {
    process.stderr.write('boom-' + i + '\n');
  }
  process.stderr.write('partial-line-without-newline');
  process.exit(plan.exitCode ?? -1);
}
// 否则扮演一个最小 LSP 服务器：只应答 initialize / shutdown / exit。
let buffer = Buffer.alloc(0);
process.stdin.on('data', (chunk) => {
  buffer = Buffer.concat([buffer, chunk]);
  for (;;) {
    const header = buffer.indexOf('\r\n\r\n');
    if (header < 0) return;
    const match = /Content-Length: (\d+)/i.exec(buffer.slice(0, header).toString('ascii'));
    if (match === null) return;
    const length = Number(match[1]);
    const start = header + 4;
    if (buffer.length < start + length) return;
    const body = buffer.slice(start, start + length).toString('utf8');
    buffer = buffer.slice(start + length);
    const message = JSON.parse(body);
    if (message.method === 'initialize') {
      // plan.initializeResult 是离线校验的**注入点**：serverInfo / capabilities /
      // experimental.henosis.api 都能在这里造，走的是完全真实的 JSON-RPC 路径。
      const result = plan.initializeResult ?? { capabilities: {} };
      process.stdout.write(frame({ jsonrpc: '2.0', id: message.id, result }));
      const crashAfter = Number(plan.crashAfterReadyMs ?? 0);
      if (crashAfter > 0) {
        // 就绪之后再崩：用于验证「同一故障周期内只提示一次」。
        setTimeout(() => process.exit(plan.exitCode ?? -1), crashAfter);
      }
    } else if (message.method === 'shutdown') {
      process.stdout.write(frame({ jsonrpc: '2.0', id: message.id, result: null }));
    } else if (message.method === 'exit') {
      process.exit(0);
    }
  }
});
function frame(payload) {
  const text = JSON.stringify(payload);
  return 'Content-Length: ' + Buffer.byteLength(text, 'utf8') + '\r\n\r\n' + text;
}
`;

/**
 * 造一个「假 henosis」：
 *   - `bin/node-copy`：`process.execPath` 的副本（当可执行文件用，真的能被 spawn）；
 *   - `server/lsp`：被执行的最小语言服务器脚本（plan.json 控制第几次启动崩溃）。
 * 返回 { executableSource, serverDir, planFile, launchesFile, writePlan, launches }。
 */
export function createFakeServer(root) {
  mkdirSync(root, { recursive: true });
  const binDir = path.join(root, 'bin');
  const serverDir = path.join(root, 'server');
  mkdirSync(binDir, { recursive: true });
  mkdirSync(serverDir, { recursive: true });

  const nodeSource = process.execPath;
  const executableSource = path.join(binDir, process.platform === 'win32' ? 'henosis-fake.exe' : 'henosis-fake');
  copyOrReuse(nodeSource, executableSource);

  const script = path.join(serverDir, 'lsp');
  writeFileSync(script, SERVER_SCRIPT, 'utf8');
  if (process.platform !== 'win32') {
    chmodSync(script, 0o755);
  }

  const planFile = path.join(serverDir, 'plan.json');
  writeFileSync(planFile, JSON.stringify({ crashLaunches: 0, stderrLines: 60 }), 'utf8');
  const launchesFile = path.join(serverDir, 'launches.jsonl');

  return {
    executableSource,
    serverDir,
    planFile,
    launchesFile,
    writePlan(plan) {
      writeFileSync(planFile, JSON.stringify(plan), 'utf8');
    },
    launches() {
      if (!existsSync(launchesFile)) {
        return [];
      }
      return readFileSync(launchesFile, 'utf8')
        .split('\n')
        .filter((line) => line.trim() !== '')
        .map((line) => JSON.parse(line));
    },
    resetLaunches() {
      writeFileSync(launchesFile, '', 'utf8');
    },
  };
}

function copyOrReuse(source, target) {
  if (existsSync(target) && statSync(target).size === statSync(source).size) {
    return;
  }
  // 用同步拷贝：测试里只在准备阶段做一次。
  copyFileSync(source, target);
  if (process.platform !== 'win32') {
    chmodSync(target, 0o755);
  }
}

/** 造一份假的 `vscode` 输出通道（只记录行）。 */
export function recordingChannel(name) {
  return {
    name,
    lines: [],
    append(value) {
      this.lines.push(String(value));
    },
    appendLine(value) {
      this.lines.push(String(value));
    },
    replace(value) {
      this.lines = [String(value)];
    },
    clear() {
      this.lines = [];
    },
    show() {},
    hide() {},
    dispose() {},
  };
}

/** 解析日志里的「第 N / M 次重连：xxx ms 后重试」。 */
export function retryLines(lines) {
  return lines.filter((line) => /第 \d+ \/ \d+ 次重连：\d+ ms 后重试/.test(line));
}

/** 取日志里「—— 服务端 stderr 末 N 行 ——」到「—— 结束 ——」之间的行。 */
export function lastStderrBlock(lines) {
  const start = lines.map((line) => line.includes('服务端 stderr 末')).lastIndexOf(true);
  if (start < 0) {
    return undefined;
  }
  const end = lines.findIndex((line, index) => index > start && line.includes('—— 结束 ——'));
  return lines.slice(start + 1, end < 0 ? lines.length : end);
}

/** 取日志里匹配正则的第一行。 */
export function findLine(lines, pattern) {
  return lines.find((line) => pattern.test(line));
}

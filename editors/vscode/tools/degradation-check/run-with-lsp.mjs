#!/usr/bin/env node
/**
 * 扩展在「语言服务器可用」时的离线验证（不需要 VS Code GUI）。
 *
 * 做法同 run.mjs：把 require('vscode') 重定向到 tools/degradation-check/vscode-stub，
 * 加载 out/extension.js，但这次把 henosis.executable 指向真实的 henosis 二进制，
 * 让语言服务器真的通过 <exe> lsp --stdio 起来，然后断言：
 *
 *   1. 语言服务器就绪（输出通道出现就绪日志），且没有降级提示；
 *   2. LSP 可用时**不再**注册 CLI 的 DocumentFormattingEditProvider（避免双跑）；
 *   3. Henosis: Format File 走 vscode.executeFormatDocumentProvider（服务端路径）。
 *
 * 用法：node tools/degradation-check/run-with-lsp.mjs [--exe <路径>]
 */
import Module, { createRequire } from 'node:module';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');
const REPO_ROOT = path.resolve(extensionRoot, '..', '..');
const DEFAULT_EXE = path.join(REPO_ROOT, 'target', 'debug', process.platform === 'win32' ? 'henosis.exe' : 'henosis');
const stubPath = path.join(here, 'vscode-stub', 'index.cjs');

function parseExe(argv) {
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === '--exe') return argv[index + 1] ?? '';
    if (arg.startsWith('--exe=')) return arg.slice('--exe='.length);
  }
  return process.env.HENOSIS_EXE ?? '';
}

const requestedExe = parseExe(process.argv.slice(2));
const exe = requestedExe !== '' ? requestedExe : DEFAULT_EXE;
// HENOSIS_EXE 的优先级高于设置（见 src/format.ts）；本脚本断言的是「设置指向哪个就起哪个」，
// 因此把环境变量清掉（--exe / 默认路径已经在这里解析过了）。
delete process.env.HENOSIS_EXE;
if (!existsSync(exe)) {
  console.error('找不到 henosis 可执行文件：' + exe + '（用 --exe 或 HENOSIS_EXE 指定）');
  process.exit(1);
}

const resolveFilename = Module._resolveFilename;
Module._resolveFilename = function (request, ...rest) {
  if (request === 'vscode') {
    return stubPath;
  }
  return resolveFilename.call(this, request, ...rest);
};

const require = createRequire(import.meta.url);
const vscode = require('vscode');
const state = vscode.__state;
// 指向真实可执行文件，并让 executeFormatDocumentProvider 返回一个空编辑集
// （真实 VS Code 会去问已注册的 provider；这里只需要确认走了这条命令）。
state.config.henosis.executable = exe;
// 假文档 + 假编辑器：验证命令能真的走到 provider 请求并应用编辑。
const fakeText = 'fn main() {}\n';
state.formatDocumentProviderResult = [
  new vscode.TextEdit(vscode.Range ? new vscode.Range(new vscode.Position(0, 0), new vscode.Position(0, 0)) : {}, ''),
];
state.activeTextEditor = {
  document: {
    uri: vscode.Uri.file(path.join(REPO_ROOT, 'examples', 'basic', '06-functions.henosis')),
    languageId: 'henosis',
    version: 1,
    isClosed: false,
    isDirty: true,
    eol: vscode.EndOfLine.LF,
    options: { tabSize: 4, insertSpaces: true },
    getText: () => fakeText,
    positionAt: (offset) => new vscode.Position(0, offset),
    lineAt: () => ({ text: fakeText, range: new vscode.Range(new vscode.Position(0, 0), new vscode.Position(0, fakeText.length)) }),
  },
  options: { tabSize: 4, insertSpaces: true },
};
state.formatDocumentProviderResult = [
  new vscode.TextEdit(new vscode.Range(new vscode.Position(0, 0), new vscode.Position(0, 0)), '// formatted\n'),
];

const extension = require(path.join(extensionRoot, 'out', 'extension.js'));

const results = [];
function record(name, ok, summary) {
  results.push({ name, ok });
  console.log((ok ? 'PASS  ' : 'FAIL  ') + name + (summary === undefined ? '' : '  — ' + summary));
}

const context = { subscriptions: [], extensionUri: vscode.Uri.file(extensionRoot), extensionPath: extensionRoot };
extension.activate(context);

// activate 是同步的：此刻列表里只应该有 CLI 的 provider。
const cliRecords = [...state.formattingProviders];

const startedAt = Date.now();
setTimeout(async () => {
  const log = state.outputChannels.find((channel) => channel.name === 'Henosis Language Server');
  const lines = log?.lines ?? [];
  const ready = lines.some((line) => line.includes('语言服务器已就绪'));
  const degraded = state.errorMessages.filter((item) => item.message.includes('降级'));

  record('1. 语言服务器就绪且没有降级提示', ready && degraded.length === 0, (ready ? '已就绪' : '未就绪') + '，用时 ' + (Date.now() - startedAt) + ' ms');

  const cliDisposed = cliRecords.length > 0 && cliRecords.every((record) => record.disposed);
  const nowProviders = state.formattingProviders.map((record) => (cliRecords.includes(record) ? 'CLI' : 'LSP'));
  record(
    '2. LSP 可用时 CLI 的格式化 provider 已被注销（只剩服务端）',
    cliDisposed && !nowProviders.includes('CLI') && nowProviders.includes('LSP'),
    'activate 时 ' + cliRecords.length + ' 个；现在 ' + JSON.stringify(nowProviders),
  );

  // 3. 命令走服务端路径
  const command = state.registeredCommands.get('henosis.formatFile');
  let commandError;
  try {
    await command();
  } catch (error) {
    commandError = error;
  }
  const executed = state.executedCommands.filter((item) => item.id === 'vscode.executeFormatDocumentProvider');
  record(
    '3. Henosis: Format File 走 vscode.executeFormatDocumentProvider 并应用编辑',
    commandError === undefined && executed.length === 1 && state.appliedEdits.length > 0,
    '执行 ' + executed.length + ' 次，应用编辑 ' + state.appliedEdits.length + ' 次' + (commandError ? '，异常：' + commandError.message : ''),
  );

  extension.deactivate();
  await new Promise((resolve) => setTimeout(resolve, 500));

  console.log('');
  const failed = results.filter((item) => !item.ok);
  if (failed.length > 0) {
    console.log('输出通道（末 10 行）：');
    console.log(lines.slice(-10).join('\n'));
  }
  console.log('汇总：' + (results.length - failed.length) + ' / ' + results.length + ' 项通过');
  process.exit(failed.length === 0 ? 0 : 1);
}, 6_000);
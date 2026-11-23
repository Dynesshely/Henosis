#!/usr/bin/env node
/**
 * 回归：`henosis.executable` 写成 `${workspaceFolder}` 时语言服务器必须仍能起来。
 *
 * VS Code **不会**替扩展设置做变量替换（这是真实踩过的坑：设置里写
 * `${workspaceFolder}\\target\\debug\\henosis.exe` 会被原样拼进路径 → ENOENT →
 * 语言服务器降级）。本脚本把工作区根喂给 vscode stub，用变量形式配置可执行文件，
 * 断言服务器就绪、无降级提示，且输出通道里出现解析后的真实路径。
 *
 * 用法：node tools/degradation-check/run-with-workspace-variable.mjs [--exe <路径>]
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
// HENOSIS_EXE 的优先级高于设置（见 src/format.ts）；本脚本断言的是变量展开后的设置值，
// 清掉环境变量才能保证「日志里那条路径」只可能来自设置。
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
// 关键：设置里用变量而不是绝对路径，模拟 README 推荐写法。
state.workspaceFolders = [{ uri: vscode.Uri.file(REPO_ROOT), name: 'Henosis', index: 0 }];
const variableExe = process.platform === 'win32'
  ? '${workspaceFolder}\\target\\debug\\henosis.exe'
  : '${workspaceFolder}/target/debug/henosis';
state.config.henosis.executable = variableExe;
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

  const resolvedInLog = lines.some((line) => line.includes(exe.replace(/\\/g, '\\')));
  record(
    '1. 变量形式的 executable 也能让语言服务器就绪',
    ready && degraded.length === 0,
    (ready ? '已就绪' : '未就绪') + '，用时 ' + (Date.now() - startedAt) + ' ms，设置值 ' + JSON.stringify(variableExe),
  );
  record('2. 日志里出现展开后的真实路径（变量由扩展展开）', resolvedInLog, ready ? '已展开' : '未见展开日志');

  const cliDisposed = cliRecords.length > 0 && cliRecords.every((record) => record.disposed);
  const nowProviders = state.formattingProviders.map((record) => (cliRecords.includes(record) ? 'CLI' : 'LSP'));
  record(
    '3. LSP 可用时 CLI 的格式化 provider 已被注销（只剩服务端）',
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
    '4. Henosis: Format File 走 vscode.executeFormatDocumentProvider 并应用编辑',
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
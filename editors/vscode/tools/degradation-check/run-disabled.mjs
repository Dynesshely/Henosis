#!/usr/bin/env node
/**
 * \`henosis.lsp.enabled = false\` 时的离线验证：完全不启动语言服务器子进程，
 * 格式化只走 CLI（阶段一行为）。
 *
 * 用法：node tools/degradation-check/run-disabled.mjs
 */
import Module, { createRequire } from 'node:module';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');
const REPO_ROOT = path.resolve(extensionRoot, '..', '..');
const stubPath = path.join(here, 'vscode-stub', 'index.cjs');
const EXE = path.join(REPO_ROOT, 'target', 'debug', process.platform === 'win32' ? 'henosis.exe' : 'henosis');

// HENOSIS_EXE 的优先级高于设置（见 src/format.ts）；本脚本要的是「设置里写什么就用什么」，
// 所以先把环境变量清掉，避免机器上的 HENOSIS_EXE 把被测路径顶掉。
delete process.env.HENOSIS_EXE;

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
state.config.henosis.executable = existsSync(EXE) ? EXE : 'henosis';
state.config.henosis.lsp.enabled = false;

const extension = require(path.join(extensionRoot, 'out', 'extension.js'));

const results = [];
function record(name, ok, summary) {
  results.push({ name, ok });
  console.log((ok ? 'PASS  ' : 'FAIL  ') + name + (summary === undefined ? '' : '  — ' + summary));
}

const context = { subscriptions: [], extensionUri: vscode.Uri.file(extensionRoot), extensionPath: extensionRoot };
let activateError;
try {
  extension.activate(context);
} catch (error) {
  activateError = error;
}
record('1. activate 不抛异常', activateError === undefined, activateError?.message);

const log = state.outputChannels.find((channel) => channel.name === 'Henosis Language Server');
const lines = log?.lines ?? [];
record(
  '2. 明确记录「未启动语言服务器」',
  lines.some((line) => line.includes('henosis.lsp.enabled = false')),
  lines.join(' | ').slice(0, 160),
);

record(
  '3. 没有启动 LSP 客户端（输出通道里没有启动日志）',
  !lines.some((line) => line.includes('lsp --stdio')),
  '通道行数 ' + lines.length,
);

record(
  '4. 没有降级提示（用户主动关闭，不该报错）',
  state.errorMessages.length === 0,
  '错误消息 ' + state.errorMessages.length + ' 条',
);

record(
  '5. 仍注册 CLI 的 DocumentFormattingEditProvider',
  state.formattingProviders.some((record2) => record2.provider !== undefined),
  state.formattingProviders.length + ' 个 provider',
);

extension.deactivate();

console.log('');
const failed = results.filter((item) => !item.ok);
console.log('汇总：' + (results.length - failed.length) + ' / ' + results.length + ' 项通过');
process.exit(failed.length === 0 ? 0 : 1);

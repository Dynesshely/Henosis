#!/usr/bin/env node
/**
 * 扩展降级路径的离线验证（不需要启动 VS Code，也不需要打开编辑器）。
 *
 * 做法：把 require('vscode') 重定向到 tools/degradation-check/vscode-stub/index.cjs
 * （一个只实现了扩展实际触达 API 的替身），加载 esbuild 产出的 out/extension.js，
 * 然后观察「找不到可执行文件」时的行为：
 *
 *   1. activate 不抛异常；
 *   2. 降级提示只弹一次，且带「打开设置」按钮；
 *   3. 降级时仍注册 CLI 的 DocumentFormattingEditProvider（仅语法高亮 + CLI 格式化）；
 *   4. 命令与输出通道都在；
 *   5. 启动失败原因写进输出通道，便于排查；
 *   6. deactivate 不抛异常；
 *   7. 没有刷屏（降级提示总数 ≤ 1）。
 *
 * 用法：node tools/degradation-check/run.mjs
 */
import Module, { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');
const stubPath = path.join(here, 'vscode-stub', 'index.cjs');

// HENOSIS_EXE 的优先级高于设置（见 src/format.ts）；本脚本要的是「设置里写什么就用什么」，
// 所以先把环境变量清掉，避免机器上的 HENOSIS_EXE 把被测路径顶掉。
delete process.env.HENOSIS_EXE;

// require('vscode') → 替身实现（VS Code 宿主在运行时才提供真模块）。
const resolveFilename = Module._resolveFilename;
Module._resolveFilename = function (request, ...rest) {
  if (request === 'vscode') {
    return stubPath;
  }
  return resolveFilename.call(this, request, ...rest);
};

const require = createRequire(import.meta.url);
const vscode = require('vscode');
const extension = require(path.join(extensionRoot, 'out', 'extension.js'));
const state = vscode.__state;

const results = [];
function record(name, ok, summary) {
  results.push({ name, ok });
  console.log((ok ? 'PASS  ' : 'FAIL  ') + name + (summary === undefined ? '' : '  — ' + summary));
}

const context = {
  subscriptions: [],
  extensionUri: vscode.Uri.file(extensionRoot),
  extensionPath: extensionRoot,
};

let activateError;
try {
  extension.activate(context);
} catch (error) {
  activateError = error;
}
record('1. activate 不抛异常（可执行文件不存在时也不崩）', activateError === undefined, activateError?.message);

// 启动失败是异步的。等足够久，让 1s / 2s / 4s 三次重启全部发生，
// 才能断言「重启次数受控、提示仍然只有一条」。
setTimeout(() => {
  const errors = state.errorMessages;
  const degraded = errors.filter((item) => item.message.includes('降级'));
  record(
    '2. 降级提示恰好一次，且带「打开设置」按钮',
    degraded.length === 1 && (degraded[0].actions ?? []).includes('打开设置'),
    '错误消息 ' + errors.length + ' 条，降级 ' + degraded.length + ' 条',
  );

  const cliProviders = state.formattingProviders.filter((item) => item.provider !== undefined);
  record(
    '3. 降级时仍注册 CLI 的 DocumentFormattingEditProvider',
    cliProviders.length > 0,
    cliProviders.length + ' 个 provider',
  );

  record(
    '4. 注册了 henosis.formatFile 与日志命令',
    state.registeredCommands.has('henosis.formatFile') &&
      state.registeredCommands.has('henosis.showLanguageServerLog'),
    [...state.registeredCommands.keys()].join(', '),
  );

  const log = state.outputChannels.find((channel) => channel.name === 'Henosis Language Server');
  record(
    '5. 创建了 Henosis Language Server 输出通道',
    log !== undefined,
    state.outputChannels.map((channel) => channel.name).join(', '),
  );

  record(
    '6. 启动失败原因写进输出通道（不只是弹窗）',
    (log?.lines ?? []).some((line) => line.includes('启动失败') || line.includes('降级')),
    (log?.lines ?? []).join(' | ').slice(0, 240),
  );

  let deactivateError;
  try {
    extension.deactivate();
  } catch (error) {
    deactivateError = error;
  }
  record('7. deactivate 不抛异常', deactivateError === undefined, deactivateError?.message);

  record(
    '8. 未刷屏（降级提示总数 ≤ 1）',
    degraded.length <= 1,
    '错误消息总数 ' + state.errorMessages.length,
  );

  // 重启策略：最多 3 次，间隔 1s / 2s / 4s（日志里能读出计划间隔）。
  const restartLines = (log?.lines ?? []).filter((line) => line.includes('ms 后重启语言服务器'));
  const delays = restartLines.map((line) => Number(/^(\d+) ms/.exec(line.replace(/^\[client\] /, ''))?.[1] ?? NaN));
  record(
    '9. 重启严格受控：≤ 3 次，间隔 1s / 2s / 4s',
    restartLines.length <= 3 && delays.join(',') === '1000,2000,4000',
    '重启计划 ' + restartLines.length + ' 次：' + (delays.join(' / ') || '无'),
  );

  console.log('');
  const failed = results.filter((item) => !item.ok);
  console.log('汇总：' + (results.length - failed.length) + ' / ' + results.length + ' 项通过');
  process.exit(failed.length === 0 ? 0 : 1);
}, 8_500);
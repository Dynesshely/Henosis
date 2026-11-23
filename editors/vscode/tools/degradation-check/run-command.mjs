#!/usr/bin/env node
// 命令 Henosis: Restart Language Server 的离线校验（extension 级，不需要 VS Code GUI）。
//
// 这条命令解决的就是用户实际遇到的问题：重启预算用尽后进入永久降级，只能重载窗口。
// 场景：
//   1. package.json 里声明了 henosis.restartLanguageServer（contributes.commands）；
//   2. henosis.executable 指向不存在的路径 → 依次 1s / 2s / 4s 重试后降级；
//   3. 降级后把设置改成可用的可执行文件；
//   4. 执行该命令（不重载窗口）→ 语言服务器重新拉起并就绪；
//   5. 降级提示仍然只有 1 条（命令不重复弹错）。
//
// 用法：node tools/degradation-check/run-command.mjs
import Module, { createRequire } from 'node:module';
import { existsSync, mkdtempSync, readFileSync } from 'node:fs';
import * as os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createFakeServer, ignoreLibraryRejections, record, requireStubVscode, summarize, waitFor } from './lib.mjs';

ignoreLibraryRejections();

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');
const stubPath = path.join(here, 'vscode-stub', 'index.cjs');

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

const vscode = requireStubVscode();
const state = vscode.__state;
const require = createRequire(import.meta.url);

const work = mkdtempSync(path.join(os.tmpdir(), 'henosis-command-'));
const storageDir = path.join(work, 'storage');
const fake = createFakeServer(path.join(work, 'fake'));
fake.writePlan({ crashLaunches: 0, exitCode: 0 });

// 第一段：可执行文件不存在 → 启动失败 → 1s / 2s / 4s 三次重试后降级。
state.config.henosis.executable = path.join(work, 'definitely-missing', 'henosis.exe');
state.config.henosis.lsp.enabled = true;
// 假服务器的 lsp 脚本在 server 目录；工作区根决定子进程 cwd，必须指过去。
state.workspaceFolders = [{ uri: vscode.Uri.file(fake.serverDir), name: 'fake', index: 0 }];

const extension = require(path.join(extensionRoot, 'out', 'extension.js'));
const manifest = JSON.parse(readFileSync(path.join(extensionRoot, 'package.json'), 'utf8'));

const context = {
  subscriptions: [],
  extensionUri: vscode.Uri.file(extensionRoot),
  extensionPath: extensionRoot,
  logUri: vscode.Uri.file(work),
  globalStorageUri: vscode.Uri.file(storageDir),
};

let activateError;
try {
  extension.activate(context);
} catch (error) {
  activateError = error;
}
record('1. activate 不抛异常', activateError === undefined, activateError?.message);

const commands = manifest.contributes?.commands ?? [];
record(
  '2. package.json 声明了 Henosis: Restart Language Server 命令',
  commands.some((item) => item.command === 'henosis.restartLanguageServer' && item.title.includes('Restart Language Server')),
  commands.map((item) => item.command).join(', '),
);

const channel = state.outputChannels.find((item) => item.name === 'Henosis Language Server');
const lines = channel?.lines ?? [];

const exhausted = await waitFor(
  () => lines.some((line) => line.includes('已达到最大启动重试次数')),
  12_000,
  '启动重试耗尽',
).catch(() => false);
record(
  '3. 启动失败按 1s / 2s / 4s 重试三次后停在降级状态（提示恰好 1 条）',
  exhausted === true &&
    lines.filter((line) => /\d+ ms 后重启语言服务器/.test(line)).length === 3 &&
    state.errorMessages.filter((item) => item.message.includes('降级')).length === 1,
  '错误消息 ' + state.errorMessages.length + ' 条；重试 ' +
    lines.filter((line) => /\d+ ms 后重启语言服务器/.test(line)).length + ' 次',
);

record(
  '4. 注册了 henosis.restartLanguageServer 命令处理器',
  state.registeredCommands.has('henosis.restartLanguageServer'),
  [...state.registeredCommands.keys()].join(', '),
);

// 第二段：用户改好设置（指向可用的假服务器），执行命令 → 无需重载窗口即可恢复。
state.config.henosis.executable = fake.executableSource;
const handler = state.registeredCommands.get('henosis.restartLanguageServer');
let commandError;
try {
  await handler();
} catch (error) {
  commandError = error;
}

const ready = await waitFor(
  () => lines.some((line) => line.includes('语言服务器已就绪')),
  12_000,
  '重启后就绪',
).catch(() => false);

record(
  '5. 降级后执行命令把语言服务器重新拉起（无需重载窗口）',
  commandError === undefined && ready === true && lines.some((line) => line.includes('收到手动重启请求')),
  '命令异常：' + (commandError?.message ?? '无') + '，就绪：' + ready,
);

record(
  '6. 恢复后没有再刷屏（降级提示仍只有 1 条）',
  state.errorMessages.filter((item) => item.message.includes('降级')).length === 1,
  '错误消息 ' + state.errorMessages.length + ' 条',
);

// 副本此时应已落在 globalStorageUri/server 下，spawn 的是副本。
const launches = fake.launches();
const serverCopyDir = path.join(storageDir, 'server');
record(
  '7. 命令走的是副本路径（副本目录存在且记录到 spawn）',
  launches.length === 1 && launches[0].exe.startsWith(serverCopyDir) && existsSync(launches[0].exe),
  launches.length === 0 ? '未启动' : path.relative(storageDir, launches[0].exe),
);

// 8. 可执行文件被重建 → 自动重启（不必手动执行命令）
const launchesBeforeChange = fake.launches().length;
state.emitFileChange(fake.executableSource);
const relauched = await waitFor(
  () => fake.launches().length > launchesBeforeChange && lines.some((line) => line.includes('检测到服务端可执行文件变化')),
  12_000,
  '二进制变化后自动重启',
).catch(() => false);
record(
  '8. 可执行文件被重建后自动重启语言服务器',
  relauched === true,
  '重启前 ' + launchesBeforeChange + ' 次，现在 ' + fake.launches().length + ' 次',
);

let deactivateError;
try {
  extension.deactivate();
} catch (error) {
  deactivateError = error;
}
record('9. deactivate 不抛异常', deactivateError === undefined, deactivateError?.message);
await new Promise((resolve) => setTimeout(resolve, 300));

const ok = summarize();
process.exit(ok ? 0 : 1);
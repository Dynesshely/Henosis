#!/usr/bin/env node
/**
 * 「服务端能力可见化 + API 版本门禁」的离线校验（不需要 VS Code GUI）。
 *
 * A 段（extension 级）：用真进程假服务端激活扩展，断言
 *   1. package.json 与运行时都注册了 henosis.showServerCapabilities / henosis.selectExecutable；
 *   2. 执行能力命令打开的是一份 Markdown 文档（不弹模态框）；
 *   3. 文档包含 serverInfo 与能力摘要，且名单里**每一项都渲染为「已声明」**；
 *      行名单直接取自 src/capabilities.ts 的 CAPABILITY_PROVIDERS —— 本文件不手写第二份。
 *
 * B 段（client 级）：直接驱动 HenosisLanguageClient，通过 plan.initializeResult 注入
 * capabilities.experimental.henosis.api，断言
 *   4. 高于上限 → 警告**恰好 1 条**，且「同一故障周期内」崩溃重连不再提示；
 *   5. 等于上限 / 字段缺失 / 类型不对 → **完全不提示**；
 *   6. 进入新故障周期（稳定存活后手动重启）→ 允许再提示一次。
 *
 * 用法：node tools/degradation-check/run-capabilities.mjs
 */
import Module, { createRequire } from 'node:module';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import * as os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  ManualClock,
  buildFakeServerBundle,
  bundleSource,
  createFakeServer,
  ignoreLibraryRejections,
  record,
  recordingChannel,
  requireStubVscode,
  summarize,
  waitFor,
} from './lib.mjs';

ignoreLibraryRejections();

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');

// require('vscode') → 替身实现（VS Code 宿主在运行时才提供真模块）。
const resolveFilename = Module._resolveFilename;
Module._resolveFilename = function (request, ...rest) {
  if (request === 'vscode') {
    return path.join(here, 'vscode-stub', 'index.cjs');
  }
  return resolveFilename.call(this, request, ...rest);
};

// HENOSIS_EXE 的优先级高于设置（见 format.ts），测试必须自己决定用哪个可执行文件。
delete process.env.HENOSIS_EXE;

const vscode = requireStubVscode();
const state = vscode.__state;
const require = createRequire(import.meta.url);

const work = mkdtempSync(path.join(os.tmpdir(), 'henosis-capabilities-'));
const storageDir = path.join(work, 'storage');
const fake = createFakeServer(path.join(work, 'fake'));

// 能力名单的唯一事实源在 src/capabilities.ts：先打成 CJS，既用来生成第 7 条的断言名单，
// 也供 D 段的纯函数断言复用（只打一次）。capabilities.ts 不 import vscode，可以离线 require。
const capabilitiesModule = require(await bundleSource('capabilities.ts', 'capabilities.cjs'));
/** 扩展要展示的能力项 —— 与 src/capabilities.ts 的 CAPABILITY_PROVIDERS 同一份。 */
const PROVIDERS = capabilitiesModule.CAPABILITY_PROVIDERS;

/**
 * 假服务端声明的能力：serverInfo + 名单里每一项各给一个可辨认的取值。
 *
 * **注意**：这是本脚本自己造的 `initializeResult`，不是真服务端返回的。
 * 真服务端的 initialize 声明由 `tools/lsp-smoke/run.mjs` 校验。
 * 这里把名单**每一项**都声明，是为了让「capabilities.ts 加了项、本 mock 没加」
 * 立刻表现为文档里的「未声明」并被第 7 条断言抓住 —— 只加一处就是过去漏改的原因。
 */
const DECLARED = {
  serverInfo: { name: 'henosis', version: '9.9.9-test' },
  capabilities: {
    completionProvider: { triggerCharacters: ['.', '(', '@'], resolveProvider: true },
    semanticTokensProvider: { full: true, range: false, delta: false },
    documentFormattingProvider: true,
    documentSymbolProvider: true,
    hoverProvider: true,
    definitionProvider: true,
    diagnosticProvider: { interFileDependencies: true, workspaceDiagnostics: false },
    foldingRangeProvider: true,
    codeActionProvider: { codeActionKinds: ['quickfix'] },
    signatureHelpProvider: { triggerCharacters: ['(', ','] },
    referencesProvider: true,
    renameProvider: { prepareProvider: true },
    inlayHintProvider: { resolveProvider: false },
    documentHighlightProvider: true,
    typeDefinitionProvider: true,
    experimental: { henosis: { api: 1 } },
  },
};
fake.writePlan({ crashLaunches: 0, initializeResult: DECLARED });

// ADR 0029：工作区根放一份 henosis.toml，验证「日志与能力文档都写出来源与所用 toml 路径」。
// 用单引号字面字符串：TOML 的基本字符串会把 Windows 反斜杠当转义。
const toolchainToml = path.join(fake.serverDir, 'henosis.toml');
writeFileSync(toolchainToml, "[toolchain]\nexecutable = '" + fake.executableSource + "'\n", 'utf8');

state.config.henosis.executable = fake.executableSource;
state.config.henosis.lsp.enabled = true;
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

const channel = state.outputChannels.find((item) => item.name === 'Henosis Language Server');
const lines = channel?.lines ?? [];
const ready = await waitFor(
  () => lines.some((line) => line.includes('语言服务器已就绪')),
  15_000,
  '语言服务器就绪',
).catch(() => false);
record('2. 假服务端就绪（注入的 serverInfo 生效）', ready === true, ready ? '已就绪' : (lines.slice(-5).join(' | ') || '无日志'));
record(
  '2b. 激活日志写明命中来源与所用 henosis.toml 路径',
  lines.some((line) => line.includes('← henosis.toml 的 [toolchain].executable') && line.includes(toolchainToml)),
  lines.filter((line) => line.includes('可执行文件：')).join(' | ').slice(0, 200),
);

// ---- A. 命令注册 ----
const commands = manifest.contributes?.commands ?? [];
const commandIds = commands.map((item) => item.command);
record(
  '3. package.json 声明了能力 / 选择可执行文件两个命令',
  commandIds.includes('henosis.showServerCapabilities') &&
    commandIds.includes('henosis.selectExecutable') &&
    commands.some((item) => item.command === 'henosis.showServerCapabilities' && item.title.includes('Server Capabilities')) &&
    commands.some((item) => item.command === 'henosis.selectExecutable' && item.title.includes('Select Executable')),
  commandIds.join(', '),
);
const palette = manifest.contributes?.menus?.commandPalette ?? [];
record(
  '4. 两个新命令都进了 commandPalette',
  palette.some((item) => item.command === 'henosis.showServerCapabilities') &&
    palette.some((item) => item.command === 'henosis.selectExecutable'),
  palette.map((item) => item.command).join(', '),
);
record(
  '5. 运行时注册了两个新命令的处理器',
  state.registeredCommands.has('henosis.showServerCapabilities') &&
    state.registeredCommands.has('henosis.selectExecutable'),
  [...state.registeredCommands.keys()].join(', '),
);

// ---- B. 能力文档 ----
const errorsBefore = state.errorMessages.length;
const warningsBeforeDoc = state.warningMessages.length;
const handler = state.registeredCommands.get('henosis.showServerCapabilities');
let commandError;
try {
  await handler();
} catch (error) {
  commandError = error;
}
const opened = state.openedDocuments.filter((document) => document.languageId === 'markdown');
const content = opened[0]?.getText() ?? '';
record(
  '6. 能力命令打开一份 Markdown 文档（不是模态框）',
  commandError === undefined &&
    opened.length === 1 &&
    state.shownDocuments.length === 1 &&
    state.errorMessages.length === errorsBefore &&
    state.warningMessages.length === warningsBeforeDoc,
  '文档 ' + opened.length + ' 份，showTextDocument ' + state.shownDocuments.length + ' 次，文档 ' + content.length + ' 字符',
);

// 行名单来自 capabilities.ts 的 CAPABILITY_PROVIDERS（只有那一处），这里不再手写。
// 假服务端把名单每一项都声明了，所以某一行显示「未声明 / 已关闭」只有两种可能：
// capabilities.ts 新加了项而 mock 没给字段，或渲染丢了一行 —— 都要立刻失败。
const rows = ['serverInfo', ...PROVIDERS];
const missingRows = rows.filter((row) => !content.includes(row));
const undeclaredRows = PROVIDERS.filter((name) => {
  const line = content.split('\n').find((item) => item.startsWith('| ' + name + ' |'));
  return line === undefined || !line.includes('| 已声明 |');
});
record(
  '7. 文档包含 serverInfo 与全部 ' + String(PROVIDERS.length) + ' 项能力摘要（名单来自 capabilities.ts）',
  missingRows.length === 0 && undeclaredRows.length === 0,
  missingRows.length > 0
    ? '缺少 ' + missingRows.join(', ')
    : undeclaredRows.length > 0
      ? '未渲染为「已声明」：' + undeclaredRows.join(', ') + '（mock 的 capabilities 少了字段？）'
      : rows.join(', '),
);
record(
  '8. 文档带上服务端的真实取值（serverInfo.version / triggerCharacters / resolveProvider）',
  content.includes('9.9.9-test') &&
    content.includes('triggerCharacters') &&
    content.includes('resolveProvider') &&
    content.includes('已声明'),
  'version=9.9.9-test，resolveProvider 已渲染',
);
record(
  '9. 文档写明实际运行的可执行文件（副本 / 源构建时间 / 大小）',
  content.includes('可执行文件来源') &&
    content.includes('启动时间') &&
    (content.includes('源构建时间') || content.includes('直接运行源文件')),
  content.split('\n').filter((line) => line.includes('实际运行')).join(' '),
);
record(
  '10. 文档写明 API 版本与扩展支持上限',
  content.includes('服务端 API 版本') && content.includes('扩展支持上限') && content.includes('API 兼容性'),
  content.split('\n').filter((line) => line.includes('API')).join(' '),
);

record(
  '10b. 能力文档写出 henosis.toml 路径，且配置正常时没有诊断小节',
  content.includes(toolchainToml) &&
    content.includes('henosis.toml') &&
    !content.includes('工具链配置诊断'),
  content.split('\n').filter((line) => line.includes('henosis.toml')).join(' ').slice(0, 200),
);

// ---- B2. 配置写错：文档列出带行号的诊断、只弹一条错误、且不回退 ----
writeFileSync(toolchainToml, '[toolchain]\nexecutable = \n', 'utf8');
const errorsBeforeBroken = state.errorMessages.length;
await handler();
const brokenDoc = state.openedDocuments[state.openedDocuments.length - 1]?.getText() ?? '';
const brokenErrors = state.errorMessages.slice(errorsBeforeBroken);
record(
  '10c. 配置写错 → 文档列出带行号的「工具链配置诊断」',
  brokenDoc.includes('工具链配置诊断') &&
    brokenDoc.includes('第 2 行') &&
    brokenDoc.includes('不回退') &&
    brokenDoc.includes(toolchainToml),
  brokenDoc.split('\n').filter((line) => line.includes('错误') || line.includes('第 2 行')).join(' ').slice(0, 200),
);
record(
  '10d. 配置写错 → 恰好弹一条错误（带行号 + 文件），重复执行不再弹',
  brokenErrors.length === 1 &&
    brokenErrors[0].message.includes('第 2 行') &&
    brokenErrors[0].message.includes(toolchainToml) &&
    (brokenErrors[0].actions ?? []).includes('打开 henosis.toml'),
  brokenErrors.length === 0 ? '没有弹错' : brokenErrors[0].message.slice(0, 140),
);
const launchesBeforeRestart = fake.launches().length;
await state.registeredCommands.get('henosis.restartLanguageServer')();
await new Promise((resolve) => setTimeout(resolve, 500));
record(
  '10e. 配置写错时「重启语言服务器」不会拿回退值启动（不回退默认值）',
  state.errorMessages.length === errorsBeforeBroken + 1 &&
    fake.launches().length === launchesBeforeRestart &&
    state.statusMessages.some((message) => message.includes('henosis.toml')),
  '启动次数 ' + launchesBeforeRestart + ' → ' + fake.launches().length,
);

// ---- C. API 版本门禁（client 级） ----
const { HenosisLanguageClient } = await buildFakeServerBundle();
const LIMITS = {
  retryDelaysMs: [8],
  maxRetryDelayMs: 16,
  maxRetries: 10,
  giveUpAfterMs: 60_000,
  stableUptimeMs: 60_000,
  stderrRingLines: 20,
};
const clock = new ManualClock();
const apiFake = createFakeServer(path.join(work, 'fake-api'));
const apiStorage = path.join(work, 'storage-api');
const apiChannel = recordingChannel('Henosis Language Server (api-gate)');

function settle(ms = 600) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function planWith(api, extra) {
  const capabilities = {};
  if (api !== undefined) {
    capabilities.experimental = { henosis: { api } };
  }
  return {
    crashLaunches: 0,
    initializeResult: { serverInfo: { name: 'henosis', version: 'api-test' }, capabilities },
    ...extra,
  };
}

function launchOptions(name) {
  return {
    executable: apiFake.executableSource,
    workspaceRoot: apiFake.serverDir,
    reindent: false,
    storageDir: path.join(apiStorage, name),
  };
}

// C1. api=5，且就绪后崩溃一次 → 同一故障周期内只提示一次。
const warningBase = state.warningMessages.length;
apiFake.writePlan(planWith(5, { crashAfterReadyMs: 200 }));
const higher = new HenosisLanguageClient(apiChannel, 'off', { clock, limits: LIMITS });
await higher.start(launchOptions('higher'));
const firstReady = await waitFor(() => higher.isAvailable(), 12_000, 'api=5 首次就绪').catch(() => false);
const afterFirst = state.warningMessages.length - warningBase;
await settle(900); // 等进程真的退出
apiFake.writePlan(planWith(5));
await clock.advance(50);
const reconnected = await waitFor(() => higher.isAvailable(), 12_000, 'api=5 崩溃后重连').catch(() => false);
const afterReconnect = state.warningMessages.length - warningBase;
const warningText = state.warningMessages[warningBase]?.message ?? '';
record(
  '11. 服务端 API 高于上限 → 警告恰好 1 条',
  firstReady === true &&
    afterFirst === 1 &&
    warningText.includes('高于扩展支持') &&
    (state.warningMessages[warningBase]?.actions ?? []).includes('查看能力'),
  '警告 ' + afterFirst + ' 条；' + warningText.slice(0, 90),
);
record(
  '12. 同一故障周期内崩溃重连不再提示（仍然是 1 条）',
  reconnected === true && afterReconnect === 1,
  '重连后累计 ' + afterReconnect + ' 条',
);

// C2. 稳定存活 60s = 新周期边界 → 允许再提示一次。
await clock.advance(60_000);
const resetLogged = await waitFor(
  () => apiChannel.lines.some((line) => line.includes('重连预算已重置')),
  5_000,
  '稳定存活日志',
).catch(() => false);
const beforeSecondCycle = state.warningMessages.length;
await higher.restartNow();
const secondReady = await waitFor(() => higher.isAvailable(), 12_000, '新周期就绪').catch(() => false);
const afterSecondCycle = state.warningMessages.length - beforeSecondCycle;
record(
  '13. 进入新的故障周期后允许再提示一次（累计 2 条）',
  resetLogged === true && secondReady === true && afterSecondCycle === 1,
  '稳定重置=' + resetLogged + '，新周期提示 ' + afterSecondCycle + ' 条',
);
await higher.shutdown();

// C3. 等于上限 / 缺失 / 类型不对 → 一条都不提示。
async function expectNoWarning(label, api) {
  const before = state.warningMessages.length;
  apiFake.writePlan(planWith(api));
  const client = new HenosisLanguageClient(apiChannel, 'off', { clock, limits: LIMITS });
  await client.start(launchOptions('quiet-' + label));
  const ok = await waitFor(() => client.isAvailable(), 12_000, label + ' 就绪').catch(() => false);
  const added = state.warningMessages.length - before;
  await client.shutdown();
  await settle(150);
  return { ok, added };
}

const equalApi = await expectNoWarning('equal', 1);
record(
  '14. 服务端 API 等于上限 → 不提示',
  equalApi.ok === true && equalApi.added === 0,
  '就绪=' + equalApi.ok + '，警告 ' + equalApi.added + ' 条',
);
const absentApi = await expectNoWarning('absent', undefined);
record(
  '15. experimental.henosis.api 缺失 → 按 v1 处理且不提示',
  absentApi.ok === true && absentApi.added === 0,
  '就绪=' + absentApi.ok + '，警告 ' + absentApi.added + ' 条',
);
const wrongTypeApi = await expectNoWarning('string', '2');
record(
  '16. api 类型不对（字符串 "2"）→ 按 v1 处理且不提示',
  wrongTypeApi.ok === true && wrongTypeApi.added === 0,
  '就绪=' + wrongTypeApi.ok + '，警告 ' + wrongTypeApi.added + ' 条',
);

// ---- D. 纯函数：未就绪文档 + API 解析（不依赖进程，稳定覆盖边界） ----
// capabilitiesModule 在顶部已打好（第 7 条用的那份），这里复用，不重复 bundle。
const notReadyDoc = capabilitiesModule.renderCapabilitiesMarkdown({
  available: false,
  degraded: true,
  starts: 3,
  logPath: path.join(work, 'henosis.log'),
  executable: path.join(work, 'henosis.exe'),
  executableSource: 'setting',
  notReadyReason: '语言服务器未就绪（测试注入）',
});
record(
  '17. 未就绪时输出「语言服务器未就绪」+ 日志路径，且不含能力摘要（不抛错）',
  notReadyDoc.includes('语言服务器未就绪') &&
    notReadyDoc.includes(path.join(work, 'henosis.log')) &&
    notReadyDoc.includes('未就绪（测试注入）') &&
    !notReadyDoc.includes('completionProvider') &&
    !notReadyDoc.includes('serverInfo.'),
  notReadyDoc.split('\n').filter((line) => line.startsWith('- ')).join(' | ').slice(0, 160),
);
const readApi = capabilitiesModule.readServerApi;
record(
  '18. readServerApi 容忍缺失 / 类型不对：按 v1 处理，只有正整数才认',
  readApi(undefined) === 1 &&
    readApi({ capabilities: {} }) === 1 &&
    readApi({ capabilities: { experimental: { henosis: { api: '3' } } } }) === 1 &&
    readApi({ capabilities: { experimental: { henosis: { api: 1.5 } } } }) === 1 &&
    readApi({ capabilities: { experimental: { henosis: { api: 0 } } } }) === 1 &&
    readApi({ capabilities: { experimental: { henosis: { api: 2 } } } }) === 2 &&
    readApi({ capabilities: { experimental: { henosis: { api: 7 } } } }) === 7,
  '1/1/1/1/1/2/7',
);

let deactivateError;
try {
  extension.deactivate();
} catch (error) {
  deactivateError = error;
}
record('19. deactivate 不抛异常', deactivateError === undefined, deactivateError?.message);
await settle(300);

if (state.errorMessages.length > errorsBefore) {
  console.log('');
  console.log('错误弹窗：');
  for (const item of state.errorMessages.slice(errorsBefore)) {
    console.log('  ' + String(item.message).split('\n')[0]);
  }
}

const ok = summarize();
process.exit(ok ? 0 : 1);

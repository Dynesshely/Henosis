#!/usr/bin/env node
/**
 * 「工具链定位（ADR 0029）」的离线校验（不需要 VS Code GUI）。
 *
 * A. `src/toolchain.ts` 的纯逻辑（不 import vscode，可独立单测）：
 *    向上查找 henosis.toml / 相对 toml 目录解析 / env > toml > setting > path 优先级 /
 *    语法错误带行号且**不回退** / 未知键只警告（未知段静默）/ executable 指向不存在时给出尝试过的路径。
 * B. `src/executableScan.ts`：扫 target 与每个 target- 前缀目录下的 debug/release，按构建时间倒序、去重。
 * C. 命令 `henosis.selectExecutable`：QuickPick 字段、写工作区配置、无候选只提示。
 *
 * 用法：node tools/degradation-check/run-executable-sources.mjs
 */
import Module, { createRequire } from 'node:module';
import { mkdirSync, mkdtempSync, utimesSync, writeFileSync } from 'node:fs';
import * as os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { bundleSource, record, requireStubVscode, summarize } from './lib.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');
const EXECUTABLE_NAME = process.platform === 'win32' ? 'henosis.exe' : 'henosis';

const require = createRequire(import.meta.url);
const { resolveToolchain, findToolchainConfig } = require(await bundleSource('toolchain.ts', 'toolchain.cjs'));
const { scanExecutableCandidates, toSettingValue } = require(
  await bundleSource('executableScan.ts', 'executableScan.cjs'),
);

function samePath(left, right) {
  const normalize = (value) => {
    const normalized = path.normalize(value);
    return process.platform === 'win32' ? normalized.toLowerCase() : normalized;
  };
  return typeof left === 'string' && typeof right === 'string' && normalize(left) === normalize(right);
}

function writeFile(file, content) {
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, content, 'utf8');
  return file;
}

function makeExe(file, content = 'fake executable') {
  return writeFile(file, content);
}

// ---------------------------------------------------------------------------
// 测试工作区
// ---------------------------------------------------------------------------
const root = mkdtempSync(path.join(os.tmpdir(), 'henosis-toolchain-'));
const exe = {
  toolchain: makeExe(path.join(root, 'toolchain', EXECUTABLE_NAME)),
  env: makeExe(path.join(root, 'env', EXECUTABLE_NAME)),
  build: makeExe(path.join(root, 'build', EXECUTABLE_NAME)),
  custom: makeExe(path.join(root, 'custom', EXECUTABLE_NAME)),
  path: makeExe(path.join(root, 'bin', EXECUTABLE_NAME)),
};
// 工作区根的 toml（相对 toml 目录解析 → <root>/toolchain/...）
const rootToml = writeFile(
  path.join(root, 'henosis.toml'),
  '# 工作区根配置\n[toolchain]\nexecutable = "toolchain/' + EXECUTABLE_NAME + '"\n',
);
// 更近的一份：deep/henosis.toml，用 ../build 明确区分「相对 toml 目录」与「相对工作区根」
const deepToml = writeFile(
  path.join(root, 'deep', 'henosis.toml'),
  "[toolchain]\nexecutable = '../build/" + EXECUTABLE_NAME + "'\n",
);
const deepStart = path.join(root, 'deep', 'a', 'b');
mkdirSync(deepStart, { recursive: true });

const pathEnv = { PATH: path.join(root, 'bin'), PATHEXT: '.EXE' };

// ---- 1. 向上查找：取最近的一个 ----
const found = findToolchainConfig(deepStart);
record(
  '1. 从入口目录向上找到最近的 henosis.toml（deep/a/b → deep/henosis.toml）',
  found !== undefined && samePath(found, deepToml),
  found === undefined ? '未找到' : path.relative(root, found),
);

const nearest = resolveToolchain({ startDir: deepStart, env: {}, settingValue: 'custom/' + EXECUTABLE_NAME });
record(
  '2. 找到的最近配置参与解析（tomlPath 正确、来源为 toml）',
  samePath(nearest.tomlPath ?? '', deepToml) && nearest.source === 'toml',
  'source=' + nearest.source + '，toml=' + (nearest.tomlPath ?? '(无)'),
);

// ---- 2. 相对路径相对 toml 所在目录 ----
record(
  '3. toml 内的相对路径按 **toml 所在目录** 解析（../build 落在工作区根，而不是工作区的父目录）',
  samePath(nearest.executable, exe.build),
  'executable=' + nearest.executable + '（期望 ' + exe.build + '）',
);

// ---- 3. 优先级：env > toml > setting > path（两两组合）----
const allSources = resolveToolchain({
  startDir: deepStart,
  workspaceRoot: root,
  env: { HENOSIS_EXE: exe.env, ...pathEnv },
  settingValue: 'custom/' + EXECUTABLE_NAME,
});
record(
  '4. 优先级 env > toml > setting > path',
  allSources.source === 'env' && samePath(allSources.executable, exe.env),
  'source=' + allSources.source + '，' + allSources.executable,
);
const tomlOverSetting = resolveToolchain({
  startDir: deepStart,
  workspaceRoot: root,
  env: pathEnv,
  settingValue: 'custom/' + EXECUTABLE_NAME,
});
record(
  '5. 没有 env 时 toml 胜过 setting / path',
  tomlOverSetting.source === 'toml' && samePath(tomlOverSetting.executable, exe.build),
  'source=' + tomlOverSetting.source,
);
const settingOnly = resolveToolchain({
  startDir: deepStart,
  workspaceRoot: root,
  env: pathEnv,
  settingValue: 'custom/' + EXECUTABLE_NAME,
  findConfig: false,
});
record(
  '6. 没有 env / toml 时用设置（路径形式）',
  settingOnly.source === 'setting' && samePath(settingOnly.executable, exe.custom),
  'source=' + settingOnly.source,
);
const pathOnly = resolveToolchain({
  startDir: deepStart,
  workspaceRoot: root,
  env: pathEnv,
  settingValue: 'henosis',
  findConfig: false,
});
record(
  '7. 设置是命令名时用 PATH 命中并返回绝对路径',
  pathOnly.source === 'path' && samePath(pathOnly.executable, exe.path),
  'source=' + pathOnly.source + '，' + pathOnly.executable,
);
const nothing = resolveToolchain({
  startDir: deepStart,
  workspaceRoot: root,
  env: { PATH: path.join(root, 'definitely-empty'), PATHEXT: '.EXE' },
  settingValue: '',
  findConfig: false,
});
record(
  '8. 哪里都没有时回落默认命令名（交给 spawn 报 ENOENT）',
  nothing.source === 'default' && nothing.executable === 'henosis',
  'source=' + nothing.source + '，' + nothing.executable,
);
const envMissingFile = resolveToolchain({
  startDir: deepStart,
  workspaceRoot: root,
  env: { HENOSIS_EXE: path.join(root, 'nope', EXECUTABLE_NAME), ...pathEnv },
  settingValue: 'custom/' + EXECUTABLE_NAME,
});
record(
  '9. HENOSIS_EXE 指向不存在的文件时不采用（存在才用），继续走 toml',
  envMissingFile.source === 'toml' && samePath(envMissingFile.executable, exe.build),
  'source=' + envMissingFile.source,
);

// ---- 4. 语法错误：带行号且不回退 ----
const brokenDir = path.join(root, 'broken');
writeFile(path.join(brokenDir, 'henosis.toml'), '[toolchain]\nexecutable = \n');
const brokenStart = path.join(brokenDir, 'a');
mkdirSync(brokenStart, { recursive: true });
const broken = resolveToolchain({
  startDir: brokenStart,
  workspaceRoot: root,
  env: pathEnv,
  settingValue: 'custom/' + EXECUTABLE_NAME,
});
record(
  '10. TOML 语法错误 → 带行号，且**不回退**到设置 / PATH',
  broken.errors.length === 1 &&
    broken.errors[0].line === 2 &&
    broken.source === 'toml' &&
    broken.executable === '',
  '错误 ' + broken.errors.length + ' 条：' + (broken.errors[0] ? '第 ' + broken.errors[0].line + ' 行 ' + broken.errors[0].message : '无') + '；executable=' + JSON.stringify(broken.executable),
);

const quoteDir = path.join(root, 'unterminated');
writeFile(path.join(quoteDir, 'henosis.toml'), '[toolchain]\nexecutable = "abc\n');
const unterminated = resolveToolchain({
  startDir: path.join(quoteDir, 'a'),
  workspaceRoot: root,
  env: {},
  settingValue: 'custom/' + EXECUTABLE_NAME,
});
record(
  '11. 未闭合的字符串同样带行号报错（第 2 行）',
  unterminated.errors.length === 1 &&
    unterminated.errors[0].line === 2 &&
    unterminated.errors[0].message.includes('字符串没有闭合') &&
    unterminated.executable === '',
  '第 ' + (unterminated.errors[0]?.line ?? '?') + ' 行：' + (unterminated.errors[0]?.message ?? '无'),
);

// ---- 5. 未知键 → 只警告；未知段 → 静默 ----
const warnDir = path.join(root, 'warnings');
const warnExe = makeExe(path.join(warnDir, 'toolchain', EXECUTABLE_NAME));
const warnToml = writeFile(
  path.join(warnDir, 'henosis.toml'),
  [
    '[toolchain]',
    'executable = "toolchain/' + EXECUTABLE_NAME + '"',
    'compiler = "clang"',
    '',
    '[project]',
    'entry = "src/main.henosis"',
    '',
    '[dependencies]',
    // 预留段里的多行数组：整段忽略，但解析器不能因此报错。
    'foo = [',
    '  "a",',
    '  "b",',
    ']',
    '',
    '[whatever]',
    'bar = 1',
    '',
  ].join('\n'),
);
const warned = resolveToolchain({ startDir: path.join(warnDir, 'a'), env: {}, settingValue: '' });
record(
  '12. 未知的键只给警告（带行号），未知段 / 预留段静默',
  warned.errors.length === 0 &&
    warned.warnings.length === 1 &&
    warned.warnings[0].line === 3 &&
    warned.warnings[0].message.includes('compiler') &&
    warned.source === 'toml' &&
    samePath(warned.executable, warnExe),
  '警告 ' + warned.warnings.length + ' 条：' + (warned.warnings[0] ? '第 ' + warned.warnings[0].line + ' 行 ' + warned.warnings[0].message : '无'),
);
record(
  '13. [project].entry 被读出来（相对 toml 目录，本任务不用但不报未知键）',
  samePath(warned.projectEntry ?? '', path.join(warnDir, 'src', 'main.henosis')) && warned.tomlPath !== undefined,
  warned.projectEntry ?? '(未读到)',
);

// ---- 6. executable 指向不存在：说明尝试过的路径 ----
const missingDir = path.join(root, 'missing');
const missingToml = writeFile(
  path.join(missingDir, 'henosis.toml'),
  '[toolchain]\nexecutable = "nope/' + EXECUTABLE_NAME + '"\n',
);
const missingStart = path.join(missingDir, 'a');
mkdirSync(missingStart, { recursive: true });
const expectedMissing = path.normalize(path.join(missingDir, 'nope', EXECUTABLE_NAME));
const missing = resolveToolchain({
  startDir: missingStart,
  workspaceRoot: root,
  env: pathEnv,
  settingValue: 'custom/' + EXECUTABLE_NAME,
});
record(
  '14. executable 指向不存在 → 报错里带尝试过的绝对路径，且不回退',
  missing.errors.length === 1 &&
    missing.source === 'toml' &&
    samePath(missing.executable, expectedMissing) &&
    missing.errors[0].message.includes(expectedMissing) &&
    missing.errors[0].line === 2,
  missing.errors[0]?.message ?? '(无错误)',
);
record(
  '15. 语法错误与「指向不存在」都指向同一个 toml（路径可诊断）',
  samePath(missing.tomlPath ?? '', missingToml) && samePath(broken.tomlPath ?? '', path.join(brokenDir, 'henosis.toml')) && samePath(rootToml, path.join(root, 'henosis.toml')) && samePath(warnToml, path.join(warnDir, 'henosis.toml')),
  path.relative(root, missing.tomlPath ?? '(无)'),
);
record(
  '16. 找不到任何 henosis.toml 时静默（无警告无错误）',
  resolveToolchain({ startDir: path.join(root, 'no-config', 'a'), env: {}, settingValue: 'custom/' + EXECUTABLE_NAME }).errors.length === 0 &&
    resolveToolchain({ startDir: path.join(root, 'no-config', 'a'), env: {}, settingValue: 'custom/' + EXECUTABLE_NAME }).warnings.length === 0,
  '静默',
);

// ---------------------------------------------------------------------------
// B. 候选扫描
// ---------------------------------------------------------------------------
const scanRoot = mkdtempSync(path.join(os.tmpdir(), 'henosis-scan-'));
function makeScanExe(file, secondsAgo) {
  makeExe(file);
  const stamp = (Date.now() - secondsAgo * 1000) / 1000;
  utimesSync(file, stamp, stamp);
  return file;
}
const scanned = {
  debug: makeScanExe(path.join(scanRoot, 'target', 'debug', EXECUTABLE_NAME), 400),
  release: makeScanExe(path.join(scanRoot, 'target', 'release', EXECUTABLE_NAME), 300),
  lead: makeScanExe(path.join(scanRoot, 'target-lead', 'debug', EXECUTABLE_NAME), 100),
  isolated: makeScanExe(path.join(scanRoot, 'target-isolated', 'release', EXECUTABLE_NAME), 200),
  extra: makeScanExe(path.join(scanRoot, 'custom', EXECUTABLE_NAME), 500),
};
const candidates = scanExecutableCandidates(scanRoot, [scanned.extra, scanned.lead]);
record(
  '17. 扫到 target/ 与 target-*/ 的 debug/release，外加传入的当前生效路径（去重后 5 个）',
  candidates.length === 5 && candidates.every((candidate) => path.isAbsolute(candidate.executable)),
  candidates.length + ' 个：' + candidates.map((candidate) => candidate.label).join(' | '),
);
const times = candidates.map((candidate) => candidate.builtAtMs);
record(
  '18. 按构建时间倒序（最新的排最上）',
  times.every((value, index) => index === 0 || times[index - 1] >= value) &&
    samePath(candidates[0].executable, scanned.lead),
  candidates[0].label,
);
record(
  '19. label 是相对工作区根的路径，description 带构建时间与大小',
  candidates.every((candidate) => candidate.label === path.relative(scanRoot, candidate.executable)) &&
    candidates.every((candidate) => /\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}/.test(candidate.description)) &&
    candidates.every((candidate) => candidate.description.includes('字节')),
  candidates[0].label + ' — ' + candidates[0].description,
);
record(
  '20. 重复传入同一路径不会产生重复候选',
  new Set(candidates.map((candidate) => candidate.executable.toLowerCase())).size === candidates.length,
  candidates.length + ' 个候选',
);
record(
  '21. 工作区内写相对路径、工作区外写绝对路径',
  toSettingValue(scanRoot, scanned.lead) === path.relative(scanRoot, scanned.lead) &&
    toSettingValue(scanRoot, path.join(os.tmpdir(), 'outside-' + EXECUTABLE_NAME)) ===
      path.join(os.tmpdir(), 'outside-' + EXECUTABLE_NAME),
  toSettingValue(scanRoot, scanned.lead),
);

// ---------------------------------------------------------------------------
// C. 命令 Henosis: Select Executable
// ---------------------------------------------------------------------------
delete process.env.HENOSIS_EXE;
const stubPath = path.join(here, 'vscode-stub', 'index.cjs');
const resolveFilename = Module._resolveFilename;
Module._resolveFilename = function (request, ...rest) {
  if (request === 'vscode') {
    return stubPath;
  }
  return resolveFilename.call(this, request, ...rest);
};
const vscode = requireStubVscode();
const state = vscode.__state;

const selectRoot = mkdtempSync(path.join(os.tmpdir(), 'henosis-select-'));
const selectable = {
  debug: makeScanExe(path.join(selectRoot, 'target', 'debug', EXECUTABLE_NAME), 300),
  lead: makeScanExe(path.join(selectRoot, 'target-lead', 'debug', EXECUTABLE_NAME), 10),
  release: makeScanExe(path.join(selectRoot, 'target', 'release', EXECUTABLE_NAME), 100),
};

state.config.henosis.executable = path.join('target', 'debug', EXECUTABLE_NAME);
state.config.henosis.lsp.enabled = false;
state.workspaceFolders = [{ uri: vscode.Uri.file(selectRoot), name: 'select', index: 0 }];

const extension = require(path.join(extensionRoot, 'out', 'extension.js'));
const context = {
  subscriptions: [],
  extensionUri: vscode.Uri.file(extensionRoot),
  extensionPath: extensionRoot,
  logUri: vscode.Uri.file(path.join(selectRoot, 'logs')),
  globalStorageUri: vscode.Uri.file(path.join(selectRoot, 'storage')),
};
extension.activate(context);

const log = state.outputChannels.find((item) => item.name === 'Henosis Language Server');
const logLines = log?.lines ?? [];
record(
  '22. 激活日志写明了可执行文件、命中来源与 henosis.toml（未找到时说明）',
  logLines.some((line) => line.includes('可执行文件：') && line.includes('设置 henosis.executable')),
  logLines.filter((line) => line.includes('可执行文件')).join(' | ').slice(0, 200),
);

state.quickPickResult = (items) => items[0];
const handler = state.registeredCommands.get('henosis.selectExecutable');
let selectError;
try {
  await handler();
} catch (error) {
  selectError = error;
}
const quickPick = state.quickPicks[0];
const items = Array.isArray(quickPick?.items) ? quickPick.items : [];
record(
  '23. QuickPick 的候选顺序与字段（label 相对路径 / description 构建时间+大小 / detail 绝对路径）',
  selectError === undefined &&
    state.quickPicks.length === 1 &&
    items.length === 3 &&
    items[0].label === path.relative(selectRoot, selectable.lead) &&
    items[0].detail === selectable.lead &&
    items[0].description.includes('字节') &&
    items.some(
      (item) => item.label === path.relative(selectRoot, selectable.debug) && item.description.includes('当前生效'),
    ),
  items.map((item) => item.label).join(' | ') + '（异常：' + (selectError?.message ?? '无') + '）',
);
const update = state.configUpdates[0];
record(
  '24. 选中后写工作区配置（ConfigurationTarget.Workspace，相对路径）',
  update !== undefined &&
    update.section === 'henosis' &&
    update.key === 'executable' &&
    update.value === path.relative(selectRoot, selectable.lead) &&
    update.target === vscode.ConfigurationTarget.Workspace &&
    state.config.henosis.executable === path.relative(selectRoot, selectable.lead),
  JSON.stringify({ key: update?.key, value: update?.value, target: update?.target }),
);

const emptyRoot = mkdtempSync(path.join(os.tmpdir(), 'henosis-empty-'));
state.workspaceFolders = [{ uri: vscode.Uri.file(emptyRoot), name: 'empty', index: 0 }];
const picksBefore = state.quickPicks.length;
const updatesBefore = state.configUpdates.length;
const infosBefore = state.infoMessages.length;
const errorsBefore = state.errorMessages.length;
let emptyError;
try {
  await handler();
} catch (error) {
  emptyError = error;
}
record(
  '25. 扫不到任何候选时只给信息提示（不报错、不弹 QuickPick、不改配置）',
  emptyError === undefined &&
    state.infoMessages.length === infosBefore + 1 &&
    state.infoMessages[state.infoMessages.length - 1].message.includes('没有找到可执行文件') &&
    state.quickPicks.length === picksBefore &&
    state.configUpdates.length === updatesBefore &&
    state.errorMessages.length === errorsBefore,
  (state.infoMessages[state.infoMessages.length - 1]?.message ?? '无提示').slice(0, 80),
);

extension.deactivate();
const ok = summarize();
process.exit(ok ? 0 : 1);

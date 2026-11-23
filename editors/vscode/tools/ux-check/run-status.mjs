#!/usr/bin/env node
/**
 * U4：状态栏状态项的离线校验（extension 级）。
 *
 * 断言：
 *   1. 「重连中」状态项的 `command` 是 henosis.restartLanguageServer（点一下就重连）；
 *   2. 它的 tooltip 写明当前可执行文件的**来源**与命中的 **henosis.toml** 路径；
 *   3. 就绪后就地变成 `$(check) Henosis 就绪`，`command` 是 henosis.showServerCapabilities；
 *   4. 该状态项**常驻**（0.4.1 起不再 2 秒后收起：常驻项与「闪一下」合并成一套）。
 *
 * 可见性由活动编辑器决定，所以先把活动编辑器设成 .henosis 文档。
 *
 * 假服务器第一次启动就崩（plan.crashLaunches = 1），第二次才正常握手：
 * 于是「崩溃 → 重连中 → 就绪」这条完整路径会被真的走一遍。
 *
 * 用法：node tools/ux-check/run-status.mjs
 */
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import * as os from 'node:os';
import path from 'node:path';
import { createFakeServer, ignoreLibraryRejections, waitFor } from '../degradation-check/lib.mjs';
import { loadExtension, makeContext, makeDocument, makeEditor, record, summarize } from './lib.mjs';

ignoreLibraryRejections();
delete process.env.HENOSIS_EXE;

const work = mkdtempSync(path.join(os.tmpdir(), 'henosis-status-'));
const storageDir = path.join(work, 'storage');
const fake = createFakeServer(path.join(work, 'fake'));
// 第一次启动直接崩溃：制造「重连中」状态项。
fake.writePlan({ crashLaunches: 1, exitCode: -1, stderrLines: 3 });

const projectRoot = fake.serverDir;
const tomlPath = path.join(projectRoot, 'henosis.toml');
writeFileSync(
  tomlPath,
  '[toolchain]\nexecutable = "../bin/' + path.basename(fake.executableSource) + '"\n',
  'utf8',
);
mkdirSync(path.join(projectRoot, 'src'), { recursive: true });

const { vscode, extension, state } = loadExtension();
state.config.henosis.executable = '';
state.config.henosis.lsp.enabled = true;
state.workspaceFolders = [{ uri: vscode.Uri.file(projectRoot), name: 'root', index: 0 }];
// 状态项只在活动编辑器是 .henosis 时显示。
const activeDocument = makeDocument(vscode, path.join(projectRoot, 'src', 'a.henosis'));
state.activeTextEditor = makeEditor(activeDocument);

const context = makeContext(vscode, work, storageDir);
let activateError;
try {
  extension.activate(context);
} catch (error) {
  activateError = error;
}
record('1. activate 不抛异常', activateError === undefined, activateError?.message);

// —— 重连中：状态项可点击、tooltip 写明来源与 toml ——
let reconnect;
const sawReconnecting = await waitFor(
  () => {
    const item = state.statusBarItems.find((candidate) => candidate.text.includes('重连中') && candidate.visible);
    if (item !== undefined) {
      // 立刻快照：同一个 item 稍后会被改成就绪文案。
      reconnect = { text: item.text, command: item.command, tooltip: item.tooltip };
      return true;
    }
    return false;
  },
  15_000,
  '出现「重连中」状态项',
).catch(() => false);

record('2. 崩溃后出现「重连中」状态项', sawReconnecting === true, reconnect?.text ?? '(没有出现)');
record(
  '3. 重连中的状态项点击执行 henosis.restartLanguageServer',
  reconnect?.command === 'henosis.restartLanguageServer',
  String(reconnect?.command),
);
record(
  '4. tooltip 写明可执行文件来源（env/toml/setting/path）',
  typeof reconnect?.tooltip === 'string' && reconnect.tooltip.includes('来源：toml'),
  (reconnect?.tooltip ?? '').split('\n').join(' / '),
);
record(
  '5. tooltip 写出命中的 henosis.toml 路径',
  typeof reconnect?.tooltip === 'string' && reconnect.tooltip.includes('henosis.toml：' + tomlPath),
  (reconnect?.tooltip ?? '').split('\n').join(' / '),
);

// —— 就绪：$(check) Henosis 就绪，点击 → 能力文档 ——
let flash;
const sawFlash = await waitFor(
  () => {
    const item = state.statusBarItems.find(
      (candidate) => candidate.text.includes('$(check) Henosis') && candidate.visible,
    );
    if (item !== undefined) {
      flash = item;
      return true;
    }
    return false;
  },
  15_000,
  '就绪瞬间出现 $(check) Henosis',
).catch(() => false);
record('6. 就绪后状态项变成 $(check) Henosis 就绪', sawFlash === true, flash?.text ?? '(没有出现)');
record(
  '7. 就绪状态项点击执行 henosis.showServerCapabilities',
  flash?.command === 'henosis.showServerCapabilities',
  String(flash?.command),
);
record(
  '8. 就绪状态项的 tooltip 也带来源与 henosis.toml',
  typeof flash?.tooltip === 'string' &&
    flash.tooltip.includes('来源：toml') &&
    flash.tooltip.includes(tomlPath),
  (flash?.tooltip ?? '').split('\n').join(' / '),
);

// —— 2 秒后仍然在：0.4.1 起状态项常驻（不再「闪一下」）——
if (flash !== undefined) {
  await new Promise((resolve) => setTimeout(resolve, 2_600));
}
record(
  '9. 就绪状态项 2 秒后仍然可见（常驻，不再闪一下就收起）',
  flash === undefined ? false : flash.visible === true && flash.text === '$(check) Henosis 就绪',
  flash === undefined ? '(没有出现)' : 'visible=' + flash.visible + '，text=' + flash.text,
);

record(
  '10. 假服务器的确崩过一次并重启（真走了「崩溃 → 重连 → 就绪」）',
  fake.launches().length >= 2,
  '启动 ' + fake.launches().length + ' 次',
);

let deactivateError;
try {
  extension.deactivate();
} catch (error) {
  deactivateError = error;
}
record('11. deactivate 不抛异常', deactivateError === undefined, deactivateError?.message);

await new Promise((resolve) => setTimeout(resolve, 200));
process.exit(summarize() ? 0 : 1);

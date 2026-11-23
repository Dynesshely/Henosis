#!/usr/bin/env node
/**
 * 0.4.1：常驻状态栏状态项的离线校验（控制器级，不需要 VS Code GUI）。
 *
 * 被测对象是打包后的 `src/statusBar.ts`（StatusBarController，内部用 src/status.ts 的纯逻辑），
 * `require('vscode')` 落到 tools/degradation-check/vscode-stub。
 *
 * 断言：
 *   1. 只有活动编辑器是 .henosis 时才可见；切到 .js 立即隐藏；
 *   2. onDidOpenTextDocument 与窗口焦点变化都会刷新可见性；
 *   3. 启动中 / 就绪 / 降级 / 已关闭 四种状态的 text 与 command 对应关系；
 *   4. 重连中保留次数信息（n / m）；
 *   5. 状态变化不重建 item（createStatusBarItem 只调用 1 次、所有状态复用同一对象）；
 *   6. tooltip 含可执行文件来源、henosis.toml 路径、服务端 API 版本与已运行时长；
 *   7. dispose 释放状态项，之后事件不再改动它。
 *
 * 用法：node tools/ux-check/run-statusbar.mjs
 */
import { createRequire } from 'node:module';
import { bundleSource, requireStubVscode } from '../degradation-check/lib.mjs';
import { makeDocument, makeEditor, record, summarize } from './lib.mjs';

const vscode = requireStubVscode();
const state = vscode.__state;
const requireFromHere = createRequire(import.meta.url);
const { StatusBarController } = requireFromHere(await bundleSource('statusBar.ts', 'statusbar.cjs'));

// 固定时钟：断言「已运行时长」不需要 sleep。
const NOW = 1_700_000_100_000;
const READY_UPTIME_MS = 12_000;

const henosisPath = '/tmp/henosis-project/src/a.henosis';
const jsPath = '/tmp/henosis-project/src/b.js';
const tomlPath = '/tmp/henosis-project/henosis.toml';
const executablePath = '/tmp/henosis-project/target/debug/henosis';

const henosisDoc = makeDocument(vscode, henosisPath, 'henosis');
const jsDoc = makeDocument(vscode, jsPath, 'javascript');

/** 与 currentCapabilitySnapshot() 同形的快照：就绪 + 来自 henosis.toml + API v1。 */
let snapshot = {
  available: true,
  degraded: false,
  starts: 1,
  startedAt: NOW - READY_UPTIME_MS,
  executable: executablePath,
  executableSource: 'toml',
  tomlPath,
  logPath: '/tmp/henosis-project/henosis.log',
  initializeResult: { capabilities: { experimental: { henosis: { api: 1 } } } },
};

const controller = new StatusBarController({
  getSnapshot: () => snapshot,
  now: () => NOW,
});

const item = state.statusBarItems[0];
const tooltipLines = (value) => String(value ?? '').split('\n').join(' / ');

record(
  '1. 控制器只创建一个状态项，且初始（没有活动编辑器时）不可见',
  state.statusBarItems.length === 1 && item !== undefined && item.visible === false,
  'statusBarItems=' + state.statusBarItems.length + '，visible=' + item?.visible,
);

// —— 可见性：活动编辑器是 .henosis → 可见 ——
controller.setState({ phase: 'starting' });
state.fireActiveTextEditor(makeEditor(henosisDoc));
record('2. 活动编辑器是 .henosis → 状态项可见', item.visible === true, 'visible=' + item.visible);
record(
  '3. 启动中：text = $(sync~spin) Henosis 启动中，command = henosis.restartLanguageServer',
  item.text === '$(sync~spin) Henosis 启动中' && item.command === 'henosis.restartLanguageServer',
  [item.text, String(item.command)].join(' | '),
);

// —— 可见性：切到 .js → 立即隐藏 ——
state.fireActiveTextEditor(makeEditor(jsDoc));
record('4. 切到 .js → 状态项立即隐藏', item.visible === false, 'visible=' + item.visible);

// —— onDidOpenTextDocument 也会刷新 ——
state.activeTextEditor = makeEditor(henosisDoc);
state.fireDidOpenTextDocument(henosisDoc);
record('5. onDidOpenTextDocument（活动编辑器已是 .henosis）→ 重新显示', item.visible === true, 'visible=' + item.visible);

// —— 窗口重新获得焦点时刷新 ——
state.activeTextEditor = makeEditor(jsDoc);
state.fireWindowState(true);
record('6. 窗口获得焦点时刷新：活动 .js → 隐藏', item.visible === false, 'visible=' + item.visible);
state.activeTextEditor = makeEditor(henosisDoc);
state.fireWindowState(true);
record('7. 窗口获得焦点时刷新：活动 .henosis → 显示', item.visible === true, 'visible=' + item.visible);

// —— 就绪：text / command / tooltip ——
controller.setState({ phase: 'ready' });
record(
  '8. 就绪：text = $(check) Henosis 就绪，command = henosis.showServerCapabilities',
  item.text === '$(check) Henosis 就绪' && item.command === 'henosis.showServerCapabilities',
  [item.text, String(item.command)].join(' | '),
);
record(
  '9. tooltip 写明可执行文件来源（env/toml/setting/path）与命中的 henosis.toml 路径',
  typeof item.tooltip === 'string' && item.tooltip.includes('来源：toml') && item.tooltip.includes('henosis.toml：' + tomlPath),
  tooltipLines(item.tooltip),
);
record(
  '10. tooltip 写明服务端 API 版本与扩展支持上限',
  typeof item.tooltip === 'string' && item.tooltip.includes('服务端 API：v1（扩展支持上限 v1）'),
  tooltipLines(item.tooltip),
);
record(
  '11. tooltip 写明已运行时长（固定时钟：12 秒）',
  typeof item.tooltip === 'string' && item.tooltip.includes('已运行时长：12 秒'),
  tooltipLines(item.tooltip),
);

// —— 降级 ——
controller.setState({ phase: 'degraded' });
record(
  '12. 降级：text = $(warning) Henosis 已降级，command = henosis.restartLanguageServer',
  item.text === '$(warning) Henosis 已降级' && item.command === 'henosis.restartLanguageServer',
  [item.text, String(item.command)].join(' | '),
);

// —— 已关闭（henosis.lsp.enabled = false）——
controller.setState({ phase: 'disabled' });
const disabledCommand = item.command;
record(
  '13. 已关闭：text = $(circle-slash) Henosis 已关闭，点击打开设置 henosis.lsp.enabled',
  item.text === '$(circle-slash) Henosis 已关闭' &&
    disabledCommand !== null &&
    typeof disabledCommand === 'object' &&
    disabledCommand.command === 'workbench.action.openSettings' &&
    Array.isArray(disabledCommand.arguments) &&
    disabledCommand.arguments[0] === 'henosis.lsp.enabled',
  [item.text, JSON.stringify(disabledCommand)].join(' | '),
);

// —— 重连中：保留次数 ——
controller.setState({ phase: 'reconnecting', attempt: 3, maxAttempts: 10 });
record(
  '14. 重连中：text = $(sync~spin) Henosis 重连中（3 / 10），command = henosis.restartLanguageServer',
  item.text === '$(sync~spin) Henosis 重连中（3 / 10）' && item.command === 'henosis.restartLanguageServer',
  [item.text, String(item.command)].join(' | '),
);

// —— 不重建 item ——
record(
  '15. 状态变化不重建 item（createStatusBarItem 只调用 1 次，所有状态复用同一对象）',
  state.statusBarItems.length === 1 && state.statusBarItems[0] === item,
  'createStatusBarItem 调用 ' + state.statusBarItems.length + ' 次',
);

// —— 非 .henosis 文件：即使服务器就绪也不显示 ——
controller.setState({ phase: 'ready' });
state.fireActiveTextEditor(makeEditor(jsDoc));
record('16. 非 .henosis 文件即使就绪也不显示', item.visible === false, 'visible=' + item.visible);
state.fireActiveTextEditor(makeEditor(henosisDoc));
record('17. 回到 .henosis 后恢复显示（就绪文案）', item.visible === true && item.text === '$(check) Henosis 就绪', item.text);

// —— dispose ——
controller.dispose();
record(
  '18. dispose 释放状态项（disposed 且隐藏）',
  item.disposed === true && item.visible === false,
  'disposed=' + item.disposed + '，visible=' + item.visible,
);
let afterDisposeError;
try {
  state.fireActiveTextEditor(makeEditor(jsDoc));
  state.fireActiveTextEditor(makeEditor(henosisDoc));
} catch (error) {
  afterDisposeError = error;
}
record(
  '19. dispose 之后的事件不再改动/复活状态项，也不抛异常',
  afterDisposeError === undefined && item.visible === false,
  afterDisposeError?.message ?? 'visible=' + item.visible,
);

process.exit(summarize() ? 0 : 1);

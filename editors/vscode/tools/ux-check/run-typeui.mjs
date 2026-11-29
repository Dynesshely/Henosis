#!/usr/bin/env node
/**
 * 阶段 4（4a–4d）的离线校验：状态栏推断类型 / 虚拟文档预览 / inlayHint 开关 / runTests。
 *
 * 被测对象是**打包后的源码模块**（`bundleSource`），`require('vscode')` 落到
 * tools/degradation-check/vscode-stub，不需要 VS Code GUI。
 *
 * 断言分组：
 *   1. 4a 的 markdown 提取：钉住服务端「推断类型：`X`」的实际格式（格式变了这里就红）；
 *   2. 4a 去抖：连按方向键只发一次 hover 请求（150ms 静默后才发）；
 *   3. 4a 状态栏：有类型才显示 `$(symbol-class) X`、点击执行 4b；无类型隐藏；配置关掉不发请求；
 *   4. 4b：命令把完整 Markdown 开成**只读虚拟文档**（不是信息框、不是 untitled）；
 *   5. 4c：`henosis.inlayHints.enabled = false` 时 middleware **不调用 next**（=不发 JSON-RPC）；
 *   6. 4d：`henosis.runTests` 的参数 / cwd / 独立输出通道 / 退出码分支；
 *   7. 接线：package.json、命令注册、虚拟文档 provider 注册、client.ts 真的用了 middleware。
 *
 * 用法：node tools/ux-check/run-typeui.mjs
 */
import { createRequire } from 'node:module';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import * as os from 'node:os';
import path from 'node:path';
import { bundleSource, record, requireStubVscode, summarize } from '../degradation-check/lib.mjs';
import { extensionRoot, makeContext, makeDocument, makeEditor } from './lib.mjs';

delete process.env.HENOSIS_EXE;

const vscode = requireStubVscode();
const state = vscode.__state;
const require = createRequire(import.meta.url);

/** 等服务端 / Promise 链跑完一轮微任务（refresh / finishTests 都是异步的）。 */
const tick = () => new Promise((resolve) => setTimeout(resolve, 10));

/** 可控定时器：去抖断言不需要真的 sleep 150ms。 */
function makeClock() {
  let seq = 0;
  let timers = [];
  return {
    setTimer(handler, ms) {
      const timer = { id: ++seq, handler, ms };
      timers.push(timer);
      return timer;
    },
    clearTimer(timer) {
      timers = timers.filter((item) => item !== timer);
    },
    get pending() {
      return timers.length;
    },
    /** 推进到 ms 为止：触发所有到期的定时器（去抖只会剩一个）。 */
    async advance(ms) {
      const due = timers.filter((timer) => timer.ms <= ms).sort((a, b) => a.ms - b.ms);
      timers = timers.filter((timer) => !due.includes(timer));
      for (const timer of due) {
        timer.handler();
      }
      await tick();
    },
  };
}

const work = mkdtempSync(path.join(os.tmpdir(), 'henosis-typeui-'));
const projectRoot = path.join(work, 'project');
const sourceFile = path.join(projectRoot, 'src', 'demo.henosis');
mkdirSync(path.join(projectRoot, 'src'), { recursive: true });
writeFileSync(sourceFile, '// demo\n', 'utf8');
const fakeExecutable = path.join(work, 'bin', 'henosis.exe');
state.config.henosis.executable = fakeExecutable;
state.config.henosis.lsp.enabled = false;
state.workspaceFolders = [{ uri: vscode.Uri.file(projectRoot), name: 'project', index: 0 }];

const typeModule = require(await bundleSource('typeAtCursor.ts', 'typeAtCursor.cjs'));
const tasksModule = require(await bundleSource('tasks.ts', 'tasks.cjs'));

// ——————————————————————————————————————————————————————————————
// 1. 4a 的 markdown 提取：钉住服务端实际格式
// ——————————————————————————————————————————————————————————————
// 服务端 `with_inferred_type` 的真实输出（crates/henosis/src/lsp.rs）：
// 声明形态 + 空行 + 分隔线 + 空行 + 「推断类型：`X`」。
const DECLARATION_MARKDOWN =
  '```henosis\nlet ada: User\n```\n\n---\n\n推断类型：`User`';
// 只有推断类型（光标落在表达式 / 字面量上）的形态。
const INFERRED_ONLY_MARKDOWN = '推断类型：`List<User>`';

record(
  '1. 从「声明 + 推断类型」的 hover 里提取出 User',
  typeModule.extractInferredType(DECLARATION_MARKDOWN) === 'User',
  String(typeModule.extractInferredType(DECLARATION_MARKDOWN)),
);
record(
  '2. 从「只有推断类型」的 hover 里提取出泛型 List<User>（尖括号与空格不被吃掉）',
  typeModule.extractInferredType(INFERRED_ONLY_MARKDOWN) === 'List<User>',
  String(typeModule.extractInferredType(INFERRED_ONLY_MARKDOWN)),
);
record(
  '3. 服务端不显示「推断类型」时不提取（不把声明形态当成类型）',
  typeModule.extractInferredType('```henosis\nfn greet(name: Text) -> Text\n```') === undefined,
  'undefined 即隐藏状态项',
);
record(
  '4. 「推断类型」出现在正文而不是反引号里 → 不提取（避免把说明文字类型化）',
  typeModule.extractInferredType('这段说明里的推断类型：这里的写法是错的') === undefined,
  String(typeModule.extractInferredType('这段说明里的推断类型：这里的写法是错的')),
);
record(
  '5. 空字符串 / 空反引号 → 不提取',
  typeModule.extractInferredType('') === undefined &&
    typeModule.extractInferredType('推断类型：``') === undefined,
  'undefined',
);
record(
  '6. 状态栏文案是 VS Code 图标语法：$(symbol-class) User',
  typeModule.renderTypeStatusText('User') === '$(symbol-class) User',
  typeModule.renderTypeStatusText('User'),
);

// hover.contents 的三种形态都要能取出 markdown（库的转换细节变化不该让状态栏静默失效）。
record(
  '7. hover.contents：MarkdownString / 字符串 / 数组三种形态都转成 markdown',
  typeModule.hoverContentsToMarkdown({ kind: 'markdown', value: 'A' }) === 'A' &&
    typeModule.hoverContentsToMarkdown('B') === 'B' &&
    typeModule.hoverContentsToMarkdown([
      { kind: 'markdown', value: 'A' },
      { kind: 'markdown', value: 'B' },
    ]) === 'A\n\nB',
  '三种形态',
);

// ——————————————————————————————————————————————————————————————
// 2 & 3. 4a 状态栏：去抖、显示 / 隐藏、配置关掉不发请求
// ——————————————————————————————————————————————————————————————
const document = makeDocument(vscode, sourceFile, 'henosis', 'let ada = User()');
state.activeTextEditor = undefined;

const hoverRequests = [];
let hoverMarkdown = DECLARATION_MARKDOWN;
const clock = makeClock();
const controller = new typeModule.TypeUiController({
  requestHover: async (doc, position) => {
    hoverRequests.push({ uri: doc.uri.toString(), line: position.line, character: position.character });
    return hoverMarkdown;
  },
  setTimer: clock.setTimer,
  clearTimer: clock.clearTimer,
  debounceMs: typeModule.TYPE_STATUS_DEBOUNCE_MS,
});
const item = state.statusBarItems[0];

record(
  '8. 初始（没有活动编辑器）状态项隐藏，且不发请求',
  item !== undefined && item.visible === false && hoverRequests.length === 0 && clock.pending === 0,
  'visible=' + item?.visible + '，requests=' + hoverRequests.length,
);

const editor = makeEditor(document, { line: 2, character: 7 });
state.activeTextEditor = editor;
// 模拟连按 5 次方向键：每次都会触发 onDidChangeTextEditorSelection。
for (let index = 0; index < 5; index += 1) {
  state.fireTextEditorSelection(editor);
}
record(
  '9. 连按 5 次方向键：150ms 内不发请求（只有 1 个待触发的去抖定时器）',
  hoverRequests.length === 0 && clock.pending === 1,
  'requests=' + hoverRequests.length + '，pending=' + clock.pending,
);

await clock.advance(typeModule.TYPE_STATUS_DEBOUNCE_MS);
record(
  '10. 安静 150ms 后只发 1 次 hover 请求，位置是光标处',
  hoverRequests.length === 1 &&
    hoverRequests[0].line === 2 &&
    hoverRequests[0].character === 7 &&
    hoverRequests[0].uri === document.uri.toString(),
  JSON.stringify(hoverRequests),
);
record(
  '11. 有推断类型：状态栏显示「$(symbol-class) User」，点击执行 henosis.showTypeAtCursor',
  item.visible === true &&
    item.text === '$(symbol-class) User' &&
    item.command === 'henosis.showTypeAtCursor' &&
    String(item.tooltip).includes('推断类型：User'),
  [item.text, String(item.command)].join(' | '),
);

// 再连按 3 次 + 推进：总共 2 次请求（每个静默窗口一次，不是每次按键一次）。
for (let index = 0; index < 3; index += 1) {
  state.fireTextEditorSelection(editor);
}
record('12. 第二轮连按：推进前仍然只有 1 次请求', hoverRequests.length === 1, 'requests=' + hoverRequests.length);
await clock.advance(typeModule.TYPE_STATUS_DEBOUNCE_MS);
record('13. 第二轮推进后累计 2 次请求（去抖生效）', hoverRequests.length === 2, 'requests=' + hoverRequests.length);

// 推不出类型 → 隐藏，不显示「未知」。
hoverMarkdown = '```henosis\nlet ada = User()\n```';
state.fireTextEditorSelection(editor);
await clock.advance(typeModule.TYPE_STATUS_DEBOUNCE_MS);
record(
  '14. 推不出类型时隐藏状态项（不显示「未知」，也不留上一处的 User）',
  item.visible === false && item.text === '$(symbol-class) User' && hoverRequests.length === 3,
  'visible=' + item.visible,
);

// 切到非 henosis 文档：隐藏，且不再请求。
hoverMarkdown = DECLARATION_MARKDOWN;
const jsEditor = makeEditor(makeDocument(vscode, path.join(projectRoot, 'src', 'b.js'), 'javascript', 'x'));
state.fireTextEditorSelection(jsEditor);
await clock.advance(typeModule.TYPE_STATUS_DEBOUNCE_MS);
record(
  '15. 非 .henosis 文档：状态项隐藏且不发请求',
  item.visible === false && hoverRequests.length === 3,
  'visible=' + item.visible + '，requests=' + hoverRequests.length,
);

// henosis.statusBar.showType = false：不发请求、隐藏（不是发出去再丢弃）。
let showTypeEnabled = false;
const disabledRequests = [];
const disabledClock = makeClock();
const disabledController = new typeModule.TypeUiController({
  requestHover: async () => {
    disabledRequests.push(1);
    return DECLARATION_MARKDOWN;
  },
  isEnabled: () => showTypeEnabled,
  setTimer: disabledClock.setTimer,
  clearTimer: disabledClock.clearTimer,
  debounceMs: typeModule.TYPE_STATUS_DEBOUNCE_MS,
});
const disabledItem = state.statusBarItems[state.statusBarItems.length - 1];
state.fireTextEditorSelection(makeEditor(document, { line: 0, character: 0 }));
await disabledClock.advance(typeModule.TYPE_STATUS_DEBOUNCE_MS);
record(
  '16. henosis.statusBar.showType = false：不发 hover 请求，状态项保持隐藏',
  disabledRequests.length === 0 &&
    disabledClock.pending === 0 &&
    disabledItem.visible === false,
  'requests=' + disabledRequests.length + '，pending=' + disabledClock.pending,
);
showTypeEnabled = true;
disabledController.onConfigurationChanged();
await disabledClock.advance(typeModule.TYPE_STATUS_DEBOUNCE_MS);
record(
  '17. 打开开关（onConfigurationChanged）后立即恢复请求与显示（不需要重载窗口）',
  disabledRequests.length === 1 && disabledItem.visible === true,
  'requests=' + disabledRequests.length + '，visible=' + disabledItem.visible,
);
disabledController.dispose();
controller.dispose();

// ——————————————————————————————————————————————————————————————
// 4. 4b：命令把完整 Markdown 开成只读虚拟文档
// ——————————————————————————————————————————————————————————————
state.activeTextEditor = makeEditor(document, { line: 1, character: 4 });
const previewRequests = [];
let previewMarkdown = DECLARATION_MARKDOWN;
const previewController = new typeModule.TypeUiController({
  requestHover: async () => {
    previewRequests.push(1);
    return previewMarkdown;
  },
  setTimer: makeClock().setTimer,
  clearTimer: () => undefined,
  debounceMs: 150,
});
const providerRegistration = vscode.workspace.registerTextDocumentContentProvider(
  typeModule.HOVER_PREVIEW_SCHEME,
  previewController.previewProvider,
);
const shownBefore = state.shownDocuments.length;
const infoBefore = state.infoMessages.length;
await previewController.showTypeAtCursor();
const shown = state.shownDocuments[state.shownDocuments.length - 1];
record(
  '18. showTypeAtCursor 打开的是虚拟文档（henosis-hover-type scheme），内容是完整 Markdown',
  state.shownDocuments.length === shownBefore + 1 &&
    shown.document.uri.scheme === 'henosis-hover-type' &&
    shown.document.getText() === DECLARATION_MARKDOWN &&
    state.infoMessages.length === infoBefore,
  shown === undefined ? '(没有打开文档)' : shown.document.uri.scheme + ' / ' + shown.document.getText().length + ' 字符',
);
record(
  '19. 虚拟文档以 markdown 语言 + preview 方式打开（只读、不抢焦点到新脏文档）',
  shown !== undefined &&
    shown.document.languageId === 'markdown' &&
    shown.options.preview === true &&
    previewController.previewProvider.provideTextDocumentContent(shown.document.uri) === DECLARATION_MARKDOWN,
  'languageId=' + shown?.document.languageId,
);

previewMarkdown = undefined;
const shownBeforeEmpty = state.shownDocuments.length;
const infoBeforeEmpty = state.infoMessages.length;
await previewController.showTypeAtCursor();
record(
  '20. 没有类型信息时只给一条信息提示（不开空文档、不报错）',
  state.shownDocuments.length === shownBeforeEmpty &&
    state.infoMessages.length === infoBeforeEmpty + 1 &&
    state.infoMessages[state.infoMessages.length - 1].message.includes('没有可用的类型信息') &&
    state.errorMessages.length === 0,
  state.infoMessages[state.infoMessages.length - 1]?.message,
);
providerRegistration.dispose();
previewController.dispose();

// ——————————————————————————————————————————————————————————————
// 5. 4c：inlayHints 关掉时「不发请求」
// ——————————————————————————————————————————————————————————————
const clientModule = require(await bundleSource('client.ts', 'client.cjs'));
let inlayEnabled = true;
let nextCalls = 0;
const next = async () => {
  nextCalls += 1;
  return [{ label: ': User' }];
};
const middleware = clientModule.createInlayHintsMiddleware(() => inlayEnabled);
const inlayDoc = makeDocument(vscode, sourceFile, 'henosis', 'let ada = User()');
const viewPort = new vscode.Range(new vscode.Position(0, 0), new vscode.Position(9, 0));
const token = { isCancellationRequested: false };
const enabledResult = await middleware.provideInlayHints(inlayDoc, viewPort, token, next);
record(
  '21. 开启（默认）：middleware 调用 next 一次，结果透传',
  nextCalls === 1 && Array.isArray(enabledResult) && enabledResult.length === 1,
  'next 调用 ' + nextCalls + ' 次',
);
inlayEnabled = false;
const disabledResult = await middleware.provideInlayHints(inlayDoc, viewPort, token, next);
record(
  '22. 关闭：middleware **不调用 next**（=不发 textDocument/inlayHint 请求），直接返回空数组',
  nextCalls === 1 && Array.isArray(disabledResult) && disabledResult.length === 0,
  'next 累计调用 ' + nextCalls + ' 次，返回 ' + JSON.stringify(disabledResult),
);
record(
  '23. 开关每次调用时重读（改配置立即生效，无需重载窗口）',
  (() => {
    inlayEnabled = true;
    const again = middleware.provideInlayHints(inlayDoc, viewPort, token, next);
    return nextCalls === 2 && again !== undefined;
  })(),
  'next 累计调用 ' + nextCalls + ' 次',
);

// 设置读取：默认 true；false 就是 false（相对键，不用全键）。
state.config.henosis.inlayHints = { enabled: false };
record(
  '24. readInlayHintsEnabledSetting 读的是 henosis.inlayHints.enabled（默认 true）',
  clientModule.readInlayHintsEnabledSetting() === false &&
    (() => {
      delete state.config.henosis.inlayHints;
      return clientModule.readInlayHintsEnabledSetting() === true;
    })(),
  'false / 默认 true',
);

// ——————————————————————————————————————————————————————————————
// 6. 4d：henosis.runTests
// ——————————————————————————————————————————————————————————————
function makeFakeChild() {
  const handlers = new Map();
  const stream = (name) => ({
    on(event, listener) {
      handlers.set(name + ':' + event, listener);
    },
  });
  return {
    stdout: stream('stdout'),
    stderr: stream('stderr'),
    on(event, listener) {
      handlers.set(event, listener);
    },
    emitData(name, text) {
      handlers.get(name + ':data')?.(text);
    },
    emit(event, value) {
      handlers.get(event)?.(value);
    },
  };
}

const lspChannel = vscode.window.createOutputChannel('Henosis Language Server');
const testChannel = vscode.window.createOutputChannel(tasksModule.TESTS_CHANNEL_NAME);
const spawned = [];
const children = [];
state.activeTextEditor = makeEditor(document, { line: 0, character: 0 });
const taskController = new tasksModule.TaskController({
  resolveSettings: () => ({ executable: fakeExecutable, toolchainErrors: 0 }),
  reportToolchain: () => undefined,
  output: lspChannel,
  testOutput: testChannel,
  spawnProcess: (executable, args, options) => {
    const child = makeFakeChild();
    spawned.push({ executable, args: [...args], options: { ...options } });
    children.push(child);
    return child;
  },
});

record(
  '25. testArguments 是 henosis test <文件>（复用 tasks.ts 的参数组织方式）',
  tasksModule.testArguments(sourceFile).join(' ') === 'test ' + sourceFile,
  tasksModule.testArguments(sourceFile).join(' '),
);

const lspLinesBefore = lspChannel.lines.length;
await taskController.runTests();
record(
  '26. runTests spawn：<exe> test <当前文件>，cwd = 文件所在工作区根',
  spawned.length === 1 &&
    spawned[0].executable === fakeExecutable &&
    spawned[0].args.join(' ') === 'test ' + sourceFile &&
    spawned[0].options.cwd === projectRoot &&
    spawned[0].options.windowsHide === true,
  JSON.stringify(spawned[0]?.args ?? null),
);
record(
  '27. 测试命令只写进独立通道 Henosis Tests（LSP 日志没有新增行）',
  testChannel.lines.some((line) => line.includes(' test ') && line.includes(sourceFile)) &&
    lspChannel.lines.length === lspLinesBefore,
  'tests 通道 ' + testChannel.lines.length + ' 行，LSP 通道新增 ' + (lspChannel.lines.length - lspLinesBefore),
);

children[0].emitData('stdout', 'PASS demo.henosis / adds\n2 passed, 0 failed\n');
children[0].emitData('stderr', 'warning: 示例警告\n');
children[0].emit('close', 0);
await tick();
record(
  '28. stdout / stderr 都进独立通道，且解析出汇总行',
  testChannel.lines.includes('PASS demo.henosis / adds') &&
    testChannel.lines.includes('warning: 示例警告') &&
    testChannel.lines.includes('2 passed, 0 failed'),
  testChannel.lines.slice(-4).join(' | '),
);
record(
  '29. 退出码 0 → 只给信息提示「测试通过（2 passed, 0 failed）」，不报错',
  state.errorMessages.length === 0 &&
    state.infoMessages.some((entry) => entry.message.includes('测试通过（2 passed, 0 failed）')),
  state.infoMessages[state.infoMessages.length - 1]?.message,
);

// 上一份已结束 → 第二份正常启动；但同一时间只跑一份：运行中再执行只提示，不 spawn。
await taskController.runTests();
await taskController.runTests();
record(
  '30. 测试运行中再执行只提示「已经在运行」，不会并发 spawn 第二份',
  spawned.length === 2 && state.infoMessages.some((entry) => entry.message.includes('已经在运行')),
  'spawn 次数 ' + spawned.length,
);

// 失败路径：非 0 退出码 → 错误提示（带退出码），输出仍留在独立通道。
children[1].emitData('stdout', 'FAIL demo.henosis / adds —— 第 3 行: 断言失败\n1 passed, 1 failed\n');
children[1].emit('close', 1);
await tick();
record(
  '31. 退出码 1 → 错误提示带退出码与汇总，输出通道里能看到 FAIL 行',
  state.errorMessages.some(
    (entry) =>
      entry.message.includes('测试失败（退出码 1') && entry.message.includes('1 passed, 1 failed'),
  ) &&
    testChannel.lines.some((line) => line.startsWith('FAIL ')),
  state.errorMessages[state.errorMessages.length - 1]?.message,
);

// spawn 直接失败（ENOENT）：只报一次，不把 close 的尾巴再报一遍。
const failingController = new tasksModule.TaskController({
  resolveSettings: () => ({ executable: fakeExecutable, toolchainErrors: 0 }),
  reportToolchain: () => undefined,
  output: lspChannel,
  testOutput: testChannel,
  spawnProcess: () => {
    throw new Error('spawn henosis ENOENT');
  },
});
const errorsBeforeSpawnFail = state.errorMessages.length;
await failingController.runTests();
record(
  '32. spawn 失败（ENOENT）只报一条错误，不抛异常',
  state.errorMessages.length === errorsBeforeSpawnFail + 1 &&
    state.errorMessages[state.errorMessages.length - 1].message.includes('测试失败（启动失败'),
  state.errorMessages[state.errorMessages.length - 1]?.message,
);
failingController.dispose();
taskController.dispose();

// ——————————————————————————————————————————————————————————————
// 7. 接线：清单 / 命令注册 / provider 注册 / client.ts 真的用了 middleware
// ——————————————————————————————————————————————————————————————
const manifest = JSON.parse(readFileSync(path.join(extensionRoot, 'package.json'), 'utf8'));
const commandIds = (manifest.contributes?.commands ?? []).map((entry) => entry.command);
const palette = manifest.contributes?.menus?.commandPalette ?? [];
const properties = manifest.contributes?.configuration?.properties ?? {};
record(
  '33. package.json 声明 henosis.runTests / henosis.showTypeAtCursor，且只在 henosis 文件里出现在命令面板',
  commandIds.includes('henosis.runTests') &&
    commandIds.includes('henosis.showTypeAtCursor') &&
    palette.some(
      (entry) => entry.command === 'henosis.runTests' && entry.when === 'editorLangId == henosis',
    ) &&
    palette.some(
      (entry) =>
        entry.command === 'henosis.showTypeAtCursor' && entry.when === 'editorLangId == henosis',
    ),
  commandIds.join(', '),
);
record(
  '34. 两个新配置项：henosis.inlayHints.enabled / henosis.statusBar.showType，均默认 true',
  properties['henosis.inlayHints.enabled']?.type === 'boolean' &&
    properties['henosis.inlayHints.enabled']?.default === true &&
    properties['henosis.statusBar.showType']?.type === 'boolean' &&
    properties['henosis.statusBar.showType']?.default === true,
  JSON.stringify([
    properties['henosis.inlayHints.enabled']?.default,
    properties['henosis.statusBar.showType']?.default,
  ]),
);

// client.ts 真的把 middleware 接进了 LanguageClientOptions（静态接线守卫：
// 少了这一行，4c 的「关掉不发请求」就失效，而 middleware 单测仍然会绿）。
const clientSource = readFileSync(path.join(extensionRoot, 'src', 'client.ts'), 'utf8');
record(
  '35. client.ts 把 createInlayHintsMiddleware 接进 clientOptions.middleware',
  clientSource.includes('middleware: createInlayHintsMiddleware(readInlayHintsEnabledSetting)'),
  clientSource.split('\n').find((line) => line.includes('middleware:')) ?? '(没有 middleware 行)',
);

// 激活：命令注册、独立通道、虚拟文档 provider。
const loaded = require(path.join(extensionRoot, 'out', 'extension.js'));
const context = makeContext(vscode, work, path.join(work, 'storage'));
let activateError;
try {
  loaded.activate(context);
} catch (error) {
  activateError = error;
}
record('36. activate 不抛异常（4a 的状态项与 4b 的 provider 一起激活）', activateError === undefined, activateError?.message);
record(
  '37. 运行时注册了 henosis.runTests / henosis.showTypeAtCursor',
  state.registeredCommands.has('henosis.runTests') && state.registeredCommands.has('henosis.showTypeAtCursor'),
  [...state.registeredCommands.keys()].join(', '),
);
record(
  '38. 激活后存在独立的测试输出通道 Henosis Tests',
  state.outputChannels.some((channel) => channel.name === 'Henosis Tests'),
  state.outputChannels.map((channel) => channel.name).join(', '),
);
record(
  '39. 激活时注册了 henosis-hover-type 的虚拟文档 provider',
  state.textDocumentContentProviders.some((entry) => entry.scheme === 'henosis-hover-type'),
  state.textDocumentContentProviders.map((entry) => entry.scheme).join(', '),
);

// 没有语言服务器时执行 4b：只给「没有可用的类型信息」，不抛异常、不乱开文档。
state.activeTextEditor = makeEditor(makeDocument(vscode, sourceFile, 'henosis', 'let x = 1'));
const shownBeforeNoLsp = state.shownDocuments.length;
const infoBeforeNoLsp = state.infoMessages.length;
let commandError;
try {
  await state.registeredCommands.get('henosis.showTypeAtCursor')();
} catch (error) {
  commandError = error;
}
record(
  '40. 没有 hover 结果时命令只提示、不抛异常也不开空文档',
  commandError === undefined &&
    state.shownDocuments.length === shownBeforeNoLsp &&
    state.infoMessages.length === infoBeforeNoLsp + 1 &&
    state.infoMessages[state.infoMessages.length - 1].message.includes('没有可用的类型信息'),
  commandError?.message ?? state.infoMessages[state.infoMessages.length - 1]?.message,
);

let deactivateError;
try {
  loaded.deactivate();
} catch (error) {
  deactivateError = error;
}
record('41. deactivate 不抛异常', deactivateError === undefined, deactivateError?.message);

process.exit(summarize() ? 0 : 1);

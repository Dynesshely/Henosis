import * as path from 'node:path';
import * as vscode from 'vscode';
import {
  DEFAULT_TIMEOUT_MS,
  applyEol,
  formatText,
  type FormatFailure,
  type FormatResult,
} from './format';
import {
  resolveToolchain,
  type ExecutableSource,
  type ToolchainResolution,
} from './toolchain';
import {
  CAPABILITIES_COMMAND_ID,
  describeExecutableSource,
  renderCapabilitiesMarkdown,
  type CapabilitySnapshot,
} from './capabilities';
import { SELECT_EXECUTABLE_COMMAND_ID, scanExecutableCandidates, toSettingValue } from './executableScan';
import { FileLogger, TeeOutputChannel } from './logger';
import {
  LANGUAGE_ID,
  OUTPUT_CHANNEL_NAME,
  SETTING_EXECUTABLE,
  SETTING_FORMAT_REINDENT,
  SETTING_LSP_ENABLED,
  SETTING_LSP_TRACE,
  HenosisLanguageClient,
  RESTART_COMMAND_ID,
  readEnabledSetting,
  readTraceSetting,
  type LspLaunchOptions,
} from './client';
import {
  BUILD_COMMAND_ID,
  RUN_COMMAND_ID,
  RUN_TESTS_COMMAND_ID,
  TESTS_CHANNEL_NAME,
  TaskController,
  type TaskLaunchSettings,
} from './tasks';
import { StatusBarController } from './statusBar';
import {
  HOVER_PREVIEW_SCHEME,
  SETTING_STATUS_BAR_SHOW_TYPE,
  SHOW_TYPE_COMMAND_ID,
  TypeUiController,
  requestHoverMarkdown,
} from './typeAtCursor';
import {
  ActiveProjectFollower,
  SETTING_FOLLOW_ACTIVE_PROJECT,
  type ProjectResolution,
} from './follow';

const COMMAND_FORMAT_FILE = 'henosis.formatFile';
const COMMAND_SHOW_LOG = 'henosis.showLanguageServerLog';
const COMMAND_RESTART_LANGUAGE_SERVER = RESTART_COMMAND_ID;
const COMMAND_CAPABILITIES = CAPABILITIES_COMMAND_ID;
const COMMAND_SELECT_EXECUTABLE = SELECT_EXECUTABLE_COMMAND_ID;
const COMMAND_RUN_FILE = RUN_COMMAND_ID;
const COMMAND_BUILD_FILE = BUILD_COMMAND_ID;
const COMMAND_RUN_TESTS = RUN_TESTS_COMMAND_ID;
const COMMAND_SHOW_TYPE = SHOW_TYPE_COMMAND_ID;

/** inlayHint 的开关（阶段 4c）：立即生效，只影响客户端是否发请求。 */
const SETTING_INLAY_HINTS_ENABLED = 'henosis.inlayHints.enabled';

/**
 * `getConfiguration('henosis')` 之后的相对键。
 *
 * VS Code 的 `WorkspaceConfiguration.get()` 只认**相对**键：
 * `getConfiguration('henosis').get('executable')`。传全键 `'henosis.executable'`
 * 不会报错，只会查不到、静默回落默认值——这一条曾经让语言服务器读了空配置，
 * 表现为 `spawn henosis ENOENT`。
 */
const RELATIVE_EXECUTABLE = 'executable';
const RELATIVE_FORMAT_REINDENT = 'format.reindent';
const RELATIVE_LSP_COPY = 'lsp.copyExecutable';

interface HenosisSettings {
  /** 已解析的可执行文件：绝对路径，或没法解析时的命令名；配置有误时为空串。 */
  readonly executable: string;
  /** 命中来源（env / toml / setting / path / default）。 */
  readonly executableSource: ExecutableSource;
  /** 命中来源的原始值（设置值 / 环境变量值 / toml 值）。 */
  readonly executableRaw: string;
  /** 完整解析结果（含 henosis.toml 路径与带行号的错误 / 警告）。 */
  readonly toolchain: ToolchainResolution;
  readonly workspaceRoot: string | undefined;
  readonly reindent: boolean;
  /** henosis.lsp.copyExecutable：从扩展存储目录的副本启动（默认开启）。 */
  readonly copyExecutable: boolean;
}

/** “找不到可执行文件”只提示一次，避免每次保存都弹窗。 */
let missingExecutableNotified = false;

/** 同一文档的进行中 CLI 格式化调用，用于去重（并发触发时复用同一次 spawn）。 */
const inFlightFormats = new Map<string, Promise<FormatResult>>();

/** 扩展存储目录（副本放这里）；激活时写入。 */
let extensionStorageDir: string | undefined;

/** 持久化日志路径；能力文档里要写出来，激活时写入。 */
let logFilePath = '';

/** 输出通道（Tee：同时写日志文件）；工具链配置诊断要记在这里。 */
let outputChannel: vscode.OutputChannel | undefined;

/** 已提示过的工具链错误签名：同一份错误只弹一次窗，日志每次写。 */
let toolchainErrorSignature = '';

/** 语言服务器客户端；undefined 表示尚未激活。 */
let languageClient: HenosisLanguageClient | undefined;

/** 状态栏控制器（唯一的状态项所有者）；undefined 表示尚未激活。 */
let statusBar: StatusBarController | undefined;

/** 状态栏里的「推断类型」项 + 4b 的虚拟文档（阶段 4a / 4b）。 */
let typeUi: TypeUiController | undefined;

/** 当前生效的 CLI provider 注册句柄；LSP 可用时置空，避免两条格式化路径打架。 */
let cliFormattingRegistration: vscode.Disposable | undefined;

export function activate(context: vscode.ExtensionContext): void {
  const channel = vscode.window.createOutputChannel(OUTPUT_CHANNEL_NAME);
  context.subscriptions.push(channel);

  // 输出通道只在内存里，语言服务器起不来时最需要的恰恰是重载之前那几行。
  // 这里把它镜像到扩展日志目录（context.logUri），重载后可复查。
  extensionStorageDir = context.globalStorageUri?.fsPath;
  const logger = new FileLogger(context.logUri);
  logFilePath = logger.path;
  const output = new TeeOutputChannel(channel, logger);
  outputChannel = output;
  context.subscriptions.push({ dispose: () => output.dispose() });
  logger.line(`扩展激活：version=${context.extension?.packageJSON?.version ?? '(未知)'}，平台=${process.platform}，node=${process.version}`);
  logger.line(`日志文件：${logger.path === '' ? '(不可用)' : logger.path}`);

  // 状态栏状态项：只有一个控制器，client 通过 report 上报阶段。
  // 快照按需取（激活早期 languageClient 还没有赋值，闭包里延迟读取）。
  const controller = new StatusBarController({
    getSnapshot: () => currentCapabilitySnapshot(),
  });
  statusBar = controller;
  const client = new HenosisLanguageClient(output, readTraceSetting(), {
    report: (state) => controller.setState(state),
  });
  languageClient = client;

  // LSP 可用性变化时切换格式化归属：可用则交给服务端，不可用则退回 CLI。
  context.subscriptions.push(
    client.onDidChangeAvailability((available) => applyFormattingOwner(available)),
    vscode.commands.registerCommand(COMMAND_FORMAT_FILE, () => formatActiveDocument()),
    vscode.commands.registerCommand(COMMAND_SHOW_LOG, () => client.showOutput()),
    // 降级后不必重载窗口：清空重连预算并立刻重连（服务端可能已经能起来了）。
    vscode.commands.registerCommand(COMMAND_RESTART_LANGUAGE_SERVER, () => restartLanguageServer(client)),
    // 能力可见化：把服务端 initialize 结果渲染成一份 Markdown，不做任何模态弹窗。
    vscode.commands.registerCommand(COMMAND_CAPABILITIES, () => showServerCapabilities()),
    // 多来源定位：扫 target* 的构建产物，选中后写工作区设置。
    vscode.commands.registerCommand(COMMAND_SELECT_EXECUTABLE, () => selectExecutable()),
    vscode.workspace.onWillSaveTextDocument(handleWillSave),
    vscode.workspace.onDidChangeConfiguration(handleConfigurationChange),
    controller,
    client,
  );

  // 阶段 4a / 4b：状态栏显示光标处的推断类型；命令把完整 hover Markdown 开成只读虚拟文档。
  // 两者的数据源都是 textDocument/hover（LSP 可用时由服务端提供），扩展不复制任何类型规则。
  const typeController = new TypeUiController({
    requestHover: (document, position) => requestHoverMarkdown(document, position),
    isEnabled: () => readShowTypeSetting(),
  });
  typeUi = typeController;
  context.subscriptions.push(
    // 虚拟文档 scheme 必须注册，否则 openTextDocument 打不开 4b 的预览。
    vscode.workspace.registerTextDocumentContentProvider(
      HOVER_PREVIEW_SCHEME,
      typeController.previewProvider,
    ),
    typeController,
    vscode.commands.registerCommand(COMMAND_SHOW_TYPE, () => typeController.showTypeAtCursor()),
  );

  // 「运行 / 构建 / 测试」：只把 henosis CLI 原样跑起来。
  // 测试的输出必须进独立通道，所以单独建一个（不混进 LSP 日志）。
  const testsChannel = vscode.window.createOutputChannel(TESTS_CHANNEL_NAME);
  context.subscriptions.push(testsChannel);
  const tasks = new TaskController({
    // 复用 readSettings：可执行文件来自 resolveToolchain（env > toml > setting > path），
    // 与语言服务器同一套定位，绝不直接拿设置值去 spawn。
    resolveSettings: (document): TaskLaunchSettings => {
      const resolved = readSettings(document);
      return { executable: resolved.executable, toolchainErrors: resolved.toolchain.errors.length };
    },
    reportToolchain: (document) => reportToolchainConfig(readSettings(document).toolchain),
    output,
    testOutput: testsChannel,
  });
  context.subscriptions.push(
    tasks,
    vscode.commands.registerCommand(COMMAND_RUN_FILE, () => tasks.runActiveFile()),
    vscode.commands.registerCommand(COMMAND_BUILD_FILE, () => tasks.buildActiveFile()),
    vscode.commands.registerCommand(COMMAND_RUN_TESTS, () => tasks.runTests()),
  );

  // 切换项目时自动重解析工具链（henosis.lsp.followActiveProject，默认开启）。
  const follower = new ActiveProjectFollower({
    // 语言服务器本身关掉时跟随没有意义（没有进程可重启）。
    isEnabled: () => readEnabledSetting() && readFollowSetting(),
    currentExecutable: () => languageClient?.currentExecutable() ?? '',
    resolveFor: (document) => projectResolution(document),
    restartWith: (document) => {
      void restartForProject(document).catch((error: unknown) => {
        output.appendLine('[client] 项目切换后重启语言服务器失败：' + errorMessage(error));
      });
    },
    log: (line) => output.appendLine('[client] ' + line),
    notify: (message) => {
      void vscode.window.setStatusBarMessage(message, 8_000);
    },
  });
  context.subscriptions.push(
    follower,
    vscode.window.onDidChangeActiveTextEditor((editor) => follower.onActiveEditorChanged(editor)),
    vscode.workspace.onDidOpenTextDocument((document) => follower.onDocumentOpened(document)),
  );

  // 先按 CLI 注册 provider（阶段一行为），LSP 就绪后自动让位给服务端。
  setCliFormattingOwner(true);

  const settings = readSettings();
  logger.line(
    `配置：executable=${JSON.stringify(settings.executable)}（来源 ${settings.executableSource}，原值 ${JSON.stringify(settings.executableRaw)}），workspaceRoot=${JSON.stringify(settings.workspaceRoot)}，reindent=${settings.reindent}，copyExecutable=${settings.copyExecutable}，lspEnabled=${readEnabledSetting()}，trace=${readTraceSetting()}`,
  );
  // 写输出通道（同时镜像进持久化日志）：排查「跑的是哪个 henosis」时第一眼看这里。
  output.appendLine(
    `[client] 可执行文件：${settings.executable === '' ? '(未解析)' : settings.executable} ← ` +
      describeExecutableSource(settings.executableSource) +
      (settings.toolchain.tomlPath === undefined ? '' : `（henosis.toml：${settings.toolchain.tomlPath}）`),
  );
  reportToolchainConfig(settings.toolchain);
  if (!readEnabledSetting()) {
    output.appendLine('[client] henosis.lsp.enabled = false，不启动语言服务器（阶段一行为）。');
    controller.setState({ phase: 'disabled' });
    return;
  }
  if (settings.executable === '') {
    // ADR 0029：配置写错不回退默认值 —— 宁可不启动，也不要跑一个"看起来能用"的错误版本。
    output.appendLine(
      '[client] henosis.toml 配置有误，没有可用的可执行文件；语言服务器不会启动。' +
        '修好配置后执行「Henosis: Restart Language Server」即可，无需重载窗口。',
    );
    // 没有可执行文件 = 服务器不可用：状态栏给「已降级」，点击仍可手动重启。
    controller.setState({ phase: 'degraded' });
    return;
  }
  controller.setState({ phase: 'starting' });
  void client.start(launchOptionsFor(settings));
}

export function deactivate(): void {
  inFlightFormats.clear();
  setCliFormattingOwner(false);
  statusBar?.dispose();
  statusBar = undefined;
  typeUi?.dispose();
  typeUi = undefined;
  languageClient = undefined;
}

/**
 * 命令 Henosis: Restart Language Server：重新读设置再重连，用户改完
 * henosis.executable 后不必重载窗口。
 */
async function restartLanguageServer(client: HenosisLanguageClient): Promise<void> {
  const settings = readSettings();
  missingExecutableNotified = false;
  reportToolchainConfig(settings.toolchain);
  if (settings.executable === '') {
    client.showOutput();
    void vscode.window.setStatusBarMessage('Henosis：henosis.toml 配置有误，未启动语言服务器', 4_000);
    return;
  }
  await client.restartNow(launchOptionsFor(settings));
}

/**
 * 一次工具链解析结果 → 语言服务器启动参数。
 *
 * `tomlPath` 一并带上：状态栏 tooltip 要写清「这个可执行文件是哪份 henosis.toml 定的」。
 */
function launchOptionsFor(settings: HenosisSettings): LspLaunchOptions {
  return {
    executable: settings.executable,
    workspaceRoot: settings.workspaceRoot,
    reindent: settings.reindent,
    // 从扩展存储目录里的副本启动：源 exe 被别的会话重建时不会互相锁文件。
    storageDir: extensionStorageDir,
    copyServer: settings.copyExecutable,
    executableSource: settings.executableSource,
    executableRaw: settings.executableRaw,
    tomlPath: settings.toolchain.tomlPath,
  };
}

/**
 * 跟随活动项目：用**该文档所在目录**重新解析工具链（与启动时同一套 ADR 0029 逻辑）。
 * 只把判断需要的东西交给 {@link ActiveProjectFollower}，重启由它决定时机。
 */
function projectResolution(document: vscode.TextDocument): ProjectResolution {
  const settings = readSettings(document);
  return {
    executable: settings.executable,
    source: settings.executableSource,
    raw: settings.executableRaw,
    tomlPath: settings.toolchain.tomlPath,
    errors: settings.toolchain.errors.map(
      (error) => (error.line > 0 ? '第 ' + error.line + ' 行：' : '') + error.message,
    ),
  };
}

/**
 * 按新项目的工具链重启语言服务器。
 *
 * 重启后已打开的文档由 vscode-languageclient 在 start 时重新 `didOpen`（它按
 * `documentSelector` 接管所有已打开文档），因此诊断不会丢，客户端侧不需要额外补偿。
 */
async function restartForProject(document: vscode.TextDocument): Promise<void> {
  const settings = readSettings(document);
  reportToolchainConfig(settings.toolchain);
  await languageClient?.restartNow(launchOptionsFor(settings));
}

/** `henosis.lsp.followActiveProject`：默认 true，关掉即回到 0.3.0 的行为。 */
function readFollowSetting(): boolean {
  return vscode.workspace.getConfiguration('henosis').get<boolean>('lsp.followActiveProject') !== false;
}

/**
 * `henosis.statusBar.showType`：默认 true。
 * 关掉时状态栏项隐藏，并且**不再发 hover 请求**（见 TypeUiController 的 schedule）。
 */
function readShowTypeSetting(): boolean {
  return vscode.workspace.getConfiguration('henosis').get<boolean>('statusBar.showType') !== false;
}

function isLspAvailable(): boolean {
  return languageClient !== undefined && languageClient.isAvailable();
}

/**
 * LSP 可用 = 服务端 textDocument/formatting 负责格式化（默认与 CLI `format --stdin` 同语义，
 * `henosis.format.reindent` 开启后与 `--reindent` 同语义）。
 * 因此这时不注册 CLI 的 DocumentFormattingEditProvider，避免一次格式化跑两遍。
 */
function applyFormattingOwner(lspAvailable: boolean): void {
  setCliFormattingOwner(!lspAvailable);
}

function setCliFormattingOwner(enabled: boolean): void {
  if (enabled === (cliFormattingRegistration !== undefined)) {
    return;
  }
  if (enabled) {
    cliProvider ??= new HenosisFormattingEditProvider();
    cliFormattingRegistration = vscode.languages.registerDocumentFormattingEditProvider(
      { language: LANGUAGE_ID },
      cliProvider,
    );
    return;
  }
  const registration = cliFormattingRegistration;
  cliFormattingRegistration = undefined;
  registration?.dispose();
}

/** CLI 格式化 provider 实例（重注册时复用；懒创建，避免类声明前引用）。 */
let cliProvider: HenosisFormattingEditProvider | undefined;

class HenosisFormattingEditProvider implements vscode.DocumentFormattingEditProvider {
  public async provideDocumentFormattingEdits(
    document: vscode.TextDocument,
    _options: vscode.FormattingOptions,
    token: vscode.CancellationToken,
  ): Promise<vscode.TextEdit[]> {
    if (document.languageId !== LANGUAGE_ID || !isSupportedDocument(document)) {
      return [];
    }

    const result = await runFormat(document);
    if (token.isCancellationRequested || document.isClosed) {
      return [];
    }
    if (!result.ok) {
      reportFailure(result);
      return [];
    }
    return buildEdits(document, result.text);
  }
}

/**
 * Henosis: Format File 命令：整篇替换活动编辑器内容。
 * LSP 可用时通过 vscode.executeFormatDocumentProvider 让服务端算编辑；
 * 否则走 CLI（阶段一行为）。
 */
async function formatActiveDocument(): Promise<void> {
  const editor = vscode.window.activeTextEditor;
  if (editor === undefined) {
    void vscode.window.showInformationMessage('Henosis：请先打开一个 .henosis 文件再执行格式化。');
    return;
  }

  const document = editor.document;
  if (document.languageId !== LANGUAGE_ID) {
    void vscode.window.showInformationMessage('Henosis：当前编辑器不是 Henosis 文档（.henosis），已跳过格式化。');
    return;
  }
  if (!isSupportedDocument(document)) {
    void vscode.window.showInformationMessage('Henosis：当前文档是只读或虚拟文档，无法格式化。');
    return;
  }

  if (isLspAvailable()) {
    await formatWithLanguageServer(document);
    return;
  }

  const result = await runFormat(document);
  if (!result.ok) {
    reportFailure(result);
    return;
  }
  if (document.isClosed) {
    return;
  }

  applyEditsIfNeeded(document, buildEdits(document, result.text));
}

/**
 * 让 VS Code 去问当前注册的格式化 provider（LSP 可用时就是服务端）并应用结果。
 * 服务端不可用 / 请求失败时保留原文并提示，绝不半途改文档。
 */
async function formatWithLanguageServer(document: vscode.TextDocument): Promise<void> {
  const versionAtStart = document.version;
  const edits = await requestServerFormattingEdits(document, currentFormattingOptions());
  if (edits === undefined) {
    void vscode.window.showErrorMessage(
      'Henosis：语言服务器没有返回格式化结果，已保留原文。详细日志见输出通道 ' + OUTPUT_CHANNEL_NAME + '。',
    );
    return;
  }
  if (document.isClosed || document.version !== versionAtStart) {
    return;
  }
  applyEditsIfNeeded(document, edits);
}

/**
 * 向格式化 provider 请求整篇编辑。
 * 返回 undefined 表示请求失败（provider 不存在 / 抛错 / 返回值不是数组）。
 */
async function requestServerFormattingEdits(
  document: vscode.TextDocument,
  options: vscode.FormattingOptions,
): Promise<vscode.TextEdit[] | undefined> {
  try {
    const result: unknown = await vscode.commands.executeCommand(
      'vscode.executeFormatDocumentProvider',
      document.uri,
      options,
    );
    return Array.isArray(result) ? (result as vscode.TextEdit[]) : undefined;
  } catch {
    return undefined;
  }
}

function currentFormattingOptions(): vscode.FormattingOptions {
  const editor = vscode.window.activeTextEditor;
  if (editor === undefined) {
    return { tabSize: 4, insertSpaces: true };
  }
  const tabSize = Number(editor.options.tabSize);
  return {
    tabSize: Number.isFinite(tabSize) && tabSize > 0 ? tabSize : 4,
    insertSpaces: editor.options.insertSpaces !== false,
  };
}

/** 应用编辑；没有变化时给一条状态栏提示。 */
function applyEditsIfNeeded(document: vscode.TextDocument, edits: vscode.TextEdit[]): void {
  if (edits.length === 0) {
    vscode.window.setStatusBarMessage('Henosis：文档已是格式化状态', 3_000);
    return;
  }
  const workspaceEdit = new vscode.WorkspaceEdit();
  workspaceEdit.set(document.uri, edits);
  void vscode.workspace.applyEdit(workspaceEdit).then((applied) => {
    if (!applied) {
      void vscode.window.showErrorMessage(
        'Henosis：无法应用格式化结果，文档可能已被其他操作修改，已保留原文。',
      );
      return;
    }
    vscode.window.setStatusBarMessage('Henosis：已格式化', 3_000);
  });
}

/** henosis.formatOnSave 为 true 时，在保存前格式化（LSP / CLI 两条路径都必须正确）。 */
function handleWillSave(event: vscode.TextDocumentWillSaveEvent): void {
  const document = event.document;
  if (document.languageId !== LANGUAGE_ID || !isSupportedDocument(document)) {
    return;
  }
  if (!isHenosisFormatOnSaveEnabled(document)) {
    return;
  }
  // editor.formatOnSave 已经为 true 时，VS Code 自己会调用格式化 provider
  // （LSP 可用时是服务端的，否则是本扩展的 CLI provider），这里直接退出，
  // 避免一次保存格式化两遍。
  if (isEditorFormatOnSaveEnabled(document)) {
    return;
  }
  if (!document.isDirty) {
    return;
  }
  event.waitUntil(computeSaveEdits(document));
}

async function computeSaveEdits(document: vscode.TextDocument): Promise<vscode.TextEdit[]> {
  const versionAtStart = document.version;

  if (isLspAvailable()) {
    const edits = await requestServerFormattingEdits(document, currentFormattingOptions());
    if (edits === undefined) {
      // 服务端在保存瞬间不可用：静默放弃这次写回，下一次保存会重新计算，
      // 不在保存路径上弹窗打断用户。
      return [];
    }
    if (document.isClosed || document.version !== versionAtStart) {
      return [];
    }
    return edits;
  }

  const result = await runFormat(document);
  if (!result.ok) {
    reportFailure(result);
    return [];
  }
  if (document.isClosed || document.version !== versionAtStart) {
    // 格式化期间文档被改动，放弃这次写回，让下一次保存重新计算。
    return [];
  }
  return buildEdits(document, result.text);
}

/**
 * 调用 CLI 格式化文档。同一个文档并发触发时复用同一个 Promise，避免两次写回打架。
 */
function runFormat(document: vscode.TextDocument): Promise<FormatResult> {
  const key = document.uri.toString();
  const existing = inFlightFormats.get(key);
  if (existing !== undefined) {
    return existing;
  }

  const settings = readSettings(document);
  if (settings.executable === '') {
    reportToolchainConfig(settings.toolchain);
    return Promise.resolve(toolchainConfigFailure(settings.toolchain));
  }
  let task: Promise<FormatResult>;
  task = formatText(document.getText(), {
    executable: settings.executable,
    workspaceRoot: settings.workspaceRoot,
    timeoutMs: DEFAULT_TIMEOUT_MS,
    reindent: settings.reindent,
  }).finally(() => {
    if (inFlightFormats.get(key) === task) {
      inFlightFormats.delete(key);
    }
  });
  inFlightFormats.set(key, task);
  return task;
}

/**
 * 生成“整篇替换”的编辑。CLI 永远收到 LF 文本，写回时按文档原 EOL 还原，
 * 因此 CRLF 文档不会被静默改成 LF。
 */
function buildEdits(document: vscode.TextDocument, formatted: string): vscode.TextEdit[] {
  const current = document.getText();
  const eol = document.eol === vscode.EndOfLine.CRLF ? '\r\n' : '\n';
  const target = applyEol(formatted, eol);
  if (target === current) {
    return [];
  }
  const fullRange = new vscode.Range(document.positionAt(0), document.positionAt(current.length));
  return [vscode.TextEdit.replace(fullRange, target)];
}

function readSettings(document?: vscode.TextDocument): HenosisSettings {
  const configuration =
    document === undefined
      ? vscode.workspace.getConfiguration('henosis')
      : vscode.workspace.getConfiguration('henosis', document.uri);
  // 注意：getConfiguration('henosis') 之后，get() 只接受相对键（'executable'）。
  // 传全键 'henosis.executable' 在真实 VS Code 里拿不到值（会静默回落默认值）。
  const rawExecutable = configuration.get<string>(RELATIVE_EXECUTABLE) ?? '';
  const workspaceRoot = resolveWorkspaceRoot(document);
  // ADR 0029：从**入口文件所在目录**向上逐级找最近的 henosis.toml；没有活动文档时退化为工作区根。
  // 优先级 env > toml > setting > path 全在 toolchain.ts（纯逻辑），这里只喂输入。
  const toolchain = resolveToolchain({
    startDir: entryDirectory(document) ?? workspaceRoot,
    settingValue: rawExecutable,
    workspaceRoot,
  });
  return {
    executable: toolchain.executable,
    executableSource: toolchain.source,
    executableRaw: toolchain.raw,
    toolchain,
    workspaceRoot,
    // CLI 与 LSP 共用同一个开关：false 只做 format_source，true 才做完整重排版。
    reindent: configuration.get<boolean>(RELATIVE_FORMAT_REINDENT) === true,
    copyExecutable: configuration.get<boolean>(RELATIVE_LSP_COPY) !== false,
  };
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** 入口文件所在目录：优先传入的文档，其次当前活动的 .henosis 文档（ADR 0029 的"入口文件"）。 */
function entryDirectory(document?: vscode.TextDocument): string | undefined {
  const target = document ?? activeHenosisDocument();
  if (target === undefined || target.uri.scheme !== 'file') {
    return undefined;
  }
  return path.dirname(target.uri.fsPath);
}

function activeHenosisDocument(): vscode.TextDocument | undefined {
  const editor = vscode.window.activeTextEditor;
  if (editor === undefined || editor.document.languageId !== LANGUAGE_ID) {
    return undefined;
  }
  return editor.document;
}

/**
 * 工具链配置诊断：警告与错误都写进输出通道；错误另外弹**一条** errorMessage。
 *
 * ADR 0029 明确要求「语法错误报错并指出行号，不回退默认值」：静默降级会让用户以为
 * 是工具链坏了。同一份错误（行号 + 文本 + 文件）只弹一次，避免每次保存都打断。
 */
function reportToolchainConfig(resolution: ToolchainResolution): void {
  for (const warning of resolution.warnings) {
    outputChannel?.appendLine(
      '[toolchain] 警告' + (warning.line > 0 ? '（第 ' + warning.line + ' 行）' : '') + '：' + warning.message,
    );
  }
  if (resolution.errors.length === 0) {
    toolchainErrorSignature = '';
    return;
  }
  const location = resolution.tomlPath ?? '(未找到 henosis.toml)';
  for (const error of resolution.errors) {
    outputChannel?.appendLine(
      '[toolchain] 错误' + (error.line > 0 ? '（第 ' + error.line + ' 行）' : '') + '：' + error.message,
    );
  }
  const signature =
    location + '\n' + resolution.errors.map((error) => String(error.line) + ':' + error.message).join('\n');
  if (signature === toolchainErrorSignature) {
    return;
  }
  toolchainErrorSignature = signature;
  const first = resolution.errors[0];
  const message =
    'Henosis：henosis.toml 配置有误（' +
    location +
    '）：' +
    (first.line > 0 ? '第 ' + first.line + ' 行：' : '') +
    first.message +
    (resolution.errors.length > 1 ? '（共 ' + resolution.errors.length + ' 条，详见日志）' : '') +
    '。扩展不会回退到其它来源，先修好配置。';
  void vscode.window.showErrorMessage(message, '打开 henosis.toml', '查看日志').then((choice) => {
    if (choice === '打开 henosis.toml' && resolution.tomlPath !== undefined) {
      void vscode.window.showTextDocument(vscode.Uri.file(resolution.tomlPath));
    } else if (choice === '查看日志') {
      languageClient?.showOutput();
    }
  });
}

/** 配置有误、没有可执行文件时的格式化结果（保留原文，不误报"找不到 henosis"）。 */
function toolchainConfigFailure(resolution: ToolchainResolution): FormatFailure {
  const first = resolution.errors[0];
  return {
    ok: false,
    code: 'toolchain-config',
    message:
      first === undefined
        ? 'henosis.toml 配置有误，没有可用的可执行文件；已保留原文。'
        : 'henosis.toml 配置有误：' + first.message + '（已保留原文）',
    detail: resolution.errors.map((error) => String(error.line) + ': ' + error.message).join('\n'),
    executable: resolution.tomlPath ?? '',
  };
}

/** 路径比较：Windows 大小写不敏感，避免同一个文件被当成两个候选。 */
function samePath(left: string, right: string): boolean {
  if (left === '' || right === '') {
    return false;
  }
  const normalize = (value: string): string => {
    const normalized = path.normalize(value);
    return process.platform === 'win32' ? normalized.toLowerCase() : normalized;
  };
  return normalize(left) === normalize(right);
}

/**
 * 当前服务端快照：**状态栏 tooltip 与能力文档共用这一份取数逻辑**。
 *
 * 进程状态来自 client（是否可用 / 是否降级 / initialize 结果 / 启动时间），
 * 配置状态来自 toolchain（可执行文件来源、命中的 henosis.toml、配置诊断）。
 * 两半合起来才是「现在到底跑的是哪个 henosis」。
 *
 * 只读、无副作用：不触发工具链诊断弹窗（那条路径留给命令与激活时）。
 */
function currentCapabilitySnapshot(): CapabilitySnapshot {
  const settings = readSettings();
  const client = languageClient;
  const processSnapshot: CapabilitySnapshot =
    client !== undefined
      ? client.getServerSnapshot(
          logFilePath,
          readEnabledSetting()
            ? undefined
            : 'henosis.lsp.enabled = false，语言服务器未启动（仅语法高亮 + CLI 格式化）',
        )
      : {
          available: false,
          degraded: false,
          starts: 0,
          executable: settings.executable,
          executableSource: settings.executableSource,
          logPath: logFilePath,
          notReadyReason: '扩展还没有启动语言服务器（henosis.lsp.enabled = false 或尚未激活）',
        };
  return {
    ...processSnapshot,
    executable: processSnapshot.executable === '' ? settings.executable : processSnapshot.executable,
    executableSource: processSnapshot.executableSource,
    tomlPath: settings.toolchain.tomlPath,
    toolchainErrors: settings.toolchain.errors,
    toolchainWarnings: settings.toolchain.warnings,
  };
}

/**
 * 命令 `Henosis: Server Capabilities`：把服务端 `initialize` 结果渲染成一份 Markdown 文档。
 *
 * 只读、不弹模态框；未就绪时输出「语言服务器未就绪」+ 日志路径，而不是报错。
 * 文档内容全部来自服务端声明与本地进程状态，扩展不追加任何语言规则。
 */
async function showServerCapabilities(): Promise<void> {
  const settings = readSettings();
  reportToolchainConfig(settings.toolchain);
  const snapshot = currentCapabilitySnapshot();
  try {
    const document = await vscode.workspace.openTextDocument({
      content: renderCapabilitiesMarkdown(snapshot),
      language: 'markdown',
    });
    await vscode.window.showTextDocument(document, { preview: true });
  } catch (error) {
    void vscode.window.showErrorMessage('Henosis：无法打开能力文档：' + errorMessage(error));
  }
}

/**
 * 命令 `Henosis: Select Executable`：扫描本仓库的构建产物，选中后写**工作区**设置。
 *
 * 候选 = `target/{debug,release}` 与每个 `target-` 前缀目录下的 {debug,release} 里的 henosis(.exe)，
 * 外加当前设置解析出来的路径（含 PATH 命中）。按构建时间倒序，最新的排最上。
 * 扫不到任何候选时只给一条信息提示，不报错。
 */
async function selectExecutable(): Promise<void> {
  const settings = readSettings();
  const root = settings.workspaceRoot;
  if (root === undefined) {
    void vscode.window.showInformationMessage(
      'Henosis：请先打开一个文件夹再选择可执行文件（候选路径按工作区根解析）。',
    );
    return;
  }
  const candidates = scanExecutableCandidates(root, [settings.executable]);
  if (candidates.length === 0) {
    void vscode.window.showInformationMessage(
      'Henosis：在 ' +
        root +
        ' 下没有找到可执行文件（已查 target/debug、target/release、target-*/debug、target-*/release，' +
        '以及当前设置与 PATH 命中）。先构建 henosis，或用 henosis.executable 指定路径。',
    );
    return;
  }
  const current = settings.executable;
  const items = candidates.map((candidate) => ({
    label: candidate.label,
    description: candidate.description + (samePath(candidate.executable, current) ? ' · 当前生效' : ''),
    detail: candidate.executable,
    executable: candidate.executable,
  }));
  const picked = await vscode.window.showQuickPick(items, {
    placeHolder: '选择 henosis 可执行文件（按构建时间倒序，最新的在最上面）',
    matchOnDescription: true,
    matchOnDetail: true,
  });
  if (picked === undefined) {
    return;
  }
  // 工作区内的候选写成相对路径（可随仓库迁移）；工作区外用绝对路径。
  // 写入后由 onDidChangeConfiguration 走既有的「需要重载窗口」提示。
  await vscode.workspace
    .getConfiguration('henosis')
    .update(RELATIVE_EXECUTABLE, toSettingValue(root, picked.executable), vscode.ConfigurationTarget.Workspace);
  vscode.window.setStatusBarMessage('Henosis：已选择 ' + picked.label + '（需要重载窗口生效）', 4_000);
}

function resolveWorkspaceRoot(document?: vscode.TextDocument): string | undefined {
  const folder = document === undefined ? undefined : vscode.workspace.getWorkspaceFolder(document.uri);
  if (folder !== undefined) {
    return folder.uri.fsPath;
  }
  const folders = vscode.workspace.workspaceFolders;
  if (folders !== undefined && folders.length > 0) {
    return folders[0].uri.fsPath;
  }
  if (document !== undefined && document.uri.scheme === 'file') {
    // 没有工作区时，相对路径按文档所在目录解析。
    return path.dirname(document.uri.fsPath);
  }
  return undefined;
}

function isHenosisFormatOnSaveEnabled(document: vscode.TextDocument): boolean {
  return (
    vscode.workspace.getConfiguration('henosis', document.uri).get<boolean>('formatOnSave') === true
  );
}

/**
 * 读取对当前文档生效的 editor.formatOnSave（含语言级覆盖）。
 * 为 true 时 VS Code 保存时会调用格式化 provider，这里不再额外请求一次。
 */
function isEditorFormatOnSaveEnabled(document: vscode.TextDocument): boolean {
  return (
    vscode.workspace.getConfiguration('editor', document.uri).get<boolean>('formatOnSave') === true
  );
}

function isSupportedDocument(document: vscode.TextDocument): boolean {
  const scheme = document.uri.scheme;
  return scheme === 'file' || scheme === 'untitled';
}

/**
 * 配置变更：trace 立即生效；可执行文件 / LSP 开关改了以后提示重载窗口
 * （语言服务器进程与 provider 注册都在激活时定下，热改容易半新半旧）。
 */
function handleConfigurationChange(event: vscode.ConfigurationChangeEvent): void {
  if (event.affectsConfiguration(SETTING_EXECUTABLE)) {
    // 用户改完路径后允许再次提示。
    missingExecutableNotified = false;
  }
  if (event.affectsConfiguration(SETTING_LSP_TRACE)) {
    void languageClient?.applyTrace(readTraceSetting());
  }
  if (event.affectsConfiguration(SETTING_FOLLOW_ACTIVE_PROJECT)) {
    // 跟随开关是**立即生效**的（只是决定要不要重启），不需要重载窗口。
    outputChannel?.appendLine(
      '[client] henosis.lsp.followActiveProject = ' + readFollowSetting() + '（立即生效，无需重载）',
    );
  }
  if (event.affectsConfiguration(SETTING_STATUS_BAR_SHOW_TYPE)) {
    // 关掉后立刻隐藏状态项，并且不再发 hover 请求；打开则重新算一次。
    typeUi?.onConfigurationChanged();
    outputChannel?.appendLine(
      '[client] ' + SETTING_STATUS_BAR_SHOW_TYPE + ' = ' + readShowTypeSetting() + '（立即生效，无需重载）',
    );
  }
  if (event.affectsConfiguration(SETTING_INLAY_HINTS_ENABLED)) {
    // 中间件每次请求都重读设置：这里只记一笔，让排查时能对上时间点。
    outputChannel?.appendLine(
      '[client] ' +
        SETTING_INLAY_HINTS_ENABLED +
        ' 已变更（立即生效：关闭时客户端不再发 textDocument/inlayHint）',
    );
  }
  if (
    event.affectsConfiguration(SETTING_LSP_ENABLED) ||
    event.affectsConfiguration(SETTING_EXECUTABLE) ||
    event.affectsConfiguration(SETTING_FORMAT_REINDENT)
  ) {
    if (!readEnabledSetting()) {
      void languageClient?.setEnabled(false);
    }
    void vscode.window
      .showInformationMessage(
        'Henosis：配置已修改，需要重载窗口才能让语言服务器按新设置重启。',
        '重新加载窗口',
      )
      .then((choice) => {
        if (choice === '重新加载窗口') {
          void vscode.commands.executeCommand('workbench.action.reloadWindow');
        }
      });
  }
}

/**
 * 失败时保留原文并提示。可执行文件缺失只提示一次，并给出“打开设置”按钮；
 * 其余错误每次都给一条 errorMessage（stderr 已折叠成单行并截断）。
 */
function reportFailure(failure: FormatFailure): void {
  if (failure.code === 'toolchain-config') {
    // 已经在 reportToolchainConfig 里弹过（带行号与按钮），这里不重复弹。
    return;
  }
  if (failure.code === 'missing-executable') {
    if (missingExecutableNotified) {
      return;
    }
    missingExecutableNotified = true;
    void vscode.window.showErrorMessage(failure.message, '打开设置').then((choice) => {
      if (choice === '打开设置') {
        void vscode.commands.executeCommand('workbench.action.openSettings', SETTING_EXECUTABLE);
      }
    });
    return;
  }
  void vscode.window.showErrorMessage(failure.message);
}

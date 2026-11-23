import * as path from 'node:path';
import * as vscode from 'vscode';
import {
  DEFAULT_TIMEOUT_MS,
  applyEol,
  formatText,
  resolveExecutable,
  type FormatFailure,
  type FormatResult,
} from './format';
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
} from './client';

const COMMAND_FORMAT_FILE = 'henosis.formatFile';
const COMMAND_SHOW_LOG = 'henosis.showLanguageServerLog';
const COMMAND_RESTART_LANGUAGE_SERVER = RESTART_COMMAND_ID;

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
  readonly executable: string;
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

/** 语言服务器客户端；undefined 表示尚未激活。 */
let languageClient: HenosisLanguageClient | undefined;

/** 当前生效的 CLI provider 注册句柄；LSP 可用时置空，避免两条格式化路径打架。 */
let cliFormattingRegistration: vscode.Disposable | undefined;

export function activate(context: vscode.ExtensionContext): void {
  const channel = vscode.window.createOutputChannel(OUTPUT_CHANNEL_NAME);
  context.subscriptions.push(channel);

  // 输出通道只在内存里，语言服务器起不来时最需要的恰恰是重载之前那几行。
  // 这里把它镜像到扩展日志目录（context.logUri），重载后可复查。
  extensionStorageDir = context.globalStorageUri?.fsPath;
  const logger = new FileLogger(context.logUri);
  const output = new TeeOutputChannel(channel, logger);
  context.subscriptions.push({ dispose: () => output.dispose() });
  logger.line(`扩展激活：version=${context.extension?.packageJSON?.version ?? '(未知)'}，平台=${process.platform}，node=${process.version}`);
  logger.line(`日志文件：${logger.path === '' ? '(不可用)' : logger.path}`);

  const client = new HenosisLanguageClient(output, readTraceSetting());
  languageClient = client;

  // LSP 可用性变化时切换格式化归属：可用则交给服务端，不可用则退回 CLI。
  context.subscriptions.push(
    client.onDidChangeAvailability((available) => applyFormattingOwner(available)),
    vscode.commands.registerCommand(COMMAND_FORMAT_FILE, () => formatActiveDocument()),
    vscode.commands.registerCommand(COMMAND_SHOW_LOG, () => client.showOutput()),
    // 降级后不必重载窗口：清空重连预算并立刻重连（服务端可能已经能起来了）。
    vscode.commands.registerCommand(COMMAND_RESTART_LANGUAGE_SERVER, () => restartLanguageServer(client)),
    vscode.workspace.onWillSaveTextDocument(handleWillSave),
    vscode.workspace.onDidChangeConfiguration(handleConfigurationChange),
    client,
  );

  // 先按 CLI 注册 provider（阶段一行为），LSP 就绪后自动让位给服务端。
  setCliFormattingOwner(true);

  const settings = readSettings();
  logger.line(
    `配置：executable=${JSON.stringify(settings.executable)}，workspaceRoot=${JSON.stringify(settings.workspaceRoot)}，reindent=${settings.reindent}，copyExecutable=${settings.copyExecutable}，lspEnabled=${readEnabledSetting()}，trace=${readTraceSetting()}`,
  );
  if (!readEnabledSetting()) {
    output.appendLine('[client] henosis.lsp.enabled = false，不启动语言服务器（阶段一行为）。');
    return;
  }
  void client.start({
    executable: resolveExecutable(settings.executable, settings.workspaceRoot),
    workspaceRoot: settings.workspaceRoot,
    reindent: settings.reindent,
    // 从扩展存储目录里的副本启动：源 exe 被别的会话重建时不会互相锁文件。
    storageDir: context.globalStorageUri?.fsPath,
    copyServer: settings.copyExecutable,
  });
}

export function deactivate(): void {
  inFlightFormats.clear();
  setCliFormattingOwner(false);
  languageClient = undefined;
}

/**
 * 命令 Henosis: Restart Language Server：重新读设置再重连，用户改完
 * henosis.executable 后不必重载窗口。
 */
async function restartLanguageServer(client: HenosisLanguageClient): Promise<void> {
  const settings = readSettings();
  missingExecutableNotified = false;
  await client.restartNow({
    executable: resolveExecutable(settings.executable, settings.workspaceRoot),
    workspaceRoot: settings.workspaceRoot,
    reindent: settings.reindent,
    storageDir: extensionStorageDir,
    copyServer: settings.copyExecutable,
  });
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
  const executable = configuration.get<string>(RELATIVE_EXECUTABLE) ?? '';
  return {
    executable,
    workspaceRoot: resolveWorkspaceRoot(document),
    // CLI 与 LSP 共用同一个开关：false 只做 format_source，true 才做完整重排版。
    reindent: configuration.get<boolean>(RELATIVE_FORMAT_REINDENT) === true,
    copyExecutable: configuration.get<boolean>(RELATIVE_LSP_COPY) !== false,
  };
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

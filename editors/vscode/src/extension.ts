import * as path from 'node:path';
import * as vscode from 'vscode';
import {
  DEFAULT_TIMEOUT_MS,
  applyEol,
  formatText,
  type FormatFailure,
  type FormatResult,
} from './format';

/** 语言 id，与 package.json 的 contributes.languages 一致。 */
const LANGUAGE_ID = 'henosis';

const COMMAND_FORMAT_FILE = 'henosis.formatFile';
const SETTING_EXECUTABLE = 'henosis.executable';

interface HenosisSettings {
  readonly executable: string;
  readonly workspaceRoot: string | undefined;
}

/** “找不到可执行文件”只提示一次，避免每次保存都弹窗。 */
let missingExecutableNotified = false;

/** 同一文档的进行中格式化调用，用于去重（并发触发时复用同一次 spawn）。 */
const inFlightFormats = new Map<string, Promise<FormatResult>>();

export function activate(context: vscode.ExtensionContext): void {
  const provider = new HenosisFormattingEditProvider();

  context.subscriptions.push(
    vscode.commands.registerCommand(COMMAND_FORMAT_FILE, () => formatActiveDocument()),
    // 让 Shift+Alt+F（以及 editor.formatOnSave）走同一条 CLI 路径。
    vscode.languages.registerDocumentFormattingEditProvider({ language: LANGUAGE_ID }, provider),
    vscode.workspace.onWillSaveTextDocument(handleWillSave),
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (event.affectsConfiguration(SETTING_EXECUTABLE)) {
        // 用户改完路径后允许再次提示。
        missingExecutableNotified = false;
      }
    }),
  );
}

export function deactivate(): void {
  inFlightFormats.clear();
}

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

/** `Henosis: Format File` 命令：整篇替换活动编辑器内容。 */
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

  const result = await runFormat(document);
  if (!result.ok) {
    reportFailure(result);
    return;
  }
  if (document.isClosed) {
    return;
  }

  const edits = buildEdits(document, result.text);
  if (edits.length === 0) {
    vscode.window.setStatusBarMessage('Henosis：文档已是格式化状态', 3_000);
    return;
  }

  const workspaceEdit = new vscode.WorkspaceEdit();
  workspaceEdit.set(document.uri, edits);
  const applied = await vscode.workspace.applyEdit(workspaceEdit);
  if (!applied) {
    void vscode.window.showErrorMessage(
      'Henosis：无法应用格式化结果，文档可能已被其他操作修改，已保留原文。',
    );
    return;
  }
  vscode.window.setStatusBarMessage('Henosis：已格式化', 3_000);
}

/** `henosis.formatOnSave` 为 true 时，在保存前格式化。 */
function handleWillSave(event: vscode.TextDocumentWillSaveEvent): void {
  const document = event.document;
  if (document.languageId !== LANGUAGE_ID || !isSupportedDocument(document)) {
    return;
  }
  if (!isHenosisFormatOnSaveEnabled(document)) {
    return;
  }
  // editor.formatOnSave 已经为 true 时，VS Code 自己会调用上面的 provider；
  // 这里直接退出，避免一次保存 spawn 两次 CLI。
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
  const executable = configuration.get<string>('executable') ?? '';
  return {
    executable,
    workspaceRoot: resolveWorkspaceRoot(document),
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
 * 为 true 时 VS Code 保存时会调用本扩展的 provider，这里不再额外 spawn。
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

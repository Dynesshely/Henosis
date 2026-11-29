'use strict';
// 离线降级验证用的 vscode 模块替身：只实现扩展与 vscode-languageclient 实际触达的 API。
// 不是 VS Code 的完整模拟，够跑通 activate → 降级 → deactivate 即可。
//
// 严格原则：**宁可比真实 VS Code 更严格，也不要更宽松**。全键配置直接抛错、
// 缺参数直接抛错，让"只有线上才会出现的差异"在离线校验里就暴露出来。

const path = require('node:path');

class EventEmitter {
  constructor() {
    this.listeners = new Set();
  }
  get event() {
    return (listener) => {
      this.listeners.add(listener);
      return { dispose: () => this.listeners.delete(listener) };
    };
  }
  fire(value) {
    for (const listener of [...this.listeners]) listener(value);
  }
  dispose() {
    this.listeners.clear();
  }
}

class Position {
  constructor(line, character) {
    this.line = line;
    this.character = character;
  }
}

class Range {
  constructor(start, end) {
    this.start = start;
    this.end = end;
  }
}

class TextEdit {
  constructor(range, newText) {
    this.range = range;
    this.newText = newText;
  }
  static replace(range, newText) {
    return new TextEdit(range, newText);
  }
  static insert(position, newText) {
    return new TextEdit(new Range(position, position), newText);
  }
  static delete(range) {
    return new TextEdit(range, '');
  }
}

class WorkspaceEdit {
  constructor() {
    this.edits = [];
  }
  set(uri, edits) {
    this.edits.push([uri, edits]);
  }
}

class Disposable {
  constructor(fn) {
    this.fn = fn;
  }
  dispose() {
    this.fn?.();
  }
  static from() {
    return { dispose() {} };
  }
}

const state = {
  outputChannels: [],
  errorMessages: [],
  /** showWarningMessage 的记录（与 errorMessages 分开：API 版本门禁断言的是这一组）。 */
  warningMessages: [],
  /** 由 createFileSystemWatcher 登记；测试用 __state.emitFileChange 触发。 */
  fileWatchers: [],
  infoMessages: [],
  statusMessages: [],
  registeredCommands: new Map(),
  formattingProviders: [],
  diagnosticsCollections: [],
  executedCommands: [],
  /** workspace.openTextDocument 打开过的文档（能力文档的 content 在这里）。 */
  openedDocuments: [],
  /** window.showTextDocument 打开过的文档（断言「没有弹模态框、而是开文档」）。 */
  shownDocuments: [],
  /** window.showQuickPick 的调用记录（items / options）。 */
  quickPicks: [],
  /** showQuickPick 的返回值：对象、函数（按 items 选），或 undefined（用户取消）。 */
  quickPickResult: undefined,
  /** showWarningMessage 的返回值（点了哪个按钮）。 */
  warningAnswer: undefined,
  /** showInformationMessage 的返回值（点了哪个按钮）。 */
  infoAnswer: undefined,
  /** WorkspaceConfiguration.update 的调用记录（section / key / value / target）。 */
  configUpdates: [],
  config: {
    henosis: { executable: '', formatOnSave: false, lsp: { enabled: true, trace: 'off' } },
    editor: {},
  },
  workspaceFolders: undefined,
  appliedEdits: [],
  /** window.createTerminal 创建的终端（终端复用断言用它）。 */
  terminals: [],
  /** Terminal.sendText 的记录（text / shouldExecute / 终端）。 */
  terminalWrites: [],
  /** Terminal.show 的记录（preserveFocus）。 */
  terminalShows: [],
  /** window.createStatusBarItem 创建的状态项（command / tooltip 断言用它）。 */
  statusBarItems: [],
  /** 文本编辑器 / 文档 / 窗口焦点事件：测试用 __state.fire* 触发。 */
  activeTextEditorEmitter: new EventEmitter(),
  /** window.onDidChangeTextEditorSelection（阶段 4a 的状态栏去抖用它）。 */
  textEditorSelectionEmitter: new EventEmitter(),
  /** workspace.registerTextDocumentContentProvider 的登记（4b 的只读虚拟文档）。 */
  textDocumentContentProviders: [],
  /** window.onDidChangeWindowState。 */
  windowStateEmitter: new EventEmitter(),
  openTextDocumentEmitter: new EventEmitter(),
  closeTerminalEmitter: new EventEmitter(),
  closeTextDocumentEmitter: new EventEmitter(),
};

function createOutputChannel(name) {
  const channel = {
    name,
    lines: [],
    append(value) {
      this.lines.push(String(value));
    },
    appendLine(value) {
      this.lines.push(String(value));
    },
    replace(value) {
      this.lines = [String(value)];
    },
    clear() {
      this.lines = [];
    },
    show() {
      this.shown = true;
    },
    hide() {},
    dispose() {},
  };
  state.outputChannels.push(channel);
  return channel;
}

/**
 * `window.createTerminal`：真实签名接受 `string | TerminalOptions`。
 *
 * 只实现扩展实际用到的成员，但语义按真实契约来：
 *   - `sendText(text, shouldExecute = true)` **不追加换行**（换行由宿主加）；
 *   - `dispose()` 之后 `onDidCloseTerminal` 会收到这个终端；
 *   - `show(preserveFocus)` 记录参数，便于断言「没抢焦点」。
 */
function createTerminal(input) {
  if (input === undefined) {
    throw new Error('vscode stub 的 createTerminal 需要 name 或 TerminalOptions');
  }
  const options = typeof input === 'string' ? { name: input } : { ...input };
  if (typeof options.name !== 'string' || options.name === '') {
    throw new Error('vscode stub 的 createTerminal 需要非空的 name');
  }
  const terminal = {
    name: options.name,
    creationOptions: options,
    creationOptionsWasString: typeof input === 'string',
    exitStatus: undefined,
    visible: false,
    disposed: false,
    sentText: [],
    show(preserveFocus) {
      this.visible = true;
      state.terminalShows.push({ terminal: this, preserveFocus });
    },
    hide() {
      this.visible = false;
    },
    sendText(text, shouldExecute = true) {
      const value = String(text);
      this.sentText.push(value);
      state.terminalWrites.push({ terminal: this, text: value, shouldExecute });
    },
    dispose() {
      if (this.disposed) {
        return;
      }
      this.disposed = true;
      this.visible = false;
      state.closeTerminalEmitter.fire(this);
    },
  };
  state.terminals.push(terminal);
  return terminal;
}

let statusBarSeq = 0;

/**
 * `window.createStatusBarItem`：真实签名是 `(id, alignment?, priority?)` 或
 * `(alignment?, priority?)`。测试要断言 `command` / `tooltip` / 是否可见。
 */
function createStatusBarItem(first, second, third) {
  const hasId = typeof first === 'string';
  const item = {
    id: hasId ? first : 'stub-status-' + ++statusBarSeq,
    alignment: hasId ? second : first,
    priority: hasId ? third : second,
    text: '',
    tooltip: undefined,
    command: undefined,
    visible: false,
    disposed: false,
    show() {
      this.visible = true;
    },
    hide() {
      this.visible = false;
    },
    dispose() {
      this.disposed = true;
      this.visible = false;
    },
  };
  state.statusBarItems.push(item);
  return item;
}

/**
 * 文件监视：`RelativePattern` + `createFileSystemWatcher`。
 *
 * 真实 VS Code 用它们监视 `henosis.exe` 是否被重建；离线校验里只记录注册，
 * 并由 `__state.emitFileChange(path)` 手动触发 onDidChange，便于断言自动重启。
 */
class RelativePattern {
  constructor(base, pattern) {
    this.base = base;
    this.pattern = pattern;
  }
}

function createFileSystemWatcher(globPattern) {
  const watchers = [];
  const watcher = {
    pattern: globPattern,
    ignoreCreateEvents: false,
    ignoreChangeEvents: false,
    ignoreDeleteEvents: false,
    onDidChange: (handler) => registerWatcher(watchers, 'change', handler),
    onDidCreate: (handler) => registerWatcher(watchers, 'create', handler),
    onDidDelete: (handler) => registerWatcher(watchers, 'delete', handler),
    dispose: () => {
      watchers.length = 0;
    },
  };
  state.fileWatchers.push({ globPattern, watchers });
  return watcher;
}

function registerWatcher(watchers, kind, handler) {
  watchers.push({ kind, handler });
  return { dispose() {} };
}

function getConfiguration(section) {
  const bucket = state.config[section] ?? {};
  return {
    get(key, fallback) {
      // 严格模拟真实 VS Code：getConfiguration('henosis') 之后只接受**相对**键。
      // 传全键 'henosis.executable' 在真实环境里查不到、静默回落默认值——
      // 这个差异曾让「设置读不到」的 bug 在离线测试里完全隐身，因此这里不去前缀，
      // 并且直接抛错：真实 VS Code 是静默的，我们不能再静默第二次。
      const text = String(key);
      if (section !== undefined && text.startsWith(section + '.')) {
        throw new Error(
          "getConfiguration('" + section + "').get('" + text + "') 传了全键；" +
            "真实 VS Code 只接受相对键，请改成 '" + text.slice(section.length + 1) + "'",
        );
      }
      const parts = text.split('.');
      let value = bucket;
      for (const part of parts) {
        if (value === undefined || value === null) break;
        value = value[part];
      }
      return value === undefined ? fallback : value;
    },
    has(key) {
      return this.get(key, undefined) !== undefined;
    },
    inspect() {
      return undefined;
    },
    /**
     * 真实 VS Code 的 update(section, ...) 同样只接受**相对**键；传全键会写出一份
     * 无效配置（而且不会报错）。这里与 get() 一样直接抛错，避免把 bug 藏进离线测试。
     * 写入会真的落到 state.config 里，后续 getConfiguration().get() 能读到——
     * 真实 VS Code 就是这个语义。
     */
    update(key, value, target) {
      const text = String(key);
      if (section !== undefined && text.startsWith(section + '.')) {
        throw new Error(
          "getConfiguration('" + section + "').update('" + text + "') 传了全键；" +
            "真实 VS Code 只接受相对键，请改成 '" + text.slice(section.length + 1) + "'",
        );
      }
      const parts = text.split('.');
      let bucket = state.config[section];
      if (bucket === undefined || bucket === null || typeof bucket !== 'object') {
        bucket = {};
        state.config[section] = bucket;
      }
      for (let index = 0; index < parts.length - 1; index += 1) {
        const part = parts[index];
        if (typeof bucket[part] !== 'object' || bucket[part] === null) {
          bucket[part] = {};
        }
        bucket = bucket[part];
      }
      bucket[parts[parts.length - 1]] = value;
      state.configUpdates.push({ section, key: text, value, target });
      return Promise.resolve();
    },
  };
}

const languages = {
  registerDocumentFormattingEditProvider: (selector, provider) => {
    const record = { selector, provider, disposed: false };
    state.formattingProviders.push(record);
    return {
      dispose: () => {
        record.disposed = true;
        state.formattingProviders = state.formattingProviders.filter((item) => item !== record);
      },
    };
  },
  createDiagnosticCollection: (name) => {
    const collection = {
      name,
      entries: new Map(),
      set(uri, diagnostics) {
        this.entries.set(String(uri), diagnostics);
      },
      get(uri) {
        return this.entries.get(String(uri));
      },
      delete() {},
      clear() {
        this.entries.clear();
      },
      dispose() {},
    };
    state.diagnosticsCollections.push(collection);
    return collection;
  },
  match: () => 10,
  getDiagnostics: () => [],
};

// vscode-languageclient 在 start 时会注册其余 provider；降级路径下不应被调用，
// 但保留占位实现，避免替身不完整导致的噪声。
for (const name of [
  'registerCompletionItemProvider',
  'registerHoverProvider',
  'registerDefinitionProvider',
  'registerDeclarationProvider',
  'registerImplementationProvider',
  'registerTypeDefinitionProvider',
  'registerReferenceProvider',
  'registerDocumentHighlightProvider',
  'registerCodeActionsProvider',
  'registerCodeLensProvider',
  'registerDocumentLinkProvider',
  'registerColorProvider',
  'registerFoldingRangeProvider',
  'registerSelectionRangeProvider',
  'registerCallHierarchyProvider',
  'registerDocumentSemanticTokensProvider',
  'registerDocumentRangeSemanticTokensProvider',
  'registerRenameProvider',
  'registerSignatureHelpProvider',
  'registerDocumentRangeFormattingEditProvider',
  'registerOnTypeFormattingEditProvider',
  'registerLinkedEditingRangeProvider',
  'registerTypeHierarchyProvider',
  'registerInlineValuesProvider',
  'registerInlayHintsProvider',
  'registerWorkspaceSymbolProvider',
  'registerDocumentSymbolProvider',
]) {
  languages[name] = () => ({ dispose() {} });
}

/** 未知成员一律给一个占位类，避免替身必须逐个跟上 vscode 的类型清单。 */
function fallbackMember(name) {
  const placeholder = class Placeholder {};
  Object.defineProperty(placeholder, 'name', { value: name });
  return placeholder;
}

/** 文件 URI（Uri.file / Uri.joinPath 共用；真实 Uri 也是纯值对象）。 */
function fileUri(filePath) {
  const value = String(filePath);
  return {
    scheme: 'file',
    fsPath: value,
    path: value,
    toString: () => 'file://' + value.replace(/\\/g, '/'),
  };
}

function normalizeForCompare(filePath) {
  const normalized = path.resolve(String(filePath));
  return process.platform === 'win32' ? normalized.toLowerCase() : normalized;
}

/** 真实语义：包含该路径的工作区文件夹；多根时取嵌套最深的。 */
function folderContaining(uri) {
  const folders = state.workspaceFolders;
  if (!Array.isArray(folders) || uri === undefined || typeof uri.fsPath !== 'string') {
    return undefined;
  }
  const target = normalizeForCompare(uri.fsPath);
  let best;
  let bestLength = -1;
  for (const folder of folders) {
    if (folder === undefined || folder.uri === undefined || typeof folder.uri.fsPath !== 'string') {
      continue;
    }
    const root = normalizeForCompare(folder.uri.fsPath);
    const prefix = root.endsWith(path.sep) ? root : root + path.sep;
    if (target === root || target.startsWith(prefix)) {
      if (root.length > bestLength) {
        best = folder;
        bestLength = root.length;
      }
    }
  }
  return best;
}

/** 让测试能手动模拟「活动编辑器切换」。 */
state.fireActiveTextEditor = (editor) => {
  state.activeTextEditor = editor;
  state.activeTextEditorEmitter.fire(editor);
};

/**
 * 让测试能手动模拟「光标移动」。
 *
 * 真实契约：`onDidChangeTextEditorSelection(listener: (e: TextEditorSelectionChangeEvent) => any)`，
 * 事件形状是 `{ textEditor, selections, kind }`。这里同时更新 activeTextEditor，
 * 与真实宿主里「活动编辑器的 selection 变了」一致。
 */
state.fireTextEditorSelection = (editor) => {
  state.activeTextEditor = editor;
  const selection = editor?.selection ?? {
    anchor: new Position(0, 0),
    active: new Position(0, 0),
    isEmpty: true,
  };
  state.textEditorSelectionEmitter.fire({
    textEditor: editor,
    selections: [selection],
    kind: 1,
  });
};

/** 让测试能手动模拟「打开了一个文档」。 */
state.fireDidOpenTextDocument = (document) => {
  state.openTextDocumentEmitter.fire(document);
};

/** 让测试能手动模拟「关闭了一个文档」。 */
state.fireDidCloseTextDocument = (document) => {
  state.closeTextDocumentEmitter.fire(document);
};

/**
 * 让测试能手动模拟「窗口焦点变化」。
 *
 * 真实契约：`onDidChangeWindowState(listener: (e: WindowState) => any)`，
 * WindowState = { focused: boolean, active: boolean }。这里按真实形状造事件。
 */
state.fireWindowState = (focused = true) => {
  const windowState = { focused, active: focused };
  state.windowState = windowState;
  state.windowStateEmitter.fire(windowState);
};

/** 让测试能手动模拟「可执行文件被重建」。 */
state.emitFileChange = (filePath) => {
  for (const entry of state.fileWatchers) {
    for (const watcher of entry.watchers) {
      if (watcher.kind === 'change' || watcher.kind === 'create') {
        try {
          watcher.handler({ fsPath: filePath, path: filePath });
        } catch {
          // 处理器里的异常属于被测代码，交给调用方断言。
        }
      }
    }
  }
};

const base = {
  version: '1.85.0',
  EventEmitter,
  Position,
  Range,
  TextEdit,
  WorkspaceEdit,
  Disposable,
  EndOfLine: { LF: 1, CRLF: 2 },
  DiagnosticSeverity: { Error: 0, Warning: 1, Information: 2, Hint: 3 },
  CompletionItemKind: {},
  SymbolKind: {},
  ProgressLocation: { Notification: 15 },
  UIKind: { Desktop: 1, Web: 2 },
  Uri: {
    file: (p) => fileUri(p),
    /**
     * 真实语义：`Uri.parse('scheme:path')` 保留 scheme（不是一律当 file）。
     * 虚拟文档（4b 的 `henosis-hover-type:`）就靠这一点区分，写死 file 会让
     * 「忘了注册 provider」与「注册了但 scheme 不对」两种情况都隐身。
     */
    parse: (s) => {
      const text = String(s);
      const match = /^([A-Za-z][A-Za-z0-9+.\-]*):(.*)$/.exec(text);
      const scheme = match === null ? 'file' : match[1];
      const rest = match === null ? text : match[2];
      return { scheme, fsPath: rest, path: rest, toString: () => text };
    },
    // 真实语义：把若干路径段拼到 base 后面（多余的分隔符会被规范化）。
    joinPath: (base, ...parts) => fileUri(path.join(base.fsPath, ...parts.map((part) => String(part)))),
  },
  env: {
    appName: 'Visual Studio Code',
    language: 'zh-cn',
    machineId: 'stub',
    sessionId: 'stub',
    uiKind: 1,
    openExternal: () => Promise.resolve(true),
    clipboard: { writeText: () => Promise.resolve() },
  },
  extensions: { all: [], getExtension: () => undefined },
  window: {
    createOutputChannel,
    showErrorMessage: (message, ...actions) => {
      // stack 只用于排查「这条弹窗是谁发的」，不参与断言。
      state.errorMessages.push({ message, actions, stack: new Error().stack });
      return Promise.resolve(undefined);
    },
    /** 返回值由 __state.infoAnswer 决定（模拟用户点了哪个按钮；默认 undefined = 直接关掉）。 */
    showInformationMessage: (message, ...actions) => {
      state.infoMessages.push({ message, actions });
      return Promise.resolve(state.infoAnswer);
    },
    showWarningMessage: (message, ...actions) => {
      state.warningMessages.push({ message, actions, stack: new Error().stack });
      return Promise.resolve(state.warningAnswer);
    },
    setStatusBarMessage: (message) => {
      state.statusMessages.push(message);
      return { dispose() {} };
    },
    // 真实签名支持 (Uri | TextDocument) + options；这里记录并回显文档对象。
    showTextDocument: (document, options) => {
      state.shownDocuments.push({ document, options });
      return Promise.resolve(document);
    },
    /**
     * QuickPick：items 可以是数组或 thenable，选中项由 __state.quickPickResult 决定
     * （对象、或 items => 选中项 的函数；undefined = 用户取消，与真实行为一致）。
     */
    showQuickPick: (items, options) => {
      state.quickPicks.push({ items, options });
      const resolved = Promise.resolve(items).then((list) => (Array.isArray(list) ? list : []));
      return resolved.then((list) => {
        const preset = state.quickPickResult;
        if (typeof preset === 'function') {
          return preset(list);
        }
        return preset;
      });
    },
    createStatusBarItem,
    createTerminal,
    /** 真实签名：`onDidCloseTerminal(listener: (e: Terminal) => any)`。 */
    onDidCloseTerminal: (listener) => state.closeTerminalEmitter.event(listener),
    onDidChangeActiveTextEditor: (listener) => state.activeTextEditorEmitter.event(listener),
    /** 真实签名：`onDidChangeTextEditorSelection(listener: (e: TextEditorSelectionChangeEvent) => any)`。 */
    onDidChangeTextEditorSelection: (listener) => state.textEditorSelectionEmitter.event(listener),
    /**
     * 真实签名：`onDidChangeWindowState(listener: (e: WindowState) => any)`。
     * 与其它事件一样，非函数 listener 直接抛错（不比真实 API 宽松）。
     */
    onDidChangeWindowState: (listener) => {
      if (typeof listener !== 'function') {
        throw new TypeError('vscode stub 的 onDidChangeWindowState 需要 listener 函数');
      }
      return state.windowStateEmitter.event(listener);
    },
    /** 当前窗口状态；真实 API 也有这个只读属性。 */
    get state() {
      return state.windowState ?? { focused: true, active: true };
    },
    withProgress: (options, task) =>
      task(
        { report() {} },
        { isCancellationRequested: false, onCancellationRequested: () => ({ dispose() {} }) },
      ),
    get activeTextEditor() {
      return state.activeTextEditor;
    },
    get visibleTextEditors() {
      return [];
    },
    tabGroups: { all: [] },
  },
  commands: {
    registerCommand: (id, handler) => {
      state.registeredCommands.set(id, handler);
      return { dispose: () => state.registeredCommands.delete(id) };
    },
    executeCommand: (id, ...args) => {
      state.executedCommands.push({ id, args });
      if (id === 'vscode.executeFormatDocumentProvider') {
        return Promise.resolve(state.formatDocumentProviderResult ?? []);
      }
      return Promise.resolve(undefined);
    },
    getCommands: () => Promise.resolve([...state.registeredCommands.keys()]),
  },
  workspace: {
    get workspaceFolders() {
      return state.workspaceFolders;
    },
    getConfiguration,
    /**
     * 真实语义：返回包含该 URI 的工作区文件夹（多根时取嵌套最深的那个）。
     * 之前恒为 undefined 会让「按文档判断产物落点」的逻辑在离线测试里完全隐身。
     */
    getWorkspaceFolder: (uri) => folderContaining(uri),
    applyEdit: (edit) => {
      state.appliedEdits.push(edit);
      return Promise.resolve(true);
    },
    createFileSystemWatcher,
    /**
     * 只读虚拟文档的内容提供者（4b）。真实契约：`registerTextDocumentContentProvider(scheme, provider)`，
     * 返回 Disposable；同一个 scheme 重复注册会抛错（这里也照做，避免测试掩盖重复注册）。
     */
    registerTextDocumentContentProvider: (scheme, provider) => {
      if (state.textDocumentContentProviders.some((item) => item.scheme === scheme)) {
        throw new Error('vscode stub：scheme 重复注册 ' + scheme);
      }
      const record = { scheme, provider };
      state.textDocumentContentProviders.push(record);
      return {
        dispose: () => {
          state.textDocumentContentProviders = state.textDocumentContentProviders.filter(
            (item) => item !== record,
          );
        },
      };
    },
    onWillSaveTextDocument: () => ({ dispose() {} }),
    onDidChangeConfiguration: () => ({ dispose() {} }),
    onDidOpenTextDocument: (listener) => state.openTextDocumentEmitter.event(listener),
    onDidCloseTextDocument: (listener) => state.closeTextDocumentEmitter.event(listener),
    onDidChangeTextDocument: () => ({ dispose() {} }),
    onDidSaveTextDocument: () => ({ dispose() {} }),
    onDidChangeWorkspaceFolders: () => ({ dispose() {} }),
    onDidCreateFiles: () => ({ dispose() {} }),
    onDidRenameFiles: () => ({ dispose() {} }),
    onDidDeleteFiles: () => ({ dispose() {} }),
    fs: { stat: () => Promise.reject(new Error('not implemented')) },
    get textDocuments() {
      return [];
    },
    asRelativePath: (p) => p,
    /**
     * 支持扩展实际用到的两种入参：
     *   - { content, language }：untitled 文档（能力文档走这条）；
     *   - Uri：返回一个空文档（真实 VS Code 会读文件；测试里没有需要，先给最小实现）。
     * 打开的文档记录在 __state.openedDocuments，正文用 getText() 取。
     */
    openTextDocument: (arg) => {
      if (typeof arg === 'object' && arg !== null && typeof arg.content === 'string') {
        const document = {
          uri: {
            scheme: 'untitled',
            fsPath: 'untitled:' + state.openedDocuments.length,
            path: '',
            toString: () => 'untitled:' + state.openedDocuments.length,
          },
          languageId: typeof arg.language === 'string' ? arg.language : 'plaintext',
          fileName: '',
          isUntitled: true,
          isClosed: false,
          isDirty: false,
          version: 1,
          getText: () => String(arg.content),
          content: String(arg.content),
        };
        state.openedDocuments.push(document);
        return Promise.resolve(document);
      }
      if (typeof arg === 'object' && arg !== null && arg.scheme !== undefined) {
        // 真实语义：非 file / untitled 的 scheme 必须由 TextDocumentContentProvider 供给内容，
        // 否则 openTextDocument 会失败。这里同样严格要求，避免「忘了注册 provider」在离线测试里隐身。
        const registered = state.textDocumentContentProviders.find((item) => item.scheme === arg.scheme);
        if (registered === undefined) {
          throw new Error(
            'vscode stub：scheme ' + String(arg.scheme) + ' 没有注册 TextDocumentContentProvider',
          );
        }
        return Promise.resolve(registered.provider.provideTextDocumentContent(arg)).then((content) => {
          const text = String(content ?? '');
          const document = {
            uri: arg,
            languageId: 'markdown',
            fileName: arg.fsPath,
            isUntitled: false,
            isClosed: false,
            isDirty: false,
            version: 1,
            getText: () => text,
            content: text,
          };
          state.openedDocuments.push(document);
          return document;
        });
      }
      throw new Error('vscode stub 的 workspace.openTextDocument 只支持 { content, language } 与 Uri：' + JSON.stringify(arg));
    },
  },
  CodeActionKind: {
    Empty: { value: '' },
    QuickFix: { value: 'quickfix', append: (part) => ({ value: 'quickfix.' + part }) },
    Refactor: { value: 'refactor', append: (part) => ({ value: 'refactor.' + part }) },
  },
  CodeActionTriggerKind: { Invoke: 1, Automatic: 2 },
  Diagnostic: class Diagnostic {
    constructor(range, message, severity) {
      this.range = range;
      this.message = message;
      this.severity = severity;
    }
  },
  languages,
  RelativePattern,
  // 真实取值：Global=1 / Workspace=2 / WorkspaceFolder=3。
  ConfigurationTarget: { Global: 1, Workspace: 2, WorkspaceFolder: 3 },
  StatusBarAlignment: { Left: 1, Right: 2 },
  __state: state,
};

module.exports = new Proxy(base, {
  get(target, key) {
    if (key in target) {
      return target[key];
    }
    if (typeof key !== 'string') {
      return undefined;
    }
    const created = fallbackMember(key);
    target[key] = created;
    return created;
  },
  has() {
    return true;
  },
});
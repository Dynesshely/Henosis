'use strict';
// 离线降级验证用的 vscode 模块替身：只实现扩展与 vscode-languageclient 实际触达的 API。
// 不是 VS Code 的完整模拟，够跑通 activate → 降级 → deactivate 即可。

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
  infoMessages: [],
  statusMessages: [],
  registeredCommands: new Map(),
  formattingProviders: [],
  diagnosticsCollections: [],
  executedCommands: [],
  config: {
    henosis: { executable: '', formatOnSave: false, lsp: { enabled: true, trace: 'off' } },
    editor: {},
  },
  workspaceFolders: undefined,
  appliedEdits: [],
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

function getConfiguration(section) {
  const bucket = state.config[section] ?? {};
  return {
    get(key, fallback) {
      // 与真实 VS Code 一致：getConfiguration('henosis').get('executable')，
      // 但也允许传完整键名 'henosis.executable'，这里做一次去前缀。
      const parts = String(key).split('.');
      if (parts.length > 1 && parts[0] === section) {
        parts.shift();
      }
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
    update() {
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
    file: (p) => ({ scheme: 'file', fsPath: p, path: p, toString: () => 'file://' + String(p).replace(/\\/g, '/') }),
    parse: (s) => ({ scheme: 'file', fsPath: String(s).replace(/^file:\/\//, ''), path: s, toString: () => s }),
    joinPath: (base, ...parts) => base,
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
      state.errorMessages.push({ message, actions });
      return Promise.resolve(undefined);
    },
    showInformationMessage: (message, ...actions) => {
      state.infoMessages.push({ message, actions });
      return Promise.resolve(undefined);
    },
    showWarningMessage: (message, ...actions) => {
      state.infoMessages.push({ message, actions, level: 'warning' });
      return Promise.resolve(undefined);
    },
    setStatusBarMessage: (message) => {
      state.statusMessages.push(message);
      return { dispose() {} };
    },
    showTextDocument: () => Promise.resolve(undefined),
    createStatusBarItem: () => ({ show() {}, hide() {}, dispose() {} }),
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
    getWorkspaceFolder: () => undefined,
    applyEdit: (edit) => {
      state.appliedEdits.push(edit);
      return Promise.resolve(true);
    },
    onWillSaveTextDocument: () => ({ dispose() {} }),
    onDidChangeConfiguration: () => ({ dispose() {} }),
    onDidOpenTextDocument: () => ({ dispose() {} }),
    onDidCloseTextDocument: () => ({ dispose() {} }),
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
    openTextDocument: () => Promise.resolve(undefined),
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
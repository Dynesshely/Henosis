/**
 * 阶段 4a / 4b：状态栏「光标处的推断类型」+ 命令 `henosis.showTypeAtCursor`。
 *
 * 数据来源只有一个：服务端 `textDocument/hover` 返回的 Markdown 里那行
 * `推断类型：`X``（反引号包住类型文本）。**这是解析自己服务端的输出**，所以：
 *
 *   - 提取规则集中在 {@link extractInferredType} 一处；
 *   - `tools/ux-check/run-typeui.mjs` 用真服务端的实际格式钉住它（格式变了测试就红）；
 *   - 推不出来（服务端不显示这一行）就**隐藏状态项**，绝不显示「未知」。
 *
 * 4a 的刷新策略：跟随 `onDidChangeTextEditorSelection` / `onDidChangeActiveTextEditor`，
 * 但必须**去抖 150ms**——不去的每一步方向键都会发一次 `textDocument/hover`。
 *
 * 4b 的 UI 形式：**只读虚拟文档**（`TextDocumentContentProvider` + `henosis-hover-type:` scheme）。
 * 不用 `showInformationMessage`（有长度限制、代码块渲染差），也不用 untitled 文档
 * （可编辑、会被误改，还留脏标记）。虚拟文档显示的是服务端原样的完整 Markdown。
 */

import * as vscode from 'vscode';
import { LANGUAGE_ID } from './status';

/** 命令 id：`Henosis: Show Type at Cursor`（键盘可达的入口）。 */
export const SHOW_TYPE_COMMAND_ID = 'henosis.showTypeAtCursor';

/** 状态栏类型显示的设置键（相对键为 `statusBar.showType`）。 */
export const SETTING_STATUS_BAR_SHOW_TYPE = 'henosis.statusBar.showType';

/** 去抖窗口：150ms 是「快速连按方向键」与「手感即时」之间的折中。 */
export const TYPE_STATUS_DEBOUNCE_MS = 150;

/** 4b 的虚拟文档 scheme（只读，内容由 {@link HoverPreviewProvider} 供给）。 */
export const HOVER_PREVIEW_SCHEME = 'henosis-hover-type';

/** 虚拟文档路径（固定一个即可：内容会在每次命令执行时替换）。 */
export const HOVER_PREVIEW_PATH = '/type-at-cursor.md';

/**
 * 服务端「推断类型」那一行的格式（**唯一**的解析规则）。
 *
 * 服务端实现见 `crates/henosis/src/lsp.rs` 的 `with_inferred_type` /
 * `inferred_type_markdown`：`推断类型：` + 反引号包住的类型文本。
 * 只接受一行内的内容：跨行匹配会把后面的正文误当成类型。
 */
export const INFERRED_TYPE_PATTERN = /推断类型：`([^`\n]+)`/;

/** 从 hover 的 Markdown 里提取推断类型；没有（或空）返回 undefined。 */
export function extractInferredType(markdown: string): string | undefined {
  if (markdown === '') {
    return undefined;
  }
  const match = INFERRED_TYPE_PATTERN.exec(markdown);
  const type = match?.[1]?.trim();
  return type === undefined || type === '' ? undefined : type;
}

/** 状态栏文案：`$(symbol-class) User`（图标语法由 VS Code 渲染）。 */
export function renderTypeStatusText(type: string): string {
  return '$(symbol-class) ' + type;
}

/** 状态栏 tooltip：类型 + 「点击能做什么」。 */
export function renderTypeStatusTooltip(type: string): string {
  return '推断类型：' + type + '\n点击：查看完整的类型信息（' + SHOW_TYPE_COMMAND_ID + '）';
}

/**
 * hover 的 `contents` → Markdown 文本。
 *
 * VS Code 的 `Hover.contents` 有三种形态：string / MarkedString / MarkdownString，
 * 且可以是它们的数组。服务端现在给的是 MarkdownString（`{ kind: 'markdown', value }`），
 * 这里仍然把三种都处理掉：库的转换细节变化不至于让状态栏静默失效。
 */
export function hoverContentsToMarkdown(contents: unknown): string {
  if (typeof contents === 'string') {
    return contents;
  }
  if (Array.isArray(contents)) {
    return contents
      .map((item) => hoverContentsToMarkdown(item))
      .filter((item) => item !== '')
      .join('\n\n');
  }
  if (contents !== null && typeof contents === 'object') {
    const value = (contents as { value?: unknown }).value;
    if (typeof value === 'string') {
      return value;
    }
  }
  return '';
}

/**
 * 向 VS Code 请求光标处的 hover，返回 Markdown 文本。
 *
 * 走 `vscode.executeHoverProvider` 而不是直接拿 LanguageClient：这样「谁提供 hover」
 * 由 VS Code 决定（LSP 可用时就是服务端），扩展不持有第二套取数路径。
 */
export async function requestHoverMarkdown(
  document: vscode.TextDocument,
  position: vscode.Position,
): Promise<string | undefined> {
  try {
    const hovers = (await vscode.commands.executeCommand(
      'vscode.executeHoverProvider',
      document.uri,
      position,
    )) as vscode.Hover[] | undefined;
    if (!Array.isArray(hovers) || hovers.length === 0) {
      return undefined;
    }
    const markdown = hovers
      .map((hover) => hoverContentsToMarkdown(hover?.contents))
      .filter((item) => item !== '')
      .join('\n\n');
    return markdown === '' ? undefined : markdown;
  } catch {
    // 服务端不可用 / 请求被取消：状态栏保持隐藏，不弹错。
    return undefined;
  }
}

/** 4b 的内容提供者：只读虚拟文档，内容由命令每次替换。 */
export class HoverPreviewProvider implements vscode.TextDocumentContentProvider {
  private readonly contents = new Map<string, string>();
  private readonly emitter = new vscode.EventEmitter<vscode.Uri>();
  public readonly onDidChange = this.emitter.event;

  /** 写入一份内容；内容没变时不发 change 事件（避免文档凭空闪一下）。 */
  public set(uri: vscode.Uri, content: string): void {
    const key = uri.toString();
    if (this.contents.get(key) === content) {
      return;
    }
    this.contents.set(key, content);
    this.emitter.fire(uri);
  }

  public provideTextDocumentContent(uri: vscode.Uri): string {
    return this.contents.get(uri.toString()) ?? '';
  }

  public dispose(): void {
    this.contents.clear();
    this.emitter.dispose();
  }
}

/** 4b 用的固定 URI。 */
export function hoverPreviewUri(): vscode.Uri {
  return vscode.Uri.parse(HOVER_PREVIEW_SCHEME + ':' + HOVER_PREVIEW_PATH);
}

export interface TypeUiDeps {
  /** 取光标处的 hover Markdown；生产实现是 {@link requestHoverMarkdown}。 */
  readonly requestHover: (
    document: vscode.TextDocument,
    position: vscode.Position,
  ) => Promise<string | undefined>;
  /** `henosis.statusBar.showType`（默认 true）。关掉时**不发 hover 请求**。 */
  readonly isEnabled?: () => boolean;
  readonly debounceMs?: number;
  /** 定时器（离线校验注入假时钟）。 */
  readonly setTimer?: (handler: () => void, ms: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
  /** 状态项工厂（离线校验注入 / 复用测试替身）。 */
  readonly createItem?: () => vscode.StatusBarItem;
}

/** 4a（状态栏）+ 4b（命令）的唯一持有者。 */
export class TypeUiController implements vscode.Disposable {
  /** 4b 的只读虚拟文档内容；由扩展在激活时注册到 scheme。 */
  public readonly previewProvider = new HoverPreviewProvider();

  private readonly deps: TypeUiDeps;
  private readonly debounceMs: number;
  private readonly setTimer: (handler: () => void, ms: number) => unknown;
  private readonly clearTimer: (handle: unknown) => void;
  private readonly item: vscode.StatusBarItem;
  private readonly listeners: vscode.Disposable[] = [];
  private timer: unknown;
  /** 请求序号：编辑器 / 光标变了之后，过期请求的结果直接丢弃。 */
  private seq = 0;
  private disposed = false;

  public constructor(deps: TypeUiDeps) {
    this.deps = deps;
    this.debounceMs = deps.debounceMs ?? TYPE_STATUS_DEBOUNCE_MS;
    this.setTimer = deps.setTimer ?? ((handler, ms) => setTimeout(handler, ms));
    this.clearTimer = deps.clearTimer ?? ((handle) => clearTimeout(handle as NodeJS.Timeout));
    const createItem =
      deps.createItem ??
      ((): vscode.StatusBarItem =>
        vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 99));
    this.item = createItem();
    // 初始隐藏：没有类型时状态栏不该出现一个空项。
    this.item.hide();

    this.listeners.push(
      vscode.window.onDidChangeActiveTextEditor(() => this.schedule()),
      vscode.window.onDidChangeTextEditorSelection((event) => {
        // 只关心活动编辑器里的光标；其它编辑器的 selection 变化不代表当前上下文变了。
        if (event?.textEditor !== undefined && event.textEditor !== vscode.window.activeTextEditor) {
          return;
        }
        this.schedule();
      }),
    );
    // 激活时可能已经有一个 .henosis 文档打开了。
    this.schedule();
  }

  /** 命令 `Henosis: Show Type at Cursor`：把完整 hover Markdown 显示在只读虚拟文档里。 */
  public async showTypeAtCursor(): Promise<void> {
    const editor = this.activeHenosisEditor();
    if (editor === undefined) {
      void vscode.window.showInformationMessage(
        'Henosis：请先把光标放到一个 .henosis 文件里再查看推断类型。',
      );
      return;
    }
    const markdown = await this.deps.requestHover(editor.document, cursorPosition(editor));
    if (markdown === undefined || markdown.trim() === '') {
      void vscode.window.showInformationMessage(
        'Henosis：这里没有可用的类型信息（语言服务器可能未就绪，或该位置推不出类型）。',
      );
      return;
    }
    const uri = hoverPreviewUri();
    this.previewProvider.set(uri, markdown);
    try {
      const document = await vscode.workspace.openTextDocument(uri);
      await vscode.window.showTextDocument(document, { preview: true, preserveFocus: false });
    } catch (error) {
      void vscode.window.showErrorMessage(
        'Henosis：无法打开类型预览：' + (error instanceof Error ? error.message : String(error)),
      );
    }
  }

  /** 设置变了（`henosis.statusBar.showType`）：立即按新值刷新，不需要重载窗口。 */
  public onConfigurationChanged(): void {
    this.schedule();
  }

  public dispose(): void {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    this.cancelTimer();
    for (const listener of this.listeners) {
      listener.dispose();
    }
    this.listeners.length = 0;
    this.item.dispose();
    this.previewProvider.dispose();
  }

  private isEnabled(): boolean {
    return this.deps.isEnabled === undefined || this.deps.isEnabled();
  }

  /** 去抖：每次光标/编辑器变化都重排定时器，安静 150ms 后才发一次请求。 */
  private schedule(): void {
    if (this.disposed) {
      return;
    }
    this.cancelTimer();
    // 任何新的调度都让仍在飞行的请求过期。
    this.seq += 1;
    if (!this.isEnabled()) {
      // 配置关掉时连请求都不发（不是发出去再过滤）。
      this.item.hide();
      return;
    }
    if (this.activeHenosisEditor() === undefined) {
      this.item.hide();
      return;
    }
    this.timer = this.setTimer(() => {
      this.timer = undefined;
      void this.refresh();
    }, this.debounceMs);
  }

  private cancelTimer(): void {
    if (this.timer !== undefined) {
      this.clearTimer(this.timer);
      this.timer = undefined;
    }
  }

  private async refresh(): Promise<void> {
    const editor = this.activeHenosisEditor();
    if (this.disposed || editor === undefined || !this.isEnabled()) {
      this.item.hide();
      return;
    }
    const seq = this.seq;
    const markdown = await this.deps.requestHover(editor.document, cursorPosition(editor));
    if (this.disposed || seq !== this.seq) {
      // 请求发出后光标又动了：这次结果已经过期。
      return;
    }
    const type = markdown === undefined ? undefined : extractInferredType(markdown);
    if (type === undefined) {
      // 推不出类型就隐藏：不显示「未知」，也不留上一处的旧类型。
      this.item.hide();
      return;
    }
    this.item.text = renderTypeStatusText(type);
    this.item.tooltip = renderTypeStatusTooltip(type);
    this.item.command = SHOW_TYPE_COMMAND_ID;
    this.item.show();
  }

  private activeHenosisEditor(): vscode.TextEditor | undefined {
    const editor = vscode.window.activeTextEditor;
    if (editor === undefined || editor.document.languageId !== LANGUAGE_ID) {
      return undefined;
    }
    return editor;
  }
}

/** 光标位置；没有 selection 的替身（离线校验）回落到文档开头。 */
function cursorPosition(editor: vscode.TextEditor): vscode.Position {
  const selection = editor.selection;
  if (selection !== undefined && selection.active !== undefined) {
    return selection.active;
  }
  return new vscode.Position(0, 0);
}

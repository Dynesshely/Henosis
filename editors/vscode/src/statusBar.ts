/**
 * 状态栏控制器（**唯一的** StatusBarItem 所有者）。
 *
 * 0.4.0 里 client.ts 自己管状态项（重连 / 就绪各写一遍、就绪还闪 2 秒），
 * 与「常驻状态栏」是两套状态，必然打架。现在统一到这里：
 *
 *   - 只创建**一个** StatusBarItem，状态变化就地改 `text` / `command` / `tooltip`，
 *     绝不 dispose → create（避免底栏闪烁）；
 *   - 可见性只由当前活动编辑器决定（`.henosis` → 显示，其它 → 隐藏），
 *     并监听 `onDidChangeActiveTextEditor` / `onDidOpenTextDocument` /
 *     `onDidChangeWindowState`（窗口重新获得焦点时刷新 tooltip 里的运行时长）；
 *   - 文案与点击行为全部来自 status.ts（纯逻辑），这里只做赋值；
 *   - `dispose()` 时释放 item 与全部监听。
 *
 * client 通过 `StatusReporter` 上报阶段，不直接碰 UI。
 */

import * as vscode from 'vscode';
import type { CapabilitySnapshot } from './capabilities';
import { formatDuration } from './humanize';
import {
  isStatusVisibleForLanguage,
  renderStatusView,
  type StatusState,
} from './status';

export interface StatusBarControllerDeps {
  /** 当前服务端 / 工具链快照（与能力文档同一份取数逻辑）。 */
  readonly getSnapshot: () => CapabilitySnapshot;
  /** 时钟（离线校验注入固定时间，用来断言「已运行时长」）。 */
  readonly now?: () => number;
}

/** 与 0.4.0 保持一致：右对齐、优先级 100。 */
const STATUS_PRIORITY = 100;

export class StatusBarController implements vscode.Disposable {
  private readonly deps: StatusBarControllerDeps;
  /** 只创建一次；状态变化只改字段。 */
  private readonly item: vscode.StatusBarItem;
  private readonly listeners: vscode.Disposable[] = [];
  private state: StatusState = { phase: 'starting' };
  private disposed = false;

  public constructor(deps: StatusBarControllerDeps) {
    this.deps = deps;
    // 对齐方式与优先级沿用 0.4.0 的状态项，不额外抢位置。
    this.item = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, STATUS_PRIORITY);
    this.listeners.push(
      vscode.window.onDidChangeActiveTextEditor(() => this.refreshVisibility()),
      vscode.workspace.onDidOpenTextDocument(() => this.refreshVisibility()),
      // 窗口重新获得焦点时也刷新一次：切出去一段时间后回来，运行时长要是新的。
      vscode.window.onDidChangeWindowState(() => this.refreshVisibility()),
    );
    this.render();
    this.refreshVisibility();
  }

  /** client / 扩展上报新阶段：就地改字，不重建 item。 */
  public setState(state: StatusState): void {
    if (this.disposed) {
      return;
    }
    this.state = state;
    this.render();
    this.refreshVisibility();
  }

  /** 当前上报的状态（离线校验 / 排障用）。 */
  public getState(): StatusState {
    return this.state;
  }

  public dispose(): void {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    for (const listener of this.listeners) {
      listener.dispose();
    }
    this.listeners.length = 0;
    this.item.dispose();
  }

  /** 把纯逻辑的渲染结果写进已有的 item（不 show / hide）。 */
  private render(): void {
    const view = renderStatusView(
      this.state,
      this.deps.getSnapshot(),
      (this.deps.now ?? Date.now)(),
      formatDuration,
    );
    this.item.text = view.text;
    this.item.command = view.command as vscode.Command | string;
    this.item.tooltip = view.tooltip;
  }

  /** 可见性只跟活动编辑器的语言走；显示时顺带刷新内容（运行时长）。 */
  private refreshVisibility(): void {
    if (this.disposed) {
      return;
    }
    if (isStatusVisibleForLanguage(vscode.window.activeTextEditor?.document.languageId)) {
      this.render();
      this.item.show();
      return;
    }
    this.item.hide();
  }
}

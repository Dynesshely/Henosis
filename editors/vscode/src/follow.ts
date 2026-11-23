/**
 * 切换项目时自动重解析工具链（`henosis.lsp.followActiveProject`，默认开启）。
 *
 * 问题（0.3.0 及以前）：入口目录只在**激活时**取一次。切到另一个带 `henosis.toml`
 * 的项目后，语言服务器仍然跑着旧项目解析出的可执行文件，用户必须手动重启。
 *
 * 现在：`onDidOpenTextDocument` 与 `onDidChangeActiveTextEditor` 上观察 `.henosis`
 * 文档，用**该文档所在目录**重新走一遍 {@link resolveToolchain}（与语言服务器启动时
 * 同一套 ADR 0029 定位，不另写一套）：
 *
 *   - 解析出的可执行文件与当前运行的不同 → **防抖 400ms** 后自动重启一次；
 *   - 相同 → 什么都不做（切回来切过去不该反复重启）；
 *   - 新项目的 `henosis.toml` 有错误 → **不重启**（沿用当前可用的服务器），
 *     只写日志 + 状态栏提示一次（同一份错误只提示一次）。
 *
 * 重启走 `HenosisLanguageClient.restartNow`：它销毁旧客户端、重建新客户端，
 * 已打开的文档由 vscode-languageclient 在 start 时按 `documentSelector` 重新
 * `didOpen` —— 诊断不丢（客户端侧不需要额外补偿）。
 *
 * 本文件只做「何时应该重启」的判断，不碰进程、不碰协议。
 */

import * as path from 'node:path';
import * as vscode from 'vscode';
import { LANGUAGE_ID } from './client';
import type { ExecutableSource } from './toolchain';

/** 设置键（全键形式，用于 `affectsConfiguration` 与实际读取）。 */
export const SETTING_FOLLOW_ACTIVE_PROJECT = 'henosis.lsp.followActiveProject';

/** 防抖窗口：切项目常常连开好几个文件，400ms 内只重启一次。 */
export const PROJECT_SWITCH_DEBOUNCE_MS = 400;

/** 一次工具链重解析的结果（只保留判断「要不要重启」需要的字段）。 */
export interface ProjectResolution {
  /** 已解析的可执行文件；空串表示工具链配置有误。 */
  readonly executable: string;
  /** 命中来源（env / toml / setting / path / default），写日志用。 */
  readonly source: ExecutableSource;
  /** 命中来源的原始值。 */
  readonly raw: string;
  /** 命中的 `henosis.toml`（没有则为 undefined）。 */
  readonly tomlPath?: string;
  /** 致命错误（已格式化成「第 N 行：…」）：非空时**不得**重启。 */
  readonly errors: readonly string[];
}

export interface ProjectFollowDeps {
  /** 跟随功能是否启用（= `henosis.lsp.followActiveProject` 且语言服务器本身启用）。 */
  readonly isEnabled: () => boolean;
  /** 当前语言服务器正在跑的可执行文件；未启动时为空串。 */
  readonly currentExecutable: () => string;
  /** 用文档所在目录重新解析工具链（复用 `resolveToolchain`）。 */
  readonly resolveFor: (document: vscode.TextDocument) => ProjectResolution;
  /** 用新项目的解析结果重启语言服务器。 */
  readonly restartWith: (document: vscode.TextDocument, resolution: ProjectResolution) => void;
  /** 写日志（输出通道 + 持久化日志）。 */
  readonly log: (line: string) => void;
  /** 状态栏提示（沿用 `window.setStatusBarMessage`，不弹模态框）。 */
  readonly notify: (message: string) => void;
  /** 路径比较；默认按平台大小写规则比较。 */
  readonly sameExecutable?: (left: string, right: string) => boolean;
  readonly delayMs?: number;
  /** 计时器注入（离线校验用假时钟）。 */
  readonly setTimer?: (handler: () => void, delayMs: number) => ReturnType<typeof setTimeout>;
  readonly clearTimer?: (handle: ReturnType<typeof setTimeout>) => void;
}

interface PendingSwitch {
  readonly document: vscode.TextDocument;
  readonly resolution: ProjectResolution;
}

export class ActiveProjectFollower implements vscode.Disposable {
  private readonly deps: ProjectFollowDeps;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private pending: PendingSwitch | undefined;
  /** 已经提示过的错误签名：同一份错误只提示一次，避免切文件时刷屏。 */
  private readonly notified = new Set<string>();
  private disposed = false;

  public constructor(deps: ProjectFollowDeps) {
    this.deps = deps;
  }

  /** `workspace.onDidOpenTextDocument`。 */
  public onDocumentOpened(document: vscode.TextDocument): void {
    this.consider(document);
  }

  /** `window.onDidChangeActiveTextEditor`。 */
  public onActiveEditorChanged(editor: vscode.TextEditor | undefined): void {
    if (editor === undefined) {
      return;
    }
    this.consider(editor.document);
  }

  /** 只处理已保存的 `.henosis` 文档：untitled / 其它语言与项目无关。 */
  private consider(document: vscode.TextDocument): void {
    if (this.disposed || !this.deps.isEnabled()) {
      return;
    }
    if (document.languageId !== LANGUAGE_ID || document.uri.scheme !== 'file') {
      return;
    }
    let resolution: ProjectResolution;
    try {
      resolution = this.deps.resolveFor(document);
    } catch (error) {
      this.deps.log('项目切换：重新解析工具链失败（已忽略）：' + errorMessage(error));
      return;
    }
    if (resolution.errors.length > 0 || resolution.executable === '') {
      this.reportBrokenProject(resolution);
      return;
    }
    const current = this.deps.currentExecutable();
    const same = this.same(current, resolution.executable);
    if (same) {
      // 切回当前项目：撤销还在等待的那次切换，避免多余的重启。
      this.cancelPending();
      return;
    }
    this.schedule(document, resolution);
  }

  /** 防抖：400ms 内的多次切换只保留最后一次。 */
  private schedule(document: vscode.TextDocument, resolution: ProjectResolution): void {
    this.cancelPending();
    this.pending = { document, resolution };
    const setTimer = this.deps.setTimer ?? ((handler, delayMs) => setTimeout(handler, delayMs));
    this.timer = setTimer(() => {
      this.timer = undefined;
      this.applyPending();
    }, this.deps.delayMs ?? PROJECT_SWITCH_DEBOUNCE_MS);
  }

  private applyPending(): void {
    const pending = this.pending;
    this.pending = undefined;
    if (this.disposed || pending === undefined) {
      return;
    }
    if (!this.deps.isEnabled()) {
      this.deps.log('项目切换：跟随功能已关闭，不重启语言服务器。');
      return;
    }
    const resolution = pending.resolution;
    if (this.same(this.deps.currentExecutable(), resolution.executable)) {
      this.deps.log('项目切换：解析出的可执行文件与当前一致，不重启语言服务器。');
      return;
    }
    this.deps.log(
      '项目切换：可执行文件 ' +
        resolution.executable +
        '（来源 ' +
        resolution.source +
        '，henosis.toml：' +
        (resolution.tomlPath ?? '未找到') +
        '），重启语言服务器。',
    );
    this.deps.restartWith(pending.document, resolution);
  }

  /**
   * 新项目的清单有错误：**不重启**，继续用当前可用的服务器。
   * 日志每次都写；状态栏提示按「toml 路径 + 首条错误」去重，只提示一次。
   */
  private reportBrokenProject(resolution: ProjectResolution): void {
    const where = resolution.tomlPath ?? '（未找到 henosis.toml）';
    const detail = resolution.errors.length > 0 ? resolution.errors.join('；') : '没有可用的可执行文件';
    this.deps.log('项目切换：' + where + ' 有错误，保持当前语言服务器不重启：' + detail);
    const signature = where + '\n' + detail;
    if (this.notified.has(signature)) {
      return;
    }
    this.notified.add(signature);
    // 只留最近 20 条签名：用户可能反复修配置，别让集合无限长大。
    if (this.notified.size > 20) {
      const oldest = this.notified.values().next();
      if (!oldest.done) {
        this.notified.delete(oldest.value);
      }
    }
    this.deps.notify('Henosis：新项目的 henosis.toml 有误（' + where + '）：' + detail);
  }

  private same(left: string, right: string): boolean {
    if (left === '' || right === '') {
      return false;
    }
    const compare = this.deps.sameExecutable ?? defaultSamePath;
    return compare(left, right);
  }

  private cancelPending(): void {
    this.pending = undefined;
    if (this.timer !== undefined) {
      const clearTimer = this.deps.clearTimer ?? ((handle) => clearTimeout(handle));
      clearTimer(this.timer);
      this.timer = undefined;
    }
  }

  public dispose(): void {
    this.disposed = true;
    this.cancelPending();
  }
}

/** 路径比较：Windows 大小写不敏感。 */
export function defaultSamePath(left: string, right: string): boolean {
  const normalize = (value: string): string => {
    const normalized = path.normalize(value);
    return process.platform === 'win32' ? normalized.toLowerCase() : normalized;
  };
  return normalize(left) === normalize(right);
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * 扩展的持久化日志。
 *
 * 输出通道里的内容只在内存里，用户重载窗口后就没了；语言服务器起不来时
 * 恰恰最需要那份史前记录。这里把同样的内容追加到 VS Code 的扩展日志目录
 * （`context.logUri`），只在 `Resources/.../logs/<会话>/windowN/exthost/<扩展 id>/` 下留一个文件。
 *
 * 只做追加写；任何 IO 失败都静默忽略——日志不该影响扩展本身。
 */

import { mkdirSync, appendFileSync } from 'node:fs';
import * as path from 'node:path';
import type * as vscode from 'vscode';

const FILE_NAME = 'henosis.log';

export class FileLogger {
  private readonly filePath: string;
  private directoryReady = false;

  public constructor(logUri: vscode.Uri | undefined) {
    this.filePath = logUri === undefined ? '' : path.join(logUri.fsPath, FILE_NAME);
  }

  public get path(): string {
    return this.filePath;
  }

  /** 追加一行（自动带本地时间戳）。 */
  public line(text: string): void {
    if (this.filePath === '') {
      return;
    }
    if (!this.directoryReady) {
      try {
        mkdirSync(path.dirname(this.filePath), { recursive: true });
        this.directoryReady = true;
      } catch {
        return;
      }
    }
    const stamp = new Date().toISOString();
    try {
      appendFileSync(this.filePath, `[${stamp}] ${text}\n`, 'utf8');
    } catch {
      // 日志目录不可写时静默放弃。
    }
  }

  /** 原样追加（用于把语言服务器 stderr 的换行保留下来）。 */
  public raw(text: string): void {
    if (this.filePath === '') {
      return;
    }
    if (!this.directoryReady) {
      try {
        mkdirSync(path.dirname(this.filePath), { recursive: true });
        this.directoryReady = true;
      } catch {
        return;
      }
    }
    try {
      appendFileSync(this.filePath, text, 'utf8');
    } catch {
      // 同上。
    }
  }
}

/**
 * 把输出通道的写入同时镜像到日志文件。
 *
 * `vscode-languageclient` 的 `outputChannel` 选项就是 `OutputChannel` 接口，
 * 因此传这个包装对象即可把「Launching server…」「server stderr」一并落到文件里。
 */
export class TeeOutputChannel implements vscode.OutputChannel {
  public constructor(
    private readonly base: vscode.OutputChannel,
    private readonly logger: FileLogger,
  ) {}

  public get name(): string {
    return this.base.name;
  }

  public append(value: string): void {
    this.base.append(value);
    this.logger.raw(value);
  }

  public appendLine(value: string): void {
    this.base.appendLine(value);
    this.logger.line(value);
  }

  public replace(value: string): void {
    this.base.replace(value);
    this.logger.line('[replace] ' + value);
  }

  public clear(): void {
    this.base.clear();
  }

  public show(columnOrPreserveFocus?: vscode.ViewColumn | boolean, preserveFocus?: boolean): void {
    const show = this.base.show as (a?: unknown, b?: unknown) => void;
    show.call(this.base, columnOrPreserveFocus, preserveFocus);
  }

  public hide(): void {
    this.base.hide();
  }

  public dispose(): void {
    this.base.dispose();
  }
}
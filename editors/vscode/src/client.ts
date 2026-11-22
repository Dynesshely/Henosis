/**
 * Henosis 语言服务器客户端（阶段二）。
 *
 * 硬约束：语言知识（补全 / 诊断 / 语义分类 / 服务端格式化规则）只存在于
 * `henosis` 可执行文件里。本文件只负责接线：
 *
 *   - 用 `<henosis.executable> lsp --stdio` 启动语言服务器（cwd = 工作区根，没有则不传）；
 *   - 服务端 stderr 转进输出通道 `Henosis Language Server`（由 vscode-languageclient 完成）；
 *   - 按 `henosis.lsp.trace` 调 `client.setTrace`；
 *   - 启动失败 / 进程崩溃时**降级**，只提示一次，并按 1s / 2s / 4s 最多重启 3 次。
 *
 * 这里不实现任何补全规则、诊断规则或语义分类规则，也不加工服务端返回的数据。
 */

import * as vscode from 'vscode';
import {
  CloseAction,
  ErrorAction,
  LanguageClient,
  State,
  Trace,
  TransportKind,
  type ExecutableOptions,
  type LanguageClientOptions,
  type ServerOptions,
} from 'vscode-languageclient/node';

/**
 * 把库自身的通知压成日志。
 *
 * vscode-languageclient 在启动失败 / 连接出错时会用 force 级通知直接弹
 * `showErrorMessage`（绕过 `revealOutputChannelOn`），多次重启就会刷屏。
 * 阶段二的降级提示只允许由本模块发一次，所以这里把 error / warn / info
 * 重定向到输出通道，细节仍然可查。
 */
class QuietLanguageClient extends LanguageClient {
  public override error(message: string, data?: unknown, showNotification?: boolean | 'force'): void {
    this.appendLog('Error', message, data, showNotification);
  }

  public override warn(message: string, data?: unknown, showNotification?: boolean): void {
    this.appendLog('Warn', message, data, showNotification);
  }

  public override info(message: string, data?: unknown, showNotification?: boolean): void {
    this.appendLog('Info', message, data, showNotification);
  }

  private appendLog(
    level: string,
    message: string,
    data: unknown,
    showNotification: boolean | 'force' | undefined,
  ): void {
    this.outputChannel.appendLine(`[${level} - ${new Date().toLocaleTimeString()}] ${message}`);
    if (data !== undefined && data !== null) {
      const detail = data instanceof Error ? data.stack ?? data.message : String(data);
      this.outputChannel.appendLine(detail);
    }
    if (showNotification === 'force') {
      // force 只用来标记「本来会弹窗」，这里刻意不弹。
      return;
    }
  }
}

/** 语言 id，与 package.json 的 contributes.languages 一致。 */
export const LANGUAGE_ID = 'henosis';

export const SETTING_EXECUTABLE = 'henosis.executable';
export const SETTING_FORMAT_REINDENT = 'henosis.format.reindent';
export const SETTING_LSP_ENABLED = 'henosis.lsp.enabled';
export const SETTING_LSP_TRACE = 'henosis.lsp.trace';

export const OUTPUT_CHANNEL_NAME = 'Henosis Language Server';

export type LspTraceLevel = 'off' | 'messages' | 'verbose';

/** 启动语言服务器所需的参数。 */
export interface LspLaunchOptions {
  /** 已解析的可执行文件绝对路径，或 PATH 上的命令名。 */
  readonly executable: string;
  /** 工作区根目录；没有工作区时省略，子进程继承 VS Code 的 cwd。 */
  readonly workspaceRoot?: string;
  /**
   * `henosis.format.reindent`：通过 `initializationOptions.format.reindent`
   * 告诉服务端 `textDocument/formatting` 是否先做完整重排版。
   */
  readonly reindent: boolean;
}

/** 最多重启次数（不含首次启动）。间隔按 1s / 2s / 4s 递增。 */
const MAX_RESTARTS = 3;
const RESTART_DELAYS_MS: readonly number[] = [1_000, 2_000, 4_000];
const RESTART_DELAY_FALLBACK_MS = 4_000;

/**
 * 语言服务器生命周期管理。
 *
 * 每次尝试都用**新的** `LanguageClient` 实例：失败后的客户端不能再当正常连接用，
 * 重建比原地复用状态更可预测，也不会把半初始化的 provider 留在编辑器里。
 */
export class HenosisLanguageClient implements vscode.Disposable {
  private readonly output: vscode.OutputChannel;
  private readonly availabilityEmitter = new vscode.EventEmitter<boolean>();

  /** 语言服务器是否可用（initialize 成功且进程仍活着）。 */
  public readonly onDidChangeAvailability = this.availabilityEmitter.event;

  private launchOptions: LspLaunchOptions | undefined;
  private client: LanguageClient | undefined;
  /** 当前实例的状态订阅，销毁实例时一并释放。 */
  private clientSubscription: vscode.Disposable | undefined;
  private available = false;
  private enabled = true;
  private disposed = false;
  private restartTimer: NodeJS.Timeout | undefined;
  private restartCount = 0;
  private attempt = 0;
  private downHandledForAttempt = -1;
  private degradedNotified = false;
  private traceLevel: LspTraceLevel;

  public constructor(output: vscode.OutputChannel, traceLevel: LspTraceLevel) {
    this.output = output;
    this.traceLevel = traceLevel;
  }

  /** 语言服务器当前是否可用；不可用时调用方应走「仅语法高亮 + CLI 格式化」。 */
  public isAvailable(): boolean {
    return this.available;
  }

  /** 激活时调用一次；重置重启预算，然后尝试启动（不阻塞激活）。 */
  public async start(options: LspLaunchOptions): Promise<void> {
    this.launchOptions = options;
    this.enabled = true;
    this.restartCount = 0;
    this.backoffReset();
    await this.startAttempt();
  }

  /** `henosis.lsp.enabled` 为 false 时停掉客户端，完全回到阶段一行为。 */
  public async setEnabled(enabled: boolean): Promise<void> {
    this.enabled = enabled;
    if (!enabled) {
      this.log('henosis.lsp.enabled = false，停止语言服务器，仅保留语法高亮 + CLI 格式化。');
      await this.stopClient();
      return;
    }
    if (this.client === undefined && !this.disposed) {
      this.restartCount = 0;
      this.backoffReset();
      await this.startAttempt();
    }
  }

  /** 应用 `henosis.lsp.trace`：off / messages / verbose → client.setTrace。 */
  public async applyTrace(level: LspTraceLevel): Promise<void> {
    if (this.traceLevel === level) {
      return;
    }
    this.traceLevel = level;
    const client = this.client;
    if (client === undefined || !this.available) {
      return;
    }
    await this.syncTrace(client);
    this.log(`trace 已切换为 ${level}。`);
  }

  /** 展开输出通道（用于「查看日志」按钮和诊断问题）。 */
  public showOutput(): void {
    this.output.show(true);
  }

  /** 停掉语言服务器但保留本对象（可再次 start）。 */
  public async stop(): Promise<void> {
    this.backoffReset();
    await this.stopClient();
  }

  /** 扩展卸载时调用：停进程并释放事件。 */
  public async shutdown(): Promise<void> {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    this.enabled = false;
    await this.stopClient();
    this.availabilityEmitter.dispose();
  }

  public dispose(): void {
    void this.shutdown();
  }

  private async startAttempt(): Promise<void> {
    const options = this.launchOptions;
    if (options === undefined || this.disposed || !this.enabled) {
      return;
    }

    const attempt = ++this.attempt;
    const previous = this.client;
    this.client = undefined;
    if (previous !== undefined) {
      await this.disposeClient(previous);
    }

    const client = this.createClient(options);
    this.client = client;
    const describeAttempt =
      this.restartCount === 0 ? '首次启动' : `第 ${this.restartCount} / ${MAX_RESTARTS} 次重启`;
    this.log(`${describeAttempt}：${options.executable} lsp --stdio（cwd = ${options.workspaceRoot ?? '继承'}）`);

    const subscription = client.onDidChangeState((event) => {
      if (this.disposed || this.attempt !== attempt) {
        return;
      }
      // 主动 stop 时 attempt 已经 +1，handleDown 会直接返回，不会误触发重启。
      if (event.newState === State.Stopped) {
        this.handleDown(attempt, '语言服务器进程已停止');
      }
    });

    this.clientSubscription = subscription;

    try {
      await client.start();
    } catch (error) {
      subscription.dispose();
      this.clientSubscription = undefined;
      if (this.attempt !== attempt || this.disposed) {
        return;
      }
      this.log(`启动失败：${errorMessage(error)}`);
      this.handleDown(attempt, '语言服务器进程启动失败');
      return;
    }

    if (this.attempt !== attempt || this.disposed) {
      subscription.dispose();
      this.clientSubscription = undefined;
      return;
    }
    this.client = client;
    this.setAvailable(true);
    this.log('语言服务器已就绪。');
    await this.syncTrace(client);
  }

  private createClient(options: LspLaunchOptions): LanguageClient {
    // vscode-languageclient 会在 transport 为 stdio 时自动追加 `--stdio`，
    // 因此 args 只给子命令 `lsp`，最终命令是 `<exe> lsp --stdio`。
    // windowsHide 不在 ExecutableOptions 的类型里，但会被原样传给 cp.spawn，
    // 用于避免在 Windows 上弹出控制台窗口。
    const spawnOptions: ExecutableOptions & { windowsHide?: boolean } = { windowsHide: true };
    if (options.workspaceRoot !== undefined) {
      spawnOptions.cwd = options.workspaceRoot;
    }
    const executable = {
      command: options.executable,
      args: ['lsp'],
      transport: TransportKind.stdio,
      options: spawnOptions,
    };
    const serverOptions: ServerOptions = { run: executable, debug: executable };
    const clientOptions: LanguageClientOptions = {
      // 只接管 .henosis：主选择器是语言 id，另外补一个按扩展名的兜底。
      documentSelector: [{ language: LANGUAGE_ID }, { scheme: 'file', pattern: '**/*.henosis' }],
      diagnosticCollectionName: 'henosis',
      outputChannel: this.output,
      traceOutputChannel: this.output,
      // 格式化是否重排版由服务端决定（与 CLI `format --stdin --reindent` 同一套规则）：
      // 客户端只把自己的设置原样告诉服务端，不参与任何格式化计算。
      initializationOptions: { format: { reindent: options.reindent } },
      // 不注册任何 completion / hover / 语义高亮的 middleware：
      // 服务端返回的 detail / documentation / kind 必须原样透传，客户端不加工，
      // 也不自行追加 triggerCharacters（服务端没声明 resolveProvider 就不开补全 resolve）。
      // 重启由本类负责（固定 1s / 2s / 4s，最多 3 次）；这里禁止库自己重启，
      // 也禁止库再弹一次错误通知（降级提示只由 notifyDegraded 发一次）。
      errorHandler: {
        error: () => ({ action: ErrorAction.Continue }),
        closed: () => ({ action: CloseAction.DoNotRestart, handled: true }),
      },
    };
    return new QuietLanguageClient('henosis', OUTPUT_CHANNEL_NAME, serverOptions, clientOptions);
  }

  private handleDown(attempt: number, reason: string): void {
    if (this.disposed || !this.enabled) {
      return;
    }
    if (this.downHandledForAttempt === attempt) {
      return;
    }
    this.downHandledForAttempt = attempt;
    // 使 in-flight 的 startAttempt 与旧实例的状态回调全部过期。
    this.attempt += 1;
    this.setAvailable(false);
    this.notifyDegraded(reason);
    // 立刻销毁旧实例：它的 provider 注册（补全 / 诊断 / 格式化）必须先下线，
    // 否则降级期间编辑器会继续调用一个已经死掉的连接。
    const client = this.client;
    this.client = undefined;
    if (client !== undefined) {
      void this.disposeClient(client);
    }
    this.scheduleRestart();
  }

  private scheduleRestart(): void {
    if (this.disposed || !this.enabled || this.restartTimer !== undefined) {
      return;
    }
    if (this.restartCount >= MAX_RESTARTS) {
      this.log(
        `已达到最大重启次数（${MAX_RESTARTS}），保持降级状态。修正 ${SETTING_EXECUTABLE} 或重载窗口后可重试。`,
      );
      return;
    }
    const delay = RESTART_DELAYS_MS[this.restartCount] ?? RESTART_DELAY_FALLBACK_MS;
    this.restartCount += 1;
    this.log(`${delay} ms 后重启语言服务器（第 ${this.restartCount} / ${MAX_RESTARTS} 次）。`);
    this.restartTimer = setTimeout(() => {
      this.restartTimer = undefined;
      void this.startAttempt();
    }, delay);
  }

  private backoffReset(): void {
    if (this.restartTimer !== undefined) {
      clearTimeout(this.restartTimer);
      this.restartTimer = undefined;
    }
    this.downHandledForAttempt = -1;
  }

  private async stopClient(): Promise<void> {
    this.backoffReset();
    // 让仍在飞行的 startAttempt 变成过期调用。
    this.attempt += 1;
    const client = this.client;
    this.client = undefined;
    this.setAvailable(false);
    if (client !== undefined) {
      await this.disposeClient(client);
    }
  }

  private async disposeClient(client: LanguageClient): Promise<void> {
    const subscription = this.clientSubscription;
    this.clientSubscription = undefined;
    subscription?.dispose();
    try {
      await client.dispose(1_000);
    } catch (error) {
      // 客户端可能停在 startFailed / 未启动状态，此时 dispose 会抛；
      // 这不影响后续重建，记录后忽略。
      this.log(`关闭旧的客户端实例时出错（已忽略）：${errorMessage(error)}`);
    }
  }

  private async syncTrace(client: LanguageClient): Promise<void> {
    try {
      await client.setTrace(toTrace(this.traceLevel));
    } catch (error) {
      this.log(`设置 trace 失败（已忽略）：${errorMessage(error)}`);
    }
  }

  private setAvailable(next: boolean): void {
    if (this.available === next) {
      return;
    }
    this.available = next;
    this.availabilityEmitter.fire(next);
  }

  /**
   * 降级提示：每次「故障 → 恢复」周期只弹一次，且不带任何服务器原始报错，
   * 避免反复崩溃时刷屏。详细原因在输出通道里。
   */
  private notifyDegraded(reason: string): void {
    if (this.degradedNotified) {
      return;
    }
    this.degradedNotified = true;
    this.log(`降级：${reason}。补全 / 诊断 / 语义高亮 / 服务端格式化暂不可用。`);
    const message =
      'Henosis 语言服务器不可用，已降级为「语法高亮 + CLI 格式化」：补全、诊断、语义高亮与服务端格式化暂时不可用。';
    void vscode.window.showErrorMessage(message, '打开设置', '查看日志').then((choice) => {
      if (choice === '打开设置') {
        void vscode.commands.executeCommand('workbench.action.openSettings', 'henosis');
      } else if (choice === '查看日志') {
        this.showOutput();
      }
    });
  }

  private log(line: string): void {
    this.output.appendLine(`[client] ${line}`);
  }
}

/** `henosis.lsp.trace` → LSP Trace 枚举。未知值按 off 处理。 */
export function toTrace(level: LspTraceLevel): Trace {
  switch (level) {
    case 'messages':
      return Trace.Messages;
    case 'verbose':
      return Trace.Verbose;
    default:
      return Trace.Off;
  }
}

/** 从配置读取 `henosis.lsp.trace`，非法值回落到 off。 */
export function readTraceSetting(): LspTraceLevel {
  const raw = vscode.workspace.getConfiguration('henosis').get<string>(SETTING_LSP_TRACE);
  return raw === 'messages' || raw === 'verbose' ? raw : 'off';
}

/** 从配置读取 `henosis.lsp.enabled`，默认 true。 */
export function readEnabledSetting(): boolean {
  return vscode.workspace.getConfiguration('henosis').get<boolean>(SETTING_LSP_ENABLED) !== false;
}


function errorMessage(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}

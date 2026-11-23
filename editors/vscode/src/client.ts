/**
 * Henosis 语言服务器客户端（阶段二）。
 *
 * 硬约束：语言知识（补全 / 诊断 / 语义分类 / 服务端格式化规则）只存在于
 * `henosis` 可执行文件里。本文件只负责接线：
 *
 *   - 用 `<henosis.executable> lsp --stdio` 启动语言服务器（cwd = 工作区根，没有则不传）；
 *   - 服务端 stderr 转进输出通道 `Henosis Language Server`（由 vscode-languageclient 完成），
 *     同时在本进程保留**最后 N 行**环形缓冲，进程退出时写进持久化日志；
 *   - 按 `henosis.lsp.trace` 调 `client.setTrace`；
 *   - 进程退出按**可恢复事件**处理：指数退避重连（1s / 2s / 4s / 8s / 16s，上限 30s，最多 10 次），
 *     期间只写日志与状态栏；连续失败达到上限且累计 ≥ 5 分钟才降级并提示一次；
 *     任意一次稳定存活 ≥ 60 秒即清零全部计数（策略见 `supervisor.ts`）。
 *
 * 这里不实现任何补全规则、诊断规则或语义分类规则，也不加工服务端返回的数据。
 */

import { spawn } from 'node:child_process';
import type { ChildProcess } from 'node:child_process';
import * as path from 'node:path';
import * as vscode from 'vscode';
import {
  CloseAction,
  ErrorAction,
  LanguageClient,
  State,
  Trace,
  type ChildProcessInfo,
  type ExecutableOptions,
  type LanguageClientOptions,
  type ServerOptions,
} from 'vscode-languageclient/node';
import {
  DEFAULT_LIMITS,
  LAUNCH_RESTART_DELAYS_MS,
  LineRingBuffer,
  MAX_LAUNCH_RESTARTS,
  RestartSupervisor,
  crashLogLines,
  resolveLimits,
  systemClock,
  type PreparedServer,
  type RetryLimits,
  type ServerExit,
  type SupervisorClock,
} from './supervisor';
import { prepareServerExecutable } from './serverCopy';
import {
  CAPABILITIES_COMMAND_ID,
  SUPPORTED_SERVER_API,
  describeExecutableSource,
  readServerApi,
  type CapabilitySnapshot,
} from './capabilities';
import type { ExecutableSource } from './toolchain';

/**
 * 把库自身的通知压成日志。
 *
 * vscode-languageclient 有三条**不经 `this.error()`** 的弹窗路径，只覆盖
 * error/warn/info 拦不住（实测每次崩溃都会冒出一条模态错误框）：
 *
 *   1. `doInitialize()` 失败 → 直接 `vscode.window.showErrorMessage(error.message)`；
 *   2. `connection.onNotification(ShowMessageNotification)` → 服务端 `window/showMessage`
 *      会被原样弹成通知；
 *   3. `initializationFailedHandler` 走 retry 分支时弹带 "Retry" 按钮的错误框。
 *
 * 因此这里在构造时**临时包住 `vscode.window.showErrorMessage`**，只屏蔽本客户端
 * 自己引发的那些（按调用方是否在我们这一层判断不了，于是改为「初始化/重连期间一律屏蔽」）。
 * 屏蔽掉的消息仍然写进输出通道与持久化日志，不会丢信息。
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

/**
 * 扩展自己的错误提示。
 *
 * 静音期间 `vscode.window.showErrorMessage` 被换成了吞消息的桩，**但用户的提示
 * 不能被自己吞掉**（降级提示就是一条），所以这里始终调用打补丁之前的真实实现。
 */
export function showOwnError(
  message: string,
  ...actions: string[]
): Thenable<string | undefined> {
  const target = realShowErrorMessage ?? vscode.window.showErrorMessage;
  return target(message, ...actions) as Thenable<string | undefined>;
}

/**
 * 初始化/重连期间屏蔽库自己的错误弹窗。
 *
 * 库在 `doInitialize()` 失败、服务端 `window/showMessage`、以及 retry 分支里会
 * 直接调 `vscode.window.showErrorMessage`，绕过我们覆盖的 `error()`。
 * 重连期这些消息属于噪声（服务端正在反复崩溃，我们已经在状态栏提示了），
 * 弹出来只会刷屏，所以在这段时间内把 showErrorMessage 转发到日志。
 *
 * 用引用计数：并发的启动尝试不会互相把屏蔽提前解除。
 */
let popupSuppression = 0;
/** 第一次打补丁前的真实实现；扩展自己的提示必须走它，否则会被自己的补丁吞掉。 */
let realShowErrorMessage: typeof vscode.window.showErrorMessage | undefined;

function suppressLibraryPopups(log: (text: string) => void): { dispose(): void } {
  if (popupSuppression === 0) {
    realShowErrorMessage ??= vscode.window.showErrorMessage;
    const original = realShowErrorMessage;
    vscode.window.showErrorMessage = ((message: string, ...rest: unknown[]) => {
      log(`[库] 已屏蔽错误弹窗：${String(message)}`);
      void rest;
      return Promise.resolve(undefined);
    }) as typeof vscode.window.showErrorMessage;
    void original;
  }
  popupSuppression += 1;
  let released = false;
  return {
    dispose(): void {
      if (released) {
        return;
      }
      released = true;
      popupSuppression -= 1;
      if (popupSuppression === 0 && realShowErrorMessage !== undefined) {
        vscode.window.showErrorMessage = realShowErrorMessage;
      }
    },
  };
}

/** 手动重启命令 id（package.json contributes.commands 与 extension.ts 共用）。 */
export const RESTART_COMMAND_ID = 'henosis.restartLanguageServer';

/** 就绪瞬间显示的状态项停留时长（毫秒）：看完就收起，不做常驻占位。 */
export const READY_FLASH_MS = 2_000;

/**
 * 状态栏 tooltip：当前可执行文件的**来源**与命中的 `henosis.toml`。
 *
 * 「跑的是哪一个 henosis」是这套绑定层最容易误判的问题（env / toml / setting / path
 * 四层优先级，加副本启动），所以把来源直接写进 tooltip，不用先开日志才知道。
 * 纯字符串（不用 MarkdownString）：状态项在降级/重连期也要能显示，少一层依赖少一处失败。
 */
export function describeStatusTooltip(options?: LspLaunchOptions): string {
  const executable = options?.executable ?? '';
  const source = options?.executableSource ?? 'default';
  const lines = [
    'Henosis 语言服务器',
    '可执行文件：' + (executable === '' ? '(未解析)' : executable),
    '来源：' + source + '（' + describeExecutableSource(source) + '）',
  ];
  if (options?.tomlPath !== undefined && options.tomlPath !== '') {
    lines.push('henosis.toml：' + options.tomlPath);
  }
  if (options?.executableRaw !== undefined && options.executableRaw !== '' && options.executableRaw !== executable) {
    lines.push('原始值：' + options.executableRaw);
  }
  lines.push('点击：重连 / 查看服务端能力');
  return lines.join('\n');
}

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
  /** 扩展存储目录（`context.globalStorageUri`）；副本落在 `<storage>/server/` 下。 */
  readonly storageDir?: string;
  /** 关掉「从副本启动」；默认开启。 */
  readonly copyServer?: boolean;
  /** 可执行文件的命中来源（env / toml / setting / path / default），写日志与能力文档用。 */
  readonly executableSource?: ExecutableSource;
  /** 命中来源的原始值（设置值 / 环境变量值 / toml 值）。 */
  readonly executableRaw?: string;
  /** 命中的 `henosis.toml`；状态栏 tooltip 里要写出「这个可执行文件是哪份清单定的」。 */
  readonly tomlPath?: string;
}

export interface LanguageClientDeps {
  /** 时钟：离线校验注入假计时器。 */
  readonly clock?: SupervisorClock;
  /** 退避 / 上限覆盖值（离线校验用，生产用默认值）。 */
  readonly limits?: Partial<RetryLimits>;
  /** 替换「准备可执行文件」的钩子（离线校验用）。 */
  readonly prepare?: (options: LspLaunchOptions) => PreparedServer;
}

/**
 * 语言服务器生命周期管理。
 *
 * 每次尝试都用**新的** `LanguageClient` 实例：失败后的客户端不能再当正常连接用，
 * 重建比原地复用状态更可预测，也不会把半初始化的 provider 留在编辑器里。
 */
export class HenosisLanguageClient implements vscode.Disposable {
  private readonly output: vscode.OutputChannel;
  private readonly availabilityEmitter = new vscode.EventEmitter<boolean>();
  private readonly clock: SupervisorClock;
  private readonly limits: RetryLimits;
  private readonly prepareHook: ((options: LspLaunchOptions) => PreparedServer) | undefined;
  private readonly supervisor: RestartSupervisor;

  /** 语言服务器是否可用（initialize 成功且进程仍活着）。 */
  public readonly onDidChangeAvailability = this.availabilityEmitter.event;

  private launchOptions: LspLaunchOptions | undefined;
  private client: LanguageClient | undefined;
  /** 当前实例的状态订阅，销毁实例时一并释放。 */
  private clientSubscription: vscode.Disposable | undefined;
  private available = false;
  private enabled = true;
  private disposed = false;
  private restartTimer: unknown;
  private launchRestarts = 0;


  private attempt = 0;
  private downHandledForAttempt = -1;
  private degradedNotified = false;
  private traceLevel: LspTraceLevel;

  /** 累计启动次数（每次真的 spawn 都算）；能力文档的「启动次数 / 重启次数」用它。 */
  private startCount = 0;
  /** 最近一次启动的时间戳。 */
  private lastStartAt: number | undefined;
  /** 是否已放弃自动重连（降级）。与 degradeNotified 不同：恢复后会被清回 false。 */
  private degraded = false;
  /**
   * 本故障周期内是否已经就「服务端 API 高于扩展上限」提示过。
   * 周期边界 = 手动重启 / 稳定存活到阈值（与重连预算同一个周期）。
   */
  private apiWarningShown = false;

  /** 当前尝试：启动时间、是否到过就绪、spawn 错误。 */
  private attemptStartedAt = 0;
  private spawnError: string | undefined;
  /** 服务端 stderr 环形缓冲（每次尝试一份）。 */
  private ring = new LineRingBuffer(DEFAULT_LIMITS.stderrRingLines);
  /** 最后一次进程退出 / spawn 失败，降级文案要用退出码。 */
  private lastExit: ServerExit | undefined;
  /** 每次 spawn 的准备结果（副本路径），供启动日志用。 */
  private lastPrepared: PreparedServer | undefined;

  /** 可执行文件变化 → 自动重启（见 watchServerExecutable）。 */
  private executableWatcher: vscode.Disposable | undefined;
  private statusItem: vscode.StatusBarItem | undefined;
  /** 「刚刚就绪」那 2 秒的定时器：到点自动收起，就绪不是常驻状态。 */
  private readyFlashTimer: unknown;
  /** 状态项当前显示的是否就是「刚刚就绪」。 */
  private readyFlashVisible = false;
  /** 当前子进程（主动停止时用来区分「预期退出」与「崩溃」）。 */
  private currentChild: ChildProcess | undefined;
  /** 主动停止的那个子进程：它的 exit 是预期行为，不写崩溃日志。 */
  private expectedStopChild: ChildProcess | undefined;
  /** 本周期内是否发生过故障：决定恢复时要不要提示「已重新连接」。 */
  private sawFault = false;

  public constructor(
    output: vscode.OutputChannel,
    traceLevel: LspTraceLevel,
    deps: LanguageClientDeps = {},
  ) {
    this.output = output;
    this.traceLevel = traceLevel;
    this.clock = deps.clock ?? systemClock;
    this.limits = resolveLimits(deps.limits);
    this.prepareHook = deps.prepare;
    this.supervisor = new RestartSupervisor(this.clock, this.limits, () => this.handleStable());
  }

  /** 语言服务器当前是否可用；不可用时调用方应走「仅语法高亮 + CLI 格式化」。 */
  public isAvailable(): boolean {
    return this.available;
  }

  /**
   * 当前语言服务器**正在跑**的可执行文件（未启动 / 已降级为空串）。
   * 供「跟随活动项目」判断「新旧可执行文件是否同一个」。
   */
  public currentExecutable(): string {
    return this.launchOptions?.executable ?? '';
  }

  /**
   * 当前服务端状态的快照，供命令 `Henosis: Server Capabilities` 渲染。
   *
   * 只读、不触发任何请求：`initializeResult` 直接取 `LanguageClient` 缓存下来的那一份
   * （库在 initialize 成功后保存，重连时会换成新实例的）。未就绪时它是 undefined，
   * 调用方据此输出「语言服务器未就绪」，而不是报错。
   */
  public getServerSnapshot(logPath: string, notReadyReason?: string): CapabilitySnapshot {
    const client = this.client;
    const ready = this.available && client?.initializeResult !== undefined;
    const options = this.launchOptions;
    return {
      initializeResult: ready ? client?.initializeResult : undefined,
      available: this.available,
      degraded: this.degraded,
      starts: this.startCount,
      startedAt: this.lastStartAt,
      prepared: this.lastPrepared,
      executable: options?.executable ?? '',
      executableSource: options?.executableSource ?? 'setting',
      logPath,
      notReadyReason,
    };
  }

  /** 激活时调用一次；重置重启预算，然后尝试启动（不阻塞激活）。 */
  public async start(options: LspLaunchOptions): Promise<void> {
    this.launchOptions = options;
    this.enabled = true;
    this.watchServerExecutable(options.executable);
    this.launchRestarts = 0;
    this.degradedNotified = false;
    this.apiWarningShown = false;
    this.supervisor.onManualRestart();
    this.backoffReset();
    await this.startAttempt();
  }

  /**
   * 用户手动重试（命令 `Henosis: Restart Language Server`）：
   * 立刻清零退避与失败计数、销毁旧实例并重新拉起，**不弹错误、不需要重载窗口**。
   * 传入 `options` 时按新的设置重新解析可执行文件（用户改完配置直接重试）。
   */
  public async restartNow(options?: LspLaunchOptions): Promise<void> {
    if (this.disposed) {
      return;
    }
    if (!this.enabled) {
      this.log('语言服务器已被 henosis.lsp.enabled = false 关闭，忽略手动重启。');
      void vscode.window.setStatusBarMessage('Henosis：语言服务器已在设置中关闭', 3_000);
      return;
    }
    if (this.launchOptions === undefined) {
      this.log('尚未激活，忽略手动重启。');
      return;
    }
    if (options !== undefined) {
      this.launchOptions = options;
    }
    this.log('收到手动重启请求：清零重连预算并立即重连。');
    this.launchRestarts = 0;
    this.degradedNotified = false;
    this.apiWarningShown = false;
    this.supervisor.onManualRestart();
    this.backoffReset();
    this.hideReconnecting();
    this.attempt += 1;
    const previous = this.client;
    this.client = undefined;
    if (previous !== undefined) {
      await this.disposeClient(previous, this.attempt);
    }
    await this.startAttempt();
  }

  /** `henosis.lsp.enabled` 为 false 时停掉客户端，完全回到阶段一行为。 */
  public async setEnabled(enabled: boolean): Promise<void> {
    this.enabled = enabled;
    if (!enabled) {
      this.log('henosis.lsp.enabled = false，停止语言服务器，仅保留语法高亮 + CLI 格式化。');
      this.hideReconnecting();
      await this.stopClient();
      return;
    }
    if (this.client === undefined && !this.disposed) {
      this.launchRestarts = 0;
      this.supervisor.onManualRestart();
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
    this.unwatchServerExecutable();
    this.hideReconnecting();
    this.cancelReadyFlash();
    this.statusItem?.dispose();
    this.statusItem = undefined;
    this.supervisor.dispose();
    await this.stopClient();
    this.availabilityEmitter.dispose();
  }

  public dispose(): void {
    void this.shutdown();
  }

  /**
   * 监视可执行文件：这个仓库会反复重建 `henosis.exe`，而扩展只在启动时读一次。
   * 不监视的话，用户改完语言仓库的代码后必须手动「重启语言服务器」才能看到新行为，
   * 而这极易被误判成扩展的 bug。
   *
   * 只在文件真的变了（mtime+size）时才重启，避免构建中途的瞬时写入触发多次。
   */
  private watchServerExecutable(executablePath: string): void {
    this.unwatchServerExecutable();
    if (executablePath.trim() === '' || !path.isAbsolute(executablePath)) {
      // PATH 上的命令名无法定位文件，跳过监视（用户可手动重启）。
      return;
    }
    const watcher = vscode.workspace.createFileSystemWatcher(
      new vscode.RelativePattern(path.dirname(executablePath), path.basename(executablePath)),
    );
    const onChanged = (): void => {
      this.log(`检测到服务端可执行文件变化：${executablePath}，准备重启语言服务器。`);
      void this.restartForNewBinary();
    };
    this.executableWatcher = vscode.Disposable.from(
      watcher,
      watcher.onDidChange(onChanged),
      watcher.onDidCreate(onChanged),
    );
  }

  private unwatchServerExecutable(): void {
    this.executableWatcher?.dispose();
    this.executableWatcher = undefined;
  }

  /** 换二进制后重启：先彻底停掉旧进程（它锁着旧文件），再按新指纹复制并启动。 */
  private async restartForNewBinary(): Promise<void> {
    if (this.disposed || !this.enabled) {
      return;
    }
    // 二进制被换掉的这一刻，旧进程本身可能已被外部结束；重置计数避免误降级。
    this.supervisor.onManualRestart();
    this.cancelReadyFlash();
    const item = this.ensureStatusItem();
    item.text = '$(sync~spin) Henosis: 已检测到新的 henosis，正在重启…';
    item.command = RESTART_COMMAND_ID;
    item.tooltip = describeStatusTooltip(this.launchOptions);
    item.show();
    await this.stopClient();
    this.lastPrepared = undefined;
    await this.startAttempt();
    this.hideReconnecting();
  }

  private async startAttempt(): Promise<void> {
    const options = this.launchOptions;
    if (options === undefined || this.disposed || !this.enabled) {
      return;
    }

    const attempt = ++this.attempt;
    this.attemptStartedAt = this.clock.now();
    this.spawnError = undefined;
    this.ring = new LineRingBuffer(this.limits.stderrRingLines);

    const previous = this.client;
    this.client = undefined;
    if (previous !== undefined) {
      await this.disposeClient(previous, this.attempt);
    }

    const client = this.createClient(options);
    this.client = client;
    const describeAttempt =
      this.supervisor.failureCount > 0
        ? `第 ${this.supervisor.failureCount} 次重连后的启动`
        : this.launchRestarts === 0
          ? '首次启动'
          : `第 ${this.launchRestarts} / ${MAX_LAUNCH_RESTARTS} 次重启`;
    const rawNote =
      options.executableRaw !== undefined &&
      options.executableRaw !== '' &&
      options.executableRaw !== options.executable
        ? `（原值 ${options.executableRaw}）`
        : '';
    this.log(
      `${describeAttempt}：${options.executable} lsp --stdio（cwd = ${options.workspaceRoot ?? '继承'}）` +
        `，可执行文件来源 ${options.executableSource ?? 'setting'}${rawNote}` +
        `，启动时间 ${new Date(this.attemptStartedAt).toISOString()}`,
    );
    const prepared = this.lastPrepared;
    if (prepared !== undefined && prepared.spawnPath !== prepared.source) {
      this.log(`实际 spawn 副本：${prepared.spawnPath}（源 ${prepared.source}）`);
    }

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

    // 库自己的弹窗一律压进日志：进程退出是可恢复事件（隔壁会话重建 exe 会杀进程），
    // 每次都弹模态框只会刷屏。用户该看到的提示由本模块通过 showOwnError 发出，
    // 那条路径不受这里的影响。
    const popupGuard = suppressLibraryPopups((text) => this.log(text));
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
    } finally {
      popupGuard.dispose();
    }

    if (this.attempt !== attempt || this.disposed) {
      subscription.dispose();
      this.clientSubscription = undefined;
      return;
    }
    this.client = client;
    this.degraded = false;
    this.setAvailable(true);
    // 就绪瞬间显示 2 秒状态项（点击 → 能力文档），随后自动收起：
    // 就绪不是异常状态，不该常驻占位。
    this.flashReady();
    // 就绪即开始计「稳定存活」：存活到阈值（默认 60s）后清零重连预算。
    this.supervisor.onReady();
    this.log(`语言服务器已就绪（启动 ${new Date(this.attemptStartedAt).toISOString()}）。`);
    // 服务端能力变化要可感知：API 版本门禁（只警告、不阻断）。
    this.enforceServerApi(client);
    await this.syncTrace(client);
  }

  private createClient(options: LspLaunchOptions): LanguageClient {
    const spawnOptions: ExecutableOptions & { windowsHide?: boolean } = { windowsHide: true };
    if (options.workspaceRoot !== undefined) {
      spawnOptions.cwd = options.workspaceRoot;
    }
    // 自己 spawn（而不是让库按 Executable 描述去 spawn）：只有这样才拿得到
    // `exit` 事件（退出码 / signal）与 stderr 的原始 chunk，才能写「末 N 行」。
    // 返回值仍是 ChildProcessInfo，库照常接管 stdin / stdout 做 JSON-RPC，
    // 并自行把 stderr 转进输出通道。
    // 直接给函数形式：库在函数分支里同样会把 stderr 转进输出通道，且拿得到我们
    // 返回的 ChildProcessInfo（detached=false），不会走库自己的 spawn。
    const serverOptions: ServerOptions = (): Promise<ChildProcessInfo> => this.spawnServer(options, spawnOptions);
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
      // 重连由本类负责（退避见 supervisor.ts）；这里禁止库自己重启，
      // 也禁止库再弹一次错误通知（降级提示只由 notifyDegraded 发一次）。
      errorHandler: {
        error: () => ({ action: ErrorAction.Continue }),
        closed: () => ({ action: CloseAction.DoNotRestart, handled: true }),
      },
    };
    return new QuietLanguageClient('henosis', OUTPUT_CHANNEL_NAME, serverOptions, clientOptions);
  }

  /** spawn 服务端（优先副本），并把 stderr 收进环形缓冲、把退出事件落盘。 */
  private async spawnServer(
    options: LspLaunchOptions,
    spawnOptions: ExecutableOptions & { windowsHide?: boolean },
  ): Promise<ChildProcessInfo> {
    const prepared = this.prepareServer(options);
    this.lastPrepared = prepared;
    const startedAt = this.clock.now();
    this.startCount += 1;
    this.lastStartAt = startedAt;
    const child: ChildProcess = spawn(prepared.spawnPath, ['lsp', '--stdio'], spawnOptions);
    this.currentChild = child;
    const ring = this.ring;

    if (child.pid === undefined) {
      // spawn 失败（ENOENT / EACCES …）：库拿到没有 stdio 的进程只会再报一次
      // 「Process created without stdio streams」，这里先把真实原因记下来再抛出。
      const failure = await new Promise<Error>((resolve) => child.once('error', resolve));
      const reason = failure.name + ': ' + failure.message;
      this.spawnError = reason;
      this.log('服务端 spawn 失败：' + reason);
      this.ring.push(reason);
      this.lastExit = { code: null, signal: null, startedAt, endedAt: this.clock.now() };
      throw new Error('启动 ' + prepared.spawnPath + ' 失败：' + reason);
    }

    child.stderr?.on('data', (chunk: Buffer | string) => {
      ring.push(typeof chunk === 'string' ? chunk : chunk.toString('utf8'));
    });

    child.on('exit', (code, signal) => {
      const endedAt = this.clock.now();
      const exit: ServerExit = { code, signal: signal ?? null, startedAt, endedAt };
      this.lastExit = exit;
      this.recordExit(exit, ring, child);
    });

    child.on('error', (error: Error) => {
      this.spawnError = `${error.name}: ${error.message}`;
      this.log(`服务端 spawn 出错：${this.spawnError}`);
      // ENOENT 一类错误不会触发 exit，这里补一条「退出」记录，降级文案才有东西可写。
      if (this.lastExit === undefined || this.lastExit.startedAt !== startedAt) {
        this.lastExit = { code: null, signal: null, startedAt, endedAt: this.clock.now() };
      }
    });

    return { process: child, detached: false };
  }

  /** 复制副本再 spawn；复制失败一律回退源路径（复制失败不能变成起不来）。 */
  private prepareServer(options: LspLaunchOptions): PreparedServer {
    if (this.prepareHook !== undefined) {
      return this.prepareHook(options);
    }
    const prepared = prepareServerExecutable({
      executable: options.executable,
      storageDir: options.storageDir,
      disabled: options.copyServer === false,
    });
    if (prepared.copied) {
      const built =
        prepared.sourceMtimeMs === undefined
          ? '未知'
          : new Date(prepared.sourceMtimeMs).toLocaleString() + `，${prepared.sourceSize} 字节`;
      this.log(`已准备服务端副本：${prepared.spawnPath}（源构建时间 ${built}）`);
    } else {
      const reason = prepared.reason ?? 'unknown';
      this.log(`未使用副本（${reason}），直接 spawn：${prepared.spawnPath}`);
      if (reason.startsWith('copy-failed') || reason === 'not-found' || reason === 'no-storage') {
        // 回退到源路径时，源文件会被这个进程锁住直到退出；明确记一笔，
        // 这样「构建失败 / 进程被杀」时能一眼看到根因。
        this.log('警告：当前直接运行源可执行文件，源文件在服务端存活期间会被锁定。');
      }
    }
    return prepared;
  }

  /**
   * 进程退出：把退出码 / signal / 存活时长 / stderr 末 N 行写进持久化日志。
   * 主动 stop（重载窗口 / 手动重启）不写「服务端退出」块，避免噪声。
   */
  private recordExit(exit: ServerExit, ring: LineRingBuffer, child: ChildProcess): void {
    if (this.expectedStopChild === child) {
      return;
    }
    ring.flush();
    for (const line of crashLogLines(exit, ring.lines(), ring.limit)) {
      this.log(line);
    }
  }

  private handleDown(attempt: number, reason: string): void {
    if (this.disposed || !this.enabled) {
      return;
    }
    if (this.downHandledForAttempt === attempt) {
      return;
    }
    this.downHandledForAttempt = attempt;
    this.sawFault = true;
    // 使 in-flight 的 startAttempt 与旧实例的状态回调全部过期。
    this.attempt += 1;
    this.setAvailable(false);
    this.hideReconnecting();
    // 立刻销毁旧实例：它的 provider 注册（补全 / 诊断 / 格式化）必须先下线，
    // 否则降级期间编辑器会继续调用一个已经死掉的连接。
    const client = this.client;
    this.client = undefined;
    if (client !== undefined) {
      // 注意：这里不再传 fromAttempt，attempt 已 +1，不会被当成主动 stop。
      void this.disposeClient(client);
    }

    const lifetimeMs = this.clock.now() - this.attemptStartedAt;
    // 进程起来了（spawn 成功）之后才退出 → 可恢复事件，按幂等重试处理，**不弹窗**。
    // 只有压根没起来（ENOENT / 权限 / 库创建连接失败）才算启动失败，沿用旧预算。
    if (this.spawnError === undefined) {
      this.handleCrash(reason, lifetimeMs);
      return;
    }
    this.notifyDegraded(reason);
    this.scheduleLaunchRestart();
  }

  /** 崩溃 = 可恢复事件：退避重连，不弹窗；只有连续失败到上限才降级。 */
  private handleCrash(reason: string, lifetimeMs: number): void {
    const decision = this.supervisor.onCrash();
    if (decision.kind === 'give-up') {
      this.notifyDegraded(
        `${reason}，自动重连已放弃（连续 ${decision.attempts} 次失败，累计 ${Math.round(decision.elapsedMs / 1000)} 秒）`,
      );
      return;
    }
    this.log(
      `第 ${decision.attempt} / ${decision.maxAttempts} 次重连：${decision.delayMs} ms 后重试` +
        `（本次运行存活 ${(lifetimeMs / 1000).toFixed(1)}s，累计 ${Math.round(decision.elapsedMs / 1000)}s 未恢复）` +
        (decision.overBudget
          ? `；已用尽 ${decision.maxAttempts} 次快速重连，继续按上限重试，累计满 ${Math.round(this.limits.giveUpAfterMs / 1000)}s 才降级。`
          : '。'),
    );
    this.showReconnecting(decision.attempt, decision.maxAttempts);
    this.schedule(decision.delayMs);
  }

  /** 启动失败：沿用旧预算（1s / 2s / 4s，最多 3 次），然后保持降级。 */
  private scheduleLaunchRestart(): void {
    if (this.disposed || !this.enabled || this.restartTimer !== undefined) {
      return;
    }
    if (this.launchRestarts >= MAX_LAUNCH_RESTARTS) {
      this.log(
        `已达到最大启动重试次数（${MAX_LAUNCH_RESTARTS}），保持降级状态。修正 ` +
          SETTING_EXECUTABLE +
          ` 或执行「Henosis: Restart Language Server」可重试。`,
      );
      return;
    }
    const delay =
      LAUNCH_RESTART_DELAYS_MS[this.launchRestarts] ??
      LAUNCH_RESTART_DELAYS_MS[LAUNCH_RESTART_DELAYS_MS.length - 1];
    this.launchRestarts += 1;
    this.log(`${delay} ms 后重启语言服务器（第 ${this.launchRestarts} / ${MAX_LAUNCH_RESTARTS} 次）。`);
    this.schedule(delay);
  }

  private schedule(delayMs: number): void {
    if (this.restartTimer !== undefined) {
      this.clock.clearTimeout(this.restartTimer);
    }
    this.restartTimer = this.clock.setTimeout(() => {
      this.restartTimer = undefined;
      void this.startAttempt();
    }, delayMs);
  }

  private backoffReset(): void {
    if (this.restartTimer !== undefined) {
      this.clock.clearTimeout(this.restartTimer);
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
      await this.disposeClient(client, this.attempt);
    }
  }

  /**
   * 销毁客户端。参数说明：
   * - `fromAttempt`：发起销毁的尝试编号；与当前 `attempt` 相同即「主动 stop」，
   *   此时子进程退出发的是我们自己的信号，不写崩溃日志。
   * - 崩溃路径（handleDown）传入的 `fromAttempt` 已被 +1，因此不会被当作预期退出。
   */
  private async disposeClient(client: LanguageClient, fromAttempt?: number): Promise<void> {
    const subscription = this.clientSubscription;
    this.clientSubscription = undefined;
    subscription?.dispose();
    if (fromAttempt !== undefined && fromAttempt === this.attempt) {
      this.expectedStopChild = this.currentChild;
    }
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

  /** 稳定存活到阈值：清零重连预算、允许下一个故障周期重新提示。 */
  private handleStable(): void {
    if (this.disposed) {
      return;
    }
    this.launchRestarts = 0;
    this.degradedNotified = false;
    // 稳定存活 = 新的故障周期：API 版本提示可以再发一次（每周期最多一条）。
    this.apiWarningShown = false;
    this.degraded = false;
    this.log(`语言服务器已稳定存活 ${Math.round(this.limits.stableUptimeMs / 1000)} 秒，重连预算已重置。`);
    this.hideReconnecting();
    if (this.sawFault) {
      // 只有真的发生过故障才提示「已重新连接」，正常启动 60 秒后不打扰用户。
      void vscode.window.setStatusBarMessage('$(check) Henosis：语言服务器已重新连接', 3_000);
    }
    this.sawFault = false;
  }

  /**
   * 「重连中」状态项：**可点击**，点一下就执行 `henosis.restartLanguageServer`
   * （清零预算、立刻重连），不用先去命令面板找；tooltip 写明当前可执行文件的来源
   * 与命中的 `henosis.toml`。
   */
  private showReconnecting(attempt: number, maxAttempts: number): void {
    if (this.disposed) {
      return;
    }
    this.cancelReadyFlash();
    const item = this.ensureStatusItem();
    item.text = `$(sync~spin) Henosis: 语言服务器重连中…（第 ${attempt} / ${maxAttempts} 次）`;
    item.command = RESTART_COMMAND_ID;
    item.tooltip = describeStatusTooltip(this.launchOptions);
    item.show();
  }

  private hideReconnecting(): void {
    this.cancelReadyFlash();
    this.statusItem?.hide();
  }

  /** 就绪瞬间：`$(check) Henosis` 显示 {@link READY_FLASH_MS}，点击打开能力文档。 */
  private flashReady(): void {
    if (this.disposed) {
      return;
    }
    this.cancelReadyFlash();
    const item = this.ensureStatusItem();
    item.text = '$(check) Henosis';
    item.command = CAPABILITIES_COMMAND_ID;
    item.tooltip = describeStatusTooltip(this.launchOptions);
    item.show();
    this.readyFlashVisible = true;
    this.readyFlashTimer = this.clock.setTimeout(() => {
      this.readyFlashTimer = undefined;
      if (!this.readyFlashVisible) {
        return;
      }
      this.readyFlashVisible = false;
      item.hide();
    }, READY_FLASH_MS);
  }

  /** 收起「刚刚就绪」（重连 / 降级 / 销毁时先调它，避免 2 秒计时器把新状态顶掉）。 */
  private cancelReadyFlash(): void {
    this.readyFlashVisible = false;
    if (this.readyFlashTimer !== undefined) {
      this.clock.clearTimeout(this.readyFlashTimer);
      this.readyFlashTimer = undefined;
    }
  }

  /** 懒创建状态项（右对齐、优先级 100，与内部其它状态项一致）。 */
  private ensureStatusItem(): vscode.StatusBarItem {
    this.statusItem ??= vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 100);
    return this.statusItem;
  }

  private setAvailable(next: boolean): void {
    if (this.available === next) {
      return;
    }
    this.available = next;
    this.availabilityEmitter.fire(next);
  }

  /**
   * 服务端 API 版本门禁：**只警告、不阻断**。
   *
   * 约定：服务端在 `initializeResult.capabilities.experimental.henosis.api` 里给一个整数
   * （缺失按 1 处理）。高于扩展内置的 {@link SUPPORTED_SERVER_API} 时写一条日志并弹一条
   * 警告（带「查看能力」按钮），**每个故障周期之内只弹一次**；等于或低于则完全不提示。
   *
   * 这里不修改任何行为：补全 / 诊断 / 格式化照旧由服务端返回什么就用什么。
   */
  private enforceServerApi(client: LanguageClient): void {
    const api = readServerApi(client.initializeResult);
    this.log(`服务端 API v${api}（扩展支持上限 v${SUPPORTED_SERVER_API}）。`);
    if (api <= SUPPORTED_SERVER_API) {
      return;
    }
    if (this.apiWarningShown) {
      this.log('本故障周期内已提示过「服务端 API 高于扩展支持上限」，本次只记日志。');
      return;
    }
    this.apiWarningShown = true;
    this.log(
      `警告：服务端 API v${api} 高于扩展支持的 v${SUPPORTED_SERVER_API}，部分功能可能不可用；请升级扩展。`,
    );
    void vscode.window
      .showWarningMessage(
        `Henosis：服务端 API v${api} 高于扩展支持的 v${SUPPORTED_SERVER_API}，部分功能可能不可用；请升级扩展。`,
        '查看能力',
      )
      .then((choice) => {
        if (choice === '查看能力') {
          void vscode.commands.executeCommand(CAPABILITIES_COMMAND_ID);
        }
      });
  }

  /**
   * 降级提示：每次「故障 → 恢复」周期只弹一次，且不带任何服务器原始报错，
   * 避免反复崩溃时刷屏。详细原因（含 stderr 末 N 行）在输出通道与持久化日志里。
   */
  private notifyDegraded(reason: string): void {
    if (this.degradedNotified) {
      return;
    }
    this.degradedNotified = true;
    this.degraded = true;
    const executable = this.launchOptions?.executable ?? '(未解析)';
    this.log(`降级：${reason}。补全 / 诊断 / 语义高亮 / 服务端格式化暂不可用。`);
    this.log(`启动命令：${executable} lsp --stdio`);
    const exitDetail = this.describeLastExit();
    // 把解析后的可执行文件路径与退出码写进提示：启动失败最常见的两类原因是路径写错
    // 与 PATH 上没有 henosis，弹窗里带上路径与退出码能省掉一次「查看日志」。
    const message =
      'Henosis 语言服务器不可用，已降级为「语法高亮 + CLI 格式化」。' +
      `\n启动命令：${executable} lsp --stdio` +
      (exitDetail === '' ? '' : `\n最后一次退出：${exitDetail}`) +
      `\n原因：${reason}。补全、诊断、语义高亮与服务端格式化暂不可用。` +
      `\n可执行「Henosis: Restart Language Server」重试，无需重载窗口；详细日志见输出通道 ` +
      OUTPUT_CHANNEL_NAME +
      '。';
    // 走自己的提示通道：静音期也要让降级提示真的弹出（每周期一次）。
    void showOwnError(message, '重启语言服务器', '打开设置', '查看日志').then((choice) => {
      if (choice === '重启语言服务器') {
        void vscode.commands.executeCommand(RESTART_COMMAND_ID);
      } else if (choice === '打开设置') {
        void vscode.commands.executeCommand('workbench.action.openSettings', 'henosis');
      } else if (choice === '查看日志') {
        this.showOutput();
      }
    });
  }

  /** `code=4294967295（hex 0xFFFFFFFF），signal=null`；没有记录时返回空串。 */
  private describeLastExit(): string {
    if (this.spawnError !== undefined) {
      // 进程压根没起来：写 spawn 的真实原因比写 code=null 有用。
      return `spawn 失败（${this.spawnError}）`;
    }
    const exit = this.lastExit;
    if (exit === undefined) {
      return '';
    }
    const code =
      exit.code === null
        ? 'code=null'
        : `code=${exit.code}（hex 0x${(exit.code >>> 0).toString(16).toUpperCase()}）`;
    const signal = `signal=${exit.signal ?? 'null'}`;
    const lifetime = `存活 ${((exit.endedAt - exit.startedAt) / 1000).toFixed(1)}s`;
    return `${code}，${signal}，${lifetime}`;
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
  // 同 extension.ts：getConfiguration('henosis') 之后只能用相对键 'lsp.trace'。
  const raw = vscode.workspace.getConfiguration('henosis').get<string>('lsp.trace');
  return raw === 'messages' || raw === 'verbose' ? raw : 'off';
}

/** 从配置读取 `henosis.lsp.enabled`，默认 true。 */
export function readEnabledSetting(): boolean {
  return vscode.workspace.getConfiguration('henosis').get<boolean>('lsp.enabled') !== false;
}

function errorMessage(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}
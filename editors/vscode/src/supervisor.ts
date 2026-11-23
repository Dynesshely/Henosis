/**
 * 语言服务器进程的**重连策略**（纯逻辑，不 import `vscode`）。
 *
 * 为什么单独一层：`target\\debug\\henosis.exe` 在本仓库会被别的会话反复重建，
 * 运行中的 exe 被锁 → 构建失败 → 构建者直接结束进程，于是「服务端意外退出」是
 * **常态**而不是异常。策略必须幂等、可退避、可观测，而且必须能离线断言，
 * 所以退避表 / 计数 / 稳定性窗口 / 环形缓冲全部放在这里，时钟可注入。
 *
 * 两类故障，两套预算：
 *
 *   1. **launch-failure**：进程压根没起来（spawn ENOENT / 权限 / 起来不到 1 秒就退出，
 *      例如旧版 CLI 没有 `lsp` 子命令）。这是「配置或环境不对」，重试无意义，
 *      保持旧预算 3 次 / 1s、2s、4s，然后降级并提示一次。
 *   2. **crash**：进程起来过（就绪或存活 ≥ 1s）之后退出。这是**可恢复事件**：
 *      1s / 2s / 4s / 8s / 16s，之后 30s 封顶，最多 10 次重连；期间不弹任何错误，
 *      只有连续失败达到上限**且**累计 ≥ 5 分钟才降级并提示一次（文案写着「自动重连已放弃」）。
 *      任意一次就绪且稳定存活 ≥ 60 秒 → 计数与退避全部清零，回到「一次崩溃立刻重试」。
 */

/** 崩溃退避表（毫秒，按第 1、2、… 次重连取用）。 */
export const RETRY_DELAYS_MS: readonly number[] = [1_000, 2_000, 4_000, 8_000, 16_000];

/** 退避上限：表用尽后每次都是这个间隔。 */
export const MAX_RETRY_DELAY_MS = 30_000;

/** 最多重连次数（不含首次启动）。 */
export const MAX_RETRIES = 10;

/** 连续失败累计到这个时长才允许降级（与 {@link MAX_RETRIES} 同时满足）。 */
export const GIVE_UP_AFTER_MS = 300_000;

/** 稳定存活到这个时长视为「这次真的好了」，清零全部计数。 */
export const STABLE_UPTIME_MS = 60_000;

/** 保留的服务端 stderr 末行数。 */
export const STDERR_RING_LINES = 50;

/** 启动失败（进程没起来）沿用的旧预算：间隔按 1s / 2s / 4s，最多 3 次。 */
export const LAUNCH_RESTART_DELAYS_MS: readonly number[] = [1_000, 2_000, 4_000];
export const MAX_LAUNCH_RESTARTS = 3;

export interface RetryLimits {
  readonly retryDelaysMs: readonly number[];
  readonly maxRetryDelayMs: number;
  readonly maxRetries: number;
  readonly giveUpAfterMs: number;
  readonly stableUptimeMs: number;
  readonly stderrRingLines: number;
}

export const DEFAULT_LIMITS: RetryLimits = {
  retryDelaysMs: RETRY_DELAYS_MS,
  maxRetryDelayMs: MAX_RETRY_DELAY_MS,
  maxRetries: MAX_RETRIES,
  giveUpAfterMs: GIVE_UP_AFTER_MS,
  stableUptimeMs: STABLE_UPTIME_MS,
  stderrRingLines: STDERR_RING_LINES,
};

/** 合并默认值与覆盖值。 */
export function resolveLimits(overrides?: Partial<RetryLimits>): RetryLimits {
  if (overrides === undefined) {
    return DEFAULT_LIMITS;
  }
  return {
    retryDelaysMs: overrides.retryDelaysMs ?? DEFAULT_LIMITS.retryDelaysMs,
    maxRetryDelayMs: overrides.maxRetryDelayMs ?? DEFAULT_LIMITS.maxRetryDelayMs,
    maxRetries: overrides.maxRetries ?? DEFAULT_LIMITS.maxRetries,
    giveUpAfterMs: overrides.giveUpAfterMs ?? DEFAULT_LIMITS.giveUpAfterMs,
    stableUptimeMs: overrides.stableUptimeMs ?? DEFAULT_LIMITS.stableUptimeMs,
    stderrRingLines: overrides.stderrRingLines ?? DEFAULT_LIMITS.stderrRingLines,
  };
}

/** 第 `attempt` 次（1 起）重连的等待时长：先查表，表用尽后固定在上限。 */
export function retryDelayMs(attempt: number, limits: RetryLimits = DEFAULT_LIMITS): number {
  const index = Math.max(0, Math.trunc(attempt) - 1);
  const fromTable = limits.retryDelaysMs[index];
  if (fromTable !== undefined) {
    return Math.min(fromTable, limits.maxRetryDelayMs);
  }
  return limits.maxRetryDelayMs;
}

/** 可注入的时钟：离线校验用假计时器，生产用 `Date` / `setTimeout`。 */
export interface SupervisorClock {
  now(): number;
  setTimeout(handler: () => void, timeoutMs: number): unknown;
  clearTimeout(handle: unknown): void;
}

export const systemClock: SupervisorClock = {
  now: () => Date.now(),
  setTimeout: (handler, timeoutMs) => setTimeout(handler, timeoutMs),
  clearTimeout: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
};

export type CrashDecision =
  | {
      readonly kind: 'retry';
      readonly attempt: number;
      readonly maxAttempts: number;
      /** 已用尽 maxAttempts 次快速重连、仍在「累计满 5 分钟」窗口内继续重试。 */
      readonly overBudget: boolean;
      readonly delayMs: number;
      readonly elapsedMs: number;
    }
  | {
      readonly kind: 'give-up';
      readonly attempts: number;
      readonly elapsedMs: number;
    };

/**
 * 崩溃 → 重连的状态机。调用方只做三件事：`onReady()` / `onCrash()` / `onManualRestart()`，
 * 然后按返回值写日志、弹（或不弹）提示。
 */
export class RestartSupervisor {
  private readonly clock: SupervisorClock;
  private readonly limits: RetryLimits;
  private readonly onStable: (() => void) | undefined;
  private failures = 0;
  private firstFailureAt: number | undefined;
  private stableTimer: unknown;
  private stableRun = false;

  public constructor(clock: SupervisorClock = systemClock, limits: RetryLimits = DEFAULT_LIMITS, onStable?: () => void) {
    this.clock = clock;
    this.limits = limits;
    this.onStable = onStable;
  }

  /** 自首次失败以来的时长（毫秒）；没有失败记录时为 0。 */
  public get elapsedSinceFirstFailureMs(): number {
    return this.firstFailureAt === undefined ? 0 : this.clock.now() - this.firstFailureAt;
  }

  /** 自上次清零以来连续崩溃次数。 */
  public get failureCount(): number {
    return this.failures;
  }

  /** 当前这次运行是否已稳定存活到阈值。 */
  public get isStable(): boolean {
    return this.stableRun;
  }

  public get currentLimits(): RetryLimits {
    return this.limits;
  }

  /** 记录一次崩溃，返回「继续退避重连」还是「放弃并降级」。 */
  public onCrash(): CrashDecision {
    const now = this.clock.now();
    if (this.firstFailureAt === undefined) {
      this.firstFailureAt = now;
    }
    this.failures += 1;
    this.cancelStableTimer();
    this.stableRun = false;
    const elapsedMs = now - this.firstFailureAt;
    if (this.failures >= this.limits.maxRetries && elapsedMs >= this.limits.giveUpAfterMs) {
      return { kind: 'give-up', attempts: this.failures, elapsedMs };
    }
    return {
      kind: 'retry',
      // 重连次数对外只报到上限：超出部分属于「等待累计满 5 分钟」的续期重试。
      attempt: Math.min(this.failures, this.limits.maxRetries),
      maxAttempts: this.limits.maxRetries,
      overBudget: this.failures > this.limits.maxRetries,
      delayMs: retryDelayMs(this.failures, this.limits),
      elapsedMs,
    };
  }

  /** 就绪：启动「稳定存活」计时；到点后清零计数并通知调用方。 */
  public onReady(): void {
    this.cancelStableTimer();
    this.stableRun = false;
    if (this.limits.stableUptimeMs <= 0) {
      this.markStable();
      return;
    }
    this.stableTimer = this.clock.setTimeout(() => {
      this.stableTimer = undefined;
      this.markStable();
    }, this.limits.stableUptimeMs);
  }

  /** 用户手动重启：立刻清零退避与失败窗口，重新计一个故障周期。 */
  public onManualRestart(): void {
    this.cancelStableTimer();
    this.stableRun = false;
    this.failures = 0;
    this.firstFailureAt = undefined;
  }

  public dispose(): void {
    this.cancelStableTimer();
  }

  private markStable(): void {
    this.stableRun = true;
    this.failures = 0;
    this.firstFailureAt = undefined;
    this.onStable?.();
  }

  private cancelStableTimer(): void {
    if (this.stableTimer !== undefined) {
      this.clock.clearTimeout(this.stableTimer);
      this.stableTimer = undefined;
    }
  }
}

/**
 * 服务端 stderr 的环形缓冲：只保留最后 `capacity` 行。
 *
 * stderr 的 chunk 不一定按行切分，所以这里保留半行，等下一块拼上。
 */
export class LineRingBuffer {
  private readonly capacity: number;
  private buffer: string[] = [];
  private partial = '';

  public constructor(capacity: number = STDERR_RING_LINES) {
    this.capacity = Math.max(1, Math.trunc(capacity));
  }

  public get size(): number {
    return this.buffer.length;
  }

  public get limit(): number {
    return this.capacity;
  }

  /** 追加一块 stderr 文本（可含半行），只保留最后 `capacity` 行。 */
  public push(chunk: string): void {
    const text = this.partial + chunk.replace(/\r\n?/g, '\n');
    const parts = text.split('\n');
    this.partial = parts.pop() ?? '';
    for (const part of parts) {
      this.append(part);
    }
  }

  /** 进程退出时把残留的半行也收进来。 */
  public flush(): void {
    if (this.partial !== '') {
      this.append(this.partial);
      this.partial = '';
    }
  }

  /** 当前保留的行（副本）。 */
  public lines(): string[] {
    return [...this.buffer];
  }

  public clear(): void {
    this.buffer = [];
    this.partial = '';
  }

  private append(line: string): void {
    const trimmed = line.replace(/\s+$/, '');
    if (trimmed.trim() === '') {
      return;
    }
    this.buffer.push(trimmed);
    if (this.buffer.length > this.capacity) {
      this.buffer.splice(0, this.buffer.length - this.capacity);
    }
  }
}

/** 服务端进程的一次退出。 */
export interface ServerExit {
  readonly code: number | null;
  readonly signal: string | null;
  readonly startedAt: number;
  readonly endedAt: number;
}

/** `code=4294967295（hex 0xFFFFFFFF）` 这种写法；code 为 null 时只写 signal。 */
export function formatExitCode(exit: ServerExit): string {
  if (exit.code === null) {
    return 'code=null（进程没有正常退出码）';
  }
  const hex = (exit.code >>> 0).toString(16).toUpperCase();
  return `code=${exit.code}（hex 0x${hex}）`;
}

/** 存活秒数，1 位小数。 */
export function formatLifetime(startedAt: number, endedAt: number): string {
  return `${((endedAt - startedAt) / 1000).toFixed(1)}s`;
}

/**
 * 崩溃时要写进日志的那几行（不含 `[client] ` 前缀，由调用方补）。
 *
 * 先写一行退出摘要（退出码 / hex / signal / 存活时长 / 起止时间戳），
 * 再贴服务端 stderr 的末 N 行——没有 stderr 的话明确写「无输出」，
 * 避免误以为「日志里没贴」和「服务端什么都没说」是同一件事。
 */
export function crashLogLines(exit: ServerExit, stderr: readonly string[], capacity: number): string[] {
  const lines = [
    `服务端退出：${formatExitCode(exit)}，signal=${exit.signal ?? 'null'}，存活 ${formatLifetime(exit.startedAt, exit.endedAt)}` +
      `（启动 ${new Date(exit.startedAt).toISOString()}，退出 ${new Date(exit.endedAt).toISOString()}）`,
    `—— 服务端 stderr 末 ${capacity} 行 ——`,
  ];
  if (stderr.length === 0) {
    lines.push('（服务端 stderr 无输出）');
  } else {
    lines.push(...stderr);
  }
  lines.push('—— 结束 ——');
  return lines;
}

/** 复制源可执行文件时的结果。 */
export interface PreparedServer {
  /** `henosis.executable` 解析出来的真实路径。 */
  readonly source: string;
  /** 实际 spawn 的路径：复制成功时是副本，否则回退到 `source`。 */
  readonly spawnPath: string;
  /** 是否用上了副本。 */
  readonly copied: boolean;
  /** 副本文件名（含 mtime + size 指纹），便于排查「跑的是哪次构建」。 */
  readonly fingerprint: string | undefined;
  /** 没复制成功时的原因（写日志用）。 */
  readonly reason: string | undefined;
  /** 源可执行文件的 mtime（ms）；日志里用来看「跑的是哪次构建」。 */
  readonly sourceMtimeMs: number | undefined;
  /** 源可执行文件大小（字节），与 mtime 一起构成指纹。 */
  readonly sourceSize: number | undefined;
}

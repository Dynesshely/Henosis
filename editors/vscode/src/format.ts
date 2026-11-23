/**
 * Henosis 格式化调用的纯逻辑层。
 *
 * 这一层不 import `vscode`，可以在普通 Node 进程里直接使用
 * （`tools/format-check/run.mjs` 就是这样测试它的）。
 *
 * 硬约束：格式化规则只在 `henosis` 可执行文件里。这里只负责：
 *   - 解析可执行文件路径（绝对路径 / 相对工作区根目录 / PATH 命令名）
 *   - 把文本统一成 LF 后写进子进程 stdin
 *   - 调 `henosis format --stdin [--reindent]`
 *   - 读回 stdout
 *   - 把失败归一化成可展示的错误对象（绝不抛未捕获异常）
 */

import { spawn } from 'node:child_process';
import type { ChildProcess } from 'node:child_process';
import * as os from 'node:os';
import * as path from 'node:path';
import { resolveOnPath } from './serverCopy';

/** CLI 调用默认超时（毫秒）。 */
export const DEFAULT_TIMEOUT_MS = 10_000;

/** stdout 上限，超出视为异常输出并终止子进程。 */
export const MAX_OUTPUT_BYTES = 32 * 1024 * 1024;

const MAX_MESSAGE_LENGTH = 300;

export type FormatFailureCode =
  | 'missing-executable'
  | 'timeout'
  | 'non-zero-exit'
  | 'spawn-failed'
  | 'output-too-large'
  | 'empty-output'
  | 'temporary-file'
  /** henosis.toml 配置有误（语法错误 / executable 指向不存在），不能回退默认值。 */
  | 'toolchain-config';

export interface FormatFailure {
  readonly ok: false;
  readonly code: FormatFailureCode;
  /** 单行、可直接展示给用户的中文说明（已截断）。 */
  readonly message: string;
  /** 原始 stderr 等细节，可能多行，便于日志排查。 */
  readonly detail: string;
  /** 实际使用的可执行文件（已解析）。 */
  readonly executable: string;
  readonly exitCode?: number;
}

export interface FormatSuccess {
  readonly ok: true;
  /** CLI 的 stdout，逐字节还原后的文本（只会包含 LF）。 */
  readonly text: string;
  readonly executable: string;
}

export type FormatResult = FormatSuccess | FormatFailure;

export interface FormatOptions {
  /** 配置项 `henosis.executable` 的原始值；为空时使用 PATH 上的 `henosis`。 */
  readonly executable?: string;
  /** 相对路径的解析基准（通常是 VS Code 工作区根目录）；同时用作子进程 cwd。 */
  readonly workspaceRoot?: string;
  /** 超时毫秒数，默认 {@link DEFAULT_TIMEOUT_MS}。 */
  readonly timeoutMs?: number;
  /**
   * 是否做完整重排版（`--reindent`）：在 `format_source` 之前先
   * `normalize_spacing` + `reindent`，会重排缩进与运算符空格。
   * 默认 false，与 CLI 的 `format --stdin` 一致。
   */
  readonly reindent?: boolean;
}

/** 把任意换行统一成 LF。 */
export function normalizeToLf(text: string): string {
  return text.replace(/\r\n?/g, '\n');
}

/** 根据文本内容判断原文档的行尾（用于写回）。 */
export function detectEol(text: string): '\r\n' | '\n' {
  return text.includes('\r\n') ? '\r\n' : '\n';
}

/** 把 LF 文本还原成指定行尾，保证 CRLF 文档不会被静默改成 LF。 */
export function applyEol(text: string, eol: '\r\n' | '\n'): string {
  const lf = normalizeToLf(text);
  return eol === '\r\n' ? lf.replace(/\n/g, '\r\n') : lf;
}

/** 折叠成单行并截断，用于 showErrorMessage 一类的 UI。 */
export function oneLine(text: string, maxLength: number = MAX_MESSAGE_LENGTH): string {
  const collapsed = text.replace(/[\r\n\t]+/g, ' ').replace(/\s{2,}/g, ' ').trim();
  return collapsed.length > maxLength ? collapsed.slice(0, maxLength - 1) + '\u2026' : collapsed;
}

/**
 * 展开设置值里的变量。
 *
 * VS Code **不会**替扩展设置做变量替换（`${workspaceFolder}` 会原样返回），
 * 所以这里自己处理，否则拼出来的路径会变成
 * `<root>\${workspaceFolder}\target\debug\henosis.exe` 而启动失败。
 *
 * 支持：`${workspaceFolder}` / `${workspaceRoot}`（同义）、`${env:NAME}`。
 * 变量无法解析时**保留原文**：错误提示里能直接看到用户写错的占位符，比静默给出怪路径好。
 */
export function expandVariables(
  raw: string,
  workspaceRoot?: string,
  env: Record<string, string | undefined> = process.env,
): string {
  return raw
    .replace(/\$\{(?:workspaceFolder|workspaceRoot)\}/gi, () =>
      workspaceRoot !== undefined && workspaceRoot.trim() !== '' ? workspaceRoot : '${workspaceFolder}',
    )
    .replace(/\$\{env:([^}]+)\}/gi, (match, name: string) => env[name] ?? match);
}

/**
 * 设置值（`henosis.executable`）解析后的来源：
 *   - `setting`：设置里就是一个路径（绝对路径，或相对工作区根）；
 *   - `path`：设置是命令名且在 `PATH` 上找到了（返回绝对路径，便于监视重建）；
 *   - `default`：以上都不是，保留命令名交给 spawn 报 ENOENT。
 */
export type SettingSource = 'setting' | 'path' | 'default';

export interface ResolvedSetting {
  readonly executable: string;
  readonly source: SettingSource;
  /** 命中的原始设置值（已去引号、已展开变量），写日志用。 */
  readonly raw: string;
}

/**
 * 解析设置 `henosis.executable`（只处理「设置」这一层）。
 *
 * 先展开 `${workspaceFolder}` / `${env:NAME}`，路径按工作区根解析，命令名交给 `PATH`。
 * **环境变量 `HENOSIS_EXE` 与 `henosis.toml` 不在这里处理**：完整的优先级
 * （env > toml > setting > path，见 ADR 0029）在 `toolchain.ts`。
 *
 * 这样 `formatText` 的行为只取决于调用方传入的值，不会被机器上的环境变量顶掉。
 */
export function resolveSettingExecutable(
  executable: string | undefined,
  workspaceRoot?: string,
  env: Record<string, string | undefined> = process.env,
): ResolvedSetting {
  const root = workspaceRoot !== undefined && workspaceRoot.trim() !== '' ? workspaceRoot : undefined;
  const raw = stripWrappingQuotes(expandVariables((executable ?? '').trim(), root, env));
  if (raw !== '') {
    if (path.isAbsolute(raw)) {
      return { executable: path.normalize(raw), source: 'setting', raw };
    }
    const looksLikePath = /[\\/]/.test(raw) || raw.startsWith('.') || raw.startsWith('~');
    if (looksLikePath) {
      const base = root ?? process.cwd();
      const expanded = raw.startsWith('~') ? path.join(os.homedir(), raw.slice(1)) : raw;
      return { executable: path.normalize(path.resolve(base, expanded)), source: 'setting', raw };
    }
    const onPath = resolveOnPath(raw, env);
    if (onPath !== undefined) {
      return { executable: path.normalize(onPath), source: 'path', raw };
    }
    return { executable: raw, source: 'default', raw };
  }
  const onPath = resolveOnPath('henosis', env);
  if (onPath !== undefined) {
    return { executable: path.normalize(onPath), source: 'path', raw: 'henosis' };
  }
  return { executable: 'henosis', source: 'default', raw: 'henosis' };
}

/** 兼容入口：只返回路径字符串（`formatText` 与简单调用方用）。 */
export function resolveExecutable(executable: string | undefined, workspaceRoot?: string): string {
  return resolveSettingExecutable(executable, workspaceRoot).executable;
}

/** 构造 stdin 管线的 CLI 参数；`--reindent` 只在显式要求时追加。 */
export function formatArguments(reindent: boolean): string[] {
  return reindent ? ['format', '--stdin', '--reindent'] : ['format', '--stdin'];
}

/**
 * 用 `henosis format --stdin` 格式化一段文本（文本写 stdin，结果读 stdout）。
 *
 * 永远返回 {@link FormatResult}，不会抛异常（包括进程不存在、超时、非 0 退出）。
 * 返回的 `text` 与直接运行 CLI 的 stdout 逐字节一致，且不含 CR。
 */
export async function formatText(text: string, options: FormatOptions = {}): Promise<FormatResult> {
  // 调用方（扩展 / 校验脚本）传进来的是已经按 ADR 0029 解析好的路径，或明确要用的设置值。
  // 这里只做「设置」这一层的解析，不碰 HENOSIS_EXE / henosis.toml：
  // 否则「设置指向了不存在的文件」会被环境变量静默掩盖，测试也会因机器环境而抖动。
  const executable = resolveExecutable(options.executable, options.workspaceRoot);
  const requestedTimeout = options.timeoutMs;
  const timeoutMs =
    typeof requestedTimeout === 'number' && Number.isFinite(requestedTimeout) && requestedTimeout >= 0
      ? requestedTimeout
      : DEFAULT_TIMEOUT_MS;
  const reindent = options.reindent === true;

  try {
    // 语言仓库强制 LF：CRLF 会让 CLI 把整篇判定为“需要格式化”。
    const input = Buffer.from(normalizeToLf(text), 'utf8');
    const outcome = await runChild(executable, formatArguments(reindent), {
      timeoutMs,
      cwd: options.workspaceRoot,
      input,
    });

    const stderrText = outcome.stderr.toString('utf8');

    if (outcome.spawnError) {
      const error = outcome.spawnError;
      if (error.code === 'ENOENT') {
        return failure(
          'missing-executable',
          executable,
          `找不到 henosis 可执行文件：${executable}。请安装 henosis CLI（https://github.com/Dynesshely/Henosis），或在设置 henosis.executable 中指定可执行文件的绝对路径。`,
          { detail: error.message },
        );
      }
      return failure(
        'spawn-failed',
        executable,
        `无法启动 henosis（${executable}）：${oneLine(error.message)}`,
        { detail: error.message },
      );
    }

    if (outcome.timedOut) {
      return failure(
        'timeout',
        executable,
        `henosis format 超过 ${timeoutMs} ms 未返回，已终止进程，文档保持原样。`,
        { detail: stderrText },
      );
    }

    if (outcome.oversized) {
      return failure(
        'output-too-large',
        executable,
        `henosis format 输出超过 ${MAX_OUTPUT_BYTES} 字节，已终止进程，文档保持原样。`,
        { detail: stderrText },
      );
    }

    const code = outcome.code;
    if (code !== 0) {
      const reason = oneLine(stderrText);
      return failure(
        'non-zero-exit',
        executable,
        reason === ''
          ? `henosis format 退出码 ${code ?? 'null'}，文档保持原样。`
          : `henosis format 失败（退出码 ${code ?? 'null'}）：${reason}`,
        { detail: stderrText, exitCode: code ?? undefined },
      );
    }

    const formatted = outcome.stdout.toString('utf8');
    if (formatted.length === 0 && normalizeToLf(text).length === 0) {
      // 空文档没有可格式化的内容：CLI 输出空串属于正常，不当作失败。
      return { ok: true, text: '', executable };
    }
    if (formatted.length === 0) {
      return failure(
        'empty-output',
        executable,
        'henosis format 没有输出任何内容，已保持原文。',
        { detail: stderrText },
      );
    }

    return { ok: true, text: formatted, executable };
  } catch (error) {
    // 走 stdin 管线后不再写临时文件；这里只兜意外异常，错误码沿用既有集合。
    return failure(
      'spawn-failed',
      executable,
      `调用 henosis 失败：${oneLine(errorMessage(error))}`,
      { detail: errorMessage(error) },
    );
  }
}

interface ChildOutcome {
  readonly timedOut: boolean;
  readonly oversized: boolean;
  readonly code: number | null;
  readonly stdout: Buffer;
  readonly stderr: Buffer;
  readonly spawnError?: NodeJS.ErrnoException;
}

interface RunOptions {
  readonly timeoutMs: number;
  readonly cwd?: string;
  /** 写进子进程 stdin 的内容（UTF-8 字节）。 */
  readonly input?: Buffer;
}

/**
 * 启动子进程并收集输出。绝不用 shell 拼字符串，路径含空格也能正常工作。
 */
function runChild(executable: string, args: readonly string[], options: RunOptions): Promise<ChildOutcome> {
  return new Promise<ChildOutcome>((resolve) => {
    const stdoutChunks: Buffer[] = [];
    const stderrChunks: Buffer[] = [];
    let stdoutBytes = 0;
    let stderrBytes = 0;
    let settled = false;
    let timedOut = false;
    let oversized = false;
    let spawnError: NodeJS.ErrnoException | undefined;
    let timeoutHandle: NodeJS.Timeout | undefined;
    let killFallbackHandle: NodeJS.Timeout | undefined;
    let child: ChildProcess | undefined;

    const finish = (code: number | null): void => {
      if (settled) {
        return;
      }
      settled = true;
      if (timeoutHandle !== undefined) {
        clearTimeout(timeoutHandle);
      }
      if (killFallbackHandle !== undefined) {
        clearTimeout(killFallbackHandle);
      }
      resolve({
        timedOut,
        oversized,
        code,
        stdout: Buffer.concat(stdoutChunks),
        stderr: Buffer.concat(stderrChunks),
        spawnError,
      });
    };

    const killChild = (): void => {
      try {
        child?.kill();
      } catch {
        // 进程可能已经退出，忽略。
      }
      // 万一 kill 没让进程退出，也别让调用方挂起。
      killFallbackHandle = setTimeout(() => finish(null), 1_500);
      killFallbackHandle.unref();
    };

    try {
      child = spawn(executable, [...args], {
        windowsHide: true,
        stdio: ['pipe', 'pipe', 'pipe'],
        cwd: options.cwd,
      });
    } catch (error) {
      spawnError = error as NodeJS.ErrnoException;
      finish(null);
      return;
    }

    timeoutHandle = setTimeout(() => {
      timedOut = true;
      killChild();
    }, Math.max(0, options.timeoutMs));
    timeoutHandle.unref();

    // 子进程提前退出（例如 CLI 不认参数、崩溃）会让写入 stdin 触发 EPIPE。
    // 那是“进程已结束”的副作用，不是失败原因：结果由 stdout / 退出码判定，
    // 这里必须挂上监听器，否则 Node 会把 EPIPE 当成未捕获错误抛出去。
    child.stdin?.on('error', () => {
      // 忽略：stdio 管道错误不影响对 code / stdout 的判定。
    });

    child.stdout?.on('data', (chunk: Buffer) => {
      if (oversized) {
        return;
      }
      stdoutBytes += chunk.length;
      stdoutChunks.push(chunk);
      if (stdoutBytes > MAX_OUTPUT_BYTES) {
        oversized = true;
        killChild();
      }
    });

    child.stderr?.on('data', (chunk: Buffer) => {
      if (stderrBytes > MAX_OUTPUT_BYTES) {
        return;
      }
      stderrBytes += chunk.length;
      stderrChunks.push(chunk);
    });

    child.on('error', (error: NodeJS.ErrnoException) => {
      spawnError = error;
      finish(null);
    });

    child.on('close', (code) => {
      finish(code);
    });

    // 写入后必须 end()：CLI 的 read_to_string 要等到 EOF 才返回。
    // 写入本身是异步的，EPIPE 由上面的 error 监听器兜住。
    child.stdin?.end(options.input);
  });
}

function failure(
  code: FormatFailureCode,
  executable: string,
  message: string,
  extra: { detail?: string; exitCode?: number } = {},
): FormatFailure {
  const result: FormatFailure = {
    ok: false,
    code,
    message: oneLine(message),
    detail: extra.detail ?? '',
    executable,
    ...(extra.exitCode !== undefined ? { exitCode: extra.exitCode } : {}),
  };
  return result;
}

function stripWrappingQuotes(value: string): string {
  if (value.length >= 2) {
    const first = value[0];
    const last = value[value.length - 1];
    if ((first === '"' && last === '"') || (first === "'" && last === "'")) {
      return value.slice(1, -1).trim();
    }
  }
  return value;
}

function errorMessage(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}

/**
 * 把语言服务器可执行文件**复制到扩展自己的存储目录**再从副本启动。
 *
 * 起因（真实踩过的坑）：本仓库的 `target\debug\henosis.exe` 会被别的会话反复重建。
 * Windows 下正在运行的 exe 被锁 → 构建者改名 / 链接失败 → 构建者直接结束我们的进程。
 * 从副本启动把「谁锁着文件」这件事彻底解耦：
 *
 *   - 构建者可以自由覆盖 `target\debug\henosis.exe`，不会失败，也不会来杀我们；
 *   - 就算对方按进程名杀 `henosis.exe`，副本名不同，可能幸免。
 *
 * 副本名带 mtime + size 指纹，因此**源文件一变化就重新复制**；复制失败一律回退到
 * 直接 spawn 源路径（复制失败绝不能变成起不来）。
 *
 * 纯 Node 逻辑，不 import `vscode`，便于离线校验（`tools/degradation-check`）。
 */

import { chmodSync, copyFileSync, existsSync, mkdirSync, readdirSync, renameSync, statSync, unlinkSync } from 'node:fs';
import * as path from 'node:path';
import type { PreparedServer } from './supervisor';

const COPY_DIR_NAME = 'server';
/** 副本目录里最多保留的旧副本数量（缓冲重建时新旧副本可能并存）。 */
const MAX_KEPT_COPIES = 3;

export interface PrepareOptions {
  /** `henosis.executable` 解析后的值：绝对路径、相对路径或 PATH 命令名。 */
  readonly executable: string;
  /** 扩展存储目录（`context.globalStorageUri.fsPath`）；不可用时跳过复制。 */
  readonly storageDir?: string;
  /** 显式关闭复制（离线校验用；生产默认开启）。 */
  readonly disabled?: boolean;
  /** PATH 查找用（默认 `process.env`）。 */
  readonly env?: Record<string, string | undefined>;
}

/** 在 PATH 上找可执行文件（Windows 会补 PATHEXT）。找不到返回 undefined。 */
export function resolveOnPath(command: string, env: Record<string, string | undefined> = process.env): string | undefined {
  if (/[\\/]/.test(command)) {
    return existsSync(command) ? command : undefined;
  }
  const pathValue = env.PATH ?? env.Path ?? '';
  const extensions =
    process.platform === 'win32'
      ? (env.PATHEXT ?? '.COM;.EXE;.BAT;.CMD').split(';').filter((item) => item !== '')
      : [''];
  for (const directory of pathValue.split(path.delimiter)) {
    if (directory.trim() === '') {
      continue;
    }
    for (const extension of extensions) {
      const candidate = path.join(directory, command + extension);
      try {
        if (existsSync(candidate) && statSync(candidate).isFile()) {
          return candidate;
        }
      } catch {
        // 目录不可读：继续找下一个。
      }
    }
  }
  return undefined;
}

/** 副本文件名：保留扩展名，指纹用 mtime + size（重建后必然变化）。 */
export function copyFileName(source: string, stats: { mtimeMs: number; size: number }): string {
  const extension = path.extname(source);
  const stamp = Math.trunc(stats.mtimeMs).toString(36);
  const size = stats.size.toString(36);
  return `henosis-${stamp}-${size}${extension}`;
}

/**
 * 复制可执行文件。永远返回结果对象，不抛异常：
 * 复制不了就回退到源路径（理由写进 `reason`，由调用方记日志）。
 */
export function prepareServerExecutable(options: PrepareOptions): PreparedServer {
  const env = options.env ?? process.env;
  const requested = options.executable;
  const source = path.isAbsolute(requested) ? requested : resolveOnPath(requested, env) ?? requested;

  const fallback = (reason: string): PreparedServer => ({
    source,
    spawnPath: source,
    copied: false,
    fingerprint: undefined,
    reason,
    sourceMtimeMs: undefined,
    sourceSize: undefined,
  });

  if (options.disabled === true) {
    return fallback('disabled');
  }
  if (options.storageDir === undefined || options.storageDir.trim() === '') {
    return fallback('no-storage');
  }

  let stats;
  try {
    stats = statSync(source);
  } catch {
    return fallback('not-found');
  }
  if (!stats.isFile()) {
    return fallback('not-a-file');
  }

  const directory = path.join(options.storageDir, COPY_DIR_NAME);
  const target = path.join(directory, copyFileName(source, stats));
  try {
    mkdirSync(directory, { recursive: true });
  } catch {
    return fallback('mkdir-failed');
  }

  // 目标要么不存在，要么大小必须与源一致：构建进行到一半时复制出来的半截文件
  // 不能被当成「已就绪的副本」复用。
  const copyNeeded = (): boolean => !existsSync(target) || statSync(target).size !== stats.size;
  let lastError: unknown;
  // 复制失败通常发生在「构建正在写源文件」的那一瞬间。重试两次（写临时文件再改名，
  // 避免留下半截副本），尽量不走到「直接 spawn 源文件」——那会把源文件锁住，
  // 正是我们要避免的事。
  for (let attempt = 0; attempt < 3; attempt += 1) {
    try {
      if (copyNeeded()) {
        const staging = target + '.copying';
        copyFileSync(source, staging);
        if (process.platform !== 'win32') {
          chmodSync(staging, 0o755);
        }
        if (statSync(staging).size !== stats.size) {
          throw new Error('副本大小与源不一致');
        }
        renameSync(staging, target);
      }
      if (statSync(target).size === stats.size) {
        lastError = undefined;
        break;
      }
      throw new Error('副本大小与源不一致');
    } catch (error) {
      lastError = error;
    }
  }
  if (lastError !== undefined) {
    // 仍然失败：回退到源路径（可用性优先），但原因要写清楚——这时源文件会被锁住，
    // 直到下次二进制变化触发重启并复制成功。
    return fallback('copy-failed: ' + errorMessage(lastError));
  }

  pruneOldCopies(directory, path.basename(target));

  return {
    source,
    spawnPath: target,
    copied: true,
    fingerprint: path.basename(target),
    reason: undefined,
    sourceMtimeMs: stats.mtimeMs,
    sourceSize: stats.size,
  };
}

/** 只保留最近的几个副本；正在运行的副本删不掉，忽略即可。 */
function pruneOldCopies(directory: string, keep: string): void {
  try {
    const copies = readdirSync(directory)
      .filter((name) => name.startsWith('henosis-'))
      .sort()
      .reverse();
    for (const name of copies.slice(MAX_KEPT_COPIES - 1)) {
      if (name === keep) {
        continue;
      }
      try {
        unlinkSync(path.join(directory, name));
      } catch {
        // 正在运行中的副本被锁：留给下次清理。
      }
    }
  } catch {
    // 目录不可读：不影响启动。
  }
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

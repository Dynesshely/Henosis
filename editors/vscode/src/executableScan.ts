/**
 * 可执行文件候选扫描（Henosis 语言仓库的构建产物）。
 *
 * 纯 Node 逻辑，不 import `vscode`：命令只负责把候选渲染成 QuickPick，
 * 扫描与排序可以离线断言（`tools/degradation-check`）。
 *
 * 只读文件系统元数据（mtime / size），不执行任何候选文件。
 */

import { readdirSync, statSync } from 'node:fs';
import * as path from 'node:path';
import { formatBytes, formatTimestamp } from './humanize';

/** 命令 id：`Henosis: Select Executable`。 */
export const SELECT_EXECUTABLE_COMMAND_ID = 'henosis.selectExecutable';

/** 一个候选可执行文件。 */
export interface ExecutableCandidate {
  /** 绝对路径（写进配置的是它或它的工作区相对形式）。 */
  readonly executable: string;
  /** 相对工作区根的路径（用于显示）；在工作区外时退化为绝对路径。 */
  readonly label: string;
  /** 构建时间（文件 mtime，毫秒）。 */
  readonly builtAtMs: number;
  /** 文件大小（字节）。 */
  readonly size: number;
  /** 「构建时间 · 大小」的一行摘要，给 QuickPick 的 description 用。 */
  readonly description: string;
}

/** 候选文件名：Windows 上是 `henosis.exe`，其它平台是 `henosis`；两个都找，避免跨平台误判。 */
const EXECUTABLE_NAMES: readonly string[] = ['henosis.exe', 'henosis'];

/**
 * 候选目录：`target/debug`、`target/release`，以及所有 `target-*` 的 `debug` / `release`。
 *
 * `target-*` 是本仓库多会话并行时的隔离产物目录（`target-lead` / `target-isolated` …），
 * 实际踩过「服务端跑的是旧 target/debug」的坑，所以按构建时间横着比。
 */
export function candidateDirectories(workspaceRoot: string): string[] {
  const directories = [
    path.join(workspaceRoot, 'target', 'debug'),
    path.join(workspaceRoot, 'target', 'release'),
  ];
  let entries;
  try {
    entries = readdirSync(workspaceRoot, { withFileTypes: true });
  } catch {
    return directories;
  }
  const siblings = entries
    .filter((entry) => entry.isDirectory() && /^target-.+$/.test(entry.name))
    .map((entry) => entry.name)
    .sort();
  for (const name of siblings) {
    directories.push(path.join(workspaceRoot, name, 'debug'), path.join(workspaceRoot, name, 'release'));
  }
  return directories;
}

/** 展示用的相对路径；落在工作区外时用绝对路径（避免满屏 `..\..\..`）。 */
export function candidateLabel(workspaceRoot: string, executable: string): string {
  const relative = path.relative(workspaceRoot, executable);
  return relative === '' || relative.startsWith('..') ? executable : relative;
}

/**
 * 扫描候选可执行文件。
 *
 * @param workspaceRoot 工作区根目录
 * @param extra 额外候选（当前设置值、PATH 命中），不存在会被静默丢弃
 * @returns 按构建时间**倒序**（最新在最前）去重后的候选
 */
export function scanExecutableCandidates(
  workspaceRoot: string,
  extra: readonly string[] = [],
): ExecutableCandidate[] {
  const found = new Map<string, ExecutableCandidate>();
  const add = (candidate: string): void => {
    if (typeof candidate !== 'string' || candidate.trim() === '') {
      return;
    }
    let stats;
    try {
      stats = statSync(candidate);
    } catch {
      return;
    }
    if (!stats.isFile()) {
      return;
    }
    const executable = path.normalize(candidate);
    const key = process.platform === 'win32' ? executable.toLowerCase() : executable;
    if (found.has(key)) {
      return;
    }
    found.set(key, {
      executable,
      label: candidateLabel(workspaceRoot, executable),
      builtAtMs: stats.mtimeMs,
      size: stats.size,
      description: formatTimestamp(stats.mtimeMs) + ' · ' + formatBytes(stats.size),
    });
  };

  for (const directory of candidateDirectories(workspaceRoot)) {
    for (const name of EXECUTABLE_NAMES) {
      add(path.join(directory, name));
    }
  }
  for (const candidate of extra) {
    add(candidate);
  }

  return [...found.values()].sort((left, right) => {
    if (right.builtAtMs !== left.builtAtMs) {
      return right.builtAtMs - left.builtAtMs;
    }
    return left.label.localeCompare(right.label);
  });
}

/**
 * 写进 `henosis.executable` 的值：工作区内用相对路径（可随仓库迁移），
 * 工作区外用绝对路径。
 */
export function toSettingValue(workspaceRoot: string, executable: string): string {
  const relative = path.relative(workspaceRoot, executable);
  return relative === '' || relative.startsWith('..') ? executable : relative;
}

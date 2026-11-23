/**
 * 工具链定位：按 **ADR 0029**（`docs/decisions/0029-toolchain-config.md`）解析 `henosis.toml`。
 *
 * 规则（与 CLI / 构建脚本一致，先到先得、不合并）：
 *
 *   1. 环境变量 `HENOSIS_EXE`（**文件存在才用**；相对路径按工作区根解析）
 *   2. 最近的 `henosis.toml` 的 `[toolchain].executable`
 *      （相对路径**相对 henosis.toml 所在目录**解析 —— 这一条最容易写错）
 *   3. 设置 `henosis.executable`
 *   4. `PATH` 上的 `henosis`
 *   5. 都没有 → 保留命令名 `henosis`（spawn 报 ENOENT，错误里能直接看到）
 *
 * 查找方式：从**入口文件所在目录**向上逐级找 `henosis.toml`，取最近的一个
 * （编辑器里入口文件 = 当前活动 .henosis 文档；没有文档时由调用方传工作区根）。
 * 不做多文件合并。
 *
 * 错误处理（ADR 0029「错误处理」表）：
 *   - 文件不存在 → 用默认值，静默；
 *   - TOML 语法错误 → 报错并指出行号，**不回退默认值**（{@link ToolchainResolution.executable} 为空串）；
 *   - 未知的键 → 警告，继续；
 *   - 未知的段 → 忽略（视为预留段）；
 *   - `executable` 指向不存在 → 报错并说明**尝试过的绝对路径**，同样不回退。
 *
 * 纯 Node 逻辑，不 import `vscode`：`tools/degradation-check` 直接单测。
 */

import { readFileSync, statSync } from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { expandVariables, resolveSettingExecutable } from './format';
import { parseToml, type TomlDocument } from './toml';

/** 可执行文件的命中来源。写进日志与能力文档，用来回答「现在跑的到底是哪一个」。 */
export type ExecutableSource = 'env' | 'toml' | 'setting' | 'path' | 'default';

/** 一条带行号的工具链诊断（行号 0 表示与具体行无关，例如读文件失败）。 */
export interface ToolchainDiagnostic {
  readonly line: number;
  readonly message: string;
}

/** `henosis.toml` 的文件名。 */
export const CONFIG_FILE_NAME = 'henosis.toml';

/** 已定段 → 允许的键；其它键给警告（ADR 0029）。根段（空串）同样适用。 */
const KNOWN_KEYS: Readonly<Record<string, readonly string[]>> = {
  '': [],
  toolchain: ['executable'],
  project: ['entry'],
};

/** 预留段：键一律忽略，不警告（ADR 0029「预留段里的键：解析时忽略，不报错」）。 */
const RESERVED_SECTIONS: ReadonlySet<string> = new Set(['build', 'lint', 'format', 'dependencies']);

export interface ToolchainInput {
  /** 入口文件所在目录（活动 .henosis 文档所在目录；没有文档时传工作区根）。 */
  readonly startDir?: string;
  /** 环境变量表；默认 `process.env`。 */
  readonly env?: Record<string, string | undefined>;
  /** 设置 `henosis.executable` 的原始值。 */
  readonly settingValue?: string;
  /** 工作区根：仅用于展开 `${workspaceFolder}` 与 `HENOSIS_EXE` 的相对路径。 */
  readonly workspaceRoot?: string;
  /** 是否向上查找 `henosis.toml`（默认 true）。 */
  readonly findConfig?: boolean;
  /** 显式指定 `henosis.toml`（跳过查找；离线校验用）。 */
  readonly configPath?: string;
}

export interface ToolchainResolution {
  /** 解析结果：绝对路径，或没法解析时的命令名；**语法错误时为空串**（调用方不得启动任何东西）。 */
  readonly executable: string;
  readonly source: ExecutableSource;
  /** 命中来源的原始值（环境变量值 / toml 里的值 / 设置值）。 */
  readonly raw: string;
  /** 参与解析的 `henosis.toml`（找到就给，哪怕最后不是它决定的）。 */
  readonly tomlPath?: string;
  /** `[project].entry`（相对 toml 目录解析）。本任务用不到，留给后续命令。 */
  readonly projectEntry?: string;
  /** 致命问题：语法错误、类型错误、`executable` 指向不存在。 */
  readonly errors: readonly ToolchainDiagnostic[];
  /** 非致命问题：未知的键等。 */
  readonly warnings: readonly ToolchainDiagnostic[];
}

function isExistingFile(filePath: string): boolean {
  try {
    return statSync(filePath).isFile();
  } catch {
    return false;
  }
}

/**
 * 从 `startDir` 向上逐级查找 `henosis.toml`，返回最近的一个（绝对路径）。
 * 找不到（或没有起始目录）返回 undefined，静默。
 */
export function findToolchainConfig(startDir: string | undefined): string | undefined {
  if (startDir === undefined || startDir.trim() === '') {
    return undefined;
  }
  let current = path.resolve(startDir);
  for (;;) {
    const candidate = path.join(current, CONFIG_FILE_NAME);
    if (isExistingFile(candidate)) {
      return candidate;
    }
    const parent = path.dirname(current);
    if (parent === current) {
      return undefined;
    }
    current = parent;
  }
}

interface LoadedConfig {
  readonly tomlPath: string;
  readonly document?: TomlDocument;
  readonly errors: ToolchainDiagnostic[];
  readonly warnings: ToolchainDiagnostic[];
}

/** 读 + 解析一份 `henosis.toml`，并把「未知的键」升成警告。 */
function loadConfig(tomlPath: string): LoadedConfig {
  let text: string;
  try {
    text = readFileSync(tomlPath, 'utf8');
  } catch (error) {
    return {
      tomlPath,
      errors: [
        {
          line: 0,
          message: '无法读取 ' + tomlPath + '：' + (error instanceof Error ? error.message : String(error)),
        },
      ],
      warnings: [],
    };
  }
  const document = parseToml(text);
  if (document.errors.length > 0) {
    // 语法错误：原样上报（带行号），并且**不再**从这里取值。
    return { tomlPath, document, errors: [...document.errors], warnings: [] };
  }
  const warnings: ToolchainDiagnostic[] = [];
  for (const table of document.tables.values()) {
    if (RESERVED_SECTIONS.has(table.name)) {
      continue;
    }
    const known = KNOWN_KEYS[table.name];
    if (known === undefined) {
      // 未知的段：视为预留段，整段忽略，不警告。
      continue;
    }
    for (const [key, value] of table.values) {
      if (!known.includes(key)) {
        const qualified = table.name === '' ? key : table.name + '.' + key;
        warnings.push({ line: value.line, message: '未知的键 "' + qualified + '"，已忽略' });
      }
    }
  }
  warnings.sort((left, right) => left.line - right.line);
  return { tomlPath, document, errors: [], warnings };
}

/** 相对 toml 所在目录解析（绝对路径原样规范化；`~` 展开为 home）。 */
function resolveAgainst(baseDir: string, value: string): string {
  const expanded = value.startsWith('~') ? path.join(os.homedir(), value.slice(1)) : value;
  return path.isAbsolute(expanded) ? path.normalize(expanded) : path.normalize(path.resolve(baseDir, expanded));
}

/** `HENOSIS_EXE`：相对路径按工作区根解析；命令名走 PATH。存在才用。 */
function resolveEnvExecutable(
  raw: string,
  workspaceRoot: string | undefined,
  env: Record<string, string | undefined>,
): string | undefined {
  if (path.isAbsolute(raw) || /[\\/]/.test(raw) || raw.startsWith('.') || raw.startsWith('~')) {
    const base = workspaceRoot !== undefined && workspaceRoot.trim() !== '' ? workspaceRoot : process.cwd();
    const resolved = resolveAgainst(base, raw);
    return isExistingFile(resolved) ? resolved : undefined;
  }
  const resolved = resolveSettingExecutable(raw, workspaceRoot, env);
  return resolved.source === 'path' ? resolved.executable : undefined;
}

/**
 * 按 ADR 0029 解析可执行文件。永远返回结果对象（不抛异常），
 * 错误与警告交给调用方去记日志 / 提示。
 */
export function resolveToolchain(input: ToolchainInput = {}): ToolchainResolution {
  const env = input.env ?? process.env;
  const workspaceRoot =
    input.workspaceRoot !== undefined && input.workspaceRoot.trim() !== '' ? input.workspaceRoot : undefined;

  // ---- 1. 找并解析 henosis.toml（即使不是它决定，也要把错误 / 警告报出来）----
  const errors: ToolchainDiagnostic[] = [];
  const warnings: ToolchainDiagnostic[] = [];
  let config: LoadedConfig | undefined;
  if (input.configPath !== undefined) {
    const explicit = path.resolve(input.configPath);
    if (isExistingFile(explicit)) {
      config = loadConfig(explicit);
    }
  } else if (input.findConfig !== false) {
    const found = findToolchainConfig(input.startDir ?? workspaceRoot);
    if (found !== undefined) {
      config = loadConfig(found);
    }
  }
  if (config !== undefined) {
    errors.push(...config.errors);
    warnings.push(...config.warnings);
  }
  const tomlPath = config?.tomlPath;
  const tomlDir = tomlPath === undefined ? undefined : path.dirname(tomlPath);
  const parsed = config?.document;

  // `[project].entry`：本任务不用，但按 ADR 读出来（相对 toml 目录）。
  let projectEntry: string | undefined;
  if (parsed !== undefined && tomlDir !== undefined && config?.errors.length === 0) {
    const entry = parsed.tables.get('project')?.values.get('entry');
    if (entry !== undefined) {
      if (entry.kind === 'string' && entry.text.trim() !== '') {
        projectEntry = resolveAgainst(tomlDir, expandVariables(entry.text.trim(), workspaceRoot, env));
      } else {
        warnings.push({ line: entry.line, message: '[project].entry 必须是字符串，已忽略' });
      }
    }
  }

  const base = { tomlPath, projectEntry, errors, warnings } as const;

  // ---- 2. 环境变量 HENOSIS_EXE ----
  const envRaw = expandVariables((env.HENOSIS_EXE ?? '').trim(), workspaceRoot, env).trim();
  if (envRaw !== '') {
    const resolved = resolveEnvExecutable(envRaw, workspaceRoot, env);
    if (resolved !== undefined) {
      return { ...base, executable: resolved, source: 'env', raw: envRaw };
    }
  }

  // ---- 2.5 TOML 语法错误：报错并挡住，**不回退默认值**（env 已经先到先得，排在它前面）----
  if (config !== undefined && config.errors.length > 0) {
    return { ...base, executable: '', source: 'toml', raw: '' };
  }

  // ---- 3. henosis.toml 的 [toolchain].executable ----
  if (parsed !== undefined && config?.errors.length === 0) {
    const value = parsed.tables.get('toolchain')?.values.get('executable');
    if (value !== undefined) {
      if (value.kind !== 'string') {
        errors.push({ line: value.line, message: '[toolchain].executable 必须是字符串' });
        // 配置写错：不回退默认值（ADR 0029）。
        return { ...base, executable: '', source: 'toml', raw: '' };
      }
      const expanded = expandVariables(value.text, workspaceRoot, env).trim();
      if (expanded === '') {
        errors.push({ line: value.line, message: '[toolchain].executable 不能为空' });
        return { ...base, executable: '', source: 'toml', raw: '' };
      }
      // 关键差异：相对路径相对 **henosis.toml 所在目录**，不是工作区根。
      const absolute = resolveAgainst(tomlDir ?? workspaceRoot ?? process.cwd(), expanded);
      if (!isExistingFile(absolute)) {
        errors.push({
          line: value.line,
          message: '[toolchain].executable 指向的文件不存在：' + absolute + '（尝试过的路径：' + absolute + '）',
        });
        // 仍然返回这个路径：错误信息、日志与能力文档里都能看到它，且不回退默认值。
        return { ...base, executable: absolute, source: 'toml', raw: value.text };
      }
      return { ...base, executable: absolute, source: 'toml', raw: value.text };
    }
  }

  // ---- 4. 设置 / PATH / 默认 ----
  const setting = resolveSettingExecutable(input.settingValue, workspaceRoot, env);
  return { ...base, executable: setting.executable, source: setting.source, raw: setting.raw };
}

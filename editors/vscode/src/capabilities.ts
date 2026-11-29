/**
 * 服务端能力快照与 Markdown 渲染。
 *
 * 这一层不 import `vscode`：命令只负责 `openTextDocument` + `showTextDocument`，
 * 内容怎么渲染全在这里，因此可以离线断言（`tools/degradation-check`）。
 *
 * 定位：文档里的每一项都来自**服务端的 `initialize` 结果**或扩展自己的进程状态，
 * 没有任何一条补全 / 诊断 / 格式化 / 语义分类规则。
 */

import { formatBytes, formatTimestamp } from './humanize';
import type { PreparedServer } from './supervisor';
import type { ExecutableSource, ToolchainDiagnostic } from './toolchain';

/** 命令 id：`Henosis: Server Capabilities`。 */
export const CAPABILITIES_COMMAND_ID = 'henosis.showServerCapabilities';

/** 扩展内置的服务端 API 上限；服务端更高时**只警告、不阻断**。 */
export const SUPPORTED_SERVER_API = 1;

/** `experimental.henosis.api` 缺失或类型不对时按 1 处理。 */
export const DEFAULT_SERVER_API = 1;

/** 扩展当前渲染出来的那份快照。 */
export interface CapabilitySnapshot {
  /** `initialize` 的 result；undefined 表示还没就绪。 */
  readonly initializeResult?: unknown;
  /** 语言服务器当前是否可用。 */
  readonly available: boolean;
  /** 是否已放弃自动重连（降级）。 */
  readonly degraded: boolean;
  /** 累计启动次数（含首次）。 */
  readonly starts: number;
  /** 最近一次启动的时间戳。 */
  readonly startedAt?: number;
  /** 实际运行的可执行文件（副本信息在这里）。 */
  readonly prepared?: PreparedServer;
  /** 解析出来的可执行文件：绝对路径，或未解析时的命令名。 */
  readonly executable: string;
  readonly executableSource: ExecutableSource;
  /** 持久化日志路径；空串表示不可用。 */
  readonly logPath: string;
  /** 参与解析的 henosis.toml（找到就给，哪怕最后不是它决定的）。 */
  readonly tomlPath?: string;
  /** 工具链配置的致命问题（ADR 0029：语法错误 / executable 指向不存在）。 */
  readonly toolchainErrors?: readonly ToolchainDiagnostic[];
  /** 工具链配置的警告（未知的键等）。 */
  readonly toolchainWarnings?: readonly ToolchainDiagnostic[];
  /** 未就绪时的补充原因（例如 henosis.lsp.enabled = false）。 */
  readonly notReadyReason?: string;
}

/** 安全地把 unknown 收窄成普通对象（服务端能力字段可能整段缺失或类型不对）。 */
function asRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

/**
 * 读服务端 API 版本：`initializeResult.capabilities.experimental.henosis.api`。
 *
 * 缺失、非整数、小于 1 一律按 {@link DEFAULT_SERVER_API} 处理 ——
 * 服务端可能还没实现这个字段，也可能把类型写成字符串，扩展**必须容忍**。
 */
export function readServerApi(initializeResult: unknown): number {
  const capabilities = asRecord(asRecord(initializeResult)?.['capabilities']);
  const experimental = asRecord(capabilities?.['experimental']);
  const henosis = asRecord(experimental?.['henosis']);
  const api = henosis?.['api'];
  return typeof api === 'number' && Number.isInteger(api) && api >= 1 ? api : DEFAULT_SERVER_API;
}

export interface ServerInfo {
  readonly name: string;
  readonly version: string;
}

/** `serverInfo`：缺失时给出明确的占位，而不是空白单元格。 */
export function readServerInfo(initializeResult: unknown): ServerInfo {
  const info = asRecord(asRecord(initializeResult)?.['serverInfo']);
  const name = info?.['name'];
  const version = info?.['version'];
  return {
    name: typeof name === 'string' && name !== '' ? name : '(未声明)',
    version: typeof version === 'string' && version !== '' ? version : '(未声明)',
  };
}

/** 可执行文件来源的中文说明。 */
export function describeExecutableSource(source: ExecutableSource): string {
  switch (source) {
    case 'env':
      return '环境变量 HENOSIS_EXE';
    case 'toml':
      return 'henosis.toml 的 [toolchain].executable（ADR 0029）';
    case 'setting':
      return '设置 henosis.executable';
    case 'path':
      return 'PATH 上的 henosis';
    default:
      return '默认命令名 henosis（PATH 上未找到）';
  }
}

interface ProviderRow {
  readonly name: string;
  readonly state: string;
  readonly detail: string;
}

interface Described {
  readonly state: string;
  readonly detail: string;
}

function describePresence(value: unknown): Described {
  if (value === undefined || value === null) {
    return { state: '未声明', detail: '服务端没有声明该能力' };
  }
  if (value === false) {
    return { state: '已关闭', detail: '服务端显式关闭' };
  }
  if (value === true) {
    return { state: '已声明', detail: '—' };
  }
  return { state: '已声明', detail: '以选项对象声明' };
}

function describeCompletion(value: unknown): Described {
  const record = asRecord(value);
  if (record === undefined) {
    return value === undefined || value === null
      ? { state: '未声明', detail: '服务端没有声明补全' }
      : { state: '已声明', detail: '—' };
  }
  const raw = record['triggerCharacters'];
  const triggers = Array.isArray(raw) ? raw.filter((item) => typeof item === 'string') : [];
  const resolveProvider = record['resolveProvider'] === true;
  const triggerText = triggers.length === 0 ? '（无）' : triggers.join(' ');
  return {
    state: '已声明',
    detail: 'triggerCharacters ' + triggerText + '；resolveProvider ' + (resolveProvider ? '是' : '否'),
  };
}

function describeSemanticTokens(value: unknown): Described {
  const record = asRecord(value);
  if (record === undefined) {
    return value === undefined || value === null
      ? { state: '未声明', detail: '服务端没有声明语义高亮' }
      : { state: '已声明', detail: '—' };
  }
  const enabled = (key: string): boolean => {
    const option = record[key];
    return option === true || asRecord(option) !== undefined;
  };
  return {
    state: '已声明',
    detail:
      'full ' +
      (enabled('full') ? '是' : '否') +
      ' / range ' +
      (enabled('range') ? '是' : '否') +
      ' / delta ' +
      (enabled('delta') ? '是' : '否'),
  };
}

function describeDiagnostics(value: unknown): Described {
  const record = asRecord(value);
  if (record === undefined) {
    return value === undefined || value === null
      ? { state: '未声明', detail: '当前由服务端推送 textDocument/publishDiagnostics' }
      : { state: '已声明', detail: '—' };
  }
  const flag = (key: string): string => (record[key] === true ? '是' : '否');
  return {
    state: '已声明',
    detail:
      'interFileDependencies ' + flag('interFileDependencies') + ' / workspaceDiagnostics ' + flag('workspaceDiagnostics'),
  };
}

/**
 * 类型灰字（inlayHint）：服务端声明成 `{ resolveProvider }`，不是裸 true。
 *
 * 明细只报 resolveProvider —— 这是客户端唯一会据此改变行为的一项
 * （false 表示一次请求就拿到完整 label，不会再发 resolve 往返）。
 */
function describeInlayHint(value: unknown): Described {
  const record = asRecord(value);
  if (record === undefined) {
    return value === undefined || value === null
      ? { state: '未声明', detail: '服务端没有声明类型提示' }
      : { state: '已声明', detail: '—' };
  }
  return {
    state: '已声明',
    detail: 'resolveProvider ' + (record['resolveProvider'] === true ? '是' : '否'),
  };
}

/** 需要专门渲染细节的能力；名单里其余项一律走 {@link describePresence}。 */
const DETAIL_DESCRIBERS: Partial<Record<CapabilityProvider, (value: unknown) => Described>> = {
  completionProvider: describeCompletion,
  semanticTokensProvider: describeSemanticTokens,
  diagnosticProvider: describeDiagnostics,
  inlayHintProvider: describeInlayHint,
};

/**
 * 能力摘要要列出的**唯一名单**（顺序固定，便于肉眼对照）。
 *
 * 这是本文件的单一事实源：{@link capabilityRows} 只按这份名单出行，
 * `tools/degradation-check/run-capabilities.mjs` 也**直接引用它**来断言文档内容，
 * 因此「扩展要展示哪些能力」只有这一个地方可改。
 *
 * 名单比服务端已声明的多出几项是**故意的**：没声明的项会渲染成「未声明」，
 * 让用户一眼看到扩展支持到哪、服务端还缺哪（服务端真声明了什么，以 `initialize` 结果为准）。
 */
export const CAPABILITY_PROVIDERS = [
  // 早已落地的 7 项。
  'completionProvider',
  'semanticTokensProvider',
  'documentFormattingProvider',
  'documentSymbolProvider',
  'hoverProvider',
  'definitionProvider',
  'diagnosticProvider',
  // 服务端已实现但摘要一直没列出的项（codeAction / foldingRange 由 lsp.rs 声明）。
  'foldingRangeProvider',
  'codeActionProvider',
  // 阶段 3：推断类型灰字（lsp.rs 声明 inlayHintProvider.resolveProvider = false）。
  'inlayHintProvider',
  // L3 项：服务端声明之前先如实显示「未声明」。
  'signatureHelpProvider',
  'referencesProvider',
  'renameProvider',
  // 阶段 5：语义引用高亮 + 跳到类型定义（都由 lsp.rs 声明）。
  'documentHighlightProvider',
  'typeDefinitionProvider',
] as const;

export type CapabilityProvider = (typeof CAPABILITY_PROVIDERS)[number];

/**
 * 能力摘要表的行（顺序与 {@link CAPABILITY_PROVIDERS} 一致）。
 *
 * 只遍历名单，不再手写第二份 provider 名称 —— 过去那份硬编码列表就落后过服务端。
 */
export function capabilityRows(initializeResult: unknown): ProviderRow[] {
  const capabilities = asRecord(asRecord(initializeResult)?.['capabilities']);
  return CAPABILITY_PROVIDERS.map((name) => {
    const value = capabilities?.[name];
    const describe = DETAIL_DESCRIBERS[name] ?? describePresence;
    const described = describe(value);
    return { name, state: described.state, detail: described.detail };
  });
}

/** 表格单元格里的竖线必须转义，否则 Markdown 表格会串列。 */
function cell(text: string): string {
  return text.replace(/[|]/g, '\\|').replace(/[\r\n]+/g, ' ');
}

function markdownCell(key: string, value: string): string {
  return '| ' + cell(key) + ' | ' + cell(value) + ' |';
}

function serverRows(snapshot: CapabilitySnapshot): string[] {
  const info = readServerInfo(snapshot.initializeResult);
  const api = readServerApi(snapshot.initializeResult);
  const prepared = snapshot.prepared;
  const lines: string[] = [];
  lines.push(markdownCell('serverInfo.name', info.name));
  lines.push(markdownCell('serverInfo.version', info.version));
  lines.push(markdownCell('服务端 API 版本', 'v' + String(api)));
  lines.push(markdownCell('扩展支持上限', 'v' + String(SUPPORTED_SERVER_API)));
  lines.push(
    markdownCell(
      'API 兼容性',
      api > SUPPORTED_SERVER_API
        ? '服务端高于扩展支持上限，部分功能可能不可用；请升级扩展'
        : '服务端 API 不高于扩展支持上限',
    ),
  );
  lines.push(markdownCell('可执行文件来源', describeExecutableSource(snapshot.executableSource)));
  lines.push(
    markdownCell(
      'henosis.toml',
      snapshot.tomlPath === undefined
        ? '未找到（向上逐级查找；用设置 / PATH）'
        : snapshot.tomlPath,
    ),
  );
  lines.push(markdownCell('可执行文件', snapshot.executable === '' ? '(未解析)' : snapshot.executable));
  if (prepared === undefined) {
    lines.push(markdownCell('实际运行', '(尚未启动)'));
    lines.push(markdownCell('源构建时间', '—'));
    lines.push(markdownCell('源大小', '—'));
  } else if (prepared.copied) {
    lines.push(markdownCell('实际运行', '副本 ' + prepared.spawnPath));
    lines.push(
      markdownCell(
        '源构建时间',
        prepared.sourceMtimeMs === undefined ? '(未知)' : formatTimestamp(prepared.sourceMtimeMs),
      ),
    );
    lines.push(markdownCell('源大小', prepared.sourceSize === undefined ? '(未知)' : formatBytes(prepared.sourceSize)));
  } else {
    lines.push(markdownCell('实际运行', '直接运行源文件 ' + prepared.spawnPath + '（' + (prepared.reason ?? '未复制') + '）'));
    lines.push(markdownCell('源构建时间', '直接运行源文件'));
    lines.push(markdownCell('源大小', '直接运行源文件'));
  }
  lines.push(markdownCell('启动时间', snapshot.startedAt === undefined ? '(尚未启动)' : formatTimestamp(snapshot.startedAt)));
  lines.push(
    markdownCell(
      '状态',
      snapshot.available ? '可用' : snapshot.degraded ? '已降级（自动重连已放弃）' : '未就绪',
    ),
  );
  lines.push(
    markdownCell(
      '启动次数',
      String(snapshot.starts) + ' 次（重启 ' + String(Math.max(0, snapshot.starts - 1)) + ' 次）',
    ),
  );
  lines.push(markdownCell('日志', snapshot.logPath === '' ? '(不可用)' : snapshot.logPath));
  return lines;
}

const NOT_READY_SKIP = ['| serverInfo.', '| 服务端 API 版本', '| 扩展支持上限', '| API 兼容性'];

/** 工具链配置诊断小节（没有错误也没有警告时返回空数组）。 */
function toolchainSection(snapshot: CapabilitySnapshot): string[] {
  const errors = snapshot.toolchainErrors ?? [];
  const warnings = snapshot.toolchainWarnings ?? [];
  if (errors.length === 0 && warnings.length === 0) {
    return [];
  }
  const lines: string[] = ['## 工具链配置诊断', ''];
  for (const error of errors) {
    lines.push('- 错误' + (error.line > 0 ? '（第 ' + String(error.line) + ' 行）' : '') + '：' + error.message);
  }
  for (const warning of warnings) {
    lines.push('- 警告' + (warning.line > 0 ? '（第 ' + String(warning.line) + ' 行）' : '') + '：' + warning.message);
  }
  lines.push('');
  if (errors.length > 0) {
    lines.push('> 配置有误时扩展**不回退**到设置 / PATH（ADR 0029）：先按上面的行号修好 henosis.toml。');
    lines.push('');
  }
  return lines;
}

/**
 * 渲染能力文档（Markdown）。
 *
 * 未就绪时**不抛错**：输出「语言服务器未就绪」+ 日志路径 + 可执行文件信息，
 * 让用户能自己接着排查（这正是最需要这份文档的时刻）。
 */
export function renderCapabilitiesMarkdown(snapshot: CapabilitySnapshot): string {
  const lines: string[] = [];
  lines.push('# Henosis 服务端能力');
  lines.push('');
  lines.push('> 本文档由扩展根据语言服务器 initialize 的 result 与本地进程状态生成，每次执行命令都重新读取。');
  lines.push('> 补全 / 诊断 / 格式化 / 语义高亮**全部由 henosis 可执行文件提供**，扩展不含任何语言规则。');
  lines.push('');

  const ready = snapshot.available && snapshot.initializeResult !== undefined;
  if (!ready) {
    lines.push('## 语言服务器未就绪');
    lines.push('');
    lines.push('- 状态：' + (snapshot.available ? '进程可用但还没有 initialize 结果' : '不可用'));
    const reason =
      snapshot.notReadyReason !== undefined && snapshot.notReadyReason !== ''
        ? snapshot.notReadyReason
        : snapshot.available
          ? '已经拿到进程，但 initialize 结果还没到'
          : '语言服务器尚未就绪（可能正在重连；见日志，或执行「Henosis: Restart Language Server」重试）';
    lines.push('- 原因：' + reason);
    lines.push('- 日志：' + (snapshot.logPath === '' ? '(不可用)' : snapshot.logPath));
    lines.push('- 可执行文件：' + (snapshot.executable === '' ? '(未解析)' : snapshot.executable));
    lines.push('- 可执行文件来源：' + describeExecutableSource(snapshot.executableSource));
    lines.push('- 启动次数：' + String(snapshot.starts));
    lines.push('');
    lines.push('## 可执行文件');
    lines.push('');
    lines.push('| 项 | 值 |');
    lines.push('|---|---|');
    for (const line of serverRows(snapshot)) {
      if (NOT_READY_SKIP.some((prefix) => line.startsWith(prefix))) {
        continue;
      }
      lines.push(line);
    }
    lines.push('');
    lines.push(...toolchainSection(snapshot));
    lines.push('语言服务器就绪后重新执行「Henosis: Server Capabilities」即可看到能力摘要。');
    lines.push('');
    return lines.join('\n');
  }

  lines.push('## 服务端');
  lines.push('');
  lines.push('| 项 | 值 |');
  lines.push('|---|---|');
  for (const line of serverRows(snapshot)) {
    lines.push(line);
  }
  lines.push('');
  lines.push('## 能力摘要');
  lines.push('');
  lines.push('| 能力 | 状态 | 细节 |');
  lines.push('|---|---|---|');
  for (const provider of capabilityRows(snapshot.initializeResult)) {
    lines.push('| ' + cell(provider.name) + ' | ' + cell(provider.state) + ' | ' + cell(provider.detail) + ' |');
  }
  lines.push('');
  lines.push(...toolchainSection(snapshot));
  lines.push('细节里的取值全部来自服务端声明；扩展不追加 triggerCharacters，也不改写 kind / detail。');
  lines.push('');
  return lines.join('\n');
}

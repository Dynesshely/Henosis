/**
 * 状态栏状态模型（纯逻辑，**不 import vscode**）。
 *
 * 这一层只做一件事：把「扩展自己知道的事实」翻译成状态栏的 text / command / tooltip。
 * 事实只有四类 —— 服务器处于哪个阶段、可执行文件从哪来、命中的 henosis.toml、
 * 服务端 API 版本与已运行时长（都来自 capabilities.ts 的同一份快照取数逻辑）。
 *
 * **不推断语言语义**：这里没有一个字节涉及补全 / 诊断 / 语法 / 类型。
 *
 * 拆出来的原因：文案与点击行为的对应关系可以离线断言
 * （`tools/ux-check/run-statusbar.mjs` 直接 require 打包产物，不需要 VS Code）。
 */

import {
  CAPABILITIES_COMMAND_ID,
  SUPPORTED_SERVER_API,
  describeExecutableSource,
  readServerApi,
  type CapabilitySnapshot,
} from './capabilities';

/** 语言 id，与 package.json 的 contributes.languages 一致。 */
export const LANGUAGE_ID = 'henosis';

/** 手动重启命令 id（package.json contributes.commands 与 extension.ts 共用）。 */
export const RESTART_COMMAND_ID = 'henosis.restartLanguageServer';

/** 语言服务器总开关的设置键。 */
export const SETTING_LSP_ENABLED = 'henosis.lsp.enabled';

/** VS Code 内置的「打开设置」命令。 */
export const OPEN_SETTINGS_COMMAND_ID = 'workbench.action.openSettings';

/** 状态栏显示的状态阶段。 */
export type ServerPhase = 'starting' | 'ready' | 'degraded' | 'disabled' | 'reconnecting';

/**
 * 状态栏的**输入**：只来自扩展自己观察到的事实。
 *
 * - `starting`：已经拉起进程 / 正在拉起，还没就绪；
 * - `ready`：initialize 成功且进程仍在；
 * - `degraded`：服务器不可用，或已放弃自动重连；
 * - `disabled`：设置里关掉了 `henosis.lsp.enabled`；
 * - `reconnecting`：崩溃后的退避重连中，带本次与预算次数。
 */
export interface StatusState {
  readonly phase: ServerPhase;
  /** 仅 `reconnecting`：本次是第几次重连。 */
  readonly attempt?: number;
  /** 仅 `reconnecting`：本故障周期的重连预算。 */
  readonly maxAttempts?: number;
}

/** 状态上报口：client 通过它告诉控制器「现在处于哪个阶段」，不碰 UI。 */
export type StatusReporter = (state: StatusState) => void;

/**
 * 带参数的命令描述。
 *
 * 状态项点击「打开设置」需要带设置键，所以 command 不总是字符串 ——
 * 这与 VS Code `StatusBarItem.command: string | Command` 的契约一致。
 */
export interface StatusCommand {
  readonly title: string;
  readonly command: string;
  readonly arguments?: readonly string[];
}

/** 状态栏要渲染的三个字段。 */
export interface StatusView {
  readonly text: string;
  readonly command: string | StatusCommand;
  readonly tooltip: string;
}

/** 除「重连中」外的固定文案（短，避免占满底栏）。 */
export const STATUS_PHASE_TEXT: Readonly<Record<Exclude<ServerPhase, 'reconnecting'>, string>> = {
  starting: '$(sync~spin) Henosis 启动中',
  ready: '$(check) Henosis 就绪',
  degraded: '$(warning) Henosis 已降级',
  disabled: '$(circle-slash) Henosis 已关闭',
};

/** 状态栏文案；「重连中」带次数信息。 */
export function renderStatusText(state: StatusState): string {
  if (state.phase === 'reconnecting') {
    return '$(sync~spin) Henosis 重连中（' + String(state.attempt ?? 0) + ' / ' + String(state.maxAttempts ?? 0) + '）';
  }
  return STATUS_PHASE_TEXT[state.phase];
}

/**
 * 点击行为：
 *   - 就绪 → 打开服务端能力文档；
 *   - 启动中 / 降级 / 重连中 → 手动重启（清零预算、立刻重连）;
 *   - 已关闭 → 打开 `henosis.lsp.enabled` 设置。
 */
export function renderStatusCommand(state: StatusState): string | StatusCommand {
  switch (state.phase) {
    case 'ready':
      return CAPABILITIES_COMMAND_ID;
    case 'disabled':
      return {
        title: '打开设置',
        command: OPEN_SETTINGS_COMMAND_ID,
        arguments: [SETTING_LSP_ENABLED],
      };
    default:
      return RESTART_COMMAND_ID;
  }
}

/** tooltip 里的状态说明（比状态栏文案多一点上下文）。 */
export function describeStatusPhase(state: StatusState): string {
  switch (state.phase) {
    case 'starting':
      return '启动中（等待 initialize 结果）';
    case 'ready':
      return '就绪';
    case 'degraded':
      return '已降级：服务器不可用或已放弃自动重连，补全 / 诊断 / 语义高亮 / 服务端格式化暂不可用';
    case 'disabled':
      return '已关闭（' + SETTING_LSP_ENABLED + ' = false，仅语法高亮 + CLI 格式化）';
    case 'reconnecting':
      return (
        '重连中（第 ' + String(state.attempt ?? 0) + ' / ' + String(state.maxAttempts ?? 0) + ' 次）'
      );
  }
}

/** 点击提示，与 {@link renderStatusCommand} 一一对应。 */
function describeClickHint(state: StatusState): string {
  switch (state.phase) {
    case 'ready':
      return '点击：查看服务端能力';
    case 'disabled':
      return '点击：打开设置 ' + SETTING_LSP_ENABLED;
    default:
      return '点击：重启语言服务器';
  }
}

/** 服务端 API 版本：就绪前如实写「尚未就绪」，不猜一个版本号。 */
function describeServerApi(snapshot: CapabilitySnapshot): string {
  if (snapshot.initializeResult === undefined) {
    return '尚未就绪（还没有 initialize 结果）';
  }
  return (
    'v' + String(readServerApi(snapshot.initializeResult)) + '（扩展支持上限 v' + String(SUPPORTED_SERVER_API) + '）'
  );
}

/**
 * 状态栏 tooltip：来源 + henosis.toml + 服务端 API + 已运行时长。
 *
 * 这几个字段正是「跑的是哪一个 henosis」最常被误判的地方，所以直接写在 hover 里，
 * 不用先开日志。取数全部复用 capabilities.ts（`readServerApi` /
 * `describeExecutableSource` / 快照字段），这里不另做一套状态推导。
 */
export function renderStatusTooltip(
  state: StatusState,
  snapshot: CapabilitySnapshot | undefined,
  now: number,
  formatDuration: (ms: number) => string,
): string {
  const lines: string[] = ['Henosis 语言服务器', '状态：' + describeStatusPhase(state)];
  if (snapshot !== undefined) {
    lines.push('可执行文件：' + (snapshot.executable === '' ? '(未解析)' : snapshot.executable));
    lines.push(
      '来源：' + snapshot.executableSource + '（' + describeExecutableSource(snapshot.executableSource) + '）',
    );
    if (snapshot.tomlPath !== undefined && snapshot.tomlPath !== '') {
      lines.push('henosis.toml：' + snapshot.tomlPath);
    }
    lines.push('服务端 API：' + describeServerApi(snapshot));
    lines.push(
      '已运行时长：' +
        (snapshot.startedAt === undefined ? '（尚未启动）' : formatDuration(Math.max(0, now - snapshot.startedAt))),
    );
  }
  lines.push(describeClickHint(state));
  return lines.join('\n');
}

/** 组装一份完整的渲染结果（控制器只做赋值，不做判断）。 */
export function renderStatusView(
  state: StatusState,
  snapshot: CapabilitySnapshot | undefined,
  now: number,
  formatDuration: (ms: number) => string,
): StatusView {
  return {
    text: renderStatusText(state),
    command: renderStatusCommand(state),
    tooltip: renderStatusTooltip(state, snapshot, now, formatDuration),
  };
}

/** 可见性规则：只有当前活动编辑器是 henosis 文档时才显示。 */
export function isStatusVisibleForLanguage(languageId: string | undefined): boolean {
  return languageId === LANGUAGE_ID;
}

/**
 * 「运行 / 构建」两条命令：**只把 `henosis` CLI 原样跑起来**。
 *
 * 扩展在这里不做任何编译、求值或参数推断：`run` / `build` 子命令、`--out` 的语义、
 * 诊断文案全部属于可执行文件（纯绑定层）。本文件负责的只有四件事：
 *
 *   1. 可执行文件用 {@link resolveToolchain} 的结果（与语言服务器同一套定位，ADR 0029）；
 *   2. 终端复用：同一目录复用一个名为 `Henosis` 的终端，避免每跑一次堆一个终端；
 *   3. 构建产物**必须**落在 `target/` 下（AGENTS.md 第九条：绝不能落在仓库根）：
 *      有工作区 → `<workspace>/target/henosis-build/<stem><平台后缀>`；
 *      无工作区 → 系统临时目录下的同名子目录；
 *   4. 没有活动 `.henosis` 文档时只给一条信息提示，不报错。
 *
 * 路径与命令行的计算都是纯函数（不 import vscode 的那部分在文件前半段），
 * `tools/ux-check` 直接单测它们。
 */

import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, statSync } from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import * as vscode from 'vscode';
import { LANGUAGE_ID } from './client';

export const RUN_COMMAND_ID = 'henosis.runFile';
export const BUILD_COMMAND_ID = 'henosis.buildFile';
/** 阶段 4d：`henosis test`，输出进**独立**通道，不混进 LSP 日志。 */
export const RUN_TESTS_COMMAND_ID = 'henosis.runTests';

/** 测试输出的独立通道名（传输日志在 `Henosis Language Server`，两者不共用）。 */
export const TESTS_CHANNEL_NAME = 'Henosis Tests';

/** 复用终端的名字（同一工作区始终只有一个）。 */
export const TERMINAL_NAME = 'Henosis';

/** 构建产物目录名（相对工作区根的 `target/`）。 */
export const BUILD_DIR_NAME = 'henosis-build';

/** 等构建产物的上限：编译慢的机器上 `henosis build` 也可能跑上几分钟。 */
export const BUILD_WAIT_TIMEOUT_MS = 180_000;
/** 轮询间隔。 */
export const BUILD_POLL_INTERVAL_MS = 250;
/**
 * 产物 mtime 的允许回拨窗口。
 *
 * 命令刚发出去时终端里的 shell 可能已经在同一秒内写完了文件，mtime 与
 * `startedAt` 的先后关系因此不严格；给 2 秒的容差既不会把上一次构建的旧产物
 * 当成这一次的（旧产物通常早得多），也不会漏掉「快得离谱」的构建。
 */
const ARTIFACT_CLOCK_SKEW_MS = 2_000;

export interface BuildOutputInput {
  /** 源文件绝对路径（决定产物的 stem）。 */
  readonly sourcePath: string;
  /** 工作区根；`undefined` 表示没有工作区（产物落系统临时目录）。 */
  readonly workspaceRoot?: string;
  /** 系统临时目录；默认 {@link os.tmpdir}，离线校验注入。 */
  readonly tmpDir?: string;
  /** 平台；默认 {@link process.platform}，离线校验注入。 */
  readonly platform?: string;
}

export interface BuildOutput {
  /** 产物所在目录（一定在 `target/` 或系统临时目录下）。 */
  readonly directory: string;
  /** 产物完整路径。 */
  readonly file: string;
}

/** 可执行文件后缀：Windows 用 `.exe`，其它平台不加。 */
export function executableSuffix(platform: string = process.platform): string {
  return platform === 'win32' ? '.exe' : '';
}

/**
 * 计算构建产物路径。
 *
 * 有工作区时**必须**落在 `<workspace>/target/henosis-build/` 下：AGENTS.md 第九条
 * 明确禁止 `henosis build` 把 `.c` / `.exe` 丢在仓库根。
 */
export function resolveBuildOutput(input: BuildOutputInput): BuildOutput {
  const platform = input.platform ?? process.platform;
  const stem = path.basename(input.sourcePath, path.extname(input.sourcePath));
  const workspaceRoot = input.workspaceRoot;
  const directory =
    workspaceRoot !== undefined && workspaceRoot.trim() !== ''
      ? path.join(workspaceRoot, 'target', BUILD_DIR_NAME)
      : path.join(input.tmpDir ?? os.tmpdir(), BUILD_DIR_NAME);
  return { directory, file: path.join(directory, stem + executableSuffix(platform)) };
}

/** 不需要引号的 token：路径里最常见的字符集合。 */
const SAFE_TOKEN = /^[A-Za-z0-9_\-.:\\/]+$/;

function needsQuote(token: string): boolean {
  return token === '' || !SAFE_TOKEN.test(token);
}

function quotePowerShell(token: string): string {
  // PowerShell 单引号字符串不做任何展开，内部的 ' 用两个 '' 转义。
  return "'" + token.split("'").join("''") + "'";
}

function quotePosix(token: string): string {
  return "'" + token.split("'").join("'\\''") + "'";
}

/**
 * 拼一条可以粘进终端的命令行。
 *
 * Windows 上被引号包起来的命令需要 PowerShell 的 `&` 调用运算符（`& 'C:\a b\x.exe' run ...`），
 * 否则 PowerShell 会把它当成字符串表达式求值、什么都不跑。简单路径不加引号，便于阅读。
 */
export function terminalCommand(
  executable: string,
  args: readonly string[],
  platform: string = process.platform,
): string {
  const tokens = [executable, ...args];
  const quoted = tokens.map((token) => {
    if (!needsQuote(token)) {
      return token;
    }
    return platform === 'win32' ? quotePowerShell(token) : quotePosix(token);
  });
  if (platform === 'win32' && quoted[0] !== executable) {
    quoted[0] = '& ' + quoted[0];
  }
  return quoted.join(' ');
}

/** `henosis run <文件>`。 */
export function runArguments(sourcePath: string): string[] {
  return ['run', sourcePath];
}

/** `henosis build <文件> --out <产物>`（显式给 `--out`，绝不依赖默认输出位置）。 */
export function buildArguments(sourcePath: string, outputPath: string): string[] {
  return ['build', sourcePath, '--out', outputPath];
}

/**
 * `henosis test <文件>`。
 *
 * 只跑**当前文件**的 test / property / snapshot 块：与 Run File / Build File 一样以活动文档
 * 为单位，不猜项目的入口（`henosis test` 省略路径时按 `[project].entry` 或
 * `examples/runnable` 走，那是 CLI 自己的默认值，扩展不替它决定）。
 */
export function testArguments(sourcePath: string): string[] {
  return ['test', sourcePath];
}

/** `henosis test` 的汇总行：`{passed} passed, {failed} failed`（见 main.rs 的 run_test）。 */
export const TEST_SUMMARY_PATTERN = /^(\d+) passed, (\d+) failed$/;

export interface TestSummary {
  readonly passed: number;
  readonly failed: number;
}

/** 解析汇总行；不是汇总行返回 undefined（其余输出原样留在通道里）。 */
export function parseTestSummaryLine(line: string): TestSummary | undefined {
  const match = TEST_SUMMARY_PATTERN.exec(line.trim());
  if (match === null) {
    return undefined;
  }
  return { passed: Number(match[1]), failed: Number(match[2]) };
}

/** 子进程输出流的最小接口（离线校验注入假进程）。 */
export interface TestStream {
  on(event: 'data', listener: (chunk: unknown) => void): unknown;
}

/** 子进程的最小接口：只要 stdout / stderr / close / error 够用就行。 */
export interface ChildProcessLike {
  readonly stdout?: TestStream | null;
  readonly stderr?: TestStream | null;
  on(event: 'close', listener: (code: number | null) => void): unknown;
  on(event: 'error', listener: (error: Error) => void): unknown;
}

export interface SpawnOptionsLike {
  readonly cwd: string;
  readonly windowsHide: boolean;
}

export type SpawnProcess = (
  executable: string,
  args: readonly string[],
  options: SpawnOptionsLike,
) => ChildProcessLike;

/** 默认实现：真的 spawn，参数原样交给可执行文件（扩展不解析输出之外的任何语义）。 */
const defaultSpawnProcess: SpawnProcess = (executable, args, options) =>
  spawn(executable, [...args], options) as ChildProcessLike;

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * 等构建产物出现。
 *
 * 命令是在**终端**里跑的（用户要看到编译告警），扩展拿不到它的退出码，所以
 * 「成功」只能以产物落地为准：文件存在且 mtime 落在本次构建之后（含 2 秒容差）。
 * 超时不算错误：只提示「没看到产物，请看终端输出」，绝不猜测编译失败的原因。
 */
export async function waitForBuildArtifact(
  file: string,
  startedAt: number,
  timeoutMs: number = BUILD_WAIT_TIMEOUT_MS,
  pollMs: number = BUILD_POLL_INTERVAL_MS,
): Promise<boolean> {
  const deadline = Date.now() + Math.max(0, timeoutMs);
  for (;;) {
    if (existsSync(file)) {
      try {
        if (statSync(file).mtimeMs >= startedAt - ARTIFACT_CLOCK_SKEW_MS) {
          return true;
        }
      } catch {
        // 文件正在被写 / 被杀毒软件锁住：下一轮再看。
      }
    }
    if (Date.now() >= deadline) {
      return false;
    }
    await new Promise((resolve) => setTimeout(resolve, pollMs));
  }
}

/**
 * 终端池：按 **cwd** 复用，名字统一为 {@link TERMINAL_NAME}。
 *
 * 同一工作区（同一个 cwd）反复「运行」只复用同一个终端，历史输出不会被冲掉；
 * 换项目（cwd 不同）才新建。终端被用户关掉后自动从池里移除，下次重新创建。
 */
export class HenosisTerminalPool implements vscode.Disposable {
  private readonly terminals = new Map<string, vscode.Terminal>();
  private readonly disposables: vscode.Disposable[] = [];
  private readonly createTerminal: (options: vscode.TerminalOptions) => vscode.Terminal;
  private disposed = false;

  public constructor(
    createTerminal: (options: vscode.TerminalOptions) => vscode.Terminal = (options) =>
      vscode.window.createTerminal(options),
    onDidCloseTerminal: vscode.Event<vscode.Terminal> = vscode.window.onDidCloseTerminal,
  ) {
    this.createTerminal = createTerminal;
    this.disposables.push(
      onDidCloseTerminal((terminal) => {
        for (const [key, value] of [...this.terminals]) {
          if (value === terminal) {
            this.terminals.delete(key);
          }
        }
      }),
    );
  }

  /** 取（或创建）指定 cwd 的终端。 */
  public acquire(cwd: string): vscode.Terminal {
    const key = terminalKey(cwd);
    const existing = this.terminals.get(key);
    if (existing !== undefined) {
      return existing;
    }
    const terminal = this.createTerminal({ name: TERMINAL_NAME, cwd });
    this.terminals.set(key, terminal);
    return terminal;
  }

  /** 当前池里的终端数（离线校验断言复用行为用）。 */
  public size(): number {
    return this.terminals.size;
  }

  public dispose(): void {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    for (const disposable of this.disposables) {
      disposable.dispose();
    }
    this.disposables.length = 0;
    this.terminals.clear();
  }
}

/** Windows 上路径大小写不敏感：同一个 cwd 不能因为大小写被当成两个终端。 */
function terminalKey(cwd: string): string {
  const normalized = path.normalize(cwd);
  return process.platform === 'win32' ? normalized.toLowerCase() : normalized;
}

/** 命令需要的可执行文件信息（来自 `resolveToolchain`，不是直接读设置）。 */
export interface TaskLaunchSettings {
  /** 已解析的可执行文件；空串表示工具链配置有误。 */
  readonly executable: string;
  /** 工具链错误条数（> 0 表示不要启动任何东西）。 */
  readonly toolchainErrors: number;
}

export interface TaskControllerDeps {
  /** 复用 `extension.readSettings`：同一套 ADR 0029 定位，不另写一套。 */
  readonly resolveSettings: (document: vscode.TextDocument) => TaskLaunchSettings;
  /** 工具链配置有误时的诊断（复用 `reportToolchainConfig`：带行号、只弹一次）。 */
  readonly reportToolchain: (document: vscode.TextDocument) => void;
  /** 输出通道（命令与实际 spawn/终端内容都记一笔，便于排查）。 */
  readonly output: vscode.OutputChannel;
  /**
   * 测试输出的**独立**通道（`Henosis Tests`）。Run / Build 的日志走 {@link output}
   * （`Henosis Language Server`），两者互不混用。不传时本类自己建一个并在 dispose 时释放。
   */
  readonly testOutput?: vscode.OutputChannel;
  readonly terminals?: HenosisTerminalPool;
  readonly tmpDir?: string;
  readonly platform?: string;
  /** 等产物的实现；离线校验注入。 */
  readonly waitForArtifact?: (file: string, startedAt: number, timeoutMs: number) => Promise<boolean>;
  readonly showInformationMessage?: (message: string, ...actions: string[]) => Thenable<string | undefined>;
  readonly showErrorMessage?: (message: string, ...actions: string[]) => Thenable<string | undefined>;
  /** spawn 的实现；离线校验注入假进程（不真的跑 henosis test）。 */
  readonly spawnProcess?: SpawnProcess;
}

/** 两条命令的实现。扩展激活时创建一次，随 `context.subscriptions` 释放。 */
export class TaskController implements vscode.Disposable {
  private readonly deps: TaskControllerDeps;
  private readonly pool: HenosisTerminalPool;
  private readonly platform: string;
  /** 测试输出通道（由扩展传入并登记；离线校验注入记录型通道）。 */
  private testChannel: vscode.OutputChannel | undefined;
  /** 通道是本类自己创建的吗（是则 dispose 时一并释放）。 */
  private readonly ownsTestChannel: boolean;
  /** 同一条命令不并发跑两次。 */
  private testsRunning = false;
  /** 本次测试的 stdout 残行（chunk 可能从行中间切开）。 */
  private testPending = '';
  /** 从汇总行解析出来的结果。 */
  private testSummary: TestSummary | undefined;
  /** spawn 本身失败（ENOENT 等）：close 回调里不再重复报一次失败。 */
  private testSpawnFailed = false;

  public constructor(deps: TaskControllerDeps) {
    this.deps = deps;
    this.pool = deps.terminals ?? new HenosisTerminalPool();
    this.platform = deps.platform ?? process.platform;
    this.testChannel = deps.testOutput;
    this.ownsTestChannel = deps.testOutput === undefined;
  }

  /** 命令 `Henosis: Run File`：`<exe> run <当前文件>`。 */
  public async runActiveFile(): Promise<void> {
    const document = this.activeDocument('运行');
    if (document === undefined) {
      return;
    }
    const settings = this.deps.resolveSettings(document);
    if (!this.ensureExecutable(document, settings, '运行')) {
      return;
    }
    const cwd = this.workingDirectory(document);
    const command = terminalCommand(settings.executable, runArguments(document.uri.fsPath), this.platform);
    this.log('运行：' + command + '（cwd = ' + cwd + '）');
    const terminal = this.pool.acquire(cwd);
    terminal.show(true);
    terminal.sendText(command, true);
  }

  /**
   * 命令 `Henosis: Build File`：`<exe> build <当前文件> --out <target/henosis-build/…>`。
   * 产物落地后给一条带「运行」按钮的信息提示。
   */
  public async buildActiveFile(): Promise<void> {
    const document = this.activeDocument('构建');
    if (document === undefined) {
      return;
    }
    const settings = this.deps.resolveSettings(document);
    if (!this.ensureExecutable(document, settings, '构建')) {
      return;
    }
    const sourcePath = document.uri.fsPath;
    const folder = workspaceFolderRoot(document);
    const target = resolveBuildOutput({
      sourcePath,
      workspaceRoot: folder,
      tmpDir: this.deps.tmpDir,
      platform: this.platform,
    });
    try {
      // AGENTS.md 第九条：产物目录必须先建好，且只会在 target/ 或临时目录下。
      mkdirSync(target.directory, { recursive: true });
    } catch (error) {
      void vscode.window.showErrorMessage(
        'Henosis：无法创建构建输出目录 ' + target.directory + '：' + errorMessage(error),
      );
      return;
    }

    const cwd = this.workingDirectory(document);
    const command = terminalCommand(
      settings.executable,
      buildArguments(sourcePath, target.file),
      this.platform,
    );
    this.log('构建：' + command + '（cwd = ' + cwd + '）');
    const terminal = this.pool.acquire(cwd);
    terminal.show(true);
    terminal.sendText(command, true);

    const startedAt = Date.now();
    const waiter = this.deps.waitForArtifact ?? waitForBuildArtifact;
    const built = await waiter(target.file, startedAt, BUILD_WAIT_TIMEOUT_MS);
    if (!built) {
      this.info(
        'Henosis：已发出构建命令，但 ' +
          Math.round(BUILD_WAIT_TIMEOUT_MS / 1000) +
          ' 秒内没有看到产物 ' +
          target.file +
          '；请查看终端输出。',
      );
      return;
    }
    this.log('构建完成：' + target.file);
    const answer = await this.info('Henosis：构建完成 → ' + target.file, '运行');
    if (answer !== '运行') {
      return;
    }
    terminal.show(true);
    terminal.sendText(terminalCommand(target.file, [], this.platform), true);
  }

  /**
   * 命令 `Henosis: Run Tests`：`<exe> test <当前文件>`，stdout / stderr 进独立输出通道。
   *
   * 复用与 Run / Build **同一套**：`activeDocument` / `resolveSettings` / `ensureExecutable` /
   * `workingDirectory` / `terminalCommand` —— 只有「输出去哪」不同：
   * 命令跑在子进程里（不是终端），因为要读退出码与汇总行；终端那套留给了 Run / Build。
   */
  public async runTests(): Promise<void> {
    const document = this.activeDocument('测试');
    if (document === undefined) {
      return;
    }
    const settings = this.deps.resolveSettings(document);
    if (!this.ensureExecutable(document, settings, '测试')) {
      return;
    }
    if (this.testsRunning) {
      this.info('Henosis：测试已经在运行，等它结束再试。');
      return;
    }
    const channel = this.testsChannel();
    const sourcePath = document.uri.fsPath;
    const cwd = this.workingDirectory(document);
    const args = testArguments(sourcePath);
    channel.appendLine(
      '[tests] ' + terminalCommand(settings.executable, args, this.platform) + '（cwd = ' + cwd + '）',
    );
    channel.show(true);

    this.testsRunning = true;
    this.testSpawnFailed = false;
    this.testPending = '';
    this.testSummary = undefined;
    const spawnProcess = this.deps.spawnProcess ?? defaultSpawnProcess;
    let child: ChildProcessLike;
    try {
      child = spawnProcess(settings.executable, args, { cwd, windowsHide: true });
    } catch (error) {
      this.testsRunning = false;
      channel.appendLine('[tests] 启动失败：' + errorMessage(error));
      void this.reportTestsFailure('启动失败：' + errorMessage(error), channel);
      return;
    }
    child.stdout?.on('data', (chunk) => this.appendTestChunk(channel, chunk));
    child.stderr?.on('data', (chunk) => this.appendTestChunk(channel, chunk));
    child.on('error', (error) => {
      this.testSpawnFailed = true;
      this.testsRunning = false;
      channel.appendLine('[tests] 启动失败：' + errorMessage(error));
      void this.reportTestsFailure('启动失败：' + errorMessage(error), channel);
    });
    child.on('close', (code) => {
      void this.finishTests(channel, code);
    });
  }

  public dispose(): void {
    this.pool.dispose();
    if (this.ownsTestChannel) {
      this.testChannel?.dispose();
      this.testChannel = undefined;
    }
  }

  /** 测试输出通道：优先用扩展传入的那一个。 */
  private testsChannel(): vscode.OutputChannel {
    this.testChannel ??= vscode.window.createOutputChannel(TESTS_CHANNEL_NAME);
    return this.testChannel;
  }

  /** 把 chunk 按行切好写进通道；不完整的尾行留到下一次 / close 时再写。 */
  private appendTestChunk(channel: vscode.OutputChannel, chunk: unknown): void {
    const text =
      typeof chunk === 'string'
        ? chunk
        : Buffer.isBuffer(chunk)
          ? chunk.toString('utf8')
          : String(chunk);
    this.testPending += text;
    const lines = this.testPending.split(/\r?\n/);
    this.testPending = lines.pop() ?? '';
    for (const line of lines) {
      channel.appendLine(line);
      const summary = parseTestSummaryLine(line);
      if (summary !== undefined) {
        this.testSummary = summary;
      }
    }
  }

  private async finishTests(channel: vscode.OutputChannel, code: number | null): Promise<void> {
    if (this.testSpawnFailed) {
      // spawn 失败已经报过：close 只是它的尾巴，不重复提示。
      this.testsRunning = false;
      return;
    }
    this.testsRunning = false;
    if (this.testPending !== '') {
      channel.appendLine(this.testPending);
      this.testPending = '';
    }
    channel.appendLine('[tests] 退出码 ' + (code === null ? 'null（进程被结束）' : String(code)));
    const summary = this.testSummary;
    const detail =
      summary === undefined
        ? ''
        : '（' + String(summary.passed) + ' passed, ' + String(summary.failed) + ' failed）';
    if (code === 0) {
      this.info('Henosis：测试通过' + detail + '。');
      return;
    }
    await this.reportTestsFailure(
      '退出码 ' + (code === null ? 'null' : String(code)) + detail,
      channel,
    );
  }

  private async reportTestsFailure(reason: string, channel: vscode.OutputChannel): Promise<void> {
    const show = this.deps.showErrorMessage ?? vscode.window.showErrorMessage;
    const answer = await show(
      'Henosis：测试失败（' + reason + '）。详见输出通道 ' + TESTS_CHANNEL_NAME + '。',
      '查看输出',
    );
    if (answer === '查看输出') {
      channel.show(true);
    }
  }

  /** 当前活动的 `.henosis` 文档；没有（或没保存）时给一条信息提示并返回 undefined。 */
  private activeDocument(action: string): vscode.TextDocument | undefined {
    const editor = vscode.window.activeTextEditor;
    if (editor === undefined || editor.document.languageId !== LANGUAGE_ID) {
      this.info('Henosis：请先打开一个 .henosis 文件再执行「' + action + '」。');
      return undefined;
    }
    const document = editor.document;
    if (document.uri.scheme !== 'file') {
      this.info('Henosis：请先保存当前文档再执行「' + action + '」（未保存的文档没有文件路径）。');
      return undefined;
    }
    return document;
  }

  /** 可执行文件不可用时不启动任何东西：配置有误就报配置（一次），路径缺失就报缺失。 */
  private ensureExecutable(
    document: vscode.TextDocument,
    settings: TaskLaunchSettings,
    action: string,
  ): boolean {
    if (settings.executable !== '' && settings.toolchainErrors === 0) {
      return true;
    }
    this.deps.reportToolchain(document);
    this.info(
      'Henosis：henosis.toml 配置有误，没有可用的可执行文件，未执行「' +
        action +
        '」。修好配置后再试。',
    );
    return false;
  }

  /** 命令的 cwd：文件所在工作区根；没工作区时用文件所在目录。 */
  private workingDirectory(document: vscode.TextDocument): string {
    const folder = workspaceFolderRoot(document);
    return folder ?? path.dirname(document.uri.fsPath);
  }

  private log(line: string): void {
    this.deps.output.appendLine('[tasks] ' + line);
  }

  private info(message: string, ...actions: string[]): Thenable<string | undefined> {
    const show = this.deps.showInformationMessage ?? vscode.window.showInformationMessage;
    return show(message, ...actions);
  }
}

/** 文档所属工作区根；没有工作区（或文档不在任何文件夹内）时返回 undefined。 */
export function workspaceFolderRoot(document: vscode.TextDocument): string | undefined {
  const folder = vscode.workspace.getWorkspaceFolder(document.uri);
  return folder === undefined ? undefined : folder.uri.fsPath;
}

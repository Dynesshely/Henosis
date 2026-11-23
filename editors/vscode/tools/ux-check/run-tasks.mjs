#!/usr/bin/env node
/**
 * U2：「运行 / 构建」两条命令的离线校验（extension 级，不需要 VS Code GUI）。
 *
 * 覆盖点：
 *   1. package.json 声明 + 命令注册；
 *   2. 构建产物路径规则：有工作区 → `<workspace>/target/henosis-build/`，无工作区 → 系统临时目录；
 *   3. 平台后缀（Windows `.exe`，其它平台不加）；
 *   4. 终端复用：同一 cwd 只有一个名为 `Henosis` 的终端，命令逐条 sendText；
 *   5. 构建完成后提示产物路径并提供「运行」按钮；
 *   6. 没有活动文档 / 文档未保存时只给信息提示（不建终端、不报错）；
 *   7. 等产物的实现：过期产物不算成功、新产物算成功。
 *
 * 用法：node tools/ux-check/run-tasks.mjs
 */
import { createRequire } from 'node:module';
import { mkdirSync, mkdtempSync, writeFileSync, utimesSync } from 'node:fs';
import * as os from 'node:os';
import path from 'node:path';
import { bundleSource, redirectVscode } from '../degradation-check/lib.mjs';
import { loadExtension, makeContext, makeDocument, makeEditor, record, summarize } from './lib.mjs';

redirectVscode();
const require = createRequire(import.meta.url);
// 纯函数（路径 / 命令行 / 等产物）直接从源码打一份出来测：不依赖扩展激活状态。
const tasksModule = require(await bundleSource('tasks.ts', 'tasks.cjs'));

delete process.env.HENOSIS_EXE;

const work = mkdtempSync(path.join(os.tmpdir(), 'henosis-tasks-'));
const storageDir = path.join(work, 'storage');
const tmpDir = path.join(work, 'tmp');
const projectRoot = path.join(work, 'project');
const sourceFile = path.join(projectRoot, 'src', 'demo.henosis');
mkdirSync(path.join(projectRoot, 'src'), { recursive: true });
writeFileSync(sourceFile, '// demo\n', 'utf8');

const { vscode, extension, state } = loadExtension();

// 可执行文件用「绝对路径」写法：resolveSettingExecutable 会原样保留（不需要文件真的存在，
// 这两条命令只把它拼进终端命令行）。
const fakeExecutable = path.join(work, 'bin', 'henosis.exe');
state.config.henosis.executable = fakeExecutable;
// 关掉语言服务器：本脚本只测命令接线，不需要起进程。
state.config.henosis.lsp.enabled = false;
state.workspaceFolders = [{ uri: vscode.Uri.file(projectRoot), name: 'project', index: 0 }];

const context = makeContext(vscode, work, storageDir);
let activateError;
try {
  extension.activate(context);
} catch (error) {
  activateError = error;
}
record('1. activate 不抛异常', activateError === undefined, activateError?.message);

record(
  '2. 注册了 henosis.runFile 与 henosis.buildFile 命令',
  state.registeredCommands.has('henosis.runFile') && state.registeredCommands.has('henosis.buildFile'),
  [...state.registeredCommands.keys()].join(', '),
);

// —— 产物路径规则 ——
const withWorkspace = tasksModule.resolveBuildOutput({
  sourcePath: sourceFile,
  workspaceRoot: projectRoot,
  tmpDir,
  platform: 'win32',
});
record(
  '3. 有工作区时产物落在 <workspace>/target/henosis-build/ 下',
  withWorkspace.directory === path.join(projectRoot, 'target', 'henosis-build') &&
    withWorkspace.file === path.join(projectRoot, 'target', 'henosis-build', 'demo.exe'),
  withWorkspace.file,
);

const withoutWorkspace = tasksModule.resolveBuildOutput({
  sourcePath: sourceFile,
  workspaceRoot: undefined,
  tmpDir,
  platform: 'win32',
});
record(
  '4. 无工作区时产物落在系统临时目录（不落仓库根）',
  withoutWorkspace.directory === path.join(tmpDir, 'henosis-build') &&
    withoutWorkspace.file === path.join(tmpDir, 'henosis-build', 'demo.exe'),
  withoutWorkspace.file,
);

const posixTarget = tasksModule.resolveBuildOutput({
  sourcePath: sourceFile,
  workspaceRoot: projectRoot,
  platform: 'linux',
});
record(
  '5. 非 Windows 平台不加 .exe 后缀',
  path.basename(posixTarget.file) === 'demo',
  path.basename(posixTarget.file),
);

record(
  '6. 产物一定在 target/ 下（AGENTS.md 第九条：绝不落仓库根）',
  path.relative(projectRoot, withWorkspace.directory).split(path.sep)[0] === 'target' &&
    path.dirname(withWorkspace.file) === withWorkspace.directory,
  path.relative(projectRoot, withWorkspace.file),
);

// —— 命令行拼装 ——
const windowsCommand = tasksModule.terminalCommand(
  'C:\\Program Files\\henosis.exe',
  ['run', 'C:\\a b\\x.henosis'],
  'win32',
);
record(
  '7. Windows：含空格的路径加单引号，并用 & 调用运算符（否则 PowerShell 只当字符串求值）',
  windowsCommand === "& 'C:\\Program Files\\henosis.exe' run 'C:\\a b\\x.henosis'",
  windowsCommand,
);

const posixCommand = tasksModule.terminalCommand('/opt/henosis', ['run', '/tmp/a b/x.henosis'], 'linux');
record(
  '8. POSIX：简单路径不加引号，含空格的参数加单引号',
  posixCommand === "/opt/henosis run '/tmp/a b/x.henosis'",
  posixCommand,
);

// —— 运行命令：终端复用 ——
const document = makeDocument(vscode, sourceFile);
state.activeTextEditor = makeEditor(document);
const runHandler = state.registeredCommands.get('henosis.runFile');

let runError;
try {
  await runHandler();
  await runHandler();
} catch (error) {
  runError = error;
}
record('9. 连续两次运行时命令不抛异常', runError === undefined, runError?.message);
record(
  '10. 同一 cwd 复用同一个终端（只有 1 个终端）',
  state.terminals.length === 1,
  state.terminals.length + ' 个终端',
);
record(
  '11. 终端名为 Henosis，cwd = 文件所在工作区根',
  state.terminals[0]?.name === 'Henosis' &&
    path.resolve(state.terminals[0]?.creationOptions?.cwd ?? '') === path.resolve(projectRoot),
  (state.terminals[0]?.name ?? '(无)') + ' @ ' + (state.terminals[0]?.creationOptions?.cwd ?? '(无)'),
);
record(
  '12. 两次运行各发一条命令，内容是 <exe> run <文件>',
  state.terminalWrites.length === 2 &&
    state.terminalWrites.every(
      (write) =>
        write.text === tasksModule.terminalCommand(fakeExecutable, ['run', sourceFile], process.platform) &&
        write.shouldExecute === true,
    ),
  JSON.stringify(state.terminalWrites.map((write) => write.text)),
);

// —— 构建：产物落 target/ + 完成后提示「运行」 ——
const artifactDir = path.join(projectRoot, 'target', 'henosis-build');
const artifact = path.join(artifactDir, 'demo.exe');
mkdirSync(artifactDir, { recursive: true });
writeFileSync(artifact, 'built', 'utf8');
const infoBeforeBuild = state.infoMessages.length;
const buildHandler = state.registeredCommands.get('henosis.buildFile');
let buildError;
try {
  await buildHandler();
} catch (error) {
  buildError = error;
}
const buildCommand = state.terminalWrites[state.terminalWrites.length - 1]?.text ?? '';
record('13. 构建命令不抛异常', buildError === undefined, buildError?.message);
record(
  '14. 构建命令是 <exe> build <文件> --out <target/henosis-build/demo.exe>',
  buildCommand.includes(' build ') &&
    buildCommand.includes('--out') &&
    (buildCommand.endsWith(artifact) || buildCommand.endsWith("'" + artifact + "'")),
  buildCommand,
);
const buildInfo = state.infoMessages.slice(infoBeforeBuild).find((item) => item.message.includes('构建完成'));
record(
  '15. 构建成功后提示产物路径，并提供「运行」按钮',
  buildInfo !== undefined && buildInfo.message.includes(artifact) && (buildInfo.actions ?? []).includes('运行'),
  buildInfo === undefined ? '(没有提示)' : buildInfo.message,
);
record(
  '16. 构建复用同一个终端（没有为构建再开一个）',
  state.terminals.length === 1,
  state.terminals.length + ' 个终端',
);

// —— 提示里的「运行」按钮：在同一个终端里执行产物 ——
state.infoAnswer = '运行';
const writesBeforeRunButton = state.terminalWrites.length;
await buildHandler();
state.infoAnswer = undefined;
const runButtonWrite = state.terminalWrites[writesBeforeRunButton + 1];
record(
  '17. 点「运行」按钮后在同一个终端里执行产物',
  runButtonWrite !== undefined &&
    runButtonWrite.text === tasksModule.terminalCommand(artifact, [], process.platform) &&
    state.terminals.length === 1,
  runButtonWrite === undefined ? '(没有发送)' : runButtonWrite.text,
);

// —— 没有活动文档 / 文档未保存 ——
state.activeTextEditor = undefined;
const terminalsBeforeIdle = state.terminals.length;
const infoBeforeIdle = state.infoMessages.length;
const errorsBeforeIdle = state.errorMessages.length;
await runHandler();
await buildHandler();
record(
  '18. 没有活动 .henosis 文档时只给信息提示（不报错、不建终端）',
  state.infoMessages.length === infoBeforeIdle + 2 &&
    state.infoMessages
      .slice(infoBeforeIdle)
      .every((item) => item.message.includes('请先打开一个 .henosis 文件')) &&
    state.terminals.length === terminalsBeforeIdle &&
    state.errorMessages.length === errorsBeforeIdle,
  state.infoMessages
    .slice(infoBeforeIdle)
    .map((item) => item.message)
    .join(' | '),
);

const untitled = {
  uri: { scheme: 'untitled', fsPath: 'untitled:1', path: 'untitled:1', toString: () => 'untitled:1' },
  languageId: 'henosis',
  fileName: 'untitled:1',
  isUntitled: true,
  isClosed: false,
  isDirty: true,
  version: 1,
  getText: () => '',
};
state.activeTextEditor = makeEditor(untitled);
const infoBeforeUntitled = state.infoMessages.length;
await runHandler();
record(
  '19. 未保存的文档只给「请先保存」提示（没有文件路径可传给 CLI）',
  state.infoMessages.length === infoBeforeUntitled + 1 &&
    state.infoMessages[infoBeforeUntitled].message.includes('请先保存') &&
    state.terminals.length === terminalsBeforeIdle,
  state.infoMessages[infoBeforeUntitled]?.message,
);

// —— 等产物：过期产物不算成功 ——
const stale = path.join(work, 'stale.exe');
writeFileSync(stale, 'old', 'utf8');
const past = new Date(Date.now() - 60_000);
utimesSync(stale, past, past);
const staleResult = await tasksModule.waitForBuildArtifact(stale, Date.now(), 120, 50);
record('20. 等产物：上一次构建留下的旧产物不算本次成功', staleResult === false, String(staleResult));

const fresh = path.join(work, 'fresh.exe');
writeFileSync(fresh, 'new', 'utf8');
const freshResult = await tasksModule.waitForBuildArtifact(fresh, Date.now(), 800, 50);
record('21. 等产物：本次构建写出的产物算成功', freshResult === true, String(freshResult));

let deactivateError;
try {
  extension.deactivate();
} catch (error) {
  deactivateError = error;
}
record('22. deactivate 不抛异常', deactivateError === undefined, deactivateError?.message);

process.exit(summarize() ? 0 : 1);

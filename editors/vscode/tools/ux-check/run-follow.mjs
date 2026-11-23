#!/usr/bin/env node
/**
 * U3：「切换项目时自动重解析工具链」的离线校验（extension 级，真的会起两个假语言服务器）。
 *
 * 场景（三个项目，各自的 henosis.toml 指向不同可执行文件）：
 *   a. 切到另一个项目且可执行文件不同 → 防抖 400ms 后**重启一次**；
 *   b. 切到可执行文件相同的项目（或切回来）→ **不重启**；
 *   c. 新项目的 henosis.toml 有语法错误 → **不重启**（沿用当前服务器），日志 + 状态栏提示一次；
 *   d. 关掉 henosis.lsp.followActiveProject → 回到 0.3.0 的行为（怎么切都不重启）。
 *
 * 用法：node tools/ux-check/run-follow.mjs
 */
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import * as os from 'node:os';
import path from 'node:path';
import { createFakeServer, ignoreLibraryRejections, waitFor } from '../degradation-check/lib.mjs';
import { loadExtension, makeContext, makeDocument, makeEditor, record, summarize } from './lib.mjs';

ignoreLibraryRejections();
delete process.env.HENOSIS_EXE;

const work = mkdtempSync(path.join(os.tmpdir(), 'henosis-follow-'));
const storageDir = path.join(work, 'storage');
const fake = createFakeServer(path.join(work, 'fake'));
fake.writePlan({ crashLaunches: 0, exitCode: 0 });

// 假语言服务器的 lsp 脚本在 serverDir 里；子进程 cwd = 工作区根，node 才会在 cwd 下找到它。
const projectRoot = fake.serverDir;
const executableA = fake.executableSource;
const executableB = path.join(path.dirname(executableA), 'henosis-b.exe');
copyFileSync(process.execPath, executableB);

// 项目 A：工作区根的 henosis.toml → A
const tomlA = path.join(projectRoot, 'henosis.toml');
writeFileSync(tomlA, '[toolchain]\nexecutable = "../bin/' + path.basename(executableA) + '"\n', 'utf8');
// 项目 B：子目录里的 henosis.toml → B
const projectB = path.join(projectRoot, 'projB');
mkdirSync(projectB, { recursive: true });
const tomlB = path.join(projectB, 'henosis.toml');
writeFileSync(tomlB, '[toolchain]\nexecutable = "../../bin/henosis-b.exe"\n', 'utf8');
// 项目 C：henosis.toml 语法错误（缺右括号 → 解析失败）
const projectC = path.join(projectRoot, 'projC');
mkdirSync(projectC, { recursive: true });
const tomlC = path.join(projectC, 'henosis.toml');
writeFileSync(tomlC, '[toolchain\nexecutable = "whatever.exe"\n', 'utf8');

const { vscode, extension, state } = loadExtension();
state.config.henosis.executable = '';
state.config.henosis.lsp.enabled = true;
state.workspaceFolders = [{ uri: vscode.Uri.file(projectRoot), name: 'root', index: 0 }];

const context = makeContext(vscode, work, storageDir);
let activateError;
try {
  extension.activate(context);
} catch (error) {
  activateError = error;
}
record('1. activate 不抛异常', activateError === undefined, activateError?.message);

const channel = state.outputChannels.find((item) => item.name === 'Henosis Language Server');
const lines = channel?.lines ?? [];

const firstReady = await waitFor(
  () => lines.some((line) => line.includes('语言服务器已就绪')) && fake.launches().length === 1,
  15_000,
  '首个语言服务器就绪',
).catch(() => false);
record(
  '2. 激活时按工作区根的 henosis.toml 启动（运行的是项目 A 的可执行文件）',
  firstReady === true && fake.launches().length === 1,
  '启动 ' + fake.launches().length + ' 次，就绪：' + firstReady,
);

const docA = makeDocument(vscode, path.join(projectRoot, 'src', 'a.henosis'));
const docB = makeDocument(vscode, path.join(projectB, 'src', 'b.henosis'));
const docC = makeDocument(vscode, path.join(projectC, 'src', 'c.henosis'));

// —— (b) 同一个项目：打开文档不重启 ——
const launchesBeforeSame = fake.launches().length;
state.fireDidOpenTextDocument(docA);
state.fireActiveTextEditor(makeEditor(docA));
await new Promise((resolve) => setTimeout(resolve, 900));
record(
  '3. 打开同项目的文档（可执行文件相同）不重启语言服务器',
  fake.launches().length === launchesBeforeSame &&
    lines.every((line) => !line.includes('项目切换：可执行文件')),
  '启动 ' + fake.launches().length + ' 次（此前 ' + launchesBeforeSame + ' 次）',
);

// —— (a) 切到可执行文件不同的项目：防抖后重启一次 ——
const linesBeforeSwitch = lines.length;
state.fireDidOpenTextDocument(docB);
state.fireActiveTextEditor(makeEditor(docB));
const switched = await waitFor(() => fake.launches().length > launchesBeforeSame, 12_000, '切项目后重启').catch(
  () => false,
);
const switchLines = lines.slice(linesBeforeSwitch);
record(
  '4. 切到可执行文件不同的项目 → 自动重启一次（无需手动重启）',
  switched === true && fake.launches().length === launchesBeforeSame + 1,
  '启动 ' + fake.launches().length + ' 次',
);
record(
  '5. 日志写明「项目切换」+ 新来源 + 新 henosis.toml 路径',
  switchLines.some(
    (line) =>
      line.includes('项目切换：可执行文件') &&
      line.includes('来源 toml') &&
      line.includes(path.basename(tomlB)) &&
      line.includes(tomlB),
  ),
  switchLines.find((line) => line.includes('项目切换')) ?? '(没有项目切换日志)',
);
const debounced = switchLines.filter((line) => line.includes('项目切换：可执行文件')).length;
record('6. 防抖生效：同一次切换只触发一次重启（不是几次文档事件就重启几次）', debounced === 1, debounced + ' 条切换日志');

// —— (c) 新项目 toml 有错：不重启、只提示一次 ——
state.statusMessages.length = 0;
const launchesBeforeBroken = fake.launches().length;
const linesBeforeBroken = lines.length;
state.fireActiveTextEditor(makeEditor(docC));
await new Promise((resolve) => setTimeout(resolve, 900));
state.fireDidOpenTextDocument(docC);
state.fireActiveTextEditor(makeEditor(docC));
await new Promise((resolve) => setTimeout(resolve, 900));
const brokenLines = lines.slice(linesBeforeBroken);
const brokenMessages = state.statusMessages.filter((message) => message.includes('henosis.toml'));
record(
  '7. 新项目的 henosis.toml 有错误 → 不重启（沿用当前可用的服务器）',
  fake.launches().length === launchesBeforeBroken &&
    brokenLines.some((line) => line.includes('保持当前语言服务器不重启') && line.includes(tomlC)),
  '启动 ' +
    fake.launches().length +
    ' 次；错误日志 ' +
    brokenLines.filter((line) => line.includes('保持当前语言服务器不重启')).length +
    ' 条',
);
record(
  '8. 工具链错误在状态栏提示且只提示一次（连开两次同一项目不刷屏）',
  brokenMessages.length === 1,
  brokenMessages.length + ' 条状态栏提示：' + (brokenMessages[0] ?? '(无)'),
);

// —— (d) 关掉跟随：回到旧行为 ——
state.config.henosis.lsp.followActiveProject = false;
const launchesBeforeDisabled = fake.launches().length;
state.fireActiveTextEditor(makeEditor(docA));
await new Promise((resolve) => setTimeout(resolve, 900));
record(
  '9. henosis.lsp.followActiveProject = false 时切项目不重启（回到 0.3.0 行为）',
  fake.launches().length === launchesBeforeDisabled,
  '启动 ' + fake.launches().length + ' 次',
);

// —— 再打开开关：立刻恢复跟随 ——
state.config.henosis.lsp.followActiveProject = true;
state.fireActiveTextEditor(makeEditor(docA));
const resumed = await waitFor(
  () => fake.launches().length > launchesBeforeDisabled,
  12_000,
  '重新开启跟随后重启',
).catch(() => false);
record(
  '10. 重新打开开关后，再次切项目恢复自动重启（设置立即生效，无需重载）',
  resumed === true,
  '启动 ' + fake.launches().length + ' 次',
);

let deactivateError;
try {
  extension.deactivate();
} catch (error) {
  deactivateError = error;
}
record('11. deactivate 不抛异常', deactivateError === undefined, deactivateError?.message);
record(
  '12. 假服务器真的被启动了多次（不是空跑断言）',
  fake.launches().length >= 3 && existsSync(tomlB) && readFileSync(tomlB, 'utf8').includes('henosis-b'),
  '启动 ' + fake.launches().length + ' 次',
);

await new Promise((resolve) => setTimeout(resolve, 200));
process.exit(summarize() ? 0 : 1);

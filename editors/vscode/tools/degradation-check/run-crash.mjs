#!/usr/bin/env node
// 语言服务器**重连**路径的离线校验（不需要 VS Code GUI，也不需要真 henosis）。
//
// 场景（全部用真进程 + 可注入时钟）：
//
//   A. 连续 3 次崩溃 → **没有任何错误弹窗**，第 4 次启动成功并就绪；
//   B. 连续崩溃直到上限 → 才降级，且提示恰好 1 条（含 hex 退出码）；
//   C. 稳定存活 ≥ 60s（假时钟推进）→ 预算清零，再崩一次仍会重试而不是直接降级；
//   D. 崩溃日志里出现「末 50 行 stderr」与 hex 退出码，且只保留最后 50 行；
//   E. 从副本启动：spawn 的路径 ≠ 源路径、副本真的存在；源文件 mtime 变化后重新复制；
//   F. 手动命令 Henosis: Restart Language Server 在降级后把服务器重新拉起。
//
// 用法：node tools/degradation-check/run-crash.mjs
import { mkdtempSync, utimesSync, existsSync, readdirSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import * as os from 'node:os';
import path from 'node:path';
import {
  ManualClock,
  waitFor,
  buildFakeServerBundle,
  bundleSource,
  createFakeServer,
  ignoreLibraryRejections,
  lastStderrBlock,
  record,
  recordingChannel,
  retryLines,
  requireStubVscode,
  summarize,
} from './lib.mjs';

// 必须在 require bundle 之前装：库在 initialize 期间进程死亡时会 reject 内部 promise。
ignoreLibraryRejections();

const LIMITS = {
  retryDelaysMs: [10, 20, 40, 80, 160],
  maxRetryDelayMs: 300,
  maxRetries: 10,
  giveUpAfterMs: 5_000,
  stableUptimeMs: 60_000,
  stderrRingLines: 50,
};

const vscode = requireStubVscode();
const state = vscode.__state;
const { HenosisLanguageClient } = await buildFakeServerBundle();
// 用真实的 FileLogger + TeeOutputChannel：断言「持久化日志」里真的有崩溃块，
// 而不只是内存里的输出通道。
const require = createRequire(import.meta.url);
const loggerModule = require(await bundleSource('logger.ts', 'logger.cjs'));

const work = mkdtempSync(path.join(os.tmpdir(), 'henosis-crash-'));
const storageDir = mkdtempSync(path.join(os.tmpdir(), 'henosis-storage-'));
const fake = createFakeServer(path.join(work, 'fake'));
fake.writePlan({ crashLaunches: 3, stderrLines: 60, exitCode: -1 });

state.errorMessages.length = 0;
state.statusMessages.length = 0;
const logFile = path.join(work, 'henosis.log');
const logger = new loggerModule.FileLogger({ fsPath: work });
const memory = recordingChannel('Henosis Language Server');
const channel = new loggerModule.TeeOutputChannel(memory, logger);
const clock = new ManualClock();
const client = new HenosisLanguageClient(channel, 'off', { clock, limits: LIMITS });

/** 两轮「等进程真退出 + 让出事件循环」。 */
async function settle(ms = 250) {
  await new Promise((resolve) => setTimeout(resolve, ms));
}

await client.start({
  executable: fake.executableSource,
  workspaceRoot: fake.serverDir,
  reindent: false,
  storageDir,
});
// 3 次崩溃 → 3 次退避重连 → 第 4 次启动成功。每次都等进程真的退出再推进假时钟。
for (let round = 0; round < 3; round += 1) {
  await settle(500);
  await clock.advance(1_000);
}
// 第 4 次启动 + initialize 握手是真实 I/O，给足时间（避免在慢机器上误判）。
await waitFor(() => fake.launches().length >= 4 && client.isAvailable(), 8_000, '第 4 次启动并就绪').catch(() => {});
await settle(200);

const lines = memory.lines;
const launches = fake.launches();

// ---- A ----
const degradedA = state.errorMessages.filter((item) => item.message.includes('降级'));
// 库在 doInitialize 失败时会绕过 this.error() 直接调 showErrorMessage，
// 因此这里断言的是「一条错误弹窗都没有」，而不只是「没有降级提示」。
record(
  '1. 连续 3 次崩溃没有任何错误弹窗（含库自身的弹窗路径）',
  state.errorMessages.length === 0,
  '错误消息 ' + state.errorMessages.length + ' 条；启动 ' + launches.length + ' 次',
);
record(
  '2. 第 4 次启动成功并写「已就绪」',
  client.isAvailable() && launches.length === 4 && lines.some((line) => line.includes('语言服务器已就绪')),
  '启动 ' + launches.length + ' 次，可用 ' + client.isAvailable(),
);
record(
  '3. 每次重连只写一行日志（第 N / 10 次重连）',
  retryLines(lines).length === 3 && /第 3 \/ 10 次重连/.test(retryLines(lines)[2] ?? ''),
  retryLines(lines).map((line) => line.replace(/^\[client\] /, '')).join(' | '),
);

// ---- D（崩溃日志）----
const exitLine = lines.find((line) => line.includes('服务端退出：'));
const block = lastStderrBlock(lines) ?? [];
const boomLines = block.filter((line) => /boom-\d+$/.test(line));
record(
  '4. 崩溃日志带 hex 退出码与存活时长',
  exitLine !== undefined &&
    exitLine.includes('code=4294967295') &&
    exitLine.includes('hex 0xFFFFFFFF') &&
    /存活 \d+\.\ds（启动/.test(exitLine),
  exitLine === undefined ? '未见退出日志' : exitLine.replace(/^\[client\] /, '').slice(0, 120),
);
record(
  '5. 崩溃日志贴出「stderr 末 50 行」，且只保留最后 50 行',
  block.length === 50 &&
    boomLines.length === 49 &&
    boomLines[0].includes('boom-12') &&
    boomLines[boomLines.length - 1].includes('boom-60') &&
    block[block.length - 1].includes('partial-line-without-newline'),
  '段内 ' + block.length + ' 行，其中 boom ' + boomLines.length + ' 行（' + (boomLines[0] ?? '无') + ' … ' + (boomLines[boomLines.length - 1] ?? '无') + '）',
);
record(
  '6. stderr 里没有换行结尾的半行也被收进来',
  lines.some((line) => line.includes('partial-line-without-newline')),
  '半行已落盘',
);

// ---- E（副本）----
const firstLaunch = launches[0];
const serverCopyDir = path.join(storageDir, 'server');
const copies = existsSync(serverCopyDir) ? readdirSync(serverCopyDir).filter((name) => name.startsWith('henosis-')) : [];
const spawnIsCopy = firstLaunch !== undefined && firstLaunch.exe !== fake.executableSource && firstLaunch.exe.startsWith(serverCopyDir);
record(
  '7. 服务端真的跑起来了（假服务器被 spawn 到的 argv[0] 就是副本路径）',
  firstLaunch !== undefined &&
    firstLaunch.argv.join(' ') === '--stdio' &&
    firstLaunch.script.endsWith('lsp') &&
    firstLaunch.exe.startsWith(serverCopyDir),
  firstLaunch === undefined ? '未启动' : 'argv ' + JSON.stringify(firstLaunch.argv) + '，exe ' + path.basename(firstLaunch.exe),
);
record(
  '8. 从副本启动：spawn 路径 ≠ 源路径，且副本真的存在',
  spawnIsCopy && copies.length > 0 && copies.some((name) => path.join(serverCopyDir, name) === firstLaunch.exe),
  '源 ' + path.basename(fake.executableSource) + ' → spawn ' + (firstLaunch === undefined ? '(无)' : path.relative(storageDir, firstLaunch.exe)),
);

// 改源文件 mtime → 指纹变化 → 必须重新复制
const past = new Date(Date.now() - 3_600_000);
utimesSync(fake.executableSource, past, past);
fake.writePlan({ crashLaunches: 0, exitCode: 0 });
await client.restartNow();
await settle(700);
const copiesAfter = readdirSync(serverCopyDir).filter((name) => name.startsWith('henosis-'));
const reLaunch = fake.launches().at(-1);
record(
  '9. 源文件 mtime 变化后重新复制（副本数增加，spawn 新副本）',
  copiesAfter.length > copies.length && reLaunch !== undefined && reLaunch.exe !== firstLaunch.exe,
  '副本 ' + copies.length + ' → ' + copiesAfter.length + '；spawn ' + (reLaunch === undefined ? '(无)' : path.basename(reLaunch.exe)),
);

// ---- C（稳定存活后预算重置）----
await clock.advance(60_000);
record(
  '10. 稳定存活 60s 后写「重连预算已重置」',
  memory.lines.some((line) => line.includes('重连预算已重置')),
  '假时钟推进 60s',
);

// 再崩一次：应当重试（第 1 次），而不是直接降级
fake.writePlan({ crashLaunches: 10, stderrLines: 60, exitCode: -1 });
const before = retryLines(memory.lines).length;
await client.restartNow();
await settle(500);
await clock.advance(1_000);
await settle(500);
const retriesAfterStable = retryLines(memory.lines).slice(before);
record(
  '11. 预算清零后再崩一次是「第 1 / 10 次重连」，不是直接降级',
  retriesAfterStable.length >= 1 && /第 1 \/ 10 次重连/.test(retriesAfterStable[0] ?? ''),
  retriesAfterStable[0] === undefined ? '未见重连日志' : retriesAfterStable[0].replace(/^\[client\] /, ''),
);

// ---- B / F（打到上限 → 降级恰好一次 → 手动命令重连）----
state.errorMessages.length = 0;
fake.writePlan({ crashLaunches: 99, stderrLines: 5, exitCode: -1 });
const retriesBeforeGiveUp = retryLines(memory.lines).length;
await client.restartNow();
let firstDegradeAtRetry = -1;
for (let round = 1; round <= 14; round += 1) {
  await settle(350);
  await clock.advance(5_000);
  const degradedNow = state.errorMessages.filter((item) => item.message.includes('降级')).length > 0;
  if (degradedNow && firstDegradeAtRetry < 0) {
    firstDegradeAtRetry = retryLines(memory.lines).length - retriesBeforeGiveUp;
  }
}
const retriesInCycle = retryLines(memory.lines).length - retriesBeforeGiveUp;
const degradedB = state.errorMessages.filter((item) => item.message.includes('降级'));
record(
  '12a. 降级发生在第 10 次失败（= 9 次重连之后），不是一崩就降级',
  firstDegradeAtRetry === 9 && retriesInCycle === 9 &&
    degradedB.some((item) => item.message.includes('连续 10 次失败')),
  '重连 ' + retriesInCycle + ' 次；首次降级发生在第 ' + firstDegradeAtRetry + ' 次重连之后',
);
record(
  '12. 打到上限（10 次 + 累计 5 分钟）才降级，提示恰好 1 条',
  degradedB.length === 1,
  '降级提示 ' + degradedB.length + ' 条；累计重连 ' + retryLines(memory.lines).length + ' 次',
);
record(
  '13. 降级文案带退出码（含 hex）与「自动重连已放弃」',
  degradedB.length === 1 && degradedB[0].message.includes('hex 0xFFFFFFFF') &&
    degradedB[0].message.includes('自动重连已放弃'),
  (degradedB[0]?.message ?? '').replace(/\n/g, ' ⏎ ').slice(0, 160),
);

// F：降级后手动命令把服务器重新拉起（假服务器这次不再崩）
fake.writePlan({ crashLaunches: 0, exitCode: 0 });
const beforeRelaunch = fake.launches().length;
await client.restartNow();
await settle(700);
record(
  '14. 降级后手动重启命令能把语言服务器重新拉起',
  client.isAvailable() && fake.launches().length === beforeRelaunch + 1 &&
    memory.lines.some((line) => line.includes('收到手动重启请求')),
  '重启后可用 ' + client.isAvailable() + '，启动次数 ' + beforeRelaunch + ' → ' + fake.launches().length,
);

// ---- 持久化日志 ----
const persisted = existsSync(logFile) ? readFileSync(logFile, 'utf8') : '';
record(
  '15. 崩溃诊断写进持久化日志文件（退出码 + stderr 末 50 行）',
  persisted.includes('hex 0xFFFFFFFF') &&
    persisted.includes('服务端 stderr 末 50 行') &&
    persisted.includes('boom-60') &&
    persisted.includes('重连预算已重置') &&
    persisted.includes('自动重连已放弃'),
  logFile.replace(process.env.TEMP ?? '', '%TEMP%') + '（' + persisted.split('\n').length + ' 行）',
);

await client.shutdown();
await settle(300);

const ok = summarize();
process.exit(ok ? 0 : 1);
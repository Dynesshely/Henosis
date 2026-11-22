#!/usr/bin/env node
/**
 * Henosis 扩展：格式化调用层的校验脚本（纯 Node，不依赖 VS Code）。
 *
 * 校验对象是 `npm run compile` 产出的 out/format.js（源自 src/format.ts）。
 * 用法：
 *   node tools/format-check/run.mjs [--exe <henosis 可执行文件>] [--examples <示例目录>]
 * 可执行文件路径也可用环境变量 HENOSIS_EXE，示例目录可用 HENOSIS_EXAMPLES_DIR。
 *
 * 覆盖：与 CLI 逐字节一致、幂等、CRLF 归一、可执行文件缺失、语法错误输入、
 * 含空格的路径、超时终止。全部 PASS 时退出码 0，否则 1。
 */
import { spawnSync } from 'node:child_process';
import { existsSync, promises as fs } from 'node:fs';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');
const compiledPath = path.join(extensionRoot, 'out', 'format.js');

// 默认值按仓库相对位置推导：editors/vscode → 仓库根 → target/debug/henosis.exe、examples。
const REPO_ROOT = path.resolve(extensionRoot, '..', '..');
const DEFAULT_EXE = path.join(REPO_ROOT, 'target', 'debug', process.platform === 'win32' ? 'henosis.exe' : 'henosis');
const DEFAULT_EXAMPLES = path.join(REPO_ROOT, 'examples');

const results = [];
let unhandledRejection = '';
process.on('unhandledRejection', (reason) => {
  unhandledRejection = reason instanceof Error ? reason.message : String(reason);
});

function record(name, ok, summary) {
  results.push({ name, ok });
  console.log((ok ? 'PASS  ' : 'FAIL  ') + name + (summary === undefined ? '' : '  — ' + summary));
}

function parseArgs(argv) {
  const options = { exe: '', examples: '' };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === '--exe') {
      options.exe = argv[index + 1] ?? '';
      index += 1;
    } else if (arg.startsWith('--exe=')) {
      options.exe = arg.slice('--exe='.length);
    } else if (arg === '--examples') {
      options.examples = argv[index + 1] ?? '';
      index += 1;
    } else if (arg.startsWith('--examples=')) {
      options.examples = arg.slice('--examples='.length);
    } else if (arg === '--help' || arg === '-h') {
      console.log('用法：node tools/format-check/run.mjs [--exe <路径>] [--examples <目录>]');
      process.exit(0);
    } else {
      console.error('未知参数：' + arg);
      process.exit(1);
    }
  }
  return options;
}

function resolveExe(fromArg) {
  const candidates = [];
  if (fromArg !== '') {
    candidates.push({ source: '--exe', value: fromArg });
  }
  if (process.env.HENOSIS_EXE) {
    candidates.push({ source: 'HENOSIS_EXE', value: process.env.HENOSIS_EXE });
  }
  if (existsSync(DEFAULT_EXE)) {
    candidates.push({ source: '默认本机路径', value: DEFAULT_EXE });
  }
  if (candidates.length === 0) {
    console.error('找不到 henosis 可执行文件：请用 --exe <路径> 或环境变量 HENOSIS_EXE 指定。');
    process.exit(1);
  }
  const chosen = candidates[0];
  if (!existsSync(chosen.value)) {
    console.error('henosis 可执行文件不存在：' + chosen.value + '（来自 ' + chosen.source + '）');
    process.exit(1);
  }
  return chosen.value;
}

function resolveExamples(fromArg) {
  const candidates = [];
  if (fromArg !== '') {
    candidates.push({ source: '--examples', value: fromArg });
  }
  if (process.env.HENOSIS_EXAMPLES_DIR) {
    candidates.push({ source: 'HENOSIS_EXAMPLES_DIR', value: process.env.HENOSIS_EXAMPLES_DIR });
  }
  if (existsSync(DEFAULT_EXAMPLES)) {
    candidates.push({ source: '默认本机路径', value: DEFAULT_EXAMPLES });
  }
  if (candidates.length === 0) {
    console.error('找不到 examples 目录：请用 --examples <目录> 或环境变量 HENOSIS_EXAMPLES_DIR 指定。');
    process.exit(1);
  }
  const chosen = candidates[0];
  if (!existsSync(chosen.value)) {
    console.error('examples 目录不存在：' + chosen.value);
    process.exit(1);
  }
  return chosen.value;
}

async function collectHenosisFiles(directory) {
  const entries = await fs.readdir(directory, { withFileTypes: true });
  const files = [];
  for (const entry of entries) {
    const full = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      files.push(...(await collectHenosisFiles(full)));
    } else if (entry.isFile() && entry.name.endsWith('.henosis')) {
      files.push(full);
    }
  }
  return files.sort();
}

function runCli(exe, filePath) {
  const result = spawnSync(exe, ['format', '--stdout', filePath], {
    encoding: 'buffer',
    windowsHide: true,
    timeout: 60_000,
  });
  if (result.error) {
    throw new Error('直接调用 CLI 失败：' + result.error.message);
  }
  if (result.status !== 0) {
    throw new Error('直接调用 CLI 退出码 ' + result.status + '：' + result.stderr.toString('utf8'));
  }
  const buffer = result.stdout;
  return { buffer, text: buffer.toString('utf8') };
}

function relativeToExamples(examplesDir, filePath) {
  return path.relative(examplesDir, filePath).split(path.sep).join('/');
}

async function main() {
  if (!existsSync(compiledPath)) {
    console.error('找不到编译产物：' + compiledPath);
    console.error('请先运行 npm run compile（或 npm run check）。');
    process.exit(1);
  }

  const options = parseArgs(process.argv.slice(2));
  const exe = resolveExe(options.exe);
  const examplesDir = resolveExamples(options.examples);
  const { formatText } = require(compiledPath);
  if (typeof formatText !== 'function') {
    console.error('out/format.js 没有导出 formatText，请重新运行 npm run compile。');
    process.exit(1);
  }

  const files = await collectHenosisFiles(examplesDir);
  if (files.length === 0) {
    console.error('examples 目录下没有 .henosis 文件：' + examplesDir);
    process.exit(1);
  }

  console.log('henosis CLI：' + exe);
  console.log('示例目录：' + examplesDir + '（' + files.length + ' 个 .henosis）');
  console.log('');

  const temporaryDirectories = [];
  const formatted = new Map();

  // 1. 与直接运行 CLI 的输出逐字节一致
  const mismatches = [];
  for (const file of files) {
    const name = relativeToExamples(examplesDir, file);
    try {
      const source = await fs.readFile(file, 'utf8');
      const expected = runCli(exe, file);
      const actual = await formatText(source, { executable: exe });
      if (!actual.ok) {
        mismatches.push(name + '：formatText 返回错误 ' + actual.code + '（' + actual.message + '）');
        continue;
      }
      const actualBuffer = Buffer.from(actual.text, 'utf8');
      if (!actualBuffer.equals(expected.buffer)) {
        mismatches.push(name + '：输出与 CLI 不一致（扩展 ' + actualBuffer.length + ' 字节 / CLI ' + expected.buffer.length + ' 字节）');
        continue;
      }
      formatted.set(file, actual.text);
    } catch (error) {
      mismatches.push(name + '：抛出异常 ' + (error instanceof Error ? error.message : String(error)));
    }
  }
  record(
    '1. 全部示例与 henosis format --stdout 逐字节一致',
    mismatches.length === 0,
    (files.length - mismatches.length) + '/' + files.length + ' 个文件',
  );
  for (const line of mismatches) {
    console.log('      ' + line);
  }

  // 2. 幂等：format(format(x)) === format(x)
  const idempotencyProblems = [];
  for (const file of files) {
    const name = relativeToExamples(examplesDir, file);
    try {
      const base = formatted.get(file) ?? runCli(exe, file).text;
      const twice = await formatText(base, { executable: exe });
      if (!twice.ok) {
        idempotencyProblems.push(name + '：第二次格式化失败 ' + twice.code);
      } else if (twice.text !== base) {
        idempotencyProblems.push(name + '：第二次格式化结果发生变化');
      }
    } catch (error) {
      idempotencyProblems.push(name + '：抛出异常 ' + (error instanceof Error ? error.message : String(error)));
    }
  }
  record('2. 幂等（format(format(x)) === format(x)）', idempotencyProblems.length === 0, files.length + ' 个文件');
  for (const line of idempotencyProblems) {
    console.log('      ' + line);
  }

  // 3. CRLF 输入 → 输出不含 CR，且与 LF 输入结果一致
  const crlfProblems = [];
  const sample = files[0];
  try {
    const sampleText = await fs.readFile(sample, 'utf8');
    const lfText = sampleText.replace(/\r\n/g, '\n');
    const crlfText = lfText.replace(/\n/g, '\r\n');
    const fromLf = await formatText(lfText, { executable: exe });
    const fromCrlf = await formatText(crlfText, { executable: exe });
    if (!fromLf.ok || !fromCrlf.ok) {
      crlfProblems.push('格式化 CRLF 输入失败：' + (fromCrlf.ok ? fromLf.message : fromCrlf.message));
    } else {
      if (fromCrlf.text.includes('\r')) {
        crlfProblems.push('输出中仍含 CR');
      }
      if (fromCrlf.text !== fromLf.text) {
        crlfProblems.push('CRLF 与 LF 输入的输出不一致');
      }
    }
  } catch (error) {
    crlfProblems.push('抛出异常 ' + (error instanceof Error ? error.message : String(error)));
  }
  record('3. CRLF 输入被归一为 LF（输出不含回车符）', crlfProblems.length === 0, relativeToExamples(examplesDir, sample));
  for (const line of crlfProblems) {
    console.log('      ' + line);
  }

  // 4. 可执行文件不存在 → 可读错误，不抛未捕获异常
  const missingProblems = [];
  const missingExe = path.join(os.tmpdir(), 'henosis-missing-' + process.pid + '-' + Date.now() + '.exe');
  try {
    const missing = await formatText('fn main() {}\n', { executable: missingExe });
    if (missing.ok) {
      missingProblems.push('缺少可执行文件时却返回成功');
    } else {
      if (missing.code !== 'missing-executable') {
        missingProblems.push('错误码是 ' + missing.code + '，期望 missing-executable');
      }
      if (typeof missing.message !== 'string' || missing.message.length === 0) {
        missingProblems.push('错误消息为空');
      } else if (missing.message.includes('\n') || missing.message.includes('\r')) {
        missingProblems.push('错误消息不是单行：' + JSON.stringify(missing.message));
      }
    }
  } catch (error) {
    missingProblems.push('抛出了异常（应返回错误对象）：' + (error instanceof Error ? error.message : String(error)));
  }
  record('4. 可执行文件不存在时返回可读错误（不抛异常）', missingProblems.length === 0, 'missing-executable');
  for (const line of missingProblems) {
    console.log('      ' + line);
  }

  // 5. 语法错误输入 → 不崩溃且有输出
  const syntaxProblems = [];
  try {
    const broken = await formatText('fn broken( {\n', { executable: exe });
    if (!broken.ok) {
      syntaxProblems.push('返回错误 ' + broken.code + '（' + broken.message + '）');
    } else if (broken.text.length === 0) {
      syntaxProblems.push('输出为空');
    }
  } catch (error) {
    syntaxProblems.push('抛出异常 ' + (error instanceof Error ? error.message : String(error)));
  }
  record('5. 语法错误输入不崩溃、有输出', syntaxProblems.length === 0, 'fn broken( {');
  for (const line of syntaxProblems) {
    console.log('      ' + line);
  }

  // 6. 路径含空格也能工作（不经 shell）
  const spaceProblems = [];
  try {
    const spacedDir = await fs.mkdtemp(path.join(os.tmpdir(), 'henosis check '));
    temporaryDirectories.push(spacedDir);
    const spacedFile = path.join(spacedDir, 'sample with space.henosis');
    const spacedText = await fs.readFile(sample, 'utf8');
    await fs.writeFile(spacedFile, spacedText, 'utf8');
    const expected = runCli(exe, spacedFile);
    const actual = await formatText(spacedText, { executable: exe });
    if (!actual.ok) {
      spaceProblems.push('返回错误 ' + actual.code + '（' + actual.message + '）');
    } else if (!Buffer.from(actual.text, 'utf8').equals(expected.buffer)) {
      spaceProblems.push('输出与 CLI 不一致');
    }
  } catch (error) {
    spaceProblems.push('抛出异常 ' + (error instanceof Error ? error.message : String(error)));
  }
  record('6. 临时文件路径含空格可用', spaceProblems.length === 0, 'henosis check <随机>/sample with space.henosis');
  for (const line of spaceProblems) {
    console.log('      ' + line);
  }

  // 7. 超时：kill 子进程并报错，不挂起
  const timeoutProblems = [];
  try {
    const timedOut = await formatText('fn main() {}\n', { executable: exe, timeoutMs: 0 });
    if (timedOut.ok) {
      timeoutProblems.push('timeoutMs=0 时仍返回成功（未能复现超时）');
    } else if (timedOut.code !== 'timeout') {
      timeoutProblems.push('错误码是 ' + timedOut.code + '，期望 timeout');
    }
  } catch (error) {
    timeoutProblems.push('抛出异常 ' + (error instanceof Error ? error.message : String(error)));
  }
  record('7. 超时会终止进程并返回错误', timeoutProblems.length === 0, 'timeoutMs=0');
  for (const line of timeoutProblems) {
    console.log('      ' + line);
  }

  for (const directory of temporaryDirectories) {
    await fs.rm(directory, { recursive: true, force: true }).catch(() => undefined);
  }

  console.log('');
  const failed = results.filter((item) => !item.ok);
  console.log('汇总：' + (results.length - failed.length) + ' / ' + results.length + ' 项通过');
  if (unhandledRejection !== '') {
    console.log('FAIL  出现未处理的 Promise 拒绝：' + unhandledRejection);
  }
  process.exitCode = failed.length === 0 && unhandledRejection === '' ? 0 : 1;
}

main().catch((error) => {
  console.error('校验脚本自身异常：' + (error instanceof Error ? error.stack : String(error)));
  process.exitCode = 1;
});
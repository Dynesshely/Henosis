// 0.4.0 新增体验能力的离线校验公共设施（不需要 VS Code GUI）。
//
// 这里只做三件事：把 require('vscode') 重定向到替身、加载打包产物、提供造
// 「文档 / 编辑器 / activation context」的小工具。断言风格与 tools/degradation-check 一致。
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { redirectVscode, record, summarize } from '../degradation-check/lib.mjs';

export { record, summarize };

const here = path.dirname(fileURLToPath(import.meta.url));
export const extensionRoot = path.resolve(here, '..', '..');
export const stubPath = path.join(extensionRoot, 'tools', 'degradation-check', 'vscode-stub', 'index.cjs');

/** 加载替身 + 打包好的 out/extension.js（必须先重定向，bundle 里 require('vscode')）。 */
export function loadExtension() {
  redirectVscode();
  const require = createRequire(import.meta.url);
  const vscode = require('vscode');
  const extension = require(path.join(extensionRoot, 'out', 'extension.js'));
  return { vscode, extension, state: vscode.__state, require };
}

/** 造 activation context（logUri / globalStorageUri 指向临时目录）。 */
export function makeContext(vscode, workDir, storageDir) {
  return {
    subscriptions: [],
    extensionUri: vscode.Uri.file(extensionRoot),
    extensionPath: extensionRoot,
    logUri: vscode.Uri.file(workDir),
    globalStorageUri: vscode.Uri.file(storageDir),
  };
}

/**
 * 造一个「磁盘上的 .henosis 文档」替身。
 *
 * 只实现扩展实际触达的成员：uri / languageId / isClosed / version / getText。
 * 真实 TextDocument 的 getText 会读文件，这里直接给内容（不需要真文件）。
 */
export function makeDocument(vscode, filePath, languageId = 'henosis', text = '') {
  return {
    uri: vscode.Uri.file(filePath),
    languageId,
    fileName: filePath,
    isUntitled: false,
    isClosed: false,
    isDirty: false,
    version: 1,
    eol: vscode.EndOfLine.LF,
    getText: () => text,
    positionAt: (offset) => new vscode.Position(0, offset),
  };
}

/**
 * 造一个「活动编辑器」。
 *
 * `position` 可给出光标位置（阶段 4a 的状态栏要读 `selection.active`）；
 * 缺省是文档开头，与既有脚本的用法保持一致。
 */
export function makeEditor(document, position) {
  const active = position ?? { line: 0, character: 0 };
  return {
    document,
    options: { tabSize: 4, insertSpaces: true },
    selection: { anchor: active, active, isEmpty: true },
  };
}

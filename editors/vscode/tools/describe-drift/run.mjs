#!/usr/bin/env node
// TextMate 语法与 `henosis describe --json` 的漂移检查。
//
// 目的：语言仓库加了关键字 / 类型，扩展的高亮表要能自动发现「我落后了」。
// 规则是**单向严格**：
//   - describe 里有、grammar 里没有  → FAIL（扩展滞后，必须补）
//   - grammar 里有、describe 里没有  → 只报告（过渡期别名，如 String/Text 并存）
//
// 可执行文件没有 describe 子命令时打印 SKIP 并退出 0：老二进制不该让 CI 红。
//
// 用法：node tools/describe-drift/run.mjs [--exe <路径>]
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, "..", "..");
const repoRoot = path.resolve(extensionRoot, "..", "..");
const defaultExe = path.join(repoRoot, "target", "debug", process.platform === "win32" ? "henosis.exe" : "henosis");

function parseExe(argv) {
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === "--exe") return argv[i + 1] ?? "";
    if (argv[i].startsWith("--exe=")) return argv[i].slice("--exe=".length);
  }
  return process.env.HENOSIS_EXE ?? "";
}

const exe = parseExe(process.argv.slice(2)) || defaultExe;
if (!existsSync(exe)) {
  console.error("找不到 henosis 可执行文件：" + exe);
  process.exit(1);
}

let describe;
try {
  const raw = execFileSync(exe, ["describe", "--json"], { encoding: "utf8", windowsHide: true });
  describe = JSON.parse(raw);
} catch (error) {
  const message = error instanceof Error ? error.message : String(error);
  if (/unknown|不支持|未知|usage|用法/i.test(message)) {
    console.log("SKIP  可执行文件没有 describe 子命令（旧版本），跳过漂移检查");
    process.exit(0);
  }
  console.error("describe --json 失败：" + message);
  process.exit(1);
}

const grammarPath = path.join(extensionRoot, "syntaxes", "henosis.tmLanguage.json");
const grammar = JSON.parse(readFileSync(grammarPath, "utf8"));

// 从 grammar 的所有 match 正则里抽出「字面量单词」：只认纯净的标识符形态，
// 带正则元字符的片段不算（例如 `\d`），避免把模式当成关键字。
function collectWords(node, out) {
  if (node === null || typeof node !== "object") return out;
  if (Array.isArray(node)) {
    for (const item of node) collectWords(item, out);
    return out;
  }
  for (const [key, value] of Object.entries(node)) {
    if (key === "match" && typeof value === "string") {
      for (const word of value.match(/[A-Za-z_][A-Za-z0-9_-]*/g) ?? []) {
        out.add(word);
      }
    } else {
      collectWords(value, out);
    }
  }
  return out;
}

const grammarWords = collectWords(grammar.repository ?? {}, new Set());

const results = [];
function check(title, required, optional) {
  const missing = required.filter((word) => !grammarWords.has(word));
  const extra = (optional ?? []).filter((word) => grammarWords.has(word) && !required.includes(word));
  results.push({ title, missing, extra });
  const status = missing.length === 0 ? "PASS" : "FAIL";
  console.log(
    status + "  " + title + "  — 需要 " + required.length + " 项，缺 " + missing.length +
      (extra.length > 0 ? "，过渡期多余 " + extra.length + " 项" : ""),
  );
  if (missing.length > 0) console.log("      缺：" + missing.join(", "));
  if (extra.length > 0) console.log("      多余（仅提示）：" + extra.join(", "));
}

const keywords = Array.isArray(describe.keywords) ? describe.keywords : [];
const builtinTypes = Array.isArray(describe.builtin_types) ? describe.builtin_types : [];
const aliasNames = describe.type_aliases && typeof describe.type_aliases === "object" ? Object.keys(describe.type_aliases) : [];
const aliasTargets = describe.type_aliases && typeof describe.type_aliases === "object" ? Object.values(describe.type_aliases) : [];
const decorators = Array.isArray(describe.decorators) ? describe.decorators : [];
const headerMarkers = Array.isArray(describe.file_header_markers) ? describe.file_header_markers : [];
const numericSuffixes = Array.isArray(describe.numeric_suffixes) ? describe.numeric_suffixes : [];

console.log("describe api=" + (describe.api ?? "?"));
// 过渡期已知的「grammar 有、describe 没有」：语言正在把 String 迁到 Text。
const legacy = ["String", "Boolean", "Number", "Decimal", "DateTime", "Duration", "Error", "Function", "Schema", "Expression", "Syntax", "Block", "integer", "decimal", "float", "string", "bool"];
check("关键字", keywords, []);
check("内建类型（含别名目标）", [...new Set([...builtinTypes, ...aliasTargets])], legacy);
check("类型别名", aliasNames, []);
if (decorators.length > 0) check("修饰器", decorators, []);
else console.log("SKIP  修饰器：describe.decorators 为空（服务端尚未导出）");
if (headerMarkers.length > 0) check("文件头标记", headerMarkers, []);
else console.log("SKIP  文件头标记：describe.file_header_markers 为空");
if (numericSuffixes.length > 0) check("数字后缀", numericSuffixes, []);
else console.log("SKIP  数字后缀：describe.numeric_suffixes 为空");

const failed = results.filter((item) => item.missing.length > 0);
console.log("");
console.log("汇总：" + (results.length - failed.length) + " / " + results.length + " 项通过" + (failed.length > 0 ? "（高亮表落后于语言，请更新 syntaxes/henosis.tmLanguage.json）" : ""));
process.exit(failed.length === 0 ? 0 : 1);

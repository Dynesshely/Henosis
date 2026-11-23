#!/usr/bin/env node
/**
 * U1：词选中（`language-configuration.json` 的 `wordPattern`）的离线校验。
 *
 * 词法器把 `a-b` / `x-1` 当作一个标识符（crates/henosis/src/lexer.rs:294-297：
 * 连字符**后面紧跟字母 / 数字 / 下划线**时并入当前标识符）。双击选词必须与它一致，
 * 否则 `parent-count` 这种名字只能选中一半。
 *
 * 本脚本直接读 `language-configuration.json` 里的正则，按 VS Code 的用法
 * （`new RegExp(source, 'g')`，从左到右取不重叠匹配，未匹配字符即分隔符）分词，
 * 再逐条断言；**不复制一份正则**，避免断言与配置漂移。
 *
 * 用法：node tools/ux-check/run-words.mjs
 */
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');

const PASS = [];
const FAIL = [];
function record(name, ok, summary) {
  (ok ? PASS : FAIL).push(name);
  console.log((ok ? 'PASS  ' : 'FAIL  ') + name + (summary === undefined ? '' : '  — ' + summary));
}
function summarize() {
  const total = PASS.length + FAIL.length;
  console.log('');
  console.log('汇总：' + PASS.length + ' / ' + total + ' 项通过');
  return FAIL.length === 0;
}

const config = JSON.parse(readFileSync(path.join(extensionRoot, 'language-configuration.json'), 'utf8'));
const source = config.wordPattern;

/** 按 VS Code 的用法分词：全局匹配、从左到右、不重叠。 */
function tokenize(line) {
  const re = new RegExp(source, 'g');
  const words = [];
  let match;
  while ((match = re.exec(line)) !== null) {
    if (match[0] === '') {
      re.lastIndex += 1;
      continue;
    }
    words.push({ text: match[0], start: match.index, end: match.index + match[0].length });
  }
  return words;
}

function words(line) {
  return tokenize(line).map((word) => word.text);
}

/** 双击第 column 个字符时会被选中的词（column 为 0-based）。 */
function wordAt(line, column) {
  for (const word of tokenize(line)) {
    if (column >= word.start && column <= word.end) {
      return word.text;
    }
  }
  return null;
}

function expectWords(name, line, expected) {
  const actual = words(line);
  record(name, JSON.stringify(actual) === JSON.stringify(expected), JSON.stringify(line) + ' → ' + JSON.stringify(actual));
}

// —— 正则本身 ——
let compiles = true;
try {
  new RegExp(source, 'g');
} catch (error) {
  compiles = false;
  console.log('        编译失败：' + error.message);
}
record('1. wordPattern 能编译（VS Code 用它构造全局正则）', compiles && typeof source === 'string' && source !== '');

record(
  '2. 连字符只通过显式的 (?:-X) 片段并入（词内字符类里不含 -）',
  source.includes('(?:-') && words('-').length === 0 && words('a-b').join('') === 'a-b',
  '含 (?:- ：' + source.includes('(?:-') + '，单独 - 不成词：' + (words('-').length === 0),
);

// —— 连字符标识符：整体一个词（与 lexer.rs 一致） ——
expectWords('3. foo-bar 整体成一个词', 'foo-bar', ['foo-bar']);
expectWords('4. parent-count 整体成一个词（双击不再只选一半）', 'parent-count', ['parent-count']);
expectWords('5. x-1（连字符后是数字）整体成一个词', 'x-1', ['x-1']);
expectWords('6. _tmp-2（下划线开头 + 连字符数字）整体成一个词', '_tmp-2', ['_tmp-2']);
expectWords('7. a-b-c 多段连字符仍是一个词', 'a-b-c', ['a-b-c']);
expectWords('8. preferred-binary-format（真实修饰器）整体成一个词', 'preferred-binary-format', [
  'preferred-binary-format',
]);

// —— 两侧有空格的减号仍然是两个词 ——
expectWords('9. a - b 分开成两个词', 'a - b', ['a', 'b']);
record('10. a - b 里的 - 本身不是词', words('a - b').includes('-') === false, JSON.stringify(words('a - b')));
expectWords('11. x = foo-bar(1) 只把 foo-bar 当一个词', 'x = foo-bar(1)', ['x', 'foo-bar', '1']);

// —— 数字：与词法保持一致（数字不吃连字符） ——
expectWords('12. 1-2 不是整体（lexer 里是 Number Punct Number）', '1-2', ['1', '2']);
expectWords('13. 1.5 小数仍是整体（保留既有行为）', '1.5', ['1.5']);
expectWords('14. 100MB-2 连字符不并入数字（与 lexer 的 number() 一致）', '100MB-2', ['100MB', '2']);

// —— 边界：连字符在词尾 / 连续连字符 / 成员访问 ——
expectWords('15. foo- 结尾的孤零零连字符不并入（lexer 要求连字符后紧跟字母数字）', 'foo-', ['foo']);
expectWords('16. a--b 拆成两个词（lexer 的 - 后不能是 -）', 'a--b', ['a', 'b']);
expectWords('17. todo.field 成员访问仍是两个词（点号是分隔符）', 'todo.field', ['todo', 'field']);

// —— 双击（wordAt）语义 ——
record(
  '18. 双击 parent-count 中间（parent 段）选中的是整个 parent-count',
  wordAt('parent-count', 3) === 'parent-count',
  String(wordAt('parent-count', 3)),
);
record(
  '19. 双击 parent-count 的 count 段选中的也是整个 parent-count',
  wordAt('parent-count', 8) === 'parent-count',
  String(wordAt('parent-count', 8)),
);
record(
  '20. 双击 a - b 里的 b 只选中 b',
  wordAt('a - b', 4) === 'b',
  String(wordAt('a - b', 4)),
);

// —— 结构性：匹配不重叠且从左到右 ——
const structural = tokenize('let parent-count = foo - bar(1)');
record(
  '21. 匹配之间不重叠、严格递增（VS Code 的扫描语义）',
  structural.every((word, index) => index === 0 || word.start >= structural[index - 1].end),
  JSON.stringify(structural.map((word) => word.text)),
);

process.exit(summarize() ? 0 : 1);

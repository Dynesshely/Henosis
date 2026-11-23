/**
 * 极简 TOML 解析器：只覆盖 `henosis.toml` 需要的子集（ADR 0029）。
 *
 * 为什么自己写：客户端不引入额外运行时依赖（vsix 体积与供应链都受控），
 * 而 `henosis.toml` 只用到「段 + 键 = 字符串」这一小块。解析器**只做语法**，
 * 「哪些键有意义」由 `toolchain.ts` 判定。
 *
 * 支持的语法：
 *   - `[table]` 段头（点分名按字面保留）、`#` 行注释、空行；
 *   - `key = value`：基本字符串 `"..."`（含 `\\n \\t \\" \\\\ \\uXXXX` 转义）、
 *     字面字符串 `'...'`、多行字符串 `"""..."""` / `'''...'''`、
 *     数组 `[...]`、内联表 `{...}`（可跨行）、以及裸标量（数字 / 布尔 / 日期）。
 *
 * 不支持（遇到会给出带行号的错误，而不是静默猜）：数组表 `[[...]]`、点分键 `a.b = 1`、
 * 带引号的键。`henosis.toml` 用不到这些，写出来更容易是笔误。
 *
 * 错误一律带 **1 起的行号**：ADR 0029 要求「语法错误报错并指出行号」，因为
 * 「配置写错却用默认值跑」会让用户误以为是工具链的问题。
 */

/** 一条带行号的解析诊断。 */
export interface TomlDiagnostic {
  /** 1 起的行号。 */
  readonly line: number;
  /** 单行中文说明。 */
  readonly message: string;
}

export type TomlValueKind = 'string' | 'scalar' | 'array' | 'table';

export interface TomlValue {
  readonly kind: TomlValueKind;
  /** string：解码后的值；其它：原样片段（多行值保留换行）。 */
  readonly text: string;
  /** 1 起的行号（值的起始行）。 */
  readonly line: number;
}

export interface TomlTable {
  /** 段名；根表为空串。 */
  readonly name: string;
  /** 段头所在行（根表为 1）。 */
  readonly line: number;
  readonly values: Map<string, TomlValue>;
}

export interface TomlDocument {
  readonly tables: Map<string, TomlTable>;
  readonly errors: TomlDiagnostic[];
}

const TABLE_NAME = /^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)*$/;

function lineOf(source: string, offset: number): number {
  let line = 1;
  const limit = Math.min(offset, source.length);
  for (let index = 0; index < limit; index += 1) {
    if (source.charCodeAt(index) === 10) {
      line += 1;
    }
  }
  return line;
}

/** 跳过空白与 `#` 注释（注释里不可能有字符串）。 */
function skipTrivia(source: string, from: number): number {
  let cursor = from;
  for (;;) {
    while (cursor < source.length) {
      const char = source[cursor];
      if (char !== ' ' && char !== '\t' && char !== '\n') {
        break;
      }
      cursor += 1;
    }
    if (source[cursor] === '#') {
      while (cursor < source.length && source[cursor] !== '\n') {
        cursor += 1;
      }
      continue;
    }
    return cursor;
  }
}

function skipLine(source: string, from: number): number {
  const end = source.indexOf('\n', from);
  return end < 0 ? source.length : end + 1;
}

/** 表头之后到行尾只允许空白或注释。 */
function restOfLineIsBlank(source: string, from: number): boolean {
  let cursor = from;
  while (cursor < source.length && (source[cursor] === ' ' || source[cursor] === '\t')) {
    cursor += 1;
  }
  if (cursor >= source.length || source[cursor] === '\n') {
    return true;
  }
  return source[cursor] === '#';
}

type ValueParse =
  | { readonly value: { kind: TomlValueKind; text: string }; readonly next: number }
  | { readonly error: string };

function readEscape(source: string, start: number): { text: string; next: number } | { error: string } {
  const char = source[start + 1];
  switch (char) {
    case 'b':
      return { text: '\b', next: start + 2 };
    case 't':
      return { text: '\t', next: start + 2 };
    case 'n':
      return { text: '\n', next: start + 2 };
    case 'f':
      return { text: '\f', next: start + 2 };
    case 'r':
      return { text: '\r', next: start + 2 };
    case '"':
      return { text: '"', next: start + 2 };
    case '\\':
      return { text: '\\', next: start + 2 };
    case 'u':
    case 'U': {
      const width = char === 'u' ? 4 : 8;
      const hex = source.slice(start + 2, start + 2 + width);
      if (hex.length !== width || !/^[0-9A-Fa-f]+$/.test(hex)) {
        return { error: '非法的 Unicode 转义（需要 ' + width + ' 位十六进制）' };
      }
      const code = Number.parseInt(hex, 16);
      if (code > 0x10ffff) {
        return { error: '非法的 Unicode 转义（超出 U+10FFFF）' };
      }
      return { text: String.fromCodePoint(code), next: start + 2 + width };
    }
    default:
      return { error: '非法的转义 "\\' + (char ?? '') + '"（Windows 路径请用单引号字符串或正斜杠）' };
  }
}

function parseString(source: string, start: number): ValueParse {
  const quote = source[start];
  const triple = quote.repeat(3);
  const multi = source.startsWith(triple, start);
  let cursor = start + (multi ? 3 : 1);
  let text = '';
  for (;;) {
    if (cursor >= source.length) {
      return { error: multi ? '多行字符串没有闭合（缺少 ' + triple + '）' : '字符串没有闭合（缺少结尾引号）' };
    }
    const char = source[cursor];
    if (char === '\n' && !multi) {
      return { error: '字符串没有闭合（一行内必须有结尾引号）' };
    }
    if (char === quote) {
      if (!multi) {
        return { value: { kind: 'string', text }, next: cursor + 1 };
      }
      if (source.startsWith(triple, cursor)) {
        return { value: { kind: 'string', text }, next: cursor + 3 };
      }
      text += char;
      cursor += 1;
      continue;
    }
    if (quote === '"' && char === '\\') {
      const escaped = readEscape(source, cursor);
      if ('error' in escaped) {
        return escaped;
      }
      text += escaped.text;
      cursor = escaped.next;
      continue;
    }
    text += char;
    cursor += 1;
  }
}

/** 数组 / 内联表：跨行扫描，跳过其中的字符串与注释。 */
function parseBracketed(source: string, start: number, kind: TomlValueKind): ValueParse {
  const open = source[start];
  const close = open === '[' ? ']' : '}';
  let depth = 0;
  let cursor = start;
  let quote: string | undefined;
  for (; cursor < source.length; cursor += 1) {
    const char = source[cursor];
    if (quote !== undefined) {
      if (quote === '"' && char === '\\') {
        cursor += 1;
        continue;
      }
      if (char === quote) {
        quote = undefined;
      }
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      continue;
    }
    if (char === '#') {
      while (cursor < source.length && source[cursor] !== '\n') {
        cursor += 1;
      }
      continue;
    }
    if (char === open) {
      depth += 1;
      continue;
    }
    if (char === close) {
      depth -= 1;
      if (depth === 0) {
        return { value: { kind, text: source.slice(start, cursor + 1) }, next: cursor + 1 };
      }
    }
  }
  return { error: kind === 'array' ? '数组没有闭合（缺少 ]）' : '内联表没有闭合（缺少 }）' };
}

function parseScalar(source: string, start: number): ValueParse {
  let cursor = start;
  while (cursor < source.length && source[cursor] !== '\n' && source[cursor] !== '#') {
    cursor += 1;
  }
  const text = source.slice(start, cursor).trim();
  if (text === '') {
    return { error: '缺少值（等号后面是空的）' };
  }
  if (!/^[A-Za-z0-9_+\-.:,TZ ]+$/.test(text)) {
    return { error: '无法识别的值 "' + text + '"（字符串需要加引号）' };
  }
  return { value: { kind: 'scalar', text }, next: cursor };
}

function parseValue(source: string, start: number): ValueParse {
  const char = source[start];
  if (char === '"' || char === "'") {
    return parseString(source, start);
  }
  if (char === '[') {
    return parseBracketed(source, start, 'array');
  }
  if (char === '{') {
    return parseBracketed(source, start, 'table');
  }
  return parseScalar(source, start);
}

/**
 * 解析一份 TOML 文本。
 *
 * 语法错误全部收集进 {@link TomlDocument.errors}（带行号），能解析出来的部分照常返回；
 * 调用方据此决定「有错就不回退默认值」（ADR 0029）。
 */
export function parseToml(text: string): TomlDocument {
  const source = text.replace(/\r\n?/g, '\n');
  const root: TomlTable = { name: '', line: 1, values: new Map() };
  const tables = new Map<string, TomlTable>();
  tables.set('', root);
  const errors: TomlDiagnostic[] = [];
  let current = root;
  let cursor = 0;

  const fail = (at: number, message: string): void => {
    errors.push({ line: lineOf(source, at), message });
  };

  while (cursor < source.length) {
    cursor = skipTrivia(source, cursor);
    if (cursor >= source.length) {
      break;
    }
    if (source[cursor] === '[') {
      const start = cursor;
      if (source[start + 1] === '[') {
        fail(start, '不支持数组表 [[...]]（henosis.toml 用不到）');
        cursor = skipLine(source, start);
        continue;
      }
      const close = source.indexOf(']', start + 1);
      if (close < 0) {
        fail(start, '表头没有闭合（缺少 ]）');
        break;
      }
      const name = source.slice(start + 1, close).trim();
      if (!TABLE_NAME.test(name)) {
        fail(start, '表头语法错误："[' + name + ']"（只允许字母、数字、下划线、短横线与点）');
        cursor = skipLine(source, close);
        continue;
      }
      cursor = close + 1;
      if (!restOfLineIsBlank(source, cursor)) {
        fail(start, '表头后面只能是注释或换行');
      }
      if (tables.has(name)) {
        fail(start, '重复的段 [' + name + ']');
      }
      const table = tables.get(name) ?? { name, line: lineOf(source, start), values: new Map<string, TomlValue>() };
      tables.set(name, table);
      current = table;
      cursor = skipLine(source, cursor);
      continue;
    }

    const keyStart = cursor;
    while (cursor < source.length && /[A-Za-z0-9_-]/.test(source[cursor])) {
      cursor += 1;
    }
    const key = source.slice(keyStart, cursor);
    if (key === '') {
      fail(keyStart, '缺少键名（应为 key = value）');
      cursor = skipLine(source, keyStart);
      continue;
    }
    while (cursor < source.length && (source[cursor] === ' ' || source[cursor] === '\t')) {
      cursor += 1;
    }
    if (source[cursor] !== '=') {
      fail(keyStart, '键 "' + key + '" 后面缺少 "="');
      cursor = skipLine(source, keyStart);
      continue;
    }
    cursor += 1;
    while (cursor < source.length && (source[cursor] === ' ' || source[cursor] === '\t')) {
      cursor += 1;
    }
    const parsed = parseValue(source, cursor);
    if ('error' in parsed) {
      fail(cursor, '键 "' + key + '"：' + parsed.error);
      cursor = skipLine(source, cursor);
      continue;
    }
    if (current.values.has(key)) {
      const previous = current.values.get(key);
      fail(keyStart, '重复的键 "' + key + '"' + (previous === undefined ? '' : '（第 ' + previous.line + ' 行已定义）'));
    } else {
      current.values.set(key, { ...parsed.value, line: lineOf(source, cursor) });
    }
    cursor = parsed.next;
  }

  return { tables, errors };
}

/** 取某个段（不存在返回 undefined）；根段的名字是空串。 */
export function tableOf(document: TomlDocument, name: string): TomlTable | undefined {
  return document.tables.get(name);
}

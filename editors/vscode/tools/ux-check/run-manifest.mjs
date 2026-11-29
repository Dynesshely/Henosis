#!/usr/bin/env node
/**
 * 清单与文档的离线校验（U5 + 0.4.0 的贡献点）。
 *
 * 断言 package.json 里的：版本、两条新命令、命令面板的 when、`henosis.lsp.followActiveProject`、
 * `configurationDefaults` 的编辑器默认值（含「不许默认打开 formatOnSave」），
 * 以及 npm 脚本接线与 README / CHANGELOG 是否写了对应章节。
 *
 * 用法：node tools/ux-check/run-manifest.mjs
 */
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionRoot = path.resolve(here, '..', '..');
const manifest = JSON.parse(readFileSync(path.join(extensionRoot, 'package.json'), 'utf8'));
const contributes = manifest.contributes ?? {};
const commands = contributes.commands ?? [];
const palette = contributes.menus?.commandPalette ?? [];
const properties = contributes.configuration?.properties ?? {};
const defaults = contributes.configurationDefaults ?? {};
const henosisDefaults = defaults['[henosis]'] ?? {};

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

record('1. 版本升到 0.4.3', manifest.version === '0.4.3', String(manifest.version));

const runCommand = commands.find((item) => item.command === 'henosis.runFile');
const buildCommand = commands.find((item) => item.command === 'henosis.buildFile');
record(
  '2. contributes.commands 声明 henosis.runFile / henosis.buildFile',
  runCommand !== undefined && buildCommand !== undefined,
  commands.map((item) => item.command).join(', '),
);
record(
  '3. 两条命令的标题可辨识（Run File / Build File）',
  (runCommand?.title ?? '').includes('Run File') && (buildCommand?.title ?? '').includes('Build File'),
  [runCommand?.title, buildCommand?.title].join(' | '),
);

const paletteRun = palette.find((item) => item.command === 'henosis.runFile');
const paletteBuild = palette.find((item) => item.command === 'henosis.buildFile');
record(
  '4. 命令面板只在 editorLangId == henosis 时出现（两条命令都有 when）',
  paletteRun?.when === 'editorLangId == henosis' && paletteBuild?.when === 'editorLangId == henosis',
  [paletteRun?.when, paletteBuild?.when].join(' | '),
);

const follow = properties['henosis.lsp.followActiveProject'];
record(
  '5. 新增设置 henosis.lsp.followActiveProject：boolean，默认 true',
  follow !== undefined && follow.type === 'boolean' && follow.default === true,
  JSON.stringify(follow === undefined ? null : { type: follow.type, default: follow.default }),
);

// —— U5：editor 默认值 ——
record(
  '6. configurationDefaults 的 [henosis] 里 insertSpaces = true（与格式化器的 4 空格一致）',
  henosisDefaults['editor.insertSpaces'] === true,
  String(henosisDefaults['editor.insertSpaces']),
);
record(
  '7. configurationDefaults 的 [henosis] 里 tabSize = 4',
  henosisDefaults['editor.tabSize'] === 4,
  String(henosisDefaults['editor.tabSize']),
);
record(
  '8. configurationDefaults 的 [henosis] 里 detectIndentation = false（避免与格式化器打架）',
  henosisDefaults['editor.detectIndentation'] === false,
  String(henosisDefaults['editor.detectIndentation']),
);
record(
  '9. 语义高亮的默认值保持不变（editor.semanticHighlighting.enabled = true）',
  henosisDefaults['editor.semanticHighlighting.enabled'] === true,
  String(henosisDefaults['editor.semanticHighlighting.enabled']),
);
record(
  '10b. [henosis] 的 wordSeparators 不含 -（否则 get-primes 会被拆成两个词）',
  typeof henosisDefaults['editor.wordSeparators'] === 'string' &&
    !henosisDefaults['editor.wordSeparators'].includes('-'),
  String(henosisDefaults['editor.wordSeparators']),
);
record(
  '10. 不默认打开 editor.formatOnSave（那是用户自己的选择）',
  !Object.prototype.hasOwnProperty.call(henosisDefaults, 'editor.formatOnSave'),
  Object.keys(henosisDefaults).join(', '),
);
record(
  '11. [henosis] 默认值只包含这五项（防止悄悄加别的默认值）',
  JSON.stringify(Object.keys(henosisDefaults).sort()) ===
    JSON.stringify([
      'editor.detectIndentation',
      'editor.insertSpaces',
      'editor.semanticHighlighting.enabled',
      'editor.tabSize',
      'editor.wordSeparators',
    ]),
  Object.keys(henosisDefaults).sort().join(', '),
);

// —— npm 脚本接线 ——
const scripts = manifest.scripts ?? {};
const uxScripts = ['check:words', 'check:tasks', 'check:follow', 'check:status', 'check:statusbar', 'check:manifest', 'check:typeui'];
record(
  '12. npm 脚本里 7 个 ux 校验都接线，且 check 链包含 check:ux',
  uxScripts.every((name) => typeof scripts[name] === 'string') &&
    String(scripts.check ?? '').includes('npm run check:ux') &&
    uxScripts.every((name) => String(scripts['check:ux'] ?? '').includes('npm run ' + name)),
  String(scripts['check:ux'] ?? '(无)'),
);
record(
  '13. 7 个 ux 校验脚本文件都存在',
  [
    'run-words.mjs',
    'run-tasks.mjs',
    'run-follow.mjs',
    'run-status.mjs',
    'run-statusbar.mjs',
    'run-manifest.mjs',
    'run-typeui.mjs',
  ].every((file) => existsSync(path.join(extensionRoot, 'tools', 'ux-check', file))),
  'tools/ux-check/',
);

// —— 语言贡献没被动过 ——
const language = (contributes.languages ?? [])[0] ?? {};
record(
  '14. 语言贡献保持不变（id=henosis、扩展名 .henosis、language-configuration 仍在）',
  language.id === 'henosis' &&
    (language.extensions ?? []).includes('.henosis') &&
    language.configuration === './language-configuration.json',
  JSON.stringify({ id: language.id, extensions: language.extensions, configuration: language.configuration }),
);

// —— 文档 ——
const readme = readFileSync(path.join(extensionRoot, 'README.md'), 'utf8');
record(
  '15. README 增加「运行与构建」「切换项目」两节',
  readme.includes('## 运行与构建') && readme.includes('## 切换项目'),
  readme.includes('## 运行与构建') + ' / ' + readme.includes('## 切换项目'),
);
const changelog = readFileSync(path.join(extensionRoot, 'CHANGELOG.md'), 'utf8');
record(
  '16. CHANGELOG 记录了 0.4.3',
  /^## 0\.4\.3/m.test(changelog),
  (changelog.split('\n').find((line) => line.startsWith('## ')) ?? '(无)'),
);
record(
  '17. README 增加「状态栏」小节',
  readme.includes('## 状态栏'),
  String(readme.includes('## 状态栏')),
);
record(
  '18. README 的校验清单写明 check:statusbar',
  readme.includes('npm run check:statusbar'),
  String(readme.includes('npm run check:statusbar')),
);

process.exit(summarize() ? 0 : 1);
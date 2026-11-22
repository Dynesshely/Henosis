// 用 esbuild 把 TypeScript 源码打成可独立运行的 CommonJS 产物。
//
// 为什么打包：`vscode-languageclient` 是运行时依赖，而 vsce 用 --no-dependencies 时
// 不会把 node_modules 放进 vsix。esbuild 把它内联进 out/extension.js 后，
// vsix 只需要 out/ 就能跑（体积代价见 README「打包」一节）。
//
// 两个入口分开打：
//   src/extension.ts → out/extension.js   扩展入口（external: vscode）
//   src/format.ts    → out/format.js      纯 Node 逻辑层，tools/format-check/run.mjs 直接 require
//
// 用法：
//   node scripts/bundle.mjs            一次性打包
//   node scripts/bundle.mjs --watch    监听源码变更持续重打（开发时配合 F5 的 Ctrl+R）
import { build, context } from 'esbuild';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const watch = process.argv.includes('--watch');
mkdirSync(path.join(root, 'out'), { recursive: true });

/** @type {import('esbuild').BuildOptions} */
const shared = {
  bundle: true,
  platform: 'node',
  format: 'cjs',
  target: 'node18',
  sourcemap: true,
  logLevel: 'warning',
  // VS Code 由宿主提供，不能也不该被打进 bundle。
  external: ['vscode'],
};

const entries = [
  { entryPoints: [path.join(root, 'src', 'extension.ts')], outfile: path.join(root, 'out', 'extension.js') },
  { entryPoints: [path.join(root, 'src', 'format.ts')], outfile: path.join(root, 'out', 'format.js') },
];

if (watch) {
  for (const entry of entries) {
    const ctx = await context({ ...shared, ...entry });
    await ctx.watch();
  }
  console.log('bundle watch 已启动：源码变更后自动重打 out/extension.js、out/format.js');
} else {
  for (const entry of entries) {
    await build({ ...shared, ...entry });
  }
  console.log('bundle 完成：out/extension.js、out/format.js');
}

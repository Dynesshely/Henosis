// 打包前置：确保 dist/ 存在。
// 干净检出时 dist/ 被 .gitignore 忽略，vsce 的 --out dist/... 会因父目录不存在而 ENOENT。
import { mkdirSync } from 'node:fs';

mkdirSync(new URL('../dist/', import.meta.url), { recursive: true });

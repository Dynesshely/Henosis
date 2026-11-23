/**
 * 人类可读的时间 / 字节格式化。
 *
 * 纯函数，不 import `vscode`：能力文档与 QuickPick 描述共用同一套写法，
 * 避免「日志里是一种格式、界面里是另一种格式」。
 */

/** 本地时间 `YYYY-MM-DD HH:mm:ss`（不依赖 locale）。 */
export function formatTimestamp(ms: number): string {
  const date = new Date(ms);
  const pad = (value: number): string => String(value).padStart(2, '0');
  return (
    date.getFullYear() +
    '-' +
    pad(date.getMonth() + 1) +
    '-' +
    pad(date.getDate()) +
    ' ' +
    pad(date.getHours()) +
    ':' +
    pad(date.getMinutes()) +
    ':' +
    pad(date.getSeconds())
  );
}

/** `10272256 字节（9.8 MiB）`：字节数原样保留，另附一个可读单位。 */
export function formatBytes(bytes: number): string {
  const value = Number.isFinite(bytes) && bytes >= 0 ? Math.trunc(bytes) : 0;
  if (value < 1024) {
    return value + ' 字节';
  }
  const units = ['KiB', 'MiB', 'GiB'];
  let scaled = value / 1024;
  let unit = 0;
  while (scaled >= 1024 && unit < units.length - 1) {
    scaled /= 1024;
    unit += 1;
  }
  return value + ' 字节（' + scaled.toFixed(1) + ' ' + units[unit] + '）';
}

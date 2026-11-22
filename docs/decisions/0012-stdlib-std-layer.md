# 0012 — std 层：文件系统与进程

- 状态：已落地第一批
- 日期：2026-11-23

## 原则：失败一律 Result，不 panic

`Fs.*` 与 `Process.*` 的所有失败路径都返回 `Err(String)`，包括路径不存在、权限不足、启动失败。**解释器不会因为磁盘问题崩掉。**

## Fs

| 函数 | 返回 |
|---|---|
| `read(path)` | `Result<String, String>` |
| `write(path, text)` | `Result<None, String>` |
| `append(path, text)` | `Result<None, String>` |
| `remove(path)` | `Result<None, String>`（文件或空目录） |
| `list(path)` | `Result<List<String>, String>`（已排序） |
| `mkdir(path)` | `Result<None, String>`（递归） |
| `exists` / `isFile` / `isDirectory` | `Boolean`（不失败） |
| `join` / `basename` / `dirname` / `extension` | `String`（纯计算） |
| `currentDirectory()` | `String` |

## Process

| 函数 | 返回 |
|---|---|
| `args()` | `List<String>`（不含程序名） |
| `get(name)` | `String?`（缺失为 null） |
| `set(name, value)` | `None` |
| `environment()` | `Map<String, String>` |
| `run(program, args)` | `Result<{ code, stdout, stderr }, String>` |
| `exit(code)` | 特殊记录，由 `run` 命令识别为退出请求 |
| `platform()` / `architecture()` | `String` |

## 与纯函数的边界

`exists` / `join` / `basename` 这类**不产生失败**的操作用裸值返回，不包 `Result`。

理由：给不可能失败的操作套 `Result` 会迫使调用方写无意义的 `switch`，最终人人写 `unwrap`——而这门语言**没有 unwrap**。

## 未做

- `net`：需要 HTTP 客户端，属于下一个里程碑。
- `log`：目前只把 `Log.write` 打到标准错误，级别与结构化字段尚未实现。
- 文件句柄：`Fs.read` 一次性读全文，没有流式 API。

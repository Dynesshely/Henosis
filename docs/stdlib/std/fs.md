# fs

文件系统：路径、读取、写入、目录遍历。所有可能失败的操作都返回 `Result<T, FsError>`。

## 入口

- `@std/fs`（`import { read, write, walk } from @std/fs`）。
- `Path` —— 平台无关路径值：`Path.of("a/b")`、`Path.join(base, parts: List<String>)`；属性 `name` / `parent` / `ext` 不带括号。
- `Entry` —— 目录项：`path` / `kind` / `size` / `modifiedAt`。
- `File` —— 有界缓冲的流式句柄，由 `open` 产生，用后 `close()`。
- `FsError implements Error` —— 带 `kind`（`.notFound` / `.denied` / `.exists` / `.invalidEncoding` / `.io`）与 `path`。
- 闭合选项集：`fs.mode`（`.read` / `.write` / `.append` / `.createNew`）、`fs.kind`（`.file` / `.dir` / `.link`）。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `read` | `fs.read(path: Path) -> Result<String, FsError>` | 按 UTF-8 读全文；非法字节序列报 `.invalidEncoding` |
| `readBytes` | `fs.readBytes(path: Path) -> Result<List<Byte>, FsError>` | 原始字节，不做解码 |
| `write` | `fs.write(path: Path, content: String) -> Result<None, FsError>` | 原子替换：同目录临时文件写完后 rename |
| `writeBytes` | `fs.writeBytes(path: Path, content: List<Byte>) -> Result<None, FsError>` | 同上，字节内容 |
| `append` | `fs.append(path: Path, content: String) -> Result<None, FsError>` | 追加；不存在则创建；非原子 |
| `exists` | `fs.exists(path: Path) -> Boolean` | 不报错；权限不足也返回 false |
| `stat` | `fs.stat(path: Path) -> Result<Entry, FsError>` | 单条目元数据；不跟随符号链接 |
| `open` | `fs.open(path: Path, mode: fs.mode) -> Result<File, FsError>` | 流式句柄，供大文件逐行/逐块读 |
| `list` | `fs.list(dir: Path) -> Result<List<Entry>, FsError>` | 单层，不递归，不排序保证 |
| `walk` | `fs.walk(dir: Path, depth: Integer = 1) -> Iter<Entry>` | 惰性遍历；只按层数过滤 |
| `mkdir` | `fs.mkdir(path: Path) -> Result<None, FsError>` | 含父目录；已存在不算错 |
| `remove` | `fs.remove(path: Path) -> Result<None, FsError>` | 只删单文件或空目录 |
| `removeAll` | `fs.removeAll(path: Path) -> Result<None, FsError>` | 递归删除；不存在视为成功 |
| `move` | `fs.move(from: Path, to: Path) -> Result<None, FsError>` | 同卷 rename；跨卷复制后删源 |
| `join` | `fs.join(base: Path, name: Path) -> String` | 拼接路径文本；`name` 是绝对路径时直接取它（同 `Path.join`） |
| `basename` | `fs.basename(path: Path) -> String` | 最后一段文件名；没有时为空串（同 `Path.name`） |
| `dirname` | `fs.dirname(path: Path) -> String` | 去掉最后一段的父路径；没有时为空串（同 `Path.parent`） |
| `extension` | `fs.extension(path: Path) -> String` | 扩展名，不含前导点；没有时为空串（同 `Path.ext`） |
| `currentDirectory` | `fs.currentDirectory() -> String` | 当前工作目录的绝对路径文本（同 `Process` 的 `cwd`） |

## 示例

```henosis
import { read, write, walk } from @std/fs

fn loadNotes(path: Path) -> Result<List<String>, Error> {
    let text = read(path)?                  // Err 短路返回，Ok 取出内容
    text.split("\n")
}

fn saveNotes(path: Path, lines: List<String>) -> Result<None, Error> {
    write(path, lines.join("\n"))?         // 原子替换，读者看不到半截文件
}

fn main() {
    let notes = switch loadNotes(Path.of("notes/todo.md")) {
        Ok(lines) => lines
        Err(e)    => {
            log("read failed: {e.message()}")
            []
        }
    }

    switch saveNotes(Path.of("notes/todo.md"), notes) {
        Ok(_)  => print("saved {notes.length} lines")
        Err(e) => print(e.message())
    }

    // 遍历是惰性的：depth 只限制层数，名字过滤交给调用方
    for entry in walk(Path.of("notes"), depth: 2) {
        print("{entry.path} {entry.kind} {entry.size}")
    }
}
```

## 边界（不做什么）

- 不管环境变量、工作目录与子进程 —— 那些归 `@std/process`。
- 不做编码转换：只处理 UTF-8 文本与原始字节；GBK / UTF-16 先由 `unicode` 解码再交回。
- 不做通配符匹配与内容检索（`*.md`、按正则搜文件）—— 归 `extra/find`；`walk` 不接名字模式。
- 不做远程资源获取 —— 归 `@std/net`；拿到的字节由调用方交给 `writeBytes` 落盘。
- 不做日志 —— `@std/log` 拥有日志文件的位置、格式与轮转，业务不应自己 `append` 日志。
- 不做目录监听 —— 归 `extra/watch`。

## 待定

- 原子写在跨卷与网络盘上的降级策略；`write` 是否需要 fsync 开关。
- `walk` 默认是否跟随符号链接（当前：不跟随，`Entry.kind` 报 `.link`）。
- Windows 保留名（`CON`、`NUL`）与大小写、Unicode 归一化的处理归属。
- 导入路径前缀取 `@std/fs` 还是 `@std/std/fs`，随 0004 的路径开放项定。

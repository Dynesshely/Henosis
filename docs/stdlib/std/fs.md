# fs

文件系统：路径、读取、写入、目录遍历。所有可能失败的操作都返回 `Result<T, FsError>`。

## 入口

- 门面 `Fs`：**内建，不需要 `import`**。`import` 的花括号点名写法（点 `@std/fs` 的成员）当前**不生效**——解析通过、运行期不产生绑定，见下方「当前实现」。
- 路径参数一律传 `Text`；`Path` 类型**尚未落地**，不要写 `Path.of(...)`，见下方「当前实现」。
- `Path` —— 平台无关路径值（**设计承诺，尚未实现**）：`Path.of("a/b")`、`Path.join(base, parts: List<String>)`；属性 `name` / `parent` / `ext` 不带括号。
- `Entry` —— 目录项：`path` / `kind` / `size` / `modifiedAt`（**设计承诺，尚未实现**；当前 `Fs.list` 返回的是名字列表）。
- `File` —— 有界缓冲的流式句柄，由 `open` 产生，用后 `close()`（**设计承诺，尚未实现**）。
- `FsError implements Error` —— 带 `kind`（`.notFound` / `.denied` / `.exists` / `.invalidEncoding` / `.io`）与 `path`。
- 闭合选项集：`fs.mode`（`.read` / `.write` / `.append` / `.createNew`）、`fs.kind`（`.file` / `.dir` / `.link`）。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `read` | `fs.read(path: Path) -> Result<String, FsError>` | 按 UTF-8 读全文；非法字节序列报 `.invalidEncoding` |
| `readBytes` | `fs.readBytes(path: Path) -> Result<Bytes, FsError>` | 原始字节，不做解码 |
| `write` | `fs.write(path: Path, content: String) -> Result<None, FsError>` | 原子替换：同目录临时文件写完后 rename |
| `writeBytes` | `fs.writeBytes(path: Path, content: Bytes) -> Result<None, FsError>` | 同上，字节内容 |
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
fn loadNotes(path: Text) -> Result<List<Text>, Error> {
    let text = Fs.read(path)?               // Err 短路返回；Ok 只剥离外壳
    Ok(text.split("\n"))                    // 声明了 Result，所以要自己包回 Ok
}

fn saveNotes(path: Text, lines: List<Text>) -> Result<None, Error> {
    Fs.write(path, lines.join("\n"))       // 原子替换，读者看不到半截文件
}

fn main() {
    let file = "notes/todo.md"

    let notes = switch loadNotes(file) {
        Ok(lines) => lines
        Err(e)    => {
            print("read failed: {e.message()}")
            let empty: List<Text> = []              // 空列表先落到具名绑定：块尾裸 [] 会被解析成下标
            empty
        }
    }

    let merged = notes.concat(["buy milk"])
    switch saveNotes(file, merged) {
        Ok(_)  => print("saved {merged.length} lines")
        Err(e) => print(e.message())
    }

    // 只列直接子项名（List<Text>），不递归；按层遍历的 walk 尚未实现
    switch Fs.list("notes") {
        Ok(names) => print("notes/ -> {names}")
        Err(e)    => print(e.message())
    }
}
```

## 当前实现（2026-12-02）

> 本页上半部分（入口 / 函数表）是 **API 承诺**；解释器与两个原生后端**真正分派**的只有下表 ✅ 的部分。

| 成员 | 状态 |
|---|---|
| `read` / `write` / `append` / `exists` / `remove` / `mkdir` | ✅ 三路一致；参数一律是 `Text` |
| `list` | ✅ 返回 `List<Text>`（直接子项**名字**，已排序），不是 `List<Entry>` |
| `isFile` / `isDirectory` | ✅ 解释器与两个原生后端都有；**函数表尚未收录**（待补） |
| `join` / `basename` / `dirname` / `extension` / `currentDirectory` | ✅ 都吃 `Text`，返回 `String` |
| `import` 花括号点名 `@std/fs` 的成员 | ❌ 运行期不产生绑定（`ir.rs` 把 `ImportBinding` 归为 `DeclOnly`）。**用门面名 `Fs.read`，不要 import。** |
| `Path` 类型 / `Path.of` / `Path.join` | ❌ 不存在；路径直接传 `Text` |
| `Entry` / `File` 记录类型 | ❌ 尚未落地；`list` 只给名字，`open` 无实现 |
| `readBytes` / `writeBytes` | ✅ 三路一致；`Bytes` 按原始字节读写，不做 UTF-8 解码 |
| `stat` / `walk` / `removeAll` / `move` / `open` | ❌ open: 三路都没有分派，调用报「未定义的变量 Fs」。示例因此改用 `Fs.list` |

### `?` 只剥不包

`Fs.read(path)?` 做两件事：成功时**剥掉 `Ok` 取出载荷**，失败时**提前返回那个 `Err`**。
它**不会**替你把返回值包回 `Ok`。所以声明返回 `Result<...>` 的函数，最后要自己 `Ok(...)`：

```henosis
fn loadNotes(path: Text) -> Result<List<Text>, Error> {
    let text = Fs.read(path)?               // 这里 text 已经是 Text，不是 Result
    Ok(text.split("\n"))                    // 少了这层 Ok 就是「函数体给出 List<Text>，声明 Result<...>」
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

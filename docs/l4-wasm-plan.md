# L4 方案：WASM 目标

> 2026-11-29 由 root 做技术可行性验证后写成。**所有结论都有实测支撑**，不是推测。

## 一、目标

`docs/long-term-plan.md` 的 L4 判据：

> `WASM 能让 01-hello 跑在浏览器里`

所以**第一期只要「`print` + 算术 + 字符串」能跑**，不需要 fs / process / net。

## 二、本机工具链现状（实测）

| 项 | 结果 |
|---|---|
| `clang --print-targets` | **有** `wasm32` / `wasm64` |
| `wasm-ld` | **有**，`D:\Program Files\LLVM\bin\wasm-ld.exe` |
| `wasi-sdk` / `wasi-libc` | **没有**，`D:\Program Files\wasi-sdk` 等位置都没有 |
| `--target=wasm32-unknown-unknown` 能否 `#include <stdio.h>` | **不能**，12 个常见头全部缺失 |

**所以本机的 wasm32 是 freestanding 的**，没有 libc。

## 三、可行性验证（已跑通）

### 3.1 freestanding 编译 + import 注入

```c
__attribute__((import_module("env"), import_name("print_str")))
extern void print_str(const char *s);
__attribute__((import_module("env"), import_name("print_nl")))
extern void print_nl(void);

static const char hello[] = "hello, world";

int main(void) {
  print_str(hello);
  print_nl();
  return 0;
}
```

```
clang --target=wasm32-unknown-unknown -O2 -nostdlib \
  -Wl,--no-entry -Wl,--export=main -Wl,--export-memory \
  -o probe.wasm probe.c
```

**结果：540 字节，Node 里跑出 `hello, world`。**

### 3.2 三个必须知道的坑（实测踩到）

| 坑 | 现象 | 正确做法 |
|---|---|---|
| `-Wl,--export-all` + 函数名 `main` | `Duplicate export name 'main' for function 3 and function 4` | **不要用 `--export-all`**；用 `-Wl,--export=main` |
| `__attribute__((export_name("main")))` + 函数名 `main` | 同上，两个导出都叫 `main` | **不要加 `export_name`**，C 函数名 `main` 本身就够 |
| 没加 `-Wl,--export-memory` | JS 的 `instance.exports.memory` 是 `undefined`，import 函数读不到内存 | **必须加 `--export-memory`** |

### 3.3 Node 侧怎么跑

```js
const imports = {
  env: {
    print_str: (ptr) => { /* 从 memory 读 C 字符串 */ },
    print_nl: () => { /* 换行 */ },
  },
};
const { instance } = await WebAssembly.instantiate(buf, imports);
instance.exports.main();
```

**注意顺序**：`instance` 在 import 函数里被引用，所以要 `let instance` 先声明、`instantiate` 后赋值。

## 四、核心难点：现有运行时不适用于 WASM

`cbackend_runtime.c` 是 **2160 行**，`#include` 了：

```
stdio.h  stdlib.h  string.h  math.h  errno.h  fcntl.h  io.h
windows.h  dirent.h  sys/stat.h  sys/types.h  unistd.h
```

**这 12 个头在 wasm32 freestanding 下全部缺失。**

而且它的 `hi_print_str` 落 `fputs(s, stdout)`——WASM 没有 `stdout`。

### 两条路线

| | A：装 wasi-sdk | B：freestanding + 最小运行时 |
|---|---|---|
| 外部依赖 | 需用户装 ~300 MB | **零** |
| 运行时复用 | 大部分（fs 仍不可用） | 只有语言核心（print/string/list/map） |
| 改动面 | 小 | **要新写一份 WASM 运行时** |
| 可行性 | 已确认工具链缺失 | **已验证（540 字节跑通）** |

**选 B。** 理由：

1. 零外部依赖——用户不需要装任何东西，`henosis build --target=wasm` 直接能用；
2. L4 的目标只是「`01-hello` 跑在浏览器里」，不需要 fs/process/net；
3. wasi-sdk 那条路会让「能不能构建」依赖一个几百 MB 的外部包，与「`henosis.exe` 一更新，编辑器就立刻能用」的设计取向不符。

### 但 B 有一个必须承认的代价

**WASM 目标只支持语言子集。** 用到 fs/process/net 的程序在 WASM 下必须**明确报错**，不能静默生成一个跑不动的产物。

这与今天的教训一致：**明确报错 > 静默错值**。

## 五、实施步骤

| 步 | 内容 | 判据 |
|---|---|---|
| 1 | 写 `wasm_runtime.c`：`hi_print_*` / `hi_nl` / 内存分配 / 字符串 / 格式化，全部通过 import 或自实现 | 能编进 wasm |
| 2 | `main.rs` 加 `--target=wasm`：换 clang 参数、换运行时 | `01-hello` 出 `.wasm` |
| 3 | 生成配套 `loader.mjs`（或让用户自己挂 import） | Node 里跑出 `hello, world` |
| 4 | 不支持的特性**明确报错**（fs/process/net/时间） | 报错而非静默 |
| 5 | 加进测试（Node 跑 wasm 对拍解释器） | `three-way` 扩展或独立测试 |

## 六、第一期只做什么

**只做 `01-hello` 级别**：`print` + 字符串字面量 + 整数算术。

不为第一期加：

- 列表 / Map（需要内存管理，第二期）
- Json / Regex / 时间（依赖运行时）
- 闭包（可能涉及函数指针表，第二期）

**先让一行 `print` 跑通，再谈别的。**

## 七、与「性能」的关系

L4 的标题是「WASM 与性能」，但**性能要等 WASM 有了基准才谈**——
浏览器里的执行时间才有意义，本机原生性能已经够快（`three-way.ps1` 40 个用例全过，没有超时）。

所以顺序是：**WASM 先通 → 才有性能可谈**。
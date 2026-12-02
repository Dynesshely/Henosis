# 第 3 课：字符串与插值

> 代码：[03-text.henosis](03-text.henosis)

## 插值：把表达式嵌进文本

```henosis
let name = "ada"
print("hello, {name}")          // hello, ada
```

`{...}` 里面可以放**任意表达式**：

```henosis
let a = 3
let b = 4
print("{a} + {b} = {a + b}")    // 3 + 4 = 7
print("平方: {a * a}")          // 平方: 9
```

这比自己拼字符串干净得多，也是这个语言里最常用的写法之一。

## 字面花括号

想输出真正的 `{` 和 `}`，要转义：

```henosis
print("\{name\}")              // {name}
```

## 拼接

`+` 也能拼字符串，但两侧都得是文本：

```henosis
print("hello, " + "world")
```

**能用插值就用插值。** 拼接要自己管空格和类型，插值不用。

## 常用方法

| 写法 | 结果 | 说明 |
|---|---|---|
| `"  hi  ".trim()` | `hi` | 去首尾空白 |
| `"hello world".replace("world", "there")` | `hello there` | 字面替换 |
| `"a,b,c".split(",")` | `[a, b, c]` | 拆成列表 |
| `"Henosis".to(.upper)` | `HENOSIS` | 转大写 |
| `"Henosis".to(.lower)` | `henosis` | 转小写 |
| `"hello".count(.inByte)` | `5` | 字节数 |
| `"hello".contains("ell")` | `true` | 子串判断 |
| `"hello".startsWith("he")` | `true` | 前缀 |
| `"hello".endsWith("lo")` | `true` | 后缀 |
| `"hello".indexOf("ll")` | `2` | 位置；**找不到是 `null`** |
| `"hello".slice(1, 3)` | `el` | 左闭右开 |
| `"5".padStart(3, "0")` | `005` | 左填充 |
| `"5".padEnd(3, "-")` | `5--` | 右填充 |

`.to(.upper)` 里那个 `.upper` 是**枚举值**（前面带点），不是变量名——这一点和别的语言不太一样，看到前导点就当成「某个固定的选项」来读。

`indexOf` 找不到时返回 `null` 而不是 `-1`，所以要用 `??` 兜底：

```henosis
print("hello".indexOf("zz"))          // null
print("hello".indexOf("zz") ?? -1)    // -1
```

**这是本语言的一贯做法**：找不到就是「没有」，不是「一个表示找不到的特殊数字」。

## 多行字符串

```henosis
print("""第一行
第二行""")
```

三个双引号之间的内容原样保留，包括换行。

## 转义

`\n` 换行、`\t` 制表、`\\` 反斜杠、`\"` 引号。

**未定义的转义不报错**：`"\q"` 会落成字母 `q`（丢掉反斜杠）。这是有意的——写路径时 `"C:\Users"` 不会因为 `\U` 没定义就炸。

## 试一下

1. 用插值打印一个算式和它的结果，比如 `"2 * 3 = {2 * 3}"`。
2. 把 `"  hi  ".trim()` 的 `.trim()` 去掉，看输出里的空格。
3. 试着在插值里调用方法：`"{name.to(.upper)}"`。

## 下一课

[第 4 课：条件分支](04-branches.md)

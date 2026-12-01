# 第 8 课：可空与错误

> 代码：[08-errors.henosis](08-errors.henosis)

语言把「可能没有值」和「可能失败」当成**两种不同的东西**，用两套工具处理。

## 可空：`T?`

「要么是一个 `T`，要么什么都没有」写成 `T?`。

最常见的来源是 `Map.get`——键可能不存在：

```henosis
let ages = {
    "ada": 36
}

print(ages.get("ada") ?? 0)     // 36
print(ages.get("nobody") ?? 0)  // 0
```

`??` 的意思是「左边有值就用左边，否则用右边」。它把可空值变成普通值。

**可空值不能当普通值用。** 想拿里面的东西，只有三条路：`??` 给兜底、`switch` 分开处理、传给别人继续当可空值。这条限制逼着你在写的时候就想「没有的时候怎么办」。

## Result：可能失败的操作

`Result<T, E>` 表示「要么成功拿到 `T`，要么失败带着原因 `E`」。

```henosis
fn parse(raw: String) -> Result<Integer, String> {
    if raw == "bad" {
        Err("不是数字")
    } else {
        Ok(7)
    }
}
```

构造用 `Ok(值)` / `Err(原因)`。

## 解开 Result

用 `switch` 分两种情况：

```henosis
switch parse("bad") {
    Ok(v) => print("成功: {v}")
    Err(e) => print("失败: {e}")
}
```

**没有「忽略错误直接取值」的写法**——这是有意的。错误必须被处理。

## ? 传播：失败就提前返回

```henosis
fn doubled(raw: String) -> Result<Integer, String> {
    let v = parse(raw)?
    Ok(v * 2)
}
```

`?` 的意思是：

- 如果 `parse(raw)` 是 `Ok(值)` → 拿到里面的值，继续往下走；
- 如果是 `Err(原因)` → **立刻从当前函数返回那个 Err**。

这让「一串都可能失败的操作」写起来像普通顺序代码，不用每步套一层 `if`。

## 标准库里的 Result

```henosis
switch Integer.parse("42") {
    Ok(v) => print("解析出 {v}")
    Err(e) => print("解析失败: {e}")
}

print(Integer.tryParse("nope") ?? -1)   // -1
```

- `Integer.parse` 返回 `Result`——你要自己处理失败；
- `Integer.tryParse` 返回可空 `Integer?`——用 `??` 一步给兜底。

**两种都有**，因为「失败原因重要」和「失败就是没有」是两种需求。

## 可空 vs Result 怎么选

| 情况 | 用 |
|---|---|
| 失败没有别的原因可说（就是没有） | `T?` |
| 失败需要说清原因 | `Result<T, E>` |
| 调用方大概只想给个默认值 | `T?` + `??` |
| 调用方要分别处理成功/失败 | `Result` + `switch` |

## 试一下

1. 把 `parse("bad")` 改成 `parse("ok")`，看 `switch` 走哪支。
2. 在 `doubled` 里加第二次 `?` 调用，看失败时是不是从头就返回。
3. 试着直接 `print(ages.get("nobody"))` ——看它输出什么。

## 下一课

[第 9 课：记录与类](09-records-classes.md)

# 0017 — 惰性迭代器

- 状态：已落地
- 日期：2026-11-23

## 表示

`Iter` 是一串**源 + 变换步骤**，不是值的序列：

```
Source = List(items) | Repeat(value)
Step   = Map(closure) | Filter(closure) | TakeWhile(closure) | Take(n) | Skip(n) | Chunk(n)
```

`xs.iter().map(f).filter(g).take(2)` 只构造步骤链，**不执行任何闭包**；到 `to(.list)`、`fold` 或 `for` 循环时才真正流转。

## 为什么用数据描述步骤，而不是闭包套闭包

让 `filter` 内部调用 `map` 当然更短，但有三个问题：

1. `Take` 的**提前终止**语义没法表达——它在链尾时，上游必须知道该停。
2. 步骤链可以被内省（工具能画出管道形状），闭包链不能。
3. 每个步骤都是一个新的 Rust 闭包类型，泛型会层层嵌套。

用 `Vec<Step>` 描述，求值时就退化成普通循环里的 `for step in &steps`。

## 无限源

`Iter.repeat(v)` 是无限源，**必须**被 `take` / `takeWhile` 收束。这与 `iter.md` 里不提供 `count()` 是同一条理由：**能在无限源上挂死的 API 不该存在**。

## 边界

- 没有 `zip` / `chain`：需要多源组合，会引入新的源种类。
- `chunk` 的末块可以短。
- `for` 直接消费 `Iter`（先物化），因此无限源在 `for` 里不会终止。

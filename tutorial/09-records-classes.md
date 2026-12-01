# 第 9 课：记录与类

> 代码：[09-records-classes.henosis](09-records-classes.henosis)

语言同时支持**组合**（record）与**继承**（class / interface）。用哪个由你按场景定。

## record：一组有名字的字段

```henosis
record Point {
    x: Integer
    y: Integer
}

let p = Point(x: 3, y: 4)
print(p)                        // Point { x: 3, y: 4 }
print(p.x + p.y)                // 7
```

构造用**命名实参**。字段用点访问。

record 是纯数据——没有方法、不能被继承。

## class：数据 + 方法

```henosis
class Circle(let radius: Number) {
    fn area() -> Number => 3.14159 * radius * radius
    fn scaled(factor: Number) -> Number => radius * factor
}

let c = Circle(radius: 2)
print(c.area())
```

注意 `class Circle(let radius: Number)`——**主构造参数直接写在类名后面**，它们同时也是字段。方法体里直接写 `radius` 就能读到，不用 `this.`。

## interface：规定一组方法

```henosis
interface Shape {
    fn describe() -> String => "shape"     // 有默认实现
    fn area() -> Number                    // 只有签名
}

class Square(let side: Number) implements Shape {
    fn area() -> Number => side * side
}

let s = Square(side: 3)
print(s.describe())             // shape    用的是接口的默认实现
print(s.area())                 // 9
```

- 接口方法**带方法体**就是默认实现，实现类不用重写；
- **没有方法体**就是必须实现。

## extend：给已有类型加方法

不想改原定义、又想加方法时用 `extend`：

```henosis
record User {
    name: String
}

extend User {
    fn greet() -> String => "hi {name}"
}

let u = User(name: "ada")
print(u.greet())                // hi ada
```

这跟 Go 的「方法可以定义在别的文件」、Kotlin 的扩展函数是同一类东西。

## 什么时候用哪个

| 需求 | 用 |
|---|---|
| 只是一堆字段 | `record` |
| 数据 + 行为，要能继承 | `class` |
| 规定一组方法，多实现 | `interface` |
| 给已有类型加方法，不改它 | `extend` |

**优先 record。** 只有真的需要多态（比如「不同的形状各自算面积」）才上 class + interface。

## 试一下

1. 给 `Point` 加第三个字段 `z`，看构造和 `print` 怎么变。
2. 写一个 `class Triangle implements Shape`，实现 `area`。
3. 用 `extend Point` 加一个 `fn lengthSquared() -> Integer => x * x + y * y`。

## 下一课

[第 10 课：链式与声明式](10-chains.md)

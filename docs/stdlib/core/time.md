# time

时间与日期。`DateTime` 是「瞬时 + 显式偏移」，`Duration` 是精确跨度；两者都不读环境。

## 入口

- `DateTime` —— 瞬时（内部按 UTC 基准）+ 显示偏移；偏移永远显式存在。
- `Duration` —— 精确时长；日历月/年不在本模块（见「待定」）。
- `DateTime.now()` 返回 UTC；要本地呈现必须显式 `at(...)`。
- 别名门面 `Time` —— `DateTime` 的静态入口同义词，**不引入第二套语义**：`Time.now` / `Time.parse` /
  `Time.fromUnix` 与同名的 `DateTime.*` 逐字等价（见下表「别名」行）。`Time.fromMillis` /
  `Time.duration` 是更底层的形式（毫秒 + 偏移 / 单位对 + 数量），保留以兼容既有程序。
- 闭合选项集：`Time.fields`（`.year` / `.month` / `.day` / `.hour` / `.minute` / `.second` / `.weekday`）、`Time.units`（`.days` / `.hours` / `.minutes` / `.seconds` / `.milliseconds`）。
## 常量

| 名称 | 类型 | 说明 |
|---|---|---|
| `Time.Constants.Iso8601` | `String` | ISO-8601 完整时间 pattern（`yyyy-MM-ddTHH:mm:ss.fffzzz`），UTC 写 `+00:00`；交给 `text` 的 `format` 使用 |
| `Time.Constants.Iso8601Z` | `String` | ISO-8601 完整时间 pattern（`yyyy-MM-ddTHH:mm:ss.fffXXX`），UTC 写 `Z`；交给 `text` 的 `format` 使用 |
| `Time.Constants.IsoDate` | `String` | 日期 pattern（`yyyy-MM-dd`），交给 `text` 的 `format` 使用 |

### 占位符

这些常量使用 **Unicode CLDR / LDML（TR35）日期字段符号**，与 .NET 自定义格式串一致；
取值与 `toIso()` / `toIso(true)` / `toDate()` 的输出逐字节对应
（`2026-11-23T01:30:05.250+08:00` / `2026-11-23T01:30:05.250Z` / `2026-11-23`）。
这套记号只描述 pattern 常量的内容，不改变「格式化归 `text`」的分工。

| 记号 | 含义 | 例子 |
|---|---|---|
| `yyyy` | 四位年 | `2026` |
| `MM` | 两位月 | `11` |
| `dd` | 两位日 | `23` |
| `HH` | 两位时（24 小时制） | `01` |
| `mm` | 两位分 | `30` |
| `ss` | 两位秒 | `05` |
| `fff` | 三位毫秒 | `250` |
| `zzz` | 偏移 `±HH:MM`（UTC 写 `+00:00`） | `+08:00` |
| `XXX` | 偏移 `±HH:MM`，**UTC 写 `Z`**；其余与 `zzz` 相同 | `+08:00` / `Z` |

沿用 .NET 的拼写（毫秒 `fff`、偏移 `zzz`）；`XXX` 沿用 Java `SimpleDateFormat` 的拼写，
仅补上「UTC 写 `Z`」一种写法，非 UTC 输出与 `zzz` 逐字节相同。两套写法由调用方选：
`Time.Constants.Iso8601` 是 A（默认，`zzz`），`Time.Constants.Iso8601Z` 是 B（`XXX`）。


## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `now` | `DateTime.now() -> DateTime` | 当前瞬时，偏移恒为 `0`（UTC） |
| `toIso` | `t.toIso(zulu: Boolean = false) -> String` | ISO-8601 完整时间；`false`（默认）UTC 写 `+00:00`，`true` UTC 写 `Z`；非 UTC 偏移两种写法相同 |
| `parse` | `DateTime.parse(s: String) -> Result<DateTime, TimeError>` | ISO-8601 / RFC 3339；缺偏移按 UTC 解释 |
| `at` | `t.at(zone: String) -> DateTime` | 接受 IANA 名或固定偏移（`"+08:00"`）；只换呈现，瞬时不变 |
| `zone` | `t.zone -> String` | 区域名；固定偏移构造的**没有名字**，返回偏移文本（`"UTC"` / `"+08:00"`） |
| `add` | `t.add(d: Duration) -> DateTime` | 唯一加减写法，减法传负 `Duration` |
| `until` | `a.until(b: DateTime) -> Duration` | 有向差；`b` 早于 `a` 时为负 |
| `part` | `t.part(.year) -> Integer` | 按当前偏移读日历字段 |
| `truncate` | `t.truncate(.day) -> DateTime` | 截断到单位边界，保留偏移 |
| `Duration.of` | `Duration.of(days: Integer = 0, hours: Integer = 0, minutes: Integer = 0, seconds: Integer = 0) -> Duration` | 命名实参构造；负数表示反向 |
| `Duration.seconds` | `Duration.seconds(n: Integer) -> Duration` | 秒数构造；等价于 `Duration.of(seconds: n)` 与 `Time.duration("s", n)` |
| `Duration.parse` | `Duration.parse(s: String) -> Result<Duration, TimeError>` | ISO-8601 duration，如 `"P1DT2H"` |
| `Duration.to` | `d.to(.milliseconds) -> Integer` | 换算为整数单位，向零截断 |
| `DateTime.toDate` | `t.toDate() -> String` | 只取日期部分（`YYYY-MM-DD`），便捷形态 |
| `DateTime.toTime` | `t.toTime() -> String` | 只取时间部分（`HH:MM:SS`），便捷形态 |
| `DateTime.year` | `t.year() -> Integer` | 等价于 `t.part(.year)`，便捷形态 |
| `DateTime.month` | `t.month() -> Integer` | 等价于 `t.part(.month)`，便捷形态 |
| `DateTime.day` | `t.day() -> Integer` | 等价于 `t.part(.day)`，便捷形态 |
| `DateTime.hour` | `t.hour() -> Integer` | 等价于 `t.part(.hour)`，便捷形态 |
| `DateTime.minute` | `t.minute() -> Integer` | 等价于 `t.part(.minute)`，便捷形态 |
| `DateTime.second` | `t.second() -> Integer` | 等价于 `t.part(.second)`，便捷形态 |
| `DateTime.weekday` | `t.weekday() -> Integer` | 等价于 `t.part(.weekday)`，便捷形态 |
| `Duration.toMillis` | `d.toMillis() -> Integer` | 等价于 `d.to(.milliseconds)`，便捷形态 |
| `Duration.toSeconds` | `d.toSeconds() -> Number` | 等价于 `d.to(.seconds)`，便捷形态 |
| `Duration.toMinutes` | `d.toMinutes() -> Number` | 等价于 `d.to(.minutes)`，便捷形态 |
| `Duration.toHours` | `d.toHours() -> Number` | 等价于 `d.to(.hours)`，便捷形态 |
| `Duration.toDays` | `d.toDays() -> Number` | 等价于 `d.to(.days)`，便捷形态 |
| `unix` | `t.unix -> Integer` | 自 epoch 的秒数（属性，不带括号） |
| `unixMillis` | `t.unixMillis() -> Integer` | 自 epoch 的毫秒数；**方法形态三路都成立**，`t.unixMillis` 属性只有解释器能读（原生后端的字段名是 `unix_millis`） |
| `format` | `t.format(pattern: String) -> String` | 按 CLDR / .NET 记号格式化（`crates/henosis/src/strfmt.rs` 是唯一实现）；与 `text` 的 `value.format` 同一套记号 |
| `inZone` | `t.inZone(offsetMinutes: Integer) -> DateTime` | 低层形式：只换呈现偏移，瞬时不变；与 `at("+08:00")` 等价 |
| `fromUnix` | `DateTime.fromUnix(seconds: Integer) -> DateTime` | 从秒数构造，偏移为 UTC |
| `now`（别名） | `Time.now(offsetMinutes: Integer = 0) -> DateTime` | `DateTime.now()` 的等价别名；给非 0 偏移是低层形式，等价于再 `at(...)` |
| `parse`（别名） | `Time.parse(s: String) -> Result<DateTime, TimeError>` | `DateTime.parse` 的等价别名 |
| `fromUnix`（别名） | `Time.fromUnix(seconds: Integer) -> DateTime` | `DateTime.fromUnix` 的等价别名 |
| `fromMillis` | `Time.fromMillis(millis: Integer, offsetMinutes: Integer = 0) -> DateTime` | 低层形式：毫秒 + 偏移分钟；`DateTime.fromUnix` 是它的秒级入口 |
| `duration` | `Time.duration(unit: String, amount: Integer) -> Duration` | 低层形式：`unit` ∈ `ms`/`s`/`m`/`h`/`d`；`Duration.seconds(n)` ≡ `Time.duration("s", n)` |

## 示例

```henosis
// 时区一律用 IANA 名；数据源是 chrono-tz 内置的 tzdata（见「实现说明」）
let start = DateTime.parse("2026-11-22T09:30:00+08:00")

let began = switch start {
    Ok(t)  => t
    Err(e) => { log(e.message()); DateTime.now() }
}

let day    = began.at("Asia/Hong_Kong").truncate(.day)
let spent  = day.until(DateTime.now())          // Duration，可正可负
let millis = spent.to(.milliseconds)

let label = day.format(Time.Constants.IsoDate)  // 格式化归 text，本模块不另开一套
print("{label} spent {millis} ms, hour {day.part(.hour)}")
```

上面这段是**解释器**里实跑过的形态（2026-12-03 重跑，exit 0）。搬到原生后端前要看两处边界：
`DateTime.now()` 让输出不可复现，因此它不能进 `examples/runnable`；
`log(...)` 与 IANA 名 `at("Asia/Hong_Kong")` 在 C / LLVM 侧明确报错（见「原生后端边界」）。
换成固定偏移 `"+08:00"`、去掉 `log` 的版本三路同样成立。

## 当前实现

- **已实现**：`now` / `parse` / `fromUnix` / `fromMillis` / `duration` / `toIso` / `toDate` / `toTime` /
  `add` / `until` / `inZone`（分钟偏移）/ `part` / `truncate` / `unix`，以及 `Duration.of` /
  `Duration.seconds` / `Duration.parse` / `Duration.to`。
- `value.format(pattern)` 已落地，且是占位符表的**唯一实现**（`crates/henosis/src/strfmt.rs`）：
  三个后端都调 `format_pattern`，C / LLVM 经 `henosis-rt` 的 `rt_time_format_pattern` 回到同一份
  代码，因此 `t.format(Time.Constants.Iso8601)` / `Iso8601Z` / `IsoDate` 与 `toIso()` /
  `toIso(true)` / `toDate()` 逐字节一致。
- `part` / `truncate` / `to` 的选项是**闭合集合的名字**（`.year`、`.day`、`.milliseconds`）：
  解释器按文本分派，两个后端编译期就定成 ABI 编号（`PART_*` / `TRUNCATE_*` / `DURATION_UNIT_*`），
  遇到集合外的选项**报错**而不是猜一个含义。
- `truncate` 在**本地时间**上取整：`+08:00` 的 `.day` 是当地 00:00，固定偏移本身不变
  （带区域名的按结果瞬时重新求偏移，见下）。
- `unix` 是**派生属性**（不是存储字段）：自 epoch 的整秒，负值向负无穷取整，
  因此 `DateTime.fromUnix(t.unix)` 回到同一秒的瞬时。
- `Duration.of` 走**命名实参**（`days:hours:minutes:seconds:`，缺省 0，可负）；`Duration.parse`
  只认 `PnW` 与 `PnDTnHnMnS` 两种形状，非法输入是 `Err` 而不是 panic。`d.to(.unit)` 向零截断。
- `at(zone)` 两种形态都已落地：固定偏移（`"UTC"` / `"Z"` / `"GMT"` / `"+08:00"` / `"+0800"` /
  `"+09"` / `"-05:30"`）直接用给定位移；IANA 名（`"Asia/Hong_Kong"` / `"America/New_York"`）
  按 `chrono-tz` 内置 tzdata 在**这个瞬时**求偏移（含夏令时），瞬时不变、只换呈现。
  认不出的名字报错并给出最接近的候选（`"Asia/Hong_Kongg"` → `"Asia/Hong_Kong"`），
  不会静默当成 UTC。
- `t.zone` 是**派生属性**（与 `unix` 同一类，不是存储字段的直读）：IANA 名回名字；固定偏移
  构造的 DateTime 没有名字，回其偏移文本（`"UTC"` / `"+08:00"`），不编造一个假名字。
- 带区域名的 DateTime 在 `add` / `truncate` 之后按 tzdata 在**结果瞬时**重新求偏移，
  跨夏令时不会留下过期偏移；固定偏移构造的偏移保持不变（既有语义）。
- 契约测试 `time_at_iana_zone` / `time_zone_name` 已转正。

## 边界（不做什么）

- 不做格式化 —— `value.format(pattern)` 归 `text`；本模块只给出 `Time.Constants.Iso8601` / `Time.Constants.Iso8601Z` / `Time.Constants.IsoDate` 三个 pattern 常量与占位符表，避免出现两个格式化器。
- 不做定时器、延时、超时 —— 那是事件源，归 `std.process`；`time` 只表示时间值，不产生时间事件，也不睡眠。
- 不读系统本地时区 —— 读环境是平台行为；本地偏移只能由 `std.process` 的环境访问显式取出再传给 `at(...)`。core 不做隐式本地化，否则同一份代码在两台机器上打印不同结果。

## 实现说明：时区数据源（2026-11-25 决定）

**用 `chrono-tz` crate**（内置 IANA tzdata），理由：

| 方案 | 取舍 |
|---|---|
| **`chrono-tz`（选中）** | 二进制约 +1.5 MB，跟随 crate 版本更新 tzdata；跨平台一致，不需要用户配置 |
| 内置 tzdata（自维护） | 二进制省下大部分体积，但每次 tzdata 更新都要自己重新打包与验证 |
| 平台 API / `TZDIR` | 体积最小，但行为随机器变化、Windows 上没有等价实现，违背「core 不做隐式本地化」 |

选它的关键原因是**可复现**：同一份程序在任意机器上得到同一结果，且不需要用户配置任何环境。
Windows 平台没有等价于 `/usr/share/zoneinfo` 的稳定接口，平台 API 方案在这里直接出局。

实现口径：

- `at(zone)`：接受 IANA 名（`"Asia/Hong_Kong"`）与固定偏移（`"UTC"` / `"+08:00"` / `"+0800"` / `"+09"`）两种形态；
  前者按 tzdata 在该瞬时求偏移（含夏令时），后者直接用给定位移；瞬时不变，只换呈现；
- `zone`：返回 IANA 名；**固定偏移构造的 DateTime 没有名字**，此时返回其偏移文本（`"+08:00"` / `"UTC"`），
  不编造一个假名字；
- 未知 IANA 名报错并列出最接近的几个候选（拼写错误是主要诱因）；
- 原生后端（C / LLVM）只支持固定偏移，IANA 名**明确报错**（见下「原生后端边界」）；
  认不出的名字与解释器用**同一份文案**（`henosis::time` 是唯一实现）。
- 区域名只存在于解释器的 `DateTime` 记录里（`zoneName` 字段）；固定偏移构造的不写这个字段，
  所以 `t.zone` 的回退路径（偏移文本）对三路是同一条规则。
- 不做日历规则（农历、节假日、营业日、按月相加）—— 需要规则表，放 `extra`；`add(Duration)` 只做精确算术。
- 不做单调时钟与性能计时 —— 需要平台调用，且语义与墙钟不同；由 `std` 层提供，core 不伪造一个近似物。
- 不为 `Time.*` 另开一套语义 —— 别名的判定标准就是「去掉 `Time.` 前缀后与 `DateTime.*` 的结果逐字节相同」。

### 原生后端边界

tzdata 本身不是障碍（`henosis-rt` 复用同一个 `henosis` crate，`chrono-tz` 会一起链进去）；
真正的代价在**值表示**：原生后端把 DateTime 表示成 `hi_datetime { unix_millis, offset_minutes }`
（LLVM 侧 `%hi_datetime = { i64, i64 }`），里面没有区域名字段。要让 `at("America/New_York")`
与 `t.zone` 在原生侧成立，得改这个结构体的 ABI，以及它在 C 运行时 / IR 里的打印、值槽搬运与
三处构造点。收益（原生程序里用 IANA 名）明显小于风险，因此划出边界：

| 能力 | 解释器 | C / LLVM |
|---|---|---|
| `at("+08:00")` / `at("UTC")` 等固定偏移 | ✅ | ✅ 与解释器逐字节一致 |
| `at("Asia/Hong_Kong")` 等 IANA 名（含夏令时） | ✅ tzdata | ❌ 运行期明确报错，**退出码 1** |
| `t.zone`（固定偏移构造） | `"UTC"` / `"+08:00"` | 同左 |
| `t.zone`（IANA 构造） | 区域名 | 到不了——`at` 已经报错 |
| 未知名字的候选提示 | ✅ | ✅ 同一份文案 |

原生侧的报错是**运行时错误**（不是静默回退）：

> `运行时错误: at("Asia/Hong_Kong") 需要 IANA 时区数据库：C / LLVM 后端只支持固定偏移
> （如 "+08:00" / "UTC"），请用解释器运行，或先把偏移算成固定写法（见上文）`
>
> 退出码 `1`。

**不允许**「解释器能跑、后端静默当 UTC」：`rt_time_zone_offset_or_fail` 失败即 `exit(1)`，
不会把失败的 0 分钟当成合法偏移。

## 待定

- IANA 时区支持已在**解释器**落地（`chrono-tz`，见「实现说明」）；原生后端要不要跟进
  （需要给 `hi_datetime` 加区域名字段）仍是开放问题，当前按「原生后端边界」只支持固定偏移。
- `Duration` 是否补一个「日历跨度」（1 个月 ≠ 30 天）；当前只有精确时长。
- pattern 记号已定为 CLDR / .NET 风格（`yyyy-MM-ddTHH:mm:ss.fffzzz`），并与 `text` 的 `format`
  共用同一套记号（`strfmt.rs` 是唯一实现，三路输出与 `toIso` 逐字节一致）。认不出的字符按字面
  照抄（.NET 自定义格式串的规则），暂不支持 `${…}` 转义引号。
- 秒以下精度（毫秒 / 微秒 / 纳秒）的默认截断规则。
- 是否提供 `Time.UTC` 常量字符串，避免手写 `"UTC"` 字面量。
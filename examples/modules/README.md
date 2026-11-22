# 模块示例

演示 `import` 的跨文件解析。三条执行路径都能跑：

```powershell
.\target\debug\henosis.exe run examples\modules\main.henosis
.\target\debug\henosis.exe build examples\modules\main.henosis --out target\mod-c.exe
.\target\debug\henosis.exe build examples\modules\main.henosis --emit-llvm target\mod.ll --out target\mod-llvm.exe
```

解析规则见 [0008](../../docs/decisions/0008-module-resolution.md)，跨文件编译策略见 [0020](../../docs/decisions/0020-cross-file-compilation.md)。

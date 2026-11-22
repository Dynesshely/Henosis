# 模块示例

演示**命名空间由文件结构决定**，以及点分模块名导入。

```
examples/modules/
  main.henosis        入口，不声明命名空间（即全局）
  demo/math.henosis   namespace demo.math
```

`main.henosis` 里 `import demo.math` 能解析成 `examples/modules/demo/math.henosis`，
因为**命名空间与路径是同一个东西**。

三条执行路径：

```powershell
.\target\debug\henosis.exe run examples\modules\main.henosis
.\target\debug\henosis.exe build examples\modules\main.henosis --out target\mod-c.exe
.\target\debug\henosis.exe build examples\modules\main.henosis --emit-llvm target\mod.ll --out target\mod-llvm.exe
```

若某个文件的 `namespace` 声明与路径不符，加载会直接失败。

相关：[0008](../../docs/decisions/0008-module-resolution.md) · [0021](../../docs/decisions/0021-module-system.md) · [0020](../../docs/decisions/0020-cross-file-compilation.md)

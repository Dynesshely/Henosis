<#
.SYNOPSIS
  对一个 .henosis 程序跑三路（解释器 / C 后端 / LLVM 后端），比对输出。

.DESCRIPTION
  解释器是**语义基准**——两个原生后端互相比对得出的「一致」不可信，它们可能一起错
  （2026-11-27 的布尔打印分裂：解释器 true、C 输出 1、LLVM 输出 true）。

  **stdout 与 stderr 分开比。** 两者缓冲策略不同（stdout 行缓冲 / stderr 无缓冲），
  合并成一路（2>&1）时交错顺序取决于 flush 时机，会造成假差异 —— 实测 20-log 的
  解释器与 LLVM 输出内容完全相同、长度都是 55，只是 warn 与 [warn] 的先后不同。

.PARAMETER Files
  要对比的 .henosis 文件；省略时用 examples/runnable 的全部用例。

.PARAMETER Opt
  LLVM 路的优化级别，默认 0（默认级别会掩盖某些缺陷，见 ADR 0034 §6.1）。

.EXAMPLE
  pwsh -NoProfile -File ./scripts/three-way.ps1
  pwsh -NoProfile -File ./scripts/three-way.ps1 -Files 20-log.henosis
#>
param(
    [string[]]$Files = @(),
    [int]$Opt = 0
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
# 下面 try 里赋值，finally 里清理；先声明，免得 finally 读到未定义变量。
$temp = $null
Push-Location $root
try {
    $exe = Join-Path $root 'target/debug/henosis.exe'
    if (-not (Test-Path $exe)) {
        Write-Error "找不到 $exe，先跑 pwsh -NoProfile -File ./scripts/cargo.ps1 build"
    }
    if ($Files.Count -eq 0) {
        $Files = Get-ChildItem -Force (Join-Path $root 'examples/runnable') -Filter '*.henosis' |
            ForEach-Object { $_.Name }
    }
    # 目录名带 $PID：两个 three-way.ps1 并跑时各用各的 c.exe / l.ll / run.out。
    # 以前是固定的 `target/three-way`——并跑时一方刚编出的产物被另一方覆盖，
    # 报出来的「LLVM 不一致」其实是别人家的 exe（2026-11-29 那次假红）。
    $temp = Join-Path $root ("target/three-way-$PID")
    New-Item -ItemType Directory -Force -Path $temp | Out-Null

    # 两条原生腿都走 MIR 路径（`ir_to_c` / `ir_to_llvm`）：旧的 AST 直译已随
    # `src/cbackend.rs` / `src/llvm.rs` 在 2026-11-28（L1）删除，`HENOSIS_*_DIRECT`
    # 开关与 `-Direct` 参数也一并移除——现在已经没有任何代码读这两个变量。
    #
    # 仍然清一次同名环境变量：如果 `target/debug/henosis.exe` 还是**删代码之前**
    # 构建的旧二进制，外部残留的开关会让那条腿悄悄回退旧直译、对比假绿。这个坑
    # 在 `9f69795`/`bff7fb1` 那轮已经踩过一次，两行的代价换一个确定性，值得。
    # （`tests/ir_path_parity.rs` 出于同一理由也保留 `env_remove("HENOSIS_C_DIRECT")`。）
    Remove-Item Env:HENOSIS_LLVM_DIRECT -ErrorAction SilentlyContinue
    Remove-Item Env:HENOSIS_C_DIRECT -ErrorAction SilentlyContinue

    # 跑一个可执行文件，把 stdout / stderr 分别读出来再拼成可比较的文本。
    function Invoke-Split($exePath, [string[]]$arguments) {
        $outFile = Join-Path $temp 'run.out'
        $errFile = Join-Path $temp 'run.err'
        & $exePath @arguments 1> $outFile 2> $errFile
        $code = $LASTEXITCODE
        $outText = if (Test-Path $outFile) { [System.IO.File]::ReadAllText($outFile) } else { '' }
        $errText = if (Test-Path $errFile) { [System.IO.File]::ReadAllText($errFile) } else { '' }
        [pscustomobject]@{
            Code = $code
            Text = $outText + "`n---stderr---`n" + $errText
        }
    }

    $rows = @()
    $missing = @()
    foreach ($name in $Files) {
        # 允许传「examples/runnable 下的文件名」或「仓库相对路径」。
        #
        # 原来只拼 examples/runnable/，传别的目录会静默 continue——
        # 那是「不知道的失败」：调用方以为传了就比了，其实一条都没跑。
        # 现在找不到就写进 $missing，最后统一报错。
        $source = if ($name -match "[\\/]") { Join-Path $root $name } else { Join-Path $root ("examples/runnable/" + $name) }
        if (-not (Test-Path $source)) { $missing += $name; continue }
        # 解释器：语义基准
        $reference = Invoke-Split $exe @('run', $source)
        # C 后端
        $cBuild = (& $exe build $source "--out=$temp/c.exe" 2>&1 | Out-String).Trim()
        $cResult = if ($cBuild -like '已生成*') { Invoke-Split "$temp/c.exe" @() } else { $null }
        # LLVM 后端
        $lBuild = (& $exe build $source "--emit-llvm=$temp/l.ll" "--out=$temp/l.exe" "--opt=$Opt" 2>&1 | Out-String).Trim()
        $lResult = if ($lBuild -like '已生成*') { Invoke-Split "$temp/l.exe" @() } else { $null }
        $verdict = if ($reference.Code -ne 0) { '解释器失败' }
            elseif ($null -eq $cResult) { 'C 编译失败' }
            elseif ($null -eq $lResult) { 'LLVM 编译失败' }
            elseif ($cResult.Text -eq $reference.Text -and $lResult.Text -eq $reference.Text) { '三路一致' }
            elseif ($cResult.Text -eq $reference.Text) { 'LLVM 不一致' }
            elseif ($lResult.Text -eq $reference.Text) { 'C 不一致' }
            else { 'C 与 LLVM 都不一致' }
        $rows += [pscustomobject]@{ Name = $name; Verdict = $verdict }
    }
    if ($missing.Count -gt 0) {
        Write-Host '找不到这些用例（不是静默跳过，报错）：'
        $missing | ForEach-Object { Write-Host ('  ' + $_) }
        Write-Host ''
    }
    $rows | Group-Object Verdict | Sort-Object Name | ForEach-Object {
        "{0,-18} {1,3}" -f $_.Name, $_.Count | Write-Host
    }
    Write-Host ''
    $bad = $rows | Where-Object { $_.Verdict -ne '三路一致' }
    if ($missing.Count -gt 0) { exit 1 }

    # 已知缺口账本：这些用例**当前**不三路一致，原因在缺陷本身而不在脚本。
    #
    # 为什么要有它：没有账本时，一条已知缺口会让整轮「红」，于是真正的回归
    # 淹在已知缺口里看不见。账本把「已知」与「新出现」分开，而且**双向核对**——
    # 账本里有但实测已一致 → 也报错，逼着销账（与 ir_path_parity 的账本同一条规则）。
    #
    # 加条目必须同时写清：哪个后端、缺什么、为什么现在不做。
    $knownGaps = @{
        # LLVM 侧还没有 hi_vlist 的表示：传参 / 下标读 / 下标写 / 打印四条路都要补，
        # 且 ABI 不能照抄 C（16 字节聚合按值跨运行时边界在 Windows x64 上与 C 不一致，见 0019），
        # 要走 hi_vlist_of_ilist_slots 出参 + insertvalue。C 侧已在 3c7400f..5faefe2 做完。
        '59-list-widen.henosis' = 'LLVM 侧 hi_vlist 表示未实现（C 侧已完成）'
    }
    $stillBad = @()
    foreach ($row in $bad) {
        if ($knownGaps.ContainsKey($row.Name)) {
            Write-Host ("已知缺口  {0,-26} {1}" -f $row.Name, $knownGaps[$row.Name])
        } else {
            $stillBad += $row
        }
    }
    # 反向核对：账本里登记了、但实测已经一致的条目，必须删掉。
    $goodNames = $rows | Where-Object { $_.Verdict -eq '三路一致' } | ForEach-Object { $_.Name }
    $stale = $knownGaps.Keys | Where-Object { $goodNames -contains $_ }
    if ($stale) {
        Write-Host ''
        Write-Host '账本里这些用例已经三路一致，请从 $knownGaps 移除：'
        $stale | ForEach-Object { Write-Host ('  ' + $_) }
        exit 1
    }
    if ($stillBad) {
        Write-Host ''
        Write-Host '需要看的用例：'
        $stillBad | ForEach-Object { Write-Host ("  {0,-26} {1}" -f $_.Name, $_.Verdict) }
        exit 1
    }
    exit 0
}
finally {
    # 不再需要在这里清 DIRECT：脚本自己已经不会设它们了（见上方那段注释）。
    # 产物目录是本进程独占的，用完即删（失败不掩盖真正的错误）。
    if ($temp) { Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue }
    Pop-Location
}

# 三路扫描：找「能编译、值错」的静默错值
#
# 与 three-way.ps1 的分工：
#   - three-way.ps1 跑 examples/runnable 的 65 个**已知规范用例**，要求全部三路一致；
#   - 本脚本跑 progs/ 下的**刁钻组合**，目的是暴露三路分叉，尤其是 VALUE_DIFF。
#
# 为什么需要它：字段/类型的组合太多，靠人挑样本会漏。实测教训（2026-12-05）：
#   - C 侧文本 `<` 曾是指针比较，9 行矩阵里只有 `"zzz" < "aaa"` 露馅，
#     前 8 行因为 .rodata 布局恰好符合字典序而假绿；
#   - `comptime { 1.5 + 2.5 }` 因整数结果被截断后再打印仍正确而假绿。
# 所以样本刻意挑「能让错误显形」的那一类。
#
# 输出分三类统计，**三类必须分开看**：
#   SAME        三路一致
#   BUILD_FAIL  明确报错（不方便，但不是错答案）
#   VALUE_DIFF  **能编译、值错** —— 唯一真正危险的一类，必须修
#
# 把三者混成一个「通过率」会掩盖最严重的那一类。
#
# .EXAMPLE
#   pwsh -NoProfile -File ./scripts/sweep.ps1
#   pwsh -NoProfile -File ./scripts/sweep.ps1 -Update   # 只打印，不改基线
param(
    [switch]$Update,
    [int]$Opt = 0
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$progs = Join-Path $root 'scripts/sweep-progs'
$known = Join-Path $root 'scripts/sweep-known.txt'
$temp = $null
Push-Location $root
try {
    $exe = Join-Path $root 'target/debug/henosis.exe'
    if (-not (Test-Path $exe)) {
        Write-Error "找不到 $exe，先跑 pwsh -NoProfile -File ./scripts/cargo.ps1 build"
    }
    if (-not (Test-Path $progs)) {
        Write-Error "找不到 $progs"
    }

    $temp = Join-Path $root ("target/sweep-" + $PID)
    New-Item -ItemType Directory -Force -Path $temp | Out-Null

    $same = @()
    $buildFail = @()
    $valueDiff = @()

    foreach ($file in Get-ChildItem -Force $progs -Filter '*.henosis' | Sort-Object Name) {
        $name = $file.BaseName

        # 解释器：语义基准。它自己失败时没有基准可比 —— 记为 BUILD_FAIL（一致地不支持）。
        $interpOut = & $exe run $file.FullName 2>&1 | Out-String
        $interpExit = $LASTEXITCODE

        $cExe = Join-Path $temp "$name-c.exe"
        $cBuild = & $exe build $file.FullName "--out=$cExe" 2>&1 | Out-String
        $cExit = $LASTEXITCODE

        $lExe = Join-Path $temp "$name-l.exe"
        $lBuild = & $exe build $file.FullName "--emit-llvm=$temp/$name.ll" "--out=$lExe" "--opt=$Opt" 2>&1 | Out-String
        $lExit = $LASTEXITCODE

        if ($interpExit -ne 0) {
            # 解释器都不支持：三路一致地不支持，不算缺口。
            $buildFail += "$name（解释器也不支持）"
            continue
        }
        if ($cExit -ne 0 -or $lExit -ne 0) {
            $which = @()
            if ($cExit -ne 0) { $which += 'C' }
            if ($lExit -ne 0) { $which += 'LLVM' }
            $buildFail += "$name（$($which -join '/') 明确报错）"
            continue
        }

        $interp = $interpOut.Trim()
        $cOut = (& $cExe 2>&1 | Out-String).Trim()
        $lOut = (& $lExe 2>&1 | Out-String).Trim()

        if ($interp -eq $cOut -and $interp -eq $lOut) {
            $same += $name
        } else {
            $valueDiff += $name
            Write-Host ""
            Write-Host "VALUE DIFF: $name" -ForegroundColor Red
            Write-Host "  interp = $($interp -replace "`r?`n", ' | ')"
            if ($interp -ne $cOut) { Write-Host "  C      = $($cOut -replace "`r?`n", ' | ')" }
            if ($interp -ne $lOut) { Write-Host "  LLVM   = $($lOut -replace "`r?`n", ' | ')" }
        }
    }

    Write-Host ""
    Write-Host ("SAME={0}  BUILD_FAIL={1}  VALUE_DIFF={2}" -f $same.Count, $buildFail.Count, $valueDiff.Count)
    if ($buildFail.Count -gt 0) {
        Write-Host ""
        Write-Host "BUILD_FAIL（明确报错，不是错值）:" -ForegroundColor Yellow
        $buildFail | ForEach-Object { Write-Host "  $_" }
    }
    if ($valueDiff.Count -gt 0) {
        Write-Host ""
        Write-Host "VALUE_DIFF（能编译、值错）必须修:" -ForegroundColor Red
        $valueDiff | ForEach-Object { Write-Host "  $_" }
        exit 1
    }
    if ($same.Count -eq 0 -and $buildFail.Count -eq 0) {
        Write-Error "没有跑到任何用例，检查 $progs"
    }
}
finally {
    if ($temp -and (Test-Path $temp)) { Remove-Item -Recurse -Force $temp -ErrorAction SilentlyContinue }
    Pop-Location
}

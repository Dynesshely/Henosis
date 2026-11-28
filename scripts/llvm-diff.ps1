<#
.SYNOPSIS
  对比两条 LLVM 路径：旧的 AST 直译（llvm.rs）与新的 MIR 生成（ir_to_llvm.rs）。

.DESCRIPTION
  `ir_to_llvm` 还没有逐字节对齐的目标——旧实现的 IR 形状不同（命名、临时量、
  基本块标签都不一样），逐字节对比没有意义。所以这个脚本对比的是**能对比的东西**：

  1. 两条路径是否都能生成（能 / 不能 + 原因）；
  2. 生成的可执行文件**运行输出是否一致**（这是唯一有语义意义的判据）。

  两条腿的选法：**新路径 = `HENOSIS_LLVM_VIA_IR=1`，旧路径 = 不设开关（默认）**。
  自 2026-11-28 起默认是旧直译——新路径在 `native_parity` 上只有 14/33，
  占着默认位会让主分支常驻 19 个红（名单见 `docs/long-term-plan.md` L1）。

  输出逐用例的表格，末尾给出统计。

.PARAMETER Files
  要对比的 .henosis 文件；省略时用 examples/runnable 的全部用例。

.EXAMPLE
  pwsh -NoProfile -File ./scripts/llvm-diff.ps1
  pwsh -NoProfile -File ./scripts/llvm-diff.ps1 -Files 02-fib.henosis,03-sum.henosis
#>
param(
    [string[]]$Files = @()
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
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
    $temp = Join-Path $root 'target/llvm-diff'
    New-Item -ItemType Directory -Force -Path $temp | Out-Null
    $rows = @()
    foreach ($name in $Files) {
        $source = Join-Path $root ("examples/runnable/" + $name)
        if (-not (Test-Path $source)) { continue }
        # 新路径是**显式 opt-in**：MIR → LLVM，必须打开 HENOSIS_LLVM_VIA_IR，
        # 否则默认走旧直译、两次构建其实是同一条路（对比会假绿——9f69795/bff7fb1
        # 那轮「以为切了其实没切」正是这么暴露出来的）。
        $env:HENOSIS_LLVM_VIA_IR = '1'
        $newBuild = (& $exe build $source "--emit-llvm=$temp/new.ll" "--out=$temp/new.exe" 2>&1 | Out-String).Trim()
        Remove-Item Env:HENOSIS_LLVM_VIA_IR -ErrorAction SilentlyContinue
        # 旧路径：AST → LLVM，是当前默认，不设任何开关。
        $oldBuild = (& $exe build $source "--emit-llvm=$temp/old.ll" "--out=$temp/old.exe" 2>&1 | Out-String).Trim()
        $newOk = $newBuild -like '已生成*'
        $oldOk = $oldBuild -like '已生成*'
        if (-not $newOk) {
            $rows += [pscustomobject]@{ Name = $name; IR = '生成失败'; C = $(if ($oldOk) { 'OK' } else { '失败' }); Same = '-' }
            continue
        }
        if (-not $oldOk) {
            $rows += [pscustomobject]@{ Name = $name; IR = 'OK'; C = '生成失败'; Same = '-' }
            continue
        }
        # **stdout 与 stderr 分开读。**
        #
        # 合并（`2>&1`）后两者共用一个管道，交错顺序取决于各自的缓冲与 flush 时机。
        # 实测：`20-log.henosis` 同时写两条流，同一个可执行文件**自己和自己比**，
        # 10 轮里有 4 轮判「不同」——那是竞态，不是缺陷。
        # 分开重定向到文件后，两条路径逐字节相同（3/3）。
        $newErrFile = Join-Path $temp 'new.err'
        $newOutFile = Join-Path $temp 'new.out'
        & "$temp/new.exe" 1> $newOutFile 2> $newErrFile
        $newOut = [System.IO.File]::ReadAllText($newOutFile) + "`n---stderr---`n" +
            [System.IO.File]::ReadAllText($newErrFile)
        $oldErrFile = Join-Path $temp 'old.err'
        $oldOutFile = Join-Path $temp 'old.out'
        & "$temp/old.exe" 1> $oldOutFile 2> $oldErrFile
        $oldOut = [System.IO.File]::ReadAllText($oldOutFile) + "`n---stderr---`n" +
            [System.IO.File]::ReadAllText($oldErrFile)
        $rows += [pscustomobject]@{
            Name = $name
            IR   = 'OK'
            C    = 'OK'
            Same = $(if ($newOut -eq $oldOut) { '相同' } else { '不同' })
        }
    }
    $rows | Format-Table -AutoSize | Out-String | Write-Host
    $generated = ($rows | Where-Object { $_.IR -eq 'OK' }).Count
    $same = ($rows | Where-Object { $_.Same -eq '相同' }).Count
    $different = ($rows | Where-Object { $_.Same -eq '不同' }).Count
    Write-Host ("新路径能生成 {0} / {1}；输出相同 {2}，不同 {3}" -f $generated, $rows.Count, $same, $different)
    if ($different -gt 0) { exit 1 }
    exit 0
}
finally {
    Pop-Location
}
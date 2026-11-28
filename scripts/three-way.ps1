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

.PARAMETER ViaIr
  两条原生腿强制走新的 MIR 路径（`HENOSIS_LLVM_VIA_IR=1` + `HENOSIS_C_VIA_IR=1`）。
  默认**不设**这两个开关，也就是走旧直译——新路径在 `native_parity` 上只有 14/33，
  不能占着默认位（名单见 `docs/long-term-plan.md` L1）。想量新路径就加这个开关。

.EXAMPLE
  pwsh -NoProfile -File ./scripts/three-way.ps1
  pwsh -NoProfile -File ./scripts/three-way.ps1 -Files 20-log.henosis
  pwsh -NoProfile -File ./scripts/three-way.ps1 -ViaIr   # 量新 MIR 路径还差多少
#>
param(
    [string[]]$Files = @(),
    [int]$Opt = 0,
    [switch]$ViaIr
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
    $temp = Join-Path $root 'target/three-way'
    New-Item -ItemType Directory -Force -Path $temp | Out-Null

    # -ViaIr：两条原生腿都换成新的 MIR 路径（显式 opt-in；默认是旧直译）。
    if ($ViaIr) {
        $env:HENOSIS_LLVM_VIA_IR = '1'
        $env:HENOSIS_C_VIA_IR = '1'
    }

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
    foreach ($name in $Files) {
        $source = Join-Path $root ("examples/runnable/" + $name)
        if (-not (Test-Path $source)) { continue }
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
    $rows | Group-Object Verdict | Sort-Object Name | ForEach-Object {
        "{0,-18} {1,3}" -f $_.Name, $_.Count | Write-Host
    }
    Write-Host ''
    $bad = $rows | Where-Object { $_.Verdict -ne '三路一致' }
    if ($bad) {
        Write-Host '需要看的用例：'
        $bad | ForEach-Object { Write-Host ("  {0,-26} {1}" -f $_.Name, $_.Verdict) }
        exit 1
    }
    exit 0
}
finally {
    if ($ViaIr) {
        Remove-Item Env:HENOSIS_LLVM_VIA_IR -ErrorAction SilentlyContinue
        Remove-Item Env:HENOSIS_C_VIA_IR -ErrorAction SilentlyContinue
    }
    Pop-Location
}

# 后端耗时对照（见 0025）。
#
# 用法：pwsh -NoProfile -File .\scripts\bench.ps1 [-Runs 3] [-Suite light|heavy|all]
param(
    [int]$Runs = 3,
    [ValidateSet('light', 'heavy', 'all')][string]$Suite = 'all'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
# 解释器要用 release 版：debug 版是未优化的 Rust，拿它和 -O2 的 C 比不公平。
$exe = Join-Path $root 'target\release\henosis.exe'
if (-not (Test-Path $exe)) {
    $exe = Join-Path $root 'target\debug\henosis.exe'
    Write-Host '（未找到 release 版解释器，退回 debug 版；解释器数字会偏高）'
    Write-Host ''
}
Write-Host ('解释器：' + $exe)
Write-Host ''
$benchDir = Join-Path $root 'examples\bench'
$outDir = Join-Path $root 'target\bench'
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
$env:HENOSIS_STEP_LIMIT = '2000000000'

$suites = @()
if ($Suite -eq 'all' -or $Suite -eq 'light') { $suites += 'light' }
if ($Suite -eq 'all' -or $Suite -eq 'heavy') { $suites += 'heavy' }

function Measure-Run([scriptblock]$Block) {
    $best = [double]::MaxValue
    for ($i = 0; $i -lt $Runs; $i++) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        & $Block | Out-Null
        $sw.Stop()
        if ($sw.Elapsed.TotalMilliseconds -lt $best) { $best = $sw.Elapsed.TotalMilliseconds }
    }
    return $best
}

foreach ($name in $suites) {
    # heavy 档只比原生后端：解释器在同样负载上要跑几十分钟
    $withInterpreter = ($name -eq 'light')
    $keys = @('C -O0', 'C -O2', 'LLVM -O0', 'LLVM -O2')
    if ($withInterpreter) { $keys = @('解释器') + $keys }

    $rows = @()
    $baseline = @{}
    foreach ($file in Get-ChildItem (Join-Path $benchDir $name) -Filter *.henosis -Force | Sort-Object Name) {
        $stem = $file.BaseName
        $path = $file.FullName
        $row = [ordered]@{ 用例 = $stem }
        if ($withInterpreter) { $row['解释器'] = Measure-Run { & $exe run $path } }
        foreach ($level in @(0, 2)) {
            $cPath = Join-Path $outDir "$name-$stem-c-o$level.exe"
            & $exe build $path --opt $level --out $cPath 2>&1 | Out-Null
            if (Test-Path $cPath) { $row["C -O$level"] = Measure-Run { & $cPath } } else { $row["C -O$level"] = $null }
        }
        foreach ($level in @(0, 2)) {
            $llPath = Join-Path $outDir "$name-$stem-ll-o$level.ll"
            $llExe = Join-Path $outDir "$name-$stem-ll-o$level.exe"
            & $exe build $path --emit-llvm $llPath --opt $level --out $llExe 2>&1 | Out-Null
            if (Test-Path $llExe) { $row["LLVM -O$level"] = Measure-Run { & $llExe } } else { $row["LLVM -O$level"] = $null }
        }
        $rows += [pscustomobject]$row
    }

    Write-Host "## $name"
    Write-Host ''
    Write-Host ('| 用例 | ' + (($keys | ForEach-Object { $_ }) -join ' | ') + ' |')
    Write-Host ('|---|' + (($keys | ForEach-Object { '---' }) -join '|') + '|')
    foreach ($row in $rows) {
        $cells = @($row.PSObject.Properties['用例'].Value)
        foreach ($key in $keys) {
            $v = $row.PSObject.Properties[$key].Value
            if ($null -eq $v) { $cells += '—' }
            elseif ($key -eq '解释器') { $cells += ('{0:N0} ms' -f $v) }
            else { $cells += ('{0:N2} ms' -f $v) }
        }
        Write-Host ('| ' + ($cells -join ' | ') + ' |')
    }
    Write-Host ''
    Write-Host '（原始耗时，含进程启动；00-noop 那行就是启动开销本身）'
    Write-Host ''
}
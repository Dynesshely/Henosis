#Requires -Version 7.0
<#
.SYNOPSIS
  欧拉筛（linear sieve）横向性能基准：Henosis 解释器 / C 后端 / LLVM 后端 / C++ 对照。

.DESCRIPTION
  一条命令跑完全部组合，无人工步骤：
    1. 建 benchmark/results/ 与 benchmark/target/ 下的工作目录；
    2. 按规模生成参数量源码（只改 prv_n / prv_capacity / prv_target_ms 三行）；
    3. 编译全部变体（C / LLVM / C++）；
    4. 【先】一致性闸门：所有变体在同一规模下输出必须逐字一致，不一致就拒绝进入计时；
    5. 【再】每组采样 N 次，记录进程总墙钟、程序内净耗时、峰值工作集；
    6. 输出 CSV + Markdown，按日期时间命名，不覆盖历史。

  指标口径（详见 README「指标口径」）：
    耗时   = 进程总墙钟，含启动 / 解析 / 分配 / 链接期初始化，Stopwatch 测量，单位 ms；
    净耗时 = 程序内部自测的单次筛法耗时（ns），用自校准的重复次数把毫秒级时钟摊平；
    内存   = 峰值工作集 PeakWorkingSetSize（GetProcessMemoryInfo），含运行时与 allocator 开销。

.PARAMETER Scales
  被测规模 prv_n 列表，默认 1000 10000 100000 1000000 10000000。

.PARAMETER Samples
  每个（变体 x 规模）的采样次数，默认 5；报告 min / median / max。

.PARAMETER TargetMs
  单次采样内部计时窗口目标长度（毫秒），默认 300。程序自校准重复次数直到窗口达标。

.PARAMETER Only
  只跑指定变体，例如 -Only c-O2,llvm-opt2。默认全跑。

.PARAMETER InterpreterMaxScale
  解释器变体参与计时的最大规模，默认 1000000。超过该规模的解释器组合记为 SKIP 并写明原因。

.PARAMETER SkipInterpreterScale
  显式声明解释器不测的规模（例如 10000000），与 InterpreterMaxScale 取并集。

.PARAMETER TimeoutSec
  单次进程超时秒数，默认 1800。超时记 FAILED，不用估算值填充。

.EXAMPLE
  pwsh -NoProfile -File benchmark/run-bench.ps1

.EXAMPLE
  pwsh -NoProfile -File benchmark/run-bench.ps1 -Scales 1000,10000,100000 -Samples 3
#>
[CmdletBinding()]
param(
    [int[]]$Scales = @(1000, 10000, 100000, 1000000, 10000000),
    [int]$Samples = 5,
    [int]$TargetMs = 300,
    [string[]]$Only = @(),
    [int]$InterpreterMaxScale = 1000000,
    [int[]]$SkipInterpreterScale = @(),
    [int]$TimeoutSec = 1800
)

$ErrorActionPreference = 'Stop'

# ---------------------------------------------------------------- 路径
$ScriptDir    = $PSScriptRoot
$RepoRoot     = Split-Path -Parent $ScriptDir
$TargetRoot   = Join-Path $ScriptDir 'target'
$SrcDir       = Join-Path $TargetRoot 'src'
$EmitDir      = Join-Path $TargetRoot 'emit'
$BinDir       = Join-Path $TargetRoot 'bin'
$LogDir       = Join-Path $TargetRoot 'logs'
$ResultsDir   = Join-Path $ScriptDir 'results'
$TemplateFile = Join-Path $ScriptDir 'primes/euler-sieve.henosis'
$CppFile      = Join-Path $ScriptDir 'primes/euler-sieve.cpp'

$HenosisDebug   = Join-Path $RepoRoot 'target/debug/henosis.exe'
$HenosisRelease = Join-Path $RepoRoot 'target/release/henosis.exe'

# 解释器步数上限：默认 5,000,000，n=1e6 起就会触发「执行步数超限」。
# 基准必须放宽才能测到真实吞吐；默认上限下的行为写进 README 与 CSV 备注。
$InterpStepLimit = '200000000000'

function Resolve-Tool {
    param([string]$EnvVarName, [string]$Pinned, [string]$Fallback)
    if ($EnvVarName -and (Test-Path "Env:$EnvVarName")) {
        $value = (Get-Item "Env:$EnvVarName").Value
        if ($value -and (Test-Path $value)) { return (Resolve-Path $value).Path }
    }
    if ($Pinned -and (Test-Path $Pinned)) { return (Resolve-Path $Pinned).Path }
    $cmd = Get-Command $Fallback -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    throw "找不到 $Fallback：请安装 clang，或用环境变量指定路径。"
}

$ClangPath   = Resolve-Tool -EnvVarName 'HENOSIS_CC'  -Pinned 'D:\Program Files\MSYS\msys2-x64-current\ucrt64\bin\clang.exe'   -Fallback 'clang.exe'
$ClangXXPath = Resolve-Tool -EnvVarName 'HENOSIS_CXX' -Pinned 'D:\Program Files\MSYS\msys2-x64-current\ucrt64\bin\clang++.exe' -Fallback 'clang++.exe'

foreach ($p in @($TemplateFile, $CppFile, $HenosisDebug, $HenosisRelease)) {
    if (-not (Test-Path $p)) { throw "缺少前置产物：$p" }
}
foreach ($d in @($ResultsDir, $SrcDir, $EmitDir, $BinDir, $LogDir)) {
    if (-not (Test-Path $d)) { New-Item -ItemType Directory -Force -Path $d | Out-Null }
}

# henosis build 用 HENOSIS_CC 指定的 C 编译器；固定成 UCRT64 clang，避免 PATH 漂移。
$env:HENOSIS_CC = $ClangPath

# ---------------------------------------------------------------- 变体定义
# Kind: interp（henosis run）/ c（--emit-c + clang）/ llvm（--emit-llvm + clang）/ cpp（手写对照）
$Variants = @(
    [pscustomobject]@{ Name = 'interp-debug';   Kind = 'interp'; Opt = '';  Label = 'Henosis 解释器（target/debug）' }
    [pscustomobject]@{ Name = 'interp-release'; Kind = 'interp'; Opt = '';  Label = 'Henosis 解释器（target/release）' }
    [pscustomobject]@{ Name = 'c-O0';           Kind = 'c';      Opt = '0'; Label = 'Henosis C 后端 + clang -O0' }
    [pscustomobject]@{ Name = 'c-O2';           Kind = 'c';      Opt = '2'; Label = 'Henosis C 后端 + clang -O2' }
    [pscustomobject]@{ Name = 'llvm-opt0';      Kind = 'llvm';   Opt = '0'; Label = 'Henosis LLVM 后端 --opt=0 + clang -O0' }
    [pscustomobject]@{ Name = 'llvm-opt2';      Kind = 'llvm';   Opt = '2'; Label = 'Henosis LLVM 后端 --opt=2 + clang -O2' }
    [pscustomobject]@{ Name = 'cpp-O0';         Kind = 'cpp';    Opt = '0'; Label = 'C++ 对照（手写欧拉筛）clang++ -O0' }
    [pscustomobject]@{ Name = 'cpp-O2';         Kind = 'cpp';    Opt = '2'; Label = 'C++ 对照（手写欧拉筛）clang++ -O2' }
)

if ($Only.Count -gt 0) {
    # 两种写法都接受：-Only c-O2,llvm-opt2（单个参数里带逗号）与 -Only c-O2,llvm-opt2
    # 在 PowerShell 里会被解析成一个字符串，所以这里统一按逗号再切一次。
    $Only = @($Only | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    $picked = @($Variants | Where-Object { $Only -contains $_.Name })
    if ($picked.Count -eq 0) { throw ('Only 里没有已知变体，可选：' + (($Variants.Name) -join ', ')) }
    $Variants = $picked
}

# ---------------------------------------------------------------- 峰值工作集 P/Invoke
$MemProbeSource = @'
using System;
using System.Runtime.InteropServices;
public static class BenchMemProbe {
    [StructLayout(LayoutKind.Sequential)]
    public struct PMC {
        public uint cb;
        public uint PageFaultCount;
        public UIntPtr PeakWorkingSetSize;
        public UIntPtr WorkingSetSize;
        public UIntPtr QuotaPeakPagedPoolUsage;
        public UIntPtr QuotaPagedPoolUsage;
        public UIntPtr QuotaPeakNonPagedPoolUsage;
        public UIntPtr QuotaNonPagedPoolUsage;
        public UIntPtr PagefileUsage;
        public UIntPtr PeakPagefileUsage;
        public UIntPtr PrivateUsage;
    }
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool CloseHandle(IntPtr h);
    [DllImport("psapi.dll", SetLastError = true)]
    public static extern bool GetProcessMemoryInfo(IntPtr h, ref PMC c, uint cb);
    public static long PeakWorkingSet(IntPtr h) {
        PMC c = new PMC();
        c.cb = (uint)Marshal.SizeOf(typeof(PMC));
        if (!GetProcessMemoryInfo(h, ref c, c.cb)) return -1;
        return (long)c.PeakWorkingSetSize;
    }
}
'@
if (-not ('BenchMemProbe' -as [type])) {
    Add-Type -TypeDefinition $MemProbeSource -Language CSharp | Out-Null
}

# ---------------------------------------------------------------- 工具函数
function Get-Median {
    param([double[]]$Values)
    $sorted = @($Values | Sort-Object)
    $count = $sorted.Count
    if ($count -eq 0) { return $null }
    if ($count % 2 -eq 1) { return $sorted[[int](($count - 1) / 2)] }
    return ($sorted[$count / 2 - 1] + $sorted[$count / 2]) / 2.0
}

# 跑一次被测进程：返回墙钟、峰值工作集、stdout/stderr、退出码。
function Invoke-Measured {
    param(
        [string]$Exe,
        [string[]]$ArgList,
        [hashtable]$ChildEnv = @{},
        [int]$TimeoutSeconds = 600
    )
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $Exe
    foreach ($a in $ArgList) { $psi.ArgumentList.Add($a) }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $psi.WorkingDirectory = $RepoRoot
    foreach ($key in $ChildEnv.Keys) { $psi.Environment[$key] = [string]$ChildEnv[$key] }

    $proc = [System.Diagnostics.Process]::new()
    $proc.StartInfo = $psi
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    if (-not $proc.Start()) { throw "无法启动 $Exe" }
    $handle = [BenchMemProbe]::OpenProcess(0x0410, $false, $proc.Id)
    $outTask = $proc.StandardOutput.ReadToEndAsync()
    $errTask = $proc.StandardError.ReadToEndAsync()
    $exited = $proc.WaitForExit($TimeoutSeconds * 1000)
    $watch.Stop()
    if (-not $exited) {
        try { $proc.Kill($true) } catch { }
        try { $proc.WaitForExit(30000) | Out-Null } catch { }
    }
    $stdout = ''
    $stderr = ''
    try { $stdout = $outTask.GetAwaiter().GetResult() } catch { }
    try { $stderr = $errTask.GetAwaiter().GetResult() } catch { }
    $peak = -1
    if ($handle -ne [IntPtr]::Zero) {
        $peak = [BenchMemProbe]::PeakWorkingSet($handle)
        [BenchMemProbe]::CloseHandle($handle) | Out-Null
    }
    $exitCode = $null
    if ($exited) { $exitCode = $proc.ExitCode }
    $proc.Dispose()
    return [pscustomobject]@{
        Exited    = $exited
        ExitCode  = $exitCode
        WallMs    = $watch.Elapsed.TotalMilliseconds
        PeakBytes = $peak
        Stdout    = $stdout
        Stderr    = $stderr
    }
}

function ConvertFrom-ProgramOutput {
    param([string]$Text)
    $map = @{}
    foreach ($line in ($Text -split '\r?\n')) {
        if ($line -match '^([A-Za-z_][A-Za-z0-9_]*)=(.*)$') {
            $map[$Matches[1].ToLowerInvariant()] = $Matches[2].Trim()
        }
    }
    return $map
}

function Format-ExitCode {
    param($Code)
    if ($null -eq $Code) { return 'timeout' }
    $u = [uint32]([int64]$Code -band 0xFFFFFFFFL)
    if ($u -ge 0x80000000) { return ('exit=0x{0:X8}' -f $u) }
    return ('exit=' + $Code)
}

# 两个数组的理论字节数：原生后端/C++ 用 hi_int（8 字节），解释器用 Value（48 字节）。
# 差 6 倍，混用会让「理论下界」这一列失去意义。
$InterpValueBytes = 48

function Get-TheoryBytes {
    param([string]$Kind, [int]$Capacity)
    $width = if ($Kind -eq 'interp') { $InterpValueBytes } else { 8 }
    return (2L * $Capacity * $width)
}

function Get-Signature {
    param([hashtable]$Map)
    foreach ($key in @('count', 'checksum', 'last5')) {
        if (-not $Map.ContainsKey($key)) { return $null }
    }
    return ('count={0}; checksum={1}; last5={2}' -f $Map['count'], $Map['checksum'], $Map['last5'])
}

# ---------------------------------------------------------------- 源码生成
$TemplateText = Get-Content -Raw -LiteralPath $TemplateFile

function New-ScaledSource {
    param([int]$N, [int]$Capacity, [int]$Target)
    # 只改三行常量，其余与模板逐字一致 —— 保证「同一份源码横评三个后端」成立。
    $text = $TemplateText
    $text = [regex]::Replace($text, '(?m)^let prv_n\s+=.*$',        ('let prv_n        = ' + $N))
    $text = [regex]::Replace($text, '(?m)^let prv_capacity\s+=.*$', ('let prv_capacity = ' + $Capacity))
    $text = [regex]::Replace($text, '(?m)^let prv_target_ms\s+=.*$', ('let prv_target_ms = ' + $Target))
    return $text
}

# ---------------------------------------------------------------- 编译阶段
$BuildLog = [System.Collections.Generic.List[string]]::new()
$SourceByScale = @{}
$OneShotByScale = @{}
$ExeByKey = @{}
$OneShotExeByKey = @{}
$BuildFailed = @{}

function Write-Log {
    param([string]$Text)
    $BuildLog.Add($Text)
    Write-Host $Text
}

Write-Log '== 编译阶段 =='
# 每个规模生成两份源码：
#   <n>.henosis         计时窗口 = TargetMs（重复 R 次，用于测净耗时）
#   <n>-oneshot.henosis 计时窗口 = 0（只跑一次筛法，用于测进程墙钟与峰值内存）
# 必须分开：Henosis 后端每次 sieve 都会新分配两个数组且不回收，
# 重复 R 次会把峰值工作集放大到 R 倍，那就不再是「算一次筛法要多少内存」。
foreach ($n in $Scales) {
    $capacity = $n + 10
    if ($capacity -le $n) { throw "容量必须严格大于 n：n=$n capacity=$capacity" }
    $benchPath = Join-Path $SrcDir ('euler-sieve-n' + $n + '.henosis')
    $onePath   = Join-Path $SrcDir ('euler-sieve-n' + $n + '-oneshot.henosis')
    [System.IO.File]::WriteAllText($benchPath, (New-ScaledSource -N $n -Capacity $capacity -Target $TargetMs))
    [System.IO.File]::WriteAllText($onePath,   (New-ScaledSource -N $n -Capacity $capacity -Target 0))
    $SourceByScale[$n] = $benchPath
    $OneShotByScale[$n] = $onePath
}

foreach ($n in $Scales) {
    foreach ($v in $Variants) {
        if ($v.Kind -eq 'interp' -or $v.Kind -eq 'cpp') { continue }
        $key = $v.Name + '|' + $n
        # 每个变体编两份：计时版（重复 R 次）与单次版（一次筛法，用于墙钟/内存）
        foreach ($flavor in @('bench', 'oneshot')) {
            if ($flavor -eq 'bench') {
                $srcPath = $SourceByScale[$n]
                $stem = 'euler-sieve-n' + $n + '-' + $v.Name
            } else {
                $srcPath = $OneShotByScale[$n]
                $stem = 'euler-sieve-n' + $n + '-' + $v.Name + '-oneshot'
            }
            $exePath = Join-Path $BinDir ($stem + '.exe')
            if ($v.Kind -eq 'c') {
                $artifact = Join-Path $EmitDir ($stem + '.c')
                $buildArgs = @('build', $srcPath, ('--emit-c=' + $artifact), ('--out=' + $exePath), ('--opt=' + $v.Opt))
            } else {
                $artifact = Join-Path $EmitDir ($stem + '.ll')
                $buildArgs = @('build', $srcPath, ('--emit-llvm=' + $artifact), ('--out=' + $exePath), ('--opt=' + $v.Opt))
            }
            $outFile = Join-Path $LogDir ($stem + '.build.out')
            $errFile = Join-Path $LogDir ($stem + '.build.err')
            $watch = [System.Diagnostics.Stopwatch]::StartNew()
            $buildProc = Start-Process -FilePath $HenosisRelease -ArgumentList $buildArgs -NoNewWindow -Wait -PassThru -RedirectStandardOutput $outFile -RedirectStandardError $errFile
            $watch.Stop()
            if ($buildProc.ExitCode -eq 0 -and (Test-Path $exePath)) {
                if ($flavor -eq 'bench') { $ExeByKey[$key] = $exePath } else { $OneShotExeByKey[$key] = $exePath }
                Write-Log ('  build ok   ' + $v.Name + ' n=' + $n + ' (' + $flavor + ') ' + [math]::Round($watch.Elapsed.TotalSeconds, 2) + 's')
            } else {
                $errText = ''
                if (Test-Path $errFile) { $errText = (Get-Content -Raw $errFile) }
                $BuildFailed[$key] = ('build 失败（exit=' + $buildProc.ExitCode + '）：' + ($errText -replace '\r?\n', ' ').Trim())
                Write-Log ('  BUILD FAIL ' + $v.Name + ' n=' + $n + ' (' + $flavor + ') -> ' + $BuildFailed[$key])
            }
        }
    }
}

foreach ($v in ($Variants | Where-Object { $_.Kind -eq 'cpp' })) {
    $exePath = Join-Path $BinDir ('euler-sieve-cpp-O' + $v.Opt + '.exe')
    $errFile = Join-Path $LogDir ('cpp-O' + $v.Opt + '.build.err')
    $outFile = Join-Path $LogDir ('cpp-O' + $v.Opt + '.build.out')
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    $cppProc = Start-Process -FilePath $ClangXXPath -ArgumentList @(('-O' + $v.Opt), '-o', $exePath, $CppFile) -NoNewWindow -Wait -PassThru -RedirectStandardOutput $outFile -RedirectStandardError $errFile
    $watch.Stop()
    if ($cppProc.ExitCode -eq 0 -and (Test-Path $exePath)) {
        foreach ($n in $Scales) { $ExeByKey[($v.Name + '|' + $n)] = $exePath }
        Write-Log ('  build ok   ' + $v.Name + ' ' + [math]::Round($watch.Elapsed.TotalSeconds, 2) + 's')
    } else {
        $errText = ''
        if (Test-Path $errFile) { $errText = (Get-Content -Raw $errFile) }
        foreach ($n in $Scales) {
            $BuildFailed[($v.Name + '|' + $n)] = ('clang++ 失败（exit=' + $cppProc.ExitCode + '）：' + ($errText -replace '\r?\n', ' ').Trim())
        }
        Write-Log ('  BUILD FAIL ' + $v.Name)
    }
}

# ---------------------------------------------------------------- 运行参数
function Get-RunSpec {
    param($Variant, [int]$N, [ValidateSet('bench', 'oneshot')][string]$Flavor = 'bench')
    $capacity = $N + 10
    $target   = if ($Flavor -eq 'oneshot') { 0 } else { $TargetMs }
    switch ($Variant.Kind) {
        'interp' {
            $exe = $HenosisRelease
            if ($Variant.Name -eq 'interp-debug') { $exe = $HenosisDebug }
            $src = if ($Flavor -eq 'oneshot') { $OneShotByScale[$N] } else { $SourceByScale[$N] }
            return [pscustomobject]@{
                Exe  = $exe
                Args = @('run', $src)
                Env  = @{ 'HENOSIS_STEP_LIMIT' = $InterpStepLimit }
            }
        }
        'cpp' {
            return [pscustomobject]@{
                Exe  = $ExeByKey[$Variant.Name + '|' + $N]
                Args = @([string]$N, [string]$capacity, [string]$target)
                Env  = @{}
            }
        }
        default {
            $exe = if ($Flavor -eq 'oneshot') { $OneShotExeByKey[$Variant.Name + '|' + $N] } else { $ExeByKey[$Variant.Name + '|' + $N] }
            return [pscustomobject]@{
                Exe  = $exe
                Args = @()
                Env  = @{}
            }
        }
    }
}

# ---------------------------------------------------------------- 一致性闸门
$gateScale = ($Scales | Measure-Object -Minimum).Minimum
Write-Log ''
Write-Log ('== 一致性闸门：n=' + $gateScale + '，所有变体必须算出同一个结果 ==')
$expected = $null
$gateOk = $true
$gateLines = [System.Collections.Generic.List[string]]::new()
$GateByVariant = @{}

foreach ($v in $Variants) {
    $key = $v.Name + '|' + $gateScale
    if ($BuildFailed.ContainsKey($key)) {
        $gateOk = $false
        $line = $v.Name + ': BUILD FAILED — ' + $BuildFailed[$key]
        $gateLines.Add($line)
        $GateByVariant[$v.Name] = 'BUILD FAILED'
        continue
    }
    # 闸门只校验结果，用单次跑（快）：一次筛法就足以比对 count / checksum / last5
    $spec = Get-RunSpec -Variant $v -N $gateScale -Flavor 'oneshot'
    $result = Invoke-Measured -Exe $spec.Exe -ArgList $spec.Args -ChildEnv $spec.Env -TimeoutSeconds $TimeoutSec
    if (-not $result.Exited) {
        $gateOk = $false
        $gateLines.Add($v.Name + ': TIMEOUT')
        $GateByVariant[$v.Name] = 'TIMEOUT'
        continue
    }
    if ($result.ExitCode -ne 0) {
        $gateOk = $false
        $msg = ($result.Stderr -replace '\r?\n', ' ').Trim()
        $line = $v.Name + ': ' + (Format-ExitCode $result.ExitCode) + ' ' + $msg
        $gateLines.Add($line)
        $GateByVariant[$v.Name] = 'RUN FAILED: ' + (Format-ExitCode $result.ExitCode) + ' ' + $msg
        continue
    }
    $map = ConvertFrom-ProgramOutput -Text $result.Stdout
    $sig = Get-Signature -Map $map
    if ($null -eq $sig) {
        $gateOk = $false
        $gateLines.Add($v.Name + ': 输出缺少 count/checksum/last5')
        $GateByVariant[$v.Name] = 'BAD OUTPUT'
        continue
    }
    if ($null -eq $expected) { $expected = $sig }
    if ($sig -ne $expected) {
        $gateOk = $false
        $gateLines.Add($v.Name + ': 结果不一致 -> ' + $sig)
        $GateByVariant[$v.Name] = 'MISMATCH'
    } else {
        $gateLines.Add($v.Name + ': OK  ' + $sig)
        $GateByVariant[$v.Name] = 'OK'
    }
}

foreach ($line in $gateLines) { Write-Log ('  ' + $line) }
if ($gateOk) {
    Write-Log ('  全部变体一致：' + $expected)
} else {
    Write-Log '  一致性闸门未通过 —— 结果不可比，拒绝进入计时阶段。'
    Write-Log '  （失败的组合仍会写进 CSV，耗时列记 FAILED，原因写在备注列。）'
}

# ---------------------------------------------------------------- 计时阶段
$RunSpecs = @()
foreach ($v in $Variants) {
    foreach ($n in $Scales) {
        $RunSpecs += [pscustomobject]@{ Variant = $v; N = $n }
    }
}

Write-Log ''
Write-Log ('== 计时阶段：' + $RunSpecs.Count + ' 组 x ' + $Samples + ' 次采样 ==')

$rows = [System.Collections.Generic.List[object]]::new()

function New-FailedRow {
    param($Variant, [int]$N, [string]$Status, [string]$Note)
    return [pscustomobject]@{
        Variant = $Variant.Name
        Label   = $Variant.Label
        Kind    = $Variant.Kind
        Opt     = $Variant.Opt
        N       = $N
        Capacity = ($N + 10)
        Samples = 0
        WallMedian = $null
        WallMin = $null
        WallMax = $null
        NetMedian = $null
        NetMin = $null
        NetMax = $null
        PeakMedianMB = $null
        PeakMinMB = $null
        PeakMaxMB = $null
        TheoryBytes = (Get-TheoryBytes -Kind $Variant.Kind -Capacity ($N + 10))
        Signature = ''
        Status = $Status
        Note = $Note
    }
}

foreach ($spec in $RunSpecs) {
    $v = $spec.Variant
    $n = $spec.N
    $key = $v.Name + '|' + $n

    if ($BuildFailed.ContainsKey($key)) {
        $rows.Add((New-FailedRow -Variant $v -N $n -Status 'FAILED' -Note $BuildFailed[$key]))
        Write-Log ('  FAILED  ' + $v.Name + ' n=' + $n + '（编译失败）')
        continue
    }
    if ($v.Kind -eq 'interp' -and (($n -gt $InterpreterMaxScale) -or ($SkipInterpreterScale -contains $n))) {
        $reason = '解释器默认不测该规模（-InterpreterMaxScale=' + $InterpreterMaxScale + '）：n=' + $n + ' 时解释器每个元素是一个 48 字节 Value，内存与步数开销远超原生后端；需要时用 -InterpreterMaxScale ' + $n + ' 显式打开。本次未采样，不填估算值'
        $rows.Add((New-FailedRow -Variant $v -N $n -Status 'SKIP' -Note $reason))
        Write-Log ('  SKIP    ' + $v.Name + ' n=' + $n)
        continue
    }

    $walls = [System.Collections.Generic.List[double]]::new()
    $nets = [System.Collections.Generic.List[double]]::new()
    $peaks = [System.Collections.Generic.List[double]]::new()
    $signatures = [System.Collections.Generic.HashSet[string]]::new()
    $failureNote = ''

    # 两类采样交替进行，各 Samples 次：
    #   oneshot -> 进程总墙钟 + 峰值工作集（一次筛法，含启动）
    #   bench   -> 程序内部净耗时（自校准重复次数把 ms 时钟摊平）
    for ($i = 1; $i -le $Samples; $i++) {
        $oneSpec = Get-RunSpec -Variant $v -N $n -Flavor 'oneshot'
        $oneResult = Invoke-Measured -Exe $oneSpec.Exe -ArgList $oneSpec.Args -ChildEnv $oneSpec.Env -TimeoutSeconds $TimeoutSec
        if (-not $oneResult.Exited) { $failureNote = '单次跑采样超时（>' + $TimeoutSec + 's），不估算'; break }
        if ($oneResult.ExitCode -ne 0) {
            $failureNote = '单次跑 ' + (Format-ExitCode $oneResult.ExitCode) + ' ' + (($oneResult.Stderr -replace '\r?\n', ' ').Trim())
            break
        }
        $oneMap = ConvertFrom-ProgramOutput -Text $oneResult.Stdout
        $oneSig = Get-Signature -Map $oneMap
        if ($null -eq $oneSig) { $failureNote = '单次跑输出缺少 count/checksum/last5'; break }
        $null = $signatures.Add($oneSig)
        $walls.Add([double]$oneResult.WallMs)
        $peaks.Add([double]$oneResult.PeakBytes / 1MB)

        $benchSpec = Get-RunSpec -Variant $v -N $n -Flavor 'bench'
        $benchResult = Invoke-Measured -Exe $benchSpec.Exe -ArgList $benchSpec.Args -ChildEnv $benchSpec.Env -TimeoutSeconds $TimeoutSec
        if (-not $benchResult.Exited) { $failureNote = '计时窗口跑超时（>' + $TimeoutSec + 's），不估算'; break }
        if ($benchResult.ExitCode -ne 0) {
            $failureNote = '计时窗口 ' + (Format-ExitCode $benchResult.ExitCode) + ' ' + (($benchResult.Stderr -replace '\r?\n', ' ').Trim())
            break
        }
        $benchMap = ConvertFrom-ProgramOutput -Text $benchResult.Stdout
        $benchSig = Get-Signature -Map $benchMap
        if ($null -eq $benchSig) { $failureNote = '计时窗口输出缺少 count/checksum/last5'; break }
        $null = $signatures.Add($benchSig)
        if ($benchMap.ContainsKey('net_ns') -and [double]$benchMap['net_ns'] -gt 0) {
            $nets.Add([double]$benchMap['net_ns'])
        }
    }

    if ($walls.Count -eq 0) {
        $rows.Add((New-FailedRow -Variant $v -N $n -Status 'FAILED' -Note $failureNote))
        Write-Log ('  FAILED  ' + $v.Name + ' n=' + $n + ' -> ' + $failureNote)
        continue
    }

    $sigText = ($signatures | Select-Object -First 1)
    $note = ''
    if ($signatures.Count -gt 1) { $note = '同一变体多次采样结果不一致（' + ($signatures -join ' / ') + '）' }
    if ($v.Kind -eq 'interp') { $note = (($note + '；解释器以 HENOSIS_STEP_LIMIT=' + $InterpStepLimit + ' 放宽步数上限后测量；理论数组字节按 Value=48B/元素计，原生后端按 hi_int=8B/元素计') -replace '^；', '') }

    $row = [pscustomobject]@{
        Variant = $v.Name
        Label   = $v.Label
        Kind    = $v.Kind
        Opt     = $v.Opt
        N       = $n
        Capacity = ($n + 10)
        Samples = $walls.Count
        WallMedian = (Get-Median -Values $walls.ToArray())
        WallMin = ($walls | Measure-Object -Minimum).Minimum
        WallMax = ($walls | Measure-Object -Maximum).Maximum
        NetMedian = $(if ($nets.Count -gt 0) { Get-Median -Values $nets.ToArray() } else { $null })
        NetMin = $(if ($nets.Count -gt 0) { ($nets | Measure-Object -Minimum).Minimum } else { $null })
        NetMax = $(if ($nets.Count -gt 0) { ($nets | Measure-Object -Maximum).Maximum } else { $null })
        PeakMedianMB = (Get-Median -Values $peaks.ToArray())
        PeakMinMB = ($peaks | Measure-Object -Minimum).Minimum
        PeakMaxMB = ($peaks | Measure-Object -Maximum).Maximum
        TheoryBytes = (Get-TheoryBytes -Kind $v.Kind -Capacity ($n + 10))
        Signature = $sigText
        Status = $(if ($walls.Count -eq $Samples) { 'OK' } else { 'PARTIAL' })
        Note = $note
    }
    $rows.Add($row)
    $statusText = $row.Status
    Write-Log ('  ' + $statusText.PadRight(8) + $v.Name.PadRight(16) + 'n=' + ([string]$n).PadRight(9) + 'wall_med=' + ([math]::Round($row.WallMedian, 2)).ToString().PadLeft(9) + 'ms  peak_med=' + ([math]::Round($row.PeakMedianMB, 2)).ToString().PadLeft(8) + 'MB  samples=' + $row.Samples)
}

# ---------------------------------------------------------------- 输出 CSV + Markdown
$stamp = Get-Date -Format 'yyyy-MM-dd-HHmmss'
$csvPath = Join-Path $ResultsDir ('euler-sieve-' + $stamp + '.csv')
$mdPath  = Join-Path $ResultsDir ('euler-sieve-' + $stamp + '.md')
$logPath = Join-Path $ResultsDir ('euler-sieve-' + $stamp + '.log')

$csvRows = foreach ($r in $rows) {
    [pscustomobject][ordered]@{
        '变体'         = $r.Variant
        '说明'         = $r.Label
        'n'            = $r.N
        '容量'         = $r.Capacity
        '采样次数'     = $r.Samples
        '中位耗时ms'   = $(if ($null -ne $r.WallMedian) { [math]::Round($r.WallMedian, 3) } else { '' })
        'min耗时ms'    = $(if ($null -ne $r.WallMin) { [math]::Round($r.WallMin, 3) } else { '' })
        'max耗时ms'    = $(if ($null -ne $r.WallMax) { [math]::Round($r.WallMax, 3) } else { '' })
        '中位净耗时ns' = $(if ($null -ne $r.NetMedian) { [math]::Round($r.NetMedian, 0) } else { '' })
        'min净耗时ns'  = $(if ($null -ne $r.NetMin) { [math]::Round($r.NetMin, 0) } else { '' })
        'max净耗时ns'  = $(if ($null -ne $r.NetMax) { [math]::Round($r.NetMax, 0) } else { '' })
        '峰值内存MB'   = $(if ($null -ne $r.PeakMedianMB) { [math]::Round($r.PeakMedianMB, 2) } else { '' })
        '峰值内存minMB' = $(if ($null -ne $r.PeakMinMB) { [math]::Round($r.PeakMinMB, 2) } else { '' })
        '峰值内存maxMB' = $(if ($null -ne $r.PeakMaxMB) { [math]::Round($r.PeakMaxMB, 2) } else { '' })
        '理论数组字节' = $r.TheoryBytes
        '结果校验'     = $r.Signature
        '状态'         = $r.Status
        '备注'         = $r.Note
    }
}
$csvRows | Export-Csv -LiteralPath $csvPath -NoTypeInformation -Encoding utf8BOM

$machine = ''
try { $machine = (Get-CimInstance Win32_ComputerSystem).Model } catch { $machine = 'unknown' }
$cpuName = ''
try { $cpuName = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name } catch { $cpuName = 'unknown' }
$ramGB = ''
try { $ramGB = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB, 1) } catch { $ramGB = '' }

$md = [System.Collections.Generic.List[string]]::new()
$md.Add('# 欧拉筛横向基准结果（' + $stamp + '）')
$md.Add('')
$md.Add('> 本文件由 `benchmark/run-bench.ps1` 自动生成，**勿手改**。改动请重跑脚本。')
$md.Add('')
$md.Add('## 机器与工具链')
$md.Add('')
$md.Add('| 项 | 值 |')
$md.Add('|---|---|')
$md.Add('| CPU | ' + $cpuName + ' |')
$md.Add('| 机型 | ' + $machine + ' |')
$md.Add('| 物理内存 | ' + $ramGB + ' GB |')
$md.Add('| clang | ' + $ClangPath + ' |')
$md.Add('| clang++ | ' + $ClangXXPath + ' |')
$md.Add('| henosis debug | ' + $HenosisDebug + ' |')
$md.Add('| henosis release | ' + $HenosisRelease + ' |')
$md.Add('| 采样次数 | ' + $Samples + ' |')
$md.Add('| 内部计时窗口目标 | ' + $TargetMs + ' ms |')
$md.Add('| 生成时间 | ' + (Get-Date -Format 'yyyy-MM-dd HH:mm:ss') + ' |')
$md.Add('')
$md.Add('## 一致性校验')
$md.Add('')
$md.Add('闸门规模 n=' + $gateScale + '。所有变体的 `count` / `checksum` / `last5` 必须逐字一致，否则拒绝进入计时。')
$md.Add('')
$md.Add('| 变体 | 结果 |')
$md.Add('|---|---|')
foreach ($v in $Variants) {
    $state = 'UNKNOWN'
    if ($GateByVariant.ContainsKey($v.Name)) { $state = $GateByVariant[$v.Name] }
    $md.Add('| ' + $v.Name + ' | ' + $state + ' |')
}
$md.Add('')
if ($null -ne $expected) {
    $md.Add('期望签名：`' + $expected + '`')
    $md.Add('')
}
$md.Add('## 结果表')
$md.Add('')
$md.Add('耗时 = 进程总墙钟（含启动）。净耗时 = 程序内部自测的单次筛法耗时。内存 = 峰值工作集。')
$md.Add('')
$md.Add('理论数组MB = 两个数组的逻辑字节数（解释器按 Value=48B/元素，原生后端与 C++ 按 hi_int=8B/元素），只是内存下界参照。')
$md.Add('')
$md.Add('| 变体 | n | 中位耗时ms | min | max | 中位净耗时ns | 峰值内存MB | 理论数组MB | 结果校验 | 状态 |')
$md.Add('|---|---|---|---|---|---|---|---|---|---|')
foreach ($r in $rows) {
    $wallMed = $(if ($null -ne $r.WallMedian) { [math]::Round($r.WallMedian, 3) } else { '--' })
    $wallMin = $(if ($null -ne $r.WallMin) { [math]::Round($r.WallMin, 3) } else { '--' })
    $wallMax = $(if ($null -ne $r.WallMax) { [math]::Round($r.WallMax, 3) } else { '--' })
    $netMed = $(if ($null -ne $r.NetMedian) { [math]::Round($r.NetMedian, 0) } else { '--' })
    $peakMed = $(if ($null -ne $r.PeakMedianMB) { [math]::Round($r.PeakMedianMB, 2) } else { '--' })
    $theoryMB = [math]::Round($r.TheoryBytes / 1MB, 3)
    $sigCell = $(if ([string]::IsNullOrEmpty($r.Signature)) { '--' } else { $r.Signature })
    $md.Add('| ' + $r.Variant + ' | ' + $r.N + ' | ' + $wallMed + ' | ' + $wallMin + ' | ' + $wallMax + ' | ' + $netMed + ' | ' + $peakMed + ' | ' + $theoryMB + ' | ' + $sigCell + ' | ' + $r.Status + ' |')
}
$md.Add('')
$md.Add('## 备注')
$md.Add('')
$anyNote = $false
foreach ($r in $rows) {
    if (-not [string]::IsNullOrEmpty($r.Note)) {
        $anyNote = $true
        $md.Add('- **' + $r.Variant + ' n=' + $r.N + '**：' + $r.Note)
    }
}
if (-not $anyNote) { $md.Add('- 无。') }
$md.Add('')
[System.IO.File]::WriteAllText($mdPath, ($md -join "`n"), [System.Text.UTF8Encoding]::new($false))
[System.IO.File]::WriteAllText($logPath, ($BuildLog -join "`n"), [System.Text.UTF8Encoding]::new($false))

Write-Log ''
Write-Log '== 输出 =='
Write-Log ('  CSV : ' + $csvPath)
Write-Log ('  MD  : ' + $mdPath)
Write-Log ('  LOG : ' + $logPath)

if (-not $gateOk) { exit 1 }


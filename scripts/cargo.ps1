# 发现本机 MSVC 与 Windows SDK 的库目录后运行 cargo。
#
# 背景：本机 VS 18 的最新 MSVC 工具集缺少 msvcrt.lib（安装不完整），
# 而 rustc 会自动挑中它，导致 link.exe 报 LNK1104。
# 这个脚本按"确实含有 msvcrt.lib"来挑选工具集，再补上 SDK 的 ucrt/um 目录。

param([Parameter(ValueFromRemainingArguments = $true)][string[]]$CargoArgs = @('build'))

$ErrorActionPreference = 'Stop'
$libs = @()

$vsRoots = @(
    'C:\Program Files\Microsoft Visual Studio',
    'C:\Program Files (x86)\Microsoft Visual Studio'
)
foreach ($vsRoot in $vsRoots) {
    if (-not (Test-Path $vsRoot)) { continue }
    foreach ($toolset in (Get-ChildItem -Path (Join-Path $vsRoot '*\*\VC\Tools\MSVC\*') -Directory -Force -ErrorAction SilentlyContinue)) {
        $dir = Join-Path $toolset.FullName 'lib\x64'
        if (Test-Path (Join-Path $dir 'msvcrt.lib')) { $libs += $dir }
    }
}

$sdkRoot = 'C:\Program Files (x86)\Windows Kits\10\Lib'
if (Test-Path $sdkRoot) {
    foreach ($ver in (Get-ChildItem -Path $sdkRoot -Directory -Force | Sort-Object Name -Descending)) {
        $ucrt = Join-Path $ver.FullName 'ucrt\x64'
        $um = Join-Path $ver.FullName 'um\x64'
        if ((Test-Path (Join-Path $ucrt 'ucrt.lib')) -and (Test-Path $um)) {
            $libs += $ucrt
            $libs += $um
            break
        }
    }
}

if ($libs.Count -gt 0) {
    $env:LIB = ($libs -join ';') + $(if ($env:LIB) { ';' + $env:LIB } else { '' })
}

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    & cargo @CargoArgs
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}

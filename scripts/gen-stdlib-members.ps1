<#
.SYNOPSIS
  从 docs/stdlib 的「入口」「函数表」重新生成 crates/henosis/src/stdlib_members.rs。

.DESCRIPTION
  解析逻辑只有一份，放在 crates/henosis/tests/stdlib_members.rs（生成与守护共用），
  本脚本只负责设置 HENOSIS_REGENERATE_STDLIB 并调用同一个测试，避免两处规则漂移。

.PARAMETER Check
  只校验生成物与 docs 是否一致，不写文件（等价于 cargo test，适合 CI）。

.EXAMPLE
  pwsh -NoProfile -File ./scripts/gen-stdlib-members.ps1

.EXAMPLE
  pwsh -NoProfile -File ./scripts/gen-stdlib-members.ps1 -Check
#>
param([switch]$Check)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if (-not $Check) {
        $env:HENOSIS_REGENERATE_STDLIB = '1'
    }
    & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'cargo.ps1') test --test stdlib_members
    $code = $LASTEXITCODE
    Remove-Item Env:HENOSIS_REGENERATE_STDLIB -ErrorAction SilentlyContinue
    if ($code -ne 0) { exit $code }
}
finally {
    Pop-Location
}

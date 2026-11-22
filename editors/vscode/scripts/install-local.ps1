<#
.SYNOPSIS
  本地交付：编译 → 打包 → 安装到 VS Code 默认 profile。

.DESCRIPTION
  扩展改动后的固定收尾动作。安装的是 editors/vscode/dist/vscode-henosis.vsix；
  不带 --profile 即默认 profile。装完需要在 VS Code 里 Developer: Reload Window 才生效。

.EXAMPLE
  pwsh -NoProfile -File .\scripts\install-local.ps1
  pwsh -NoProfile -File .\scripts\install-local.ps1 -WithChecks
#>
param(
  # 先跑一遍离线校验（语法断言 + 格式化逻辑），失败则不打包。
  [switch] $WithChecks,
  # VS Code CLI 命令名，默认 code（PATH 上的稳定版）。
  [string] $CodeCli = 'code'
)

$ErrorActionPreference = 'Stop'
$extensionRoot = Split-Path -Parent $PSScriptRoot
$vsix = Join-Path $extensionRoot 'dist\vscode-henosis.vsix'

Push-Location $extensionRoot
try {
  if ($WithChecks) {
    Write-Host '== 离线校验 ==' -ForegroundColor Cyan
    & npm run check
    if ($LASTEXITCODE -ne 0) { throw '校验失败（npm run check），已中止打包。' }
  }

  Write-Host '== 编译 + 打包 ==' -ForegroundColor Cyan
  & npm run package
  if ($LASTEXITCODE -ne 0) { throw '打包失败（npm run package）。' }

  if (-not (Test-Path -LiteralPath $vsix)) { throw "找不到打包产物：$vsix" }

  Write-Host '== 安装到 VS Code 默认 profile ==' -ForegroundColor Cyan
  & $CodeCli --install-extension $vsix --force
  if ($LASTEXITCODE -ne 0) { throw "安装失败（$CodeCli --install-extension）。" }

  $item = Get-Item -LiteralPath $vsix
  $hash = (Get-FileHash -LiteralPath $vsix -Algorithm SHA256).Hash
  Write-Host ''
  Write-Host ("已安装：{0}  {1} 字节  {2:HH:mm:ss}" -f $item.Name, $item.Length, $item.LastWriteTime) -ForegroundColor Green
  Write-Host ("SHA256：{0}" -f $hash)
  Write-Host '生效方式：VS Code 里 Ctrl+Shift+P → Developer: Reload Window（或重启 VS Code）。' -ForegroundColor Yellow
}
finally {
  Pop-Location
}

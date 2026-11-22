# Henosis 标识资产构建：SVG → PNG / ICO
# 依赖：Inkscape 1.x（默认 C:\Program Files\Inkscape\bin\inkscape.com）
# 用法：pwsh -NoProfile -File .\build.ps1
param(
    [string]$Inkscape = 'C:\Program Files\Inkscape\bin\inkscape.com'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$svgDir = Join-Path $root 'svg'
$pngDir = Join-Path $root 'png'

if (-not (Test-Path $Inkscape)) { throw "找不到 Inkscape：$Inkscape" }
New-Item -ItemType Directory -Force -Path $pngDir | Out-Null

function Export-Png([string]$svg, [int]$width, [string]$name) {
    $src = Join-Path $svgDir $svg
    $dst = Join-Path $pngDir $name
    & $Inkscape $src --export-type=png --export-filename=$dst -w $width | Out-Null
    if (-not (Test-Path $dst)) { throw "导出失败：$svg → $name" }
    Write-Host ("  {0,-28} {1}px" -f $name, $width)
}

Write-Host '标记 mark'
foreach ($s in 64, 128, 256, 512, 1024) { Export-Png 'henosis-mark.svg' $s "mark-$s.png" }
foreach ($s in 256, 512, 1024) { Export-Png 'henosis-mark-accent.svg' $s "mark-accent-$s.png" }
foreach ($s in 256, 512, 1024) { Export-Png 'henosis-mark-inverse.svg' $s "mark-inverse-$s.png" }

Write-Host '字标 wordmark'
foreach ($w in 1024, 2048) { Export-Png 'henosis-wordmark.svg' $w "wordmark-$w.png" }

Write-Host '锁版 lockup'
foreach ($w in 1024, 2048) { Export-Png 'henosis-lockup.svg' $w "lockup-$w.png" }
Export-Png 'henosis-lockup-accent.svg' 1024 'lockup-accent-1024.png'
Export-Png 'henosis-lockup-accent.svg' 2048 'lockup-accent-2048.png'
Export-Png 'henosis-lockup-inverse.svg' 1024 'lockup-inverse-1024.png'
Export-Png 'henosis-lockup-inverse-accent.svg' 1024 'lockup-inverse-accent-1024.png'
Export-Png 'henosis-lockup-inverse-accent.svg' 2048 'lockup-inverse-accent-2048.png'
foreach ($w in 512, 1024) { Export-Png 'henosis-lockup-stacked.svg' $w "lockup-stacked-$w.png" }

Write-Host '图标 tile'
foreach ($s in 16, 32, 48) { Export-Png 'henosis-tile-mini.svg' $s "tile-$s.png" }
foreach ($s in 64, 128, 256, 512, 1024) { Export-Png 'henosis-tile.svg' $s "tile-$s.png" }
Export-Png 'henosis-tile-light.svg' 512 'tile-light-512.png'

Write-Host 'favicon.ico'
$icoSizes = 16, 32, 48
$files = $icoSizes | ForEach-Object { Join-Path $pngDir "tile-$_.png" }
$entries = @()
$blobs = @()
$offset = 6 + 16 * $files.Count
foreach ($f in $files) {
    $bytes = [System.IO.File]::ReadAllBytes($f)
    $w = ($bytes[16] -shl 24) -bor ($bytes[17] -shl 16) -bor ($bytes[18] -shl 8) -bor $bytes[19]
    $h = ($bytes[20] -shl 24) -bor ($bytes[21] -shl 16) -bor ($bytes[22] -shl 8) -bor $bytes[23]
    $entries += , @($w, $h, $bytes.Length, $offset)
    $offset += $bytes.Length
    $blobs += , $bytes
}
$ms = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter($ms)
$bw.Write([uint16]0); $bw.Write([uint16]1); $bw.Write([uint16]$files.Count)
foreach ($e in $entries) {
    $bw.Write([byte]($e[0] -band 255)); $bw.Write([byte]($e[1] -band 255))
    $bw.Write([byte]0); $bw.Write([byte]0)
    $bw.Write([uint16]1); $bw.Write([uint16]32)
    $bw.Write([uint32]$e[2]); $bw.Write([uint32]$e[3])
}
foreach ($b in $blobs) { $bw.Write([byte[]]$b) }
$bw.Flush()
$ico = Join-Path $root 'favicon.ico'
[System.IO.File]::WriteAllBytes($ico, $ms.ToArray())
$bw.Dispose(); $ms.Dispose()
Write-Host ("  favicon.ico  ({0} 字节)" -f (Get-Item $ico).Length)

Write-Host ''
Write-Host "完成：$pngDir"

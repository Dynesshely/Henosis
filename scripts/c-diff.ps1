# 比较两份生成的 C：按 0033 §4.1 的三个维度规范化后判等。
#
# 用法：pwsh -NoProfile -File scripts\c-diff.ps1 <左.c> <右.c> [-All]
#
# 规范化规则（只动这三类，别的差异一律算失败）：
#   1. 浮点常量：1.0 / 1e0 / 1.000000 统一成最短可往返表示
#   2. 临时符号：hi_t<N> / hi_ctdone_<N> / hi_ctval_<N> 按出现顺序重编号
#   3. 空行与行尾空白：连续空行压成一行、去掉行尾空白
#
# 退出码：0 相同、1 不同、2 用法错误

param(
    [Parameter(Mandatory = $true, Position = 0)][string]$Left,
    [Parameter(Mandatory = $true, Position = 1)][string]$Right,
    [switch]$All
)

$ErrorActionPreference = 'Stop'

foreach ($path in @($Left, $Right)) {
    if (-not (Test-Path -LiteralPath $path)) {
        Write-Host "找不到文件：$path"
        exit 2
    }
}

# 把浮点字面量换成统一表示（只处理带小数点或指数的，不动整数与标识符）。
function Convert-FloatLiteral([string]$text) {
    $pattern = '(?<![\w.])(\d+\.\d*(?:[eE][+-]?\d+)?|\.\d+(?:[eE][+-]?\d+)?|\d+[eE][+-]?\d+)(?![\w.])'
    $evaluator = {
        param($m)
        $value = 0.0
        if ([double]::TryParse($m.Value, [ref]$value)) {
            return $value.ToString('R', [cultureinfo]::InvariantCulture)
        }
        return $m.Value
    }
    return [regex]::Replace($text, $pattern, $evaluator)
}

# 临时符号按出现顺序重编号。
function Convert-TempSymbol([string]$text) {
    $script:tempSeen = @{}
    $script:tempNext = @{ 'T' = 0; 'TCDONE' = 0; 'TCVAL' = 0 }
    $patterns = @(
        @{ Pattern = 'hi_ctdone_(\d+)'; Prefix = 'TCDONE' },
        @{ Pattern = 'hi_ctval_(\d+)'; Prefix = 'TCVAL' },
        @{ Pattern = 'hi_t(\d+)'; Prefix = 'T' }
    )
    foreach ($item in $patterns) {
        $prefix = $item.Prefix
        $evaluator = {
            param($m)
            $key = $prefix + '_' + $m.Groups[1].Value
            if (-not $script:tempSeen.ContainsKey($key)) {
                $script:tempSeen[$key] = $script:tempNext[$prefix]
                $script:tempNext[$prefix] = $script:tempNext[$prefix] + 1
            }
            return $prefix + '_' + $script:tempSeen[$key]
        }
        $text = [regex]::Replace($text, $item.Pattern, $evaluator)
    }
    return $text
}

# 空行与行尾空白。
function Convert-Whitespace([string]$text) {
    $lines = $text -split "`r?`n"
    $out = New-Object System.Collections.Generic.List[string]
    $blank = 0
    foreach ($line in $lines) {
        $trimmed = $line.TrimEnd()
        if ($trimmed -eq '') {
            $blank++
            if ($blank -gt 1) { continue }
        } else {
            $blank = 0
        }
        $out.Add($trimmed)
    }
    return ($out -join "`n")
}

function Get-Normalized([string]$path) {
    $text = Get-Content -LiteralPath $path -Raw
    $text = Convert-FloatLiteral $text
    $text = Convert-TempSymbol $text
    $text = Convert-Whitespace $text
    return $text
}

$leftText = Get-Normalized $Left
$rightText = Get-Normalized $Right

if ($leftText -ceq $rightText) {
    Write-Host "相同（已按 浮点 / 临时符号 / 空白 三类规范化）"
    exit 0
}

$leftLines = $leftText -split "`n"
$rightLines = $rightText -split "`n"
$max = [Math]::Max($leftLines.Count, $rightLines.Count)
$diffs = New-Object System.Collections.Generic.List[string]
for ($i = 0; $i -lt $max; $i++) {
    $a = if ($i -lt $leftLines.Count) { $leftLines[$i] } else { '<缺失>' }
    $b = if ($i -lt $rightLines.Count) { $rightLines[$i] } else { '<缺失>' }
    if ($a -cne $b) {
        $diffs.Add("行 $($i + 1)`n  - $a`n  + $b")
    }
}

Write-Host "不同：$($diffs.Count) 处"
if ($All) {
    $diffs | ForEach-Object { Write-Host $_ }
} else {
    $diffs | Select-Object -First 8 | ForEach-Object { Write-Host $_ }
    if ($diffs.Count -gt 8) { Write-Host "  … 另有 $($diffs.Count - 8) 处（加 -All 看全部）" }
}
exit 1

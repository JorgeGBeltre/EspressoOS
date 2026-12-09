<#
.SYNOPSIS
    Computes the next incremental base-10 tag (0..9 rollover per Patch/Minor digit) from existing Git tags.
    Examples:
      v0.0.0 -> 0.0.1|v0.0.1
      v0.0.7 -> 0.0.8|v0.0.8
      v0.0.9 -> 0.1.0|v0.1.0
      v0.9.9 -> 1.0.0|v1.0.0
      v1.0.4 -> 1.0.5|v1.0.5
#>
[CmdletBinding()]
param (
    [AllowEmptyString()]
    [string]$TagsCsv = $null,
    [switch]$FromEnvironment
)

$ErrorActionPreference = "Stop"

$rawTags = @()
if ($FromEnvironment) {
    $envVal = $env:ESPRESSOOS_TAGS_CSV
    if (-not [string]::IsNullOrWhiteSpace($envVal)) {
        $rawTags = $envVal -split '[,;\r\n]+'
    }
} elseif ($PSBoundParameters.ContainsKey('TagsCsv')) {
    if (-not [string]::IsNullOrWhiteSpace($TagsCsv)) {
        $rawTags = $TagsCsv -split '[,;\r\n]+'
    }
} else {
    $gitTags = & git tag -l 2>$null
    if ($LASTEXITCODE -eq 0 -and $gitTags) {
        $rawTags = @($gitTags)
    }
}

$maxMajor = 0
$maxMinor = 0
$maxPatch = 0
$foundAny = $false

foreach ($tag in $rawTags) {
    if ([string]::IsNullOrWhiteSpace($tag)) {
        continue
    }

    $trimmed = $tag.Trim()
    if ($trimmed -match '^[vV]?([0-9]+)\.([0-9]+)\.([0-9]+)$') {
        $maj = [int]$Matches[1]
        $min = [int]$Matches[2]
        $pat = [int]$Matches[3]

        if ((-not $foundAny) -or
            ($maj -gt $maxMajor) -or
            ($maj -eq $maxMajor -and $min -gt $maxMinor) -or
            ($maj -eq $maxMajor -and $min -eq $maxMinor -and $pat -gt $maxPatch)) {
            $maxMajor = $maj
            $maxMinor = $min
            $maxPatch = $pat
            $foundAny = $true
        }
    }
}

$nextMajor = $maxMajor
$nextMinor = $maxMinor
$nextPatch = $maxPatch + 1

if ($nextPatch -gt 9) {
    $nextPatch = 0
    $nextMinor++
}

if ($nextMinor -gt 9) {
    $nextMinor = 0
    $nextMajor++
}

$nextVersion = "$nextMajor.$nextMinor.$nextPatch"
$nextTag = "v$nextVersion"
Write-Output "$nextVersion|$nextTag"

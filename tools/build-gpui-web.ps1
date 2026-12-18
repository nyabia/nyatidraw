[CmdletBinding()]
param([switch] $DebugBuild, [string] $Toolchain = 'nightly-2026-06-09')

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$workspace = Split-Path $PSScriptRoot -Parent
$profile = if ($DebugBuild) { 'debug' } else { 'release' }
$public = Join-Path $workspace "target/gpui-web/$profile/public"
$generation = [guid]::NewGuid().ToString('N')
$outputRoot = Split-Path $public -Parent
$staging = Join-Path $outputRoot "stage-$generation"
$previous = Join-Path $outputRoot "old-$generation"
function Assert-BundlePath([string] $bundlePath) {
    $path = [IO.Path]::GetFullPath($bundlePath)
    $relative = [IO.Path]::GetRelativePath($workspace, $path).Replace('\', '/')
    if ($relative -notmatch "^target/gpui-web/$profile/(public|(?:stage|old)-[0-9a-f]{32})$") {
        throw "Unexpected GPUI output path $path"
    }
    for ($ancestor = $path; $ancestor -ne $workspace; $ancestor = [IO.Path]::GetDirectoryName($ancestor)) {
        if ((Test-Path -LiteralPath $ancestor) -and ((Get-Item -LiteralPath $ancestor -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Refusing to stage GPUI assets through a link at $ancestor"
        }
    }
    if ((Test-Path -LiteralPath $path) -and (Get-ChildItem -LiteralPath $path -Recurse -Force | Where-Object { $_.Attributes -band [IO.FileAttributes]::ReparsePoint } | Select-Object -First 1)) {
        throw "Refusing to replace a GPUI bundle containing a link at $path"
    }
}
Push-Location $workspace
try {
    Assert-BundlePath $staging
    New-Item -ItemType Directory -Path $staging -Force | Out-Null
    & cargo run --locked --package nyatidraw-web-bundle --example stage -- $staging $profile $Toolchain
    if ($LASTEXITCODE -ne 0) { throw 'Web editor or recovery worker build failed.' }
    $guard = [IO.File]::Open((Join-Path $outputRoot '.publish.lock'), 'OpenOrCreate', 'Write', 'None')
    try {
        Assert-BundlePath $public
        Assert-BundlePath $previous
        Assert-BundlePath $staging
        $hadPrevious = Test-Path -LiteralPath $public
        if ($hadPrevious) { Move-Item -LiteralPath $public -Destination $previous }
        try { Move-Item -LiteralPath $staging -Destination $public }
        catch {
            if ($hadPrevious) { Move-Item -LiteralPath $previous -Destination $public }
            throw
        }
        if ($hadPrevious) {
            Assert-BundlePath $previous
            Remove-Item -LiteralPath $previous -Force -Recurse
        }
    } finally { $guard.Dispose() }
    Write-Output "GPUI browser editor ready in $public"
}
finally {
    Pop-Location
    if (Test-Path -LiteralPath $staging) {
        Assert-BundlePath $staging
        Remove-Item -LiteralPath $staging -Force -Recurse
    }
}

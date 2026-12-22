[CmdletBinding()]
param(
    [switch] $DebugBuild,
    [ValidatePattern('^/(?:[A-Za-z0-9_-]+/)*$')][string] $BasePath = '/nyatidraw/draw/'
)

$ErrorActionPreference = 'Stop'
# The GPUI loader and worker resolve assets relative to the document or module URL.
& (Join-Path $PSScriptRoot 'build-gpui-web.ps1') -DebugBuild:$DebugBuild

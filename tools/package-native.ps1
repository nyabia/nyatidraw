[CmdletBinding()]
param([AllowEmptyString()] [string] $Version = '')

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$repositoryRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if ($IsWindows) { throw 'Use tools/package-release.ps1 for Windows.' }
if (-not $Version) {
    $Version = (Select-String '^version = "([^"]+)"$' (Join-Path $repositoryRoot 'Cargo.toml')).Matches.Groups[1].Value
}
if ($Version -cnotmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') {
    throw "Invalid version: $Version"
}
$hostTriple = (& rustc -vV | Select-String '^host: (.+)$').Matches.Groups[1].Value
if ($LASTEXITCODE -ne 0) { throw 'Could not identify the native Rust toolchain.' }
$platform = switch ($hostTriple) {
    'x86_64-unknown-linux-gnu' { 'linux-x64' }
    'aarch64-apple-darwin' { 'macos-arm64' }
    default { throw "Unsupported native package target: $hostTriple" }
}
$sourceExecutable = Join-Path $repositoryRoot 'target/release/nyatidraw'
if (!(Test-Path -LiteralPath $sourceExecutable -PathType Leaf)) { throw 'Build the desktop app first.' }
$output = Join-Path $repositoryRoot 'target/native-packages'
$archiveName = "NyatiDraw-$Version-$platform-experimental"
$archive = Join-Path $output "$archiveName.tar.gz"
if (Test-Path -LiteralPath $archive) { throw "Preserve the existing archive at $archive." }
$stage = Join-Path $output "stage-$([guid]::NewGuid().ToString('N'))"
$package = Join-Path $stage $archiveName
New-Item -ItemType Directory -Path $package -Force | Out-Null
$executable = Join-Path $package 'nyatidraw'
Copy-Item -LiteralPath $sourceExecutable -Destination $executable
chmod 755 $executable
if ($LASTEXITCODE -ne 0) { throw 'Could not set NyatiDraw executable permissions.' }

$reportedVersion = & $executable --version | Out-String
if ($LASTEXITCODE -ne 0 -or $reportedVersion.Trim() -cne "NyatiDraw $Version") {
    throw "Could not verify the packaged NyatiDraw $Version executable on $platform."
}
Write-Output "Verified $($reportedVersion.Trim()) command line on $platform."

foreach ($name in @('LICENSE-MIT', 'LICENSE-APACHE')) {
    Copy-Item -LiteralPath (Join-Path $repositoryRoot $name) -Destination $package
}
@"
NyatiDraw $Version ($platform)

Experimental native build. Windows remains the confirmed desktop platform.
Successful compilation does not establish device, GPU, file integration,
or drawing behavior on this platform.

Extract the archive and run ./nyatidraw from a local shell.
The archive contains an unsigned executable and its embedded web editor.
"@ | Set-Content -LiteralPath (Join-Path $package 'README.txt') -Encoding utf8NoBOM

$notices = [Text.StringBuilder]::new()
[void]$notices.AppendLine('NyatiDraw — third-party notices')
[void]$notices.AppendLine([IO.File]::ReadAllText((Join-Path $repositoryRoot 'THIRD-PARTY-ASSETS.txt')))
Push-Location $repositoryRoot
try {
    $metadata = (& cargo metadata --format-version 1 --locked --filter-platform $hostTriple) | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Dependency metadata failed.' }
    foreach ($dependency in ($metadata.packages | Sort-Object name,version)) {
        if ($dependency.id -in $metadata.workspace_members) { continue }
        [void]$notices.AppendLine("`n--- $($dependency.name) $($dependency.version) [$($dependency.license)] ---")
        $directory = Split-Path $dependency.manifest_path
        $licenses = Get-ChildItem -LiteralPath $directory -File | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE)([.-]|$)' }
        foreach ($license in $licenses) {
            [void]$notices.AppendLine($license.Name)
            [void]$notices.AppendLine([IO.File]::ReadAllText($license.FullName))
        }
    }
} finally { Pop-Location }
[IO.File]::WriteAllText((Join-Path $package 'THIRD-PARTY-NOTICES.txt'), $notices.ToString())

$temporary = Join-Path $stage "$archiveName.tar.gz"
tar -czf $temporary -C $stage $archiveName
if ($LASTEXITCODE -ne 0) { throw 'Native archive packaging failed.' }
$contents = & tar -tzf $temporary
if ($LASTEXITCODE -ne 0 -or "$archiveName/nyatidraw" -notin $contents) {
    throw 'Native archive verification failed.'
}
Move-Item -LiteralPath $temporary -Destination $archive
Write-Output "Experimental native archive ready: $archive"

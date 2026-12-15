[CmdletBinding()]
param(
    [switch] $Offline,
    [string] $WebPublicDirectory,
    [switch] $RequireWeb
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$repositoryRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
& (Join-Path $PSScriptRoot 'build-docs.ps1')
$destination = Join-Path $repositoryRoot 'target/site'
if (-not $WebPublicDirectory) {
    $candidate = Join-Path $repositoryRoot 'target/gpui-web/release/public'
    if (Test-Path -LiteralPath $candidate -PathType Container) { $WebPublicDirectory = $candidate }
}
if ($WebPublicDirectory) {
    $WebPublicDirectory = [IO.Path]::GetFullPath($WebPublicDirectory)
    $html = [IO.File]::ReadAllText((Join-Path $WebPublicDirectory 'index.html'))
    if ($html -notmatch 'data-wasm="\./(editor-[a-f0-9]{20}\.wasm)"') { throw 'Missing editor WASM reference.' }
    $editorWasm = $Matches[1]
    if ($html -notmatch 'href="\./(pkg-[a-f0-9]{20}/editor\.js)"') { throw 'Missing editor bindings reference.' }
    $editorJs = $Matches[1]
    foreach ($asset in @('index.html', 'start.js', 'wasm.js', $editorJs, $editorWasm)) {
        $path = Join-Path $WebPublicDirectory $asset
        if (-not (Test-Path -LiteralPath $path -PathType Leaf) -or
            (Get-Item -LiteralPath $path).Length -eq 0) {
            throw "GPUI web editor output is incomplete: $asset"
        }
    }
    $workerRoot = Join-Path $WebPublicDirectory 'worker'
    $workerManifest = Get-Content -LiteralPath (Join-Path $workerRoot 'manifest.json') -Raw | ConvertFrom-Json
    if ($workerManifest.protocol -ne 2) { throw 'Unsupported recovery Worker protocol.' }
    foreach ($entry in @($workerManifest.entry, $workerManifest.storage)) {
        if ($entry -notmatch '^(recovery|storage)-[a-f0-9]+\.js$' -or
            -not (Test-Path -LiteralPath (Join-Path $workerRoot $entry) -PathType Leaf)) {
            throw 'Recovery Worker output is incomplete.'
        }
    }
    if (-not (Get-ChildItem -LiteralPath $workerRoot -Filter 'ntdr-*.wasm' -File) -or
        -not (Get-ChildItem -LiteralPath $workerRoot -Filter 'ntdr-*.js' -File)) {
        throw 'Recovery Worker WASM bindings are missing.'
    }
    if (-not $html.Contains((Get-Content -LiteralPath (Join-Path $workerRoot 'manifest.json') -Raw))) {
        throw 'Worker assets differ from the bundled manifest.'
    }
    $header = @(Get-Content -LiteralPath (Join-Path $WebPublicDirectory $editorWasm) -AsByteStream -TotalCount 4)
    if (($header -join ',') -ne '0,97,115,109') { throw 'Web editor output does not contain a valid WebAssembly header.' }
}
elseif ($RequireWeb) {
    throw 'Build the web editor before publishing. Run tools/build-web.ps1 first.'
}
else { Write-Warning 'Landing-page preview only: ./draw/ is unavailable. Publish with -RequireWeb.' }
$targetRoot = [IO.Path]::GetFullPath((Join-Path $repositoryRoot 'target'))
$destination = [IO.Path]::GetFullPath($destination)
if ([IO.Path]::GetDirectoryName($destination) -ne $targetRoot -or [IO.Path]::GetFileName($destination) -ne 'site') {
    throw 'Refusing to replace an unexpected site output directory.'
}
$comparison = if ($IsWindows) { [StringComparison]::OrdinalIgnoreCase } else { [StringComparison]::Ordinal }
if ($WebPublicDirectory -and ($WebPublicDirectory.Equals($destination, $comparison) -or $WebPublicDirectory.StartsWith($destination + [IO.Path]::DirectorySeparatorChar, $comparison))) {
    throw 'Web input cannot be inside the generated site output.'
}
if ((Test-Path -LiteralPath $targetRoot) -and ((Get-Item -LiteralPath $targetRoot -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Refusing to replace site output through a linked target directory.'
}
if (Test-Path -LiteralPath $destination) {
    if ((Get-Item -LiteralPath $destination -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Refusing to replace a linked site output directory.'
    }
    if (Get-ChildItem -LiteralPath $destination -Recurse -Force | Where-Object { $_.Attributes -band [IO.FileAttributes]::ReparsePoint } | Select-Object -First 1) {
        throw 'Refusing to replace a site output directory containing links.'
    }
    Remove-Item -LiteralPath $destination -Recurse -Force
}
New-Item -ItemType Directory -Force $destination | Out-Null
Copy-Item (Join-Path $repositoryRoot 'site/*') $destination -Recurse -Force
$docsDestination = Join-Path $destination 'docs'
New-Item -ItemType Directory -Force $docsDestination | Out-Null
Get-ChildItem -LiteralPath (Join-Path $repositoryRoot 'target/site-docs') -Force | Copy-Item -Destination $docsDestination -Recurse -Force
if ($WebPublicDirectory) {
    $drawDestination = Join-Path $destination 'draw'
    New-Item -ItemType Directory -Force $drawDestination | Out-Null
    Get-ChildItem -LiteralPath $WebPublicDirectory -Force | Copy-Item -Destination $drawDestination -Recurse -Force
    $integrationDestination = Join-Path $drawDestination 'integration'
    New-Item -ItemType Directory -Force $integrationDestination | Out-Null
    Get-ChildItem -LiteralPath (Join-Path $repositoryRoot 'web-integration') -File | Copy-Item -Destination $integrationDestination -Force
    Copy-Item -LiteralPath (Join-Path $repositoryRoot 'target/userscript/nyatidraw.user.js') -Destination $integrationDestination -Force
}
New-Item -ItemType File -Path (Join-Path $destination '.nojekyll') -Force | Out-Null
# Never retain a stale download when the published release has been withdrawn.
$releaseFile = Join-Path $destination 'release.json'
'{}' | Set-Content $releaseFile -Encoding utf8NoBOM
if (-not $Offline) {
    $headers = @{ Accept = 'application/vnd.github+json' }
    if ($env:GITHUB_TOKEN) { $headers.Authorization = 'Bearer ' + $env:GITHUB_TOKEN }
    $releases = Invoke-RestMethod 'https://api.github.com/repos/nyabia/nyatidraw/releases?per_page=30' -Headers $headers
    $release = $releases | Where-Object { -not $_.draft -and -not $_.prerelease -and $_.tag_name -cmatch '^v[0-9]+\.[0-9]+\.[0-9]+$' } | Select-Object -First 1
    if (-not $release) {
        $release = $releases | Where-Object { -not $_.draft -and $_.tag_name -cmatch '^v[0-9]+\.[0-9]+\.[0-9]+-alpha\.[0-9]+$' } | Select-Object -First 1
    }
    if ($release) {
        $asset = $release.assets | Where-Object name -EQ 'NyatiDraw-win-Setup.exe' | Select-Object -First 1
        # Historical published releases keep their existing download until a new
        # NyatiDraw-identity installer is published; never rename old assets.
        if (-not $asset) {
            $asset = $release.assets | Where-Object name -EQ 'NyatiDraw-Alpha-win-Setup.exe' | Select-Object -First 1
        }
        if ($asset) {
            $version = $release.tag_name
            $releasesUrl = 'https://github.com/nyabia/nyatidraw/releases'
            $url = "$releasesUrl/download/$version/$($asset.name)"
            if ($asset.browser_download_url -cne $url) { throw 'Unexpected installer URL.' }

            # Keep the version and installer in the same cached document.
            $indexFile = Join-Path $destination 'index.html'
            $html = Get-Content -LiteralPath $indexFile -Raw
            $fallback = "$releasesUrl/latest"
            $notice = 'Windows x64 · 최신 버전과 변경 내역은 Releases에서 확인하세요.'
            if (-not $html.Contains($fallback) -or -not $html.Contains($notice)) {
                throw 'The download link or release notice is missing from the homepage.'
            }
            $html = $html.Replace($fallback, $url).Replace($notice, "$version · Windows x64 · 변경 내역과 주의 사항은 Releases에서 확인하세요.")
            Set-Content -LiteralPath $indexFile -Value $html -Encoding utf8NoBOM -NoNewline
            @{ version=$version; url=$url } | ConvertTo-Json | Set-Content $releaseFile -Encoding utf8NoBOM
        }
    }
}
Write-Output "Static website ready: $destination"

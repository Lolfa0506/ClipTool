<#
Publishes a new ClipTool version on GitHub. Installed copies find it within 6 hours
(or at their next start) and update themselves.

  .\rust\release.ps1 -Version 2.2.0 -Notes "Neuer Hotkey für ...", "Fehler beim ... behoben"

Steps: set the version in Cargo.toml, tauri.conf.json and the installer script, build app
and installer, pack the share ZIP, commit + tag + push, create the GitHub release with
the installer (GitHub publishes its SHA-256; the in-app updater checks it).

  -BuildOnly  build installer and ZIP with that version number, publish nothing
  -PublishOnly  publish what -BuildOnly made (in rust\dist), build nothing. The workflow builds and
              publishes in two jobs: only the second one may write to the repository, and it
              runs no code of other people (crates, build tools)
  -Cloud      do everything on GitHub instead (Actions workflow "Release", no local build)

The workflow .github/workflows/release.yml runs this script on a GitHub runner; it can also
be started from the GitHub website or app: Actions -> Release -> Run workflow.
#>
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [string[]]$Notes = @(),
    [switch]$BuildOnly,
    [switch]$PublishOnly,
    [switch]$Cloud
)
# "Continue": git/gh/cargo write progress to stderr; failures are checked via $LASTEXITCODE.
$ErrorActionPreference = "Continue"
function Assert-Ok($what) { if ($LASTEXITCODE -ne 0) { throw "$what failed (exit $LASTEXITCODE)" } }
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root

if ($Cloud) {
    # The runner builds from what is on GitHub: local changes must be pushed first.
    if (git status --porcelain) { throw "Uncommitted changes: commit and push them first." }
    git fetch origin main --quiet
    if ((git rev-parse HEAD) -ne (git rev-parse origin/main)) { throw "Local main differs from origin/main: push or pull first." }
    gh workflow run release.yml --repo Lolfa0506/ClipTool -f "version=$Version" -f "notes=$($Notes -join ' | ')" -f "publish=true"
    Assert-Ok "gh workflow run"
    Write-Host "Started the release on GitHub: https://github.com/Lolfa0506/ClipTool/actions/workflows/release.yml"
    return
}

# --- checks
$latest = (gh release view --repo Lolfa0506/ClipTool --json tagName --jq .tagName 2>$null) -replace '^v', ''
if ($latest) {
    $cmp = [version]$Version -gt [version]$latest
    if (-not $cmp) { throw "Version $Version is not newer than the latest release $latest." }
}
if (git tag --list "v$Version") { throw "Tag v$Version already exists." }
$versionFiles = 'rust/(src-tauri/(Cargo\.(toml|lock)|tauri\.conf\.json)|packaging/ClipTool\.iss)$'
function Assert-Clean {
    $left = git status --porcelain | Where-Object { $_ -notmatch $versionFiles }
    if ($left) { throw "Uncommitted changes, commit them first (or ignore them in .gitignore):`n$($left -join "`n")" }
}
if (-not $BuildOnly) { Assert-Clean }

# --- version numbers
function Set-InFile($path, $pattern, $replacement) {
    $text = [IO.File]::ReadAllText($path)
    $new = [regex]::new($pattern, 'Multiline').Replace($text, $replacement, 1)
    if ($new -eq $text -and -not $text.Contains($replacement)) { throw "version not found in $path" }
    [IO.File]::WriteAllText($path, $new)
}
Set-InFile "$PSScriptRoot\src-tauri\Cargo.toml" '^version = "[^"]+"' "version = `"$Version`""
Set-InFile "$PSScriptRoot\src-tauri\tauri.conf.json" '"version": "[^"]+"' "`"version`": `"$Version`""
Set-InFile "$PSScriptRoot\packaging\ClipTool.iss" '#define AppVersion "[^"]+"' "#define AppVersion `"$Version`""
Set-InFile "$PSScriptRoot\src-tauri\Cargo.lock" '(?<=^name = "cliptool"\r?\n)version = "[^"]+"' "version = `"$Version`""
$setup = "$PSScriptRoot\dist\ClipTool-Setup-$Version.exe"
$zip = "$PSScriptRoot\dist\ClipTool-$Version.zip"

if (-not $PublishOnly) {

# --- the phone app's pages must be in relay/pages.txt, or ClipTool's server does not pass them on
Push-Location "$PSScriptRoot\src-tauri"
cargo test --release official_pages
$ok = $LASTEXITCODE
Pop-Location
if ($ok -ne 0) { throw "relay/pages.txt is not up to date: run the test official_pages with CLIPTOOL_PAGES=1" }

# --- build (app + installer)
& "$PSScriptRoot\build.ps1"
Assert-Ok "build"
if (-not (Test-Path $setup)) { throw "installer missing: $setup" }

# --- share ZIP: installer + guides
$share = "$PSScriptRoot\dist\ClipTool zum Teilen"
Remove-Item $share -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $share -ErrorAction Stop | Out-Null
Copy-Item $setup, "$PSScriptRoot\packaging\So installierst du ClipTool.txt", "$PSScriptRoot\packaging\How to install ClipTool.txt" $share -ErrorAction Stop
Compress-Archive -Path "$share\*" -DestinationPath $zip -CompressionLevel Optimal -Force -ErrorAction Stop
if ($BuildOnly) {
    Write-Host "Built ClipTool ${Version}: $setup and $zip (nothing published)"
    return
}
} # not PublishOnly
foreach ($file in $setup, $zip) { if (-not (Test-Path $file)) { throw "missing: $file" } }

# --- git (only the files with the version number: whatever else lies around is not published)
Set-Location $root # (build.ps1 went elsewhere)
Assert-Clean
git add rust/src-tauri/Cargo.toml rust/src-tauri/Cargo.lock rust/src-tauri/tauri.conf.json rust/packaging/ClipTool.iss
Assert-Ok "git add"
git commit -m "Release v$Version"
Assert-Ok "git commit"
git tag "v$Version"
Assert-Ok "git tag"
git push origin main --tags
Assert-Ok "git push"

# --- GitHub release
$changes = if ($Notes.Count) { ($Notes | ForEach-Object { "- $_" }) -join "`n" } else { "- Verbesserungen und Fehlerbehebungen" }
$body = [IO.File]::ReadAllText("$PSScriptRoot\packaging\release-notes-template.md").Replace("{VERSION}", $Version).Replace("{CHANGES}", $changes)
$notesFile = Join-Path $env:TEMP "cliptool-release-notes.md"
[IO.File]::WriteAllText($notesFile, $body)
# Same installer under a fixed name: the download page links releases/latest/download/ClipTool-Setup.exe.
# (The in-app updater only looks at "ClipTool-Setup-<version>.exe".)
$stableDir = "$PSScriptRoot\dist\stable"
New-Item -ItemType Directory $stableDir -Force | Out-Null
$stable = "$stableDir\ClipTool-Setup.exe"
Copy-Item $setup $stable -Force -ErrorAction Stop
gh release create "v$Version" $setup $zip $stable --repo Lolfa0506/ClipTool --title "ClipTool $Version" --notes-file $notesFile --latest
Assert-Ok "gh release create"
Remove-Item $notesFile

Write-Host "Released ClipTool ${Version}: https://github.com/Lolfa0506/ClipTool/releases/tag/v$Version"

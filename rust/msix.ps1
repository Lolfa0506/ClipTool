<#
Builds the MSIX package for the Microsoft Store: rust\dist\ClipTool-<version>.msix

  .\rust\msix.ps1 -Version 2.7.0

Uses the app built by build.ps1 (rust\src-tauri\target\release\cliptool.exe) and the same FFmpeg.
The package identity comes from Partner Center (your app -> Product identity) and is kept in
rust\packaging\msix\store.json:

  { "IdentityName": "12345Name.ClipTool", "Publisher": "CN=...", "PublisherDisplayName": "..." }

Without store.json the package gets placeholder values: fine for checking that it builds, not for
uploading. The Store signs the package itself, no certificate is needed. Needs MakeAppx.exe from
the Windows SDK (winget install Microsoft.WindowsSDK.10.0.26100).
#>
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version
)
$ErrorActionPreference = "Stop"
$root = $PSScriptRoot
$src = Join-Path $root "packaging\msix"

$identity = @{ IdentityName = "ClipTool.Test"; Publisher = "CN=ClipTool"; PublisherDisplayName = "ClipTool" }
$storeJson = Join-Path $src "store.json"
if (Test-Path $storeJson) {
    $s = Get-Content $storeJson -Raw -Encoding UTF8 | ConvertFrom-Json
    foreach ($k in "IdentityName", "Publisher", "PublisherDisplayName") {
        if (-not $s.$k) { throw "store.json: $k is missing" }
        $identity[$k] = $s.$k
    }
} else {
    Write-Warning "store.json missing: building with placeholder identity (not for upload)"
}

$makeappx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName
if (-not $makeappx) { throw "MakeAppx.exe not found: winget install Microsoft.WindowsSDK.10.0.26100" }

$exe = Join-Path $root "src-tauri\target\release\cliptool.exe"
if (-not (Test-Path $exe)) { throw "app not built: run build.ps1 first" }
$ffmpeg = $env:CLIPTOOL_FFMPEG
if (-not $ffmpeg) {
    $ffmpeg = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\Gyan.FFmpeg*\*\bin\ffmpeg.exe" -ErrorAction SilentlyContinue |
        Select-Object -Last 1 -ExpandProperty FullName
}
if (-not $ffmpeg) { throw "ffmpeg.exe not found: set CLIPTOOL_FFMPEG or winget install Gyan.FFmpeg" }

# --- staging folder: exactly what goes into the package
$stage = Join-Path $root "dist\msix-staging"
Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory "$stage\Assets", "$stage\ffmpeg" -Force | Out-Null
Copy-Item $exe "$stage\ClipTool.exe"
Copy-Item $ffmpeg "$stage\ffmpeg\ffmpeg.exe"
Copy-Item (Join-Path $root "packaging\LIZENZEN.txt") $stage

# --- logos from the app icon (256 px): tiles, store logo and unplated taskbar sizes
$icon = Join-Path $root "src-tauri\icons\icon.png"
function New-Logo($name, $w, $h, $iconSize) {
    $pad = "pad=${w}:${h}:(ow-iw)/2:(oh-ih)/2:color=0x00000000"
    & $ffmpeg -v error -y -i $icon -vf "scale=${iconSize}:${iconSize}:flags=lanczos,format=rgba,$pad" -frames:v 1 "$stage\Assets\$name"
    if ($LASTEXITCODE -ne 0) { throw "logo $name failed" }
}
New-Logo "Square44x44Logo.png" 44 44 40
New-Logo "Square150x150Logo.png" 150 150 100
New-Logo "Wide310x150Logo.png" 310 150 100
New-Logo "StoreLogo.png" 50 50 50
foreach ($size in 16, 24, 32, 44, 48, 256) {
    New-Logo "Square44x44Logo.targetsize-${size}.png" $size $size $size
    New-Logo "Square44x44Logo.targetsize-${size}_altform-unplated.png" $size $size $size
}

# --- manifest with identity and version (MSIX versions have four parts)
$manifest = (Get-Content (Join-Path $src "AppxManifest.xml") -Raw -Encoding UTF8).
    Replace("{IDENTITY_NAME}", [Security.SecurityElement]::Escape($identity.IdentityName)).
    Replace("{PUBLISHER}", [Security.SecurityElement]::Escape($identity.Publisher)).
    Replace("{PUBLISHER_DISPLAY_NAME}", [Security.SecurityElement]::Escape($identity.PublisherDisplayName)).
    Replace("{VERSION}", "$Version.0")
[IO.File]::WriteAllText("$stage\AppxManifest.xml", $manifest, (New-Object Text.UTF8Encoding $false))

$out = Join-Path $root "dist\ClipTool-$Version.msix"
& $makeappx pack /d $stage /p $out /o
if ($LASTEXITCODE -ne 0) { throw "MakeAppx failed" }
Remove-Item $stage -Recurse -Force
Get-Item $out | Select-Object Name, @{ n = "MB"; e = { [math]::Round($_.Length / 1MB) } }

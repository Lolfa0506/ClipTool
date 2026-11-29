<#
Writes the winget manifest for a released ClipTool version and checks it with "winget validate":

  .\rust\winget.ps1 -Version 2.5.0

Result: rust\winget\manifests\l\Lolfa0506\ClipTool\<version>\ (3 files), the same folder layout as
in github.com/microsoft/winget-pkgs. Submitting it there as a pull request makes
"winget install Lolfa0506.ClipTool" work for everyone (see rust\README.md).

The installer's SHA-256 comes from GitHub's digest of the release asset, so nothing is downloaded.
#>
param([Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version)
$ErrorActionPreference = "Stop"
$repo = "Lolfa0506/ClipTool"
$id = "Lolfa0506.ClipTool"
$schema = "1.10.0"

$rel = Invoke-RestMethod "https://api.github.com/repos/$repo/releases/tags/v$Version" -Headers @{ "User-Agent" = "ClipTool-Release" }
$name = "ClipTool-Setup-$Version.exe"
$asset = $rel.assets | Where-Object name -eq $name
if (-not $asset) { throw "$name is not in release v$Version" }
if ($asset.digest -notmatch '^sha256:([0-9a-f]{64})$') { throw "no SHA-256 digest for $name" }
$sha = $Matches[1].ToUpper()
$url = $asset.browser_download_url
$date = ([datetime]$rel.published_at).ToString("yyyy-MM-dd")
$productCode = "{6F0C2B7E-8E4B-4D47-9A0B-6C1D3B5E2A91}_is1"

$dir = Join-Path $PSScriptRoot "winget\manifests\l\Lolfa0506\ClipTool\$Version"
New-Item -ItemType Directory $dir -Force | Out-Null

$manifestVersion = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.version.$schema.schema.json

PackageIdentifier: $id
PackageVersion: $Version
DefaultLocale: de-DE
ManifestType: version
ManifestVersion: $schema
"@

# Inno Setup installer; /CURRENTUSER and /ALLUSERS pick the scope without asking.
$manifestInstaller = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.installer.$schema.schema.json

PackageIdentifier: $id
PackageVersion: $Version
InstallerType: inno
UpgradeBehavior: install
ReleaseDate: $date
Installers:
- Architecture: x64
  Scope: user
  InstallerUrl: $url
  InstallerSha256: $sha
  InstallerSwitches:
    Custom: /CURRENTUSER
  ProductCode: '$productCode'
- Architecture: x64
  Scope: machine
  InstallerUrl: $url
  InstallerSha256: $sha
  InstallerSwitches:
    Custom: /ALLUSERS
  ProductCode: '$productCode'
ManifestType: installer
ManifestVersion: $schema
"@

$manifestDe = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.defaultLocale.$schema.schema.json

PackageIdentifier: $id
PackageVersion: $Version
PackageLocale: de-DE
Publisher: ClipTool
PublisherUrl: https://github.com/Lolfa0506
PublisherSupportUrl: https://github.com/$repo/issues
PackageName: ClipTool
PackageUrl: https://lolfa0506.github.io/ClipTool/
License: Freeware
ShortDescription: Nimmt im Hintergrund auf, während du spielst – ein Hotkey speichert die letzten Sekunden als Clip.
Description: |-
  ClipTool erkennt deine Spiele, nimmt im Hintergrund auf (NVIDIA, AMD, Intel) und speichert mit einem Hotkey die letzten 30 Sekunden.
  In VALORANT, CS2 und League of Legends clippt es Kills und Aces von selbst. Dazu: Zuschneiden, Zeitlupe, Zoom und Text,
  Export für Discord, TikTok und YouTube, Montagen und ein Best-of jede Woche.
Moniker: cliptool
Tags:
- clips
- gaming
- recorder
- replay
- screen-recorder
- valorant
ReleaseNotesUrl: https://github.com/$repo/releases/tag/v$Version
ManifestType: defaultLocale
ManifestVersion: $schema
"@

$manifestEn = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.locale.$schema.schema.json

PackageIdentifier: $id
PackageVersion: $Version
PackageLocale: en-US
Publisher: ClipTool
PublisherUrl: https://github.com/Lolfa0506
PackageName: ClipTool
PackageUrl: https://lolfa0506.github.io/ClipTool/
License: Freeware
ShortDescription: Records in the background while you play – a hotkey saves the last seconds as a clip.
Description: |-
  ClipTool detects your games, records in the background (NVIDIA, AMD, Intel) and saves the last 30 seconds with a hotkey.
  In VALORANT, CS2 and League of Legends it clips kills and aces by itself. Plus: trimming, slow motion, zoom and text,
  exports for Discord, TikTok and YouTube, montages and a weekly best-of.
Tags:
- clips
- gaming
- recorder
- replay
- screen-recorder
- valorant
ReleaseNotesUrl: https://github.com/$repo/releases/tag/v$Version
ManifestType: locale
ManifestVersion: $schema
"@

$utf8 = New-Object System.Text.UTF8Encoding $false
foreach ($f in @(@("$id.yaml", $manifestVersion), @("$id.installer.yaml", $manifestInstaller), @("$id.locale.de-DE.yaml", $manifestDe), @("$id.locale.en-US.yaml", $manifestEn))) {
    [IO.File]::WriteAllText((Join-Path $dir $f[0]), ($f[1] -replace "`r`n", "`n") + "`n", $utf8)
}
Write-Host "Manifest: $dir"
winget validate --manifest $dir
if ($LASTEXITCODE -ne 0) { throw "winget validate failed" }

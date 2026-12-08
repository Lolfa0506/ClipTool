# Prints the path of the ffmpeg.exe that ClipTool ships (build.ps1, msix.ps1): FFmpeg 8.1.1 of gyan.dev,
# downloaded once into %LOCALAPPDATA%\ClipTool-build and checked against its SHA-256.
#
# Why this one: ffmpeg's NVENC needs an NVIDIA driver at least as new as the NVENC API it was built with,
# and the gyan.dev builds take the newest. Those since June 2026 (8.1.2, 9.x) need driver 610 or newer. With
# an older driver NVENC failed ("Driver does not support the required nvenc API version"), ClipTool recorded
# with the processor instead, and the clips stuttered. 8.1.1 needs driver 570 and has all that ClipTool uses
# (gfxcapture with the same options as 9.1). What 9.x does and 8.1.1 not, ClipTool does without: it reads no
# moving WebP (the page sends its first picture as PNG), and crop cuts pictures that grow from the top left
# corner (zoom pulses of montages use overlay). Before a newer one: check that it still needs no newer driver
# (the string "minimum required Nvidia driver for nvenc is ..." in the exe names the version), and run the tests.
#
# CLIPTOOL_FFMPEG overrides it.
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue" # (the progress bar makes the download many times slower)
if ($env:CLIPTOOL_FFMPEG) { return $env:CLIPTOOL_FFMPEG }

$version = "8.1.1"
$zipSha = "49B28C5F16ADDD40239A66949973458769B7056FB7752C30AC0D53389D09A552" # as in winget's Gyan.FFmpeg 8.1.1
$exeSha = "09948D4CDD0650DA6FF5A87577469F2A218DC2615AE379F8F734D24C49DE0F73"
$url = "https://github.com/GyanD/codexffmpeg/releases/download/$version/ffmpeg-$version-full_build.zip"
$dir = Join-Path $env:LOCALAPPDATA "ClipTool-build\ffmpeg-$version"
$exe = Join-Path $dir "ffmpeg.exe"

if ((Test-Path $exe) -and (Get-FileHash $exe -Algorithm SHA256).Hash -eq $exeSha) { return $exe }
New-Item -ItemType Directory $dir -Force | Out-Null
$zip = Join-Path $dir "ffmpeg-$version-full_build.zip"
if (-not (Test-Path $zip) -or (Get-FileHash $zip -Algorithm SHA256).Hash -ne $zipSha) {
    Invoke-WebRequest $url -OutFile $zip -UseBasicParsing
}
if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $zipSha) {
    Remove-Item $zip -Force
    throw "ffmpeg $version from $url has the wrong SHA-256"
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$z = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    $entry = $z.Entries | Where-Object { $_.FullName -like "*/bin/ffmpeg.exe" } | Select-Object -First 1
    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $exe, $true)
} finally {
    $z.Dispose()
}
Remove-Item $zip -Force
if ((Get-FileHash $exe -Algorithm SHA256).Hash -ne $exeSha) { throw "ffmpeg.exe $version has the wrong SHA-256" }
$exe

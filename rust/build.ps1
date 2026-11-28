# Builds the Rust/Tauri ClipTool and its installer: rust\dist\ClipTool-Setup-<version>.exe
# Needs: Rust (winget install Rustlang.Rustup), VS 2022 Build Tools with C++,
#        FFmpeg (winget install Gyan.FFmpeg), Inno Setup 6 (winget install JRSoftware.InnoSetup).
# "Continue": cargo writes progress to stderr, which PowerShell 5.1 would turn into a
# terminating error when output is redirected. Failures are checked via $LASTEXITCODE.
$ErrorActionPreference = "Continue"
Set-Location $PSScriptRoot
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

# Keep local folder names (and so the Windows user name) out of the shipped exe:
# build through a temporary drive letter (Tauri embeds the project path as text) and
# remap the remaining source paths. Encoded flags: the paths may contain spaces.
$drive = "QRSTUVWXYZ".ToCharArray() | Where-Object { -not (Test-Path "$($_):\") } | Select-Object -First 1
if (-not $drive) { throw "no free drive letter for subst" }
subst "$($drive):" $PSScriptRoot
try {
    $env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~" + [char]0x1F + "--remap-path-prefix=$($drive):\=cliptool\"
    Push-Location "$($drive):\src-tauri"
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
    Pop-Location
    subst "$($drive):" /D
    Remove-Item Env:\CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
}
$exe = [IO.File]::ReadAllBytes("$PSScriptRoot\src-tauri\target\release\cliptool.exe")
# Look for the profile path, not the bare user name (that can be part of the public GitHub repo name).
if ([Text.Encoding]::ASCII.GetString($exe).IndexOf($env:USERPROFILE, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
    Write-Warning "exe still contains the user profile path ($env:USERPROFILE)"
}

$ffmpeg = $env:CLIPTOOL_FFMPEG
if (-not $ffmpeg) {
    $ffmpeg = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\Gyan.FFmpeg*\*\bin\ffmpeg.exe" -ErrorAction SilentlyContinue |
        Select-Object -Last 1 -ExpandProperty FullName
}
if (-not $ffmpeg) { throw "ffmpeg.exe not found: set CLIPTOOL_FFMPEG or winget install Gyan.FFmpeg" }

$iscc = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe") |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 not found: winget install JRSoftware.InnoSetup" }
& $iscc /Q "/DFFmpegExe=$ffmpeg" packaging\ClipTool.iss
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed" }

Get-ChildItem dist\ClipTool-Setup-*.exe | Select-Object Name, @{n = "MB"; e = { [math]::Round($_.Length / 1MB) } }

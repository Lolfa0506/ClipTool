# Builds dist\ClipTool (app folder) and dist\ClipTool-Setup-<version>.exe (installer).
# Needs: .venv with requirements-dev.txt, FFmpeg (winget install Gyan.FFmpeg), Inno Setup 6 (winget install JRSoftware.InnoSetup).
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

if (-not (Test-Path .venv\Scripts\python.exe)) {
    python -m venv .venv
    .\.venv\Scripts\python.exe -m pip install -r requirements-dev.txt
}

.\.venv\Scripts\python.exe tools\make_icon.py
.\.venv\Scripts\pyinstaller.exe ClipTool.spec --noconfirm --log-level WARN
if ($LASTEXITCODE -ne 0) { throw "PyInstaller failed" }

$iscc = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe") |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 not found: winget install JRSoftware.InnoSetup" }
& $iscc /Q packaging\ClipTool.iss
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed" }

Get-ChildItem dist\ClipTool-Setup-*.exe | Select-Object Name, @{n = "MB"; e = { [math]::Round($_.Length / 1MB) } }

<#
.SYNOPSIS
    CollieCut Windows x64 Portable ZIP & Inno Setup Installer Packager.

.DESCRIPTION
    1. Builds (or reuses with -SkipBuild) target\release\colliecut.exe.
    2. Verifies strict LGPL-2.1+ compliance via scripts\verify-lgpl.ps1 (source,
       FFmpeg -buildconf, and staged DLLs).
    3. Stages colliecut.exe, LGPL FFmpeg *.dll, assets\colliecut.ico, LICENSE,
       THIRD_PARTY_LICENSES.md, and README.md into target\dist\CollieCut-win64-portable\.
    4. Creates target\dist\CollieCut-win64-portable.zip and reports its size.
    5. Optionally builds the Inno Setup installer (target\dist\CollieCut-Setup-x64.exe)
       when -BuildInstaller is passed or iscc.exe is available on PATH / default location.
#>

param(
    [switch]$SkipBuild,
    [switch]$BuildInstaller,
    [switch]$NoInstaller,
    [string]$FfmpegDir = "",
    [string]$Version = "0.1.0"
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir

# Resolve FFmpeg LGPL directory
if ([string]::IsNullOrWhiteSpace($FfmpegDir)) {
    if (-not [string]::IsNullOrWhiteSpace($env:FFMPEG_DIR)) {
        $FfmpegDir = $env:FFMPEG_DIR
    } else {
        $FfmpegDir = Join-Path $RepoRoot "vendor\ffmpeg-win64-lgpl"
    }
}

$FfmpegBinDir = Join-Path $FfmpegDir "bin"
$FfmpegExe = Join-Path $FfmpegBinDir "ffmpeg.exe"
if (-not (Test-Path $FfmpegBinDir)) {
    throw "FFmpeg LGPL bin directory not found at '$FfmpegBinDir'. Run scripts\setup-windows-ffmpeg-lgpl.ps1 or pass -FfmpegDir."
}

# 1. Verify runtime sources and FFmpeg buildconf before building/staging
$VerifyScript = Join-Path $ScriptDir "verify-lgpl.ps1"
if (Test-Path $FfmpegExe) {
    & $VerifyScript -FfmpegExe $FfmpegExe
} else {
    & $VerifyScript -SourceOnly
}
if ($LASTEXITCODE -ne 0) {
    throw "LGPL verification failed."
}

# 2. Build release binary unless -SkipBuild
if (-not $SkipBuild) {
    Write-Host "==> Building release binary (colliecut.exe)..."
    $env:FFMPEG_DIR = $FfmpegDir
    Push-Location $RepoRoot
    try {
        cargo build --release -p app-egui --bin colliecut
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$ReleaseExe = Join-Path $RepoRoot "target\release\colliecut.exe"
if (-not (Test-Path $ReleaseExe)) {
    throw "Release executable not found at $ReleaseExe"
}

# 3. Stage portable distribution directory
$DistDir = Join-Path $RepoRoot "target\dist"
$StageDir = Join-Path $DistDir "CollieCut-win64-portable"
$ZipPath = Join-Path $DistDir "CollieCut-win64-portable.zip"

if (Test-Path $StageDir) {
    Remove-Item -Recurse -Force $StageDir
}
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

Write-Host "==> Staging portable distribution at $StageDir ..."
Copy-Item -Path $ReleaseExe -Destination (Join-Path $StageDir "colliecut.exe") -Force
Copy-Item -Path (Join-Path $RepoRoot "assets\colliecut.ico") -Destination (Join-Path $StageDir "colliecut.ico") -Force
Copy-Item -Path (Join-Path $RepoRoot "LICENSE") -Destination (Join-Path $StageDir "LICENSE") -Force
Copy-Item -Path (Join-Path $RepoRoot "THIRD_PARTY_LICENSES.md") -Destination (Join-Path $StageDir "THIRD_PARTY_LICENSES.md") -Force
Copy-Item -Path (Join-Path $RepoRoot "README.md") -Destination (Join-Path $StageDir "README.md") -Force

$PluginsSrc = Join-Path $RepoRoot "plugins"
if (Test-Path $PluginsSrc) {
    Copy-Item -Path $PluginsSrc -Destination (Join-Path $StageDir "plugins") -Recurse -Force
    Write-Host "==> Copied bundled plugins/ directory."
}

$Dlls = Get-ChildItem -Path $FfmpegBinDir -Filter "*.dll" -File
if ($Dlls.Count -eq 0) {
    throw "No FFmpeg runtime DLLs found in $FfmpegBinDir"
}
foreach ($Dll in $Dlls) {
    Copy-Item -Path $Dll.FullName -Destination (Join-Path $StageDir $Dll.Name) -Force
}
Write-Host ("==> Copied {0} runtime FFmpeg DLL(s)." -f $Dlls.Count)

# 4. Run strict LGPL verification against the staged directory
& $VerifyScript -DistDir $StageDir
if ($LASTEXITCODE -ne 0) {
    throw "LGPL verification failed on staged directory $StageDir"
}

# 5. Create portable ZIP
if (Test-Path $ZipPath) {
    Remove-Item -Force $ZipPath
}
Write-Host "==> Creating portable ZIP at $ZipPath ..."
Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -CompressionLevel Optimal

$ZipInfo = Get-Item $ZipPath
$ZipSizeMB = [Math]::Round($ZipInfo.Length / 1MB, 2)
Write-Host ("==> Ready: {0} ({1} MB)" -f $ZipPath, $ZipSizeMB)

# 6. Optional Inno Setup installer build
if (-not $NoInstaller) {
    $IsccCmd = Get-Command iscc.exe -ErrorAction SilentlyContinue
    $IsccPath = if ($IsccCmd) { $IsccCmd.Source } else { "" }
    if ([string]::IsNullOrWhiteSpace($IsccPath)) {
        $DefaultIscc = "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
        if (Test-Path $DefaultIscc) {
            $IsccPath = $DefaultIscc
        }
    }

    if ([string]::IsNullOrWhiteSpace($IsccPath)) {
        if ($BuildInstaller) {
            throw "Inno Setup compiler (iscc.exe) was not found on PATH or at 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe'."
        } else {
            Write-Host "Note: Inno Setup (iscc.exe) not found; skipping installer build. Pass -BuildInstaller after installing Inno Setup 6."
        }
    } else {
        $IssPath = Join-Path $RepoRoot "packaging\windows\colliecut.iss"
        Write-Host "==> Building Inno Setup installer via $IsccPath ..."
        & $IsccPath "/DMyAppVersion=$Version" "/DStageDir=$StageDir" "/DOutputDir=$DistDir" $IssPath
        if ($LASTEXITCODE -ne 0) {
            throw "Inno Setup compiler failed with exit code $LASTEXITCODE"
        }
        $SetupExe = Join-Path $DistDir "CollieCut-Setup-x64.exe"
        if (Test-Path $SetupExe) {
            $SetupInfo = Get-Item $SetupExe
            $SetupSizeMB = [Math]::Round($SetupInfo.Length / 1MB, 2)
            Write-Host ("==> Ready: {0} ({1} MB)" -f $SetupExe, $SetupSizeMB)
        }
    }
}

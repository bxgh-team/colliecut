param(
    [string]$VersionTag = "latest",
    [string]$AssetUrl = ""
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir
$VendorRoot = Join-Path $RepoRoot "vendor"
$InstallDir = Join-Path $VendorRoot "ffmpeg-win64-lgpl"
$TempZip = Join-Path ([System.IO.Path]::GetTempPath()) "ffmpeg-win64-lgpl-shared.zip"
$ExtractStage = Join-Path ([System.IO.Path]::GetTempPath()) "ffmpeg-win64-lgpl-stage"

if ([string]::IsNullOrWhiteSpace($AssetUrl)) {
    Write-Host "Resolving BtbN FFmpeg 8.x win64-lgpl-shared release asset..."
    $ReleaseApi = "https://api.github.com/repos/BtbN/FFmpeg-Builds/releases/tags/$VersionTag"
    try {
        $Release = Invoke-RestMethod -Uri $ReleaseApi -Headers @{ "User-Agent" = "CollieCut-Setup" }
        $Asset = $Release.assets | Where-Object {
            $_.name -match "^ffmpeg-n8\..*-win64-lgpl-shared-8\..*\.zip$"
        } | Select-Object -First 1

        if (-not $Asset) {
            $Asset = $Release.assets | Where-Object {
                $_.name -match "win64-lgpl-shared.*\.zip$" -and $_.name -notmatch "(^|[-_])gpl"
            } | Select-Object -First 1
        }

        if ($Asset) {
            $AssetUrl = $Asset.browser_download_url
        }
    } catch {
        Write-Warning "GitHub API lookup failed ($_); falling back to canonical FFmpeg 8.0 asset URL."
    }

    if ([string]::IsNullOrWhiteSpace($AssetUrl)) {
        $AssetUrl = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n8.0-latest-win64-lgpl-shared-8.0.zip"
    }
}

Write-Host "Downloading LGPL FFmpeg archive from $AssetUrl ..."
Invoke-WebRequest -Uri $AssetUrl -OutFile $TempZip

if (Test-Path $ExtractStage) {
    Remove-Item -Recurse -Force $ExtractStage
}
New-Item -ItemType Directory -Force -Path $ExtractStage | Out-Null
Expand-Archive -Path $TempZip -DestinationPath $ExtractStage -Force

$ExtractedRoot = Get-ChildItem -Path $ExtractStage -Directory | Select-Object -First 1
if (-not $ExtractedRoot) {
    throw "Archive did not contain a top-level FFmpeg directory."
}

New-Item -ItemType Directory -Force -Path $VendorRoot | Out-Null
if (Test-Path $InstallDir) {
    Remove-Item -Recurse -Force $InstallDir
}
Move-Item -Path $ExtractedRoot.FullName -Destination $InstallDir

Remove-Item -Force $TempZip -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force $ExtractStage -ErrorAction SilentlyContinue

$FfmpegExe = Join-Path $InstallDir "bin\ffmpeg.exe"
if (-not (Test-Path $FfmpegExe)) {
    throw "Expected ffmpeg.exe at $FfmpegExe, but it was not found."
}

Write-Host "Verifying strict-LGPL build configuration..."
$BuildConf = (& $FfmpegExe -hide_banner -buildconf) | Out-String
if ($LASTEXITCODE -ne 0) {
    throw "ffmpeg -buildconf failed with exit code $LASTEXITCODE"
}

foreach ($Forbidden in @("--enable-gpl", "--enable-nonfree", "--enable-libx264", "--enable-libx265")) {
    if ($BuildConf -match [Regex]::Escape($Forbidden)) {
        throw "LGPL compliance check FAILED: found forbidden '$Forbidden' in ffmpeg -buildconf!"
    }
}
Write-Host "Verified: ffmpeg -buildconf contains none of --enable-gpl, --enable-nonfree, --enable-libx264, or --enable-libx265."

$BinDir = Join-Path $InstallDir "bin"
$ReleaseDir = Join-Path $RepoRoot "target\release"
$CollieCutExe = Join-Path $ReleaseDir "colliecut.exe"
$SpikeExe = Join-Path $ReleaseDir "spike-app.exe"
if ((Test-Path $CollieCutExe) -or (Test-Path $SpikeExe)) {
    $Targets = @()
    if (Test-Path $CollieCutExe) { $Targets += $CollieCutExe }
    if (Test-Path $SpikeExe) { $Targets += $SpikeExe }
    Write-Host ("Copying runtime FFmpeg DLLs next to {0} ..." -f ($Targets -join ", "))
    Copy-Item -Path (Join-Path $BinDir "*.dll") -Destination $ReleaseDir -Force
} else {
    Write-Host "Note: target\release\colliecut.exe not built yet; re-run this script after 'cargo build --release -p app-egui --bin colliecut' or add bin to PATH."
}

Write-Host ""
Write-Host "FFmpeg LGPL 8.x installed at: $InstallDir"
Write-Host "Run these commands in PowerShell before building/running CollieCut:"
Write-Host "  `$env:FFMPEG_DIR = `"$InstallDir`""
Write-Host "  `$env:PATH = `"$BinDir;`$env:PATH`""
Write-Host ""
Write-Host "Tip: If running scripts\gen-test-fixtures.ps1 without hardware 10-bit HEVC support,"
Write-Host "set `$env:FFMPEG_BIN to a separate dev ffmpeg.exe while keeping `$env:FFMPEG_DIR above."

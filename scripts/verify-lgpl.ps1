<#
.SYNOPSIS
    CollieCut Automated LGPL-2.1+ Compliance Verifier (Windows PowerShell).

.DESCRIPTION
    1. Audits all runtime Rust source files under crates\ (excluding tests\, #[cfg(test)]
       items/blocks, comments, and the FORBIDDEN_GPL_ENCODERS constant) to assert zero
       references to libx264, libx264rgb, libx265, --enable-gpl, or --enable-nonfree.
    2. Optional -FfmpegExe <path>: runs `ffmpeg.exe -hide_banner -buildconf` and fails if
       --enable-gpl, --enable-nonfree, libx264, or libx265 are present.
    3. Optional -DistDir <path>: verifies no libx264* / libx265* DLLs are bundled, checks
       any bundled ffmpeg.exe -buildconf, and inspects PE imports if dumpbin/llvm-objdump
       is available.
#>

param(
    [switch]$SourceOnly,
    [string]$SourceDir = "",
    [string]$FfmpegExe = "",
    [string]$DistDir = ""
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir

function Test-RuntimeSources {
    $CratesDir = if ([string]::IsNullOrWhiteSpace($SourceDir)) { Join-Path $RepoRoot "crates" } else { $SourceDir }
    if (-not (Test-Path $CratesDir)) {
        throw "Source directory not found at $CratesDir"
    }

    $Files = Get-ChildItem -Path $CratesDir -Recurse -Filter "*.rs" -File | Where-Object {
        $_.FullName -notmatch "[\\/]tests[\\/]"
    } | Sort-Object FullName

    $Violations = New-Object System.Collections.Generic.List[string]
    $ForbiddenRegex = '(libx264rgb|libx264|libx265|--enable-gpl|--enable-nonfree)'

    foreach ($File in $Files) {
        $RelPath = if ($File.FullName.StartsWith($RepoRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
            $File.FullName.Substring($RepoRoot.Length).TrimStart('\', '/')
        } else {
            $File.FullName
        }
        $Lines = Get-Content -Path $File.FullName -Encoding UTF8

        $InBlockComment = $false
        $PendingCfgTest = $false
        $CfgIsBlock = $false
        $ParenDepth = 0
        $InCfgTest = $false
        $BraceDepth = 0

        for ($LineIdx = 0; $LineIdx -lt $Lines.Count; $LineIdx++) {
            $Raw = $Lines[$LineIdx]
            $CleanBuilder = New-Object System.Text.StringBuilder
            $i = 0
            $n = $Raw.Length
            while ($i -lt $n) {
                $Two = if ($i + 1 -lt $n) { $Raw.Substring($i, 2) } else { "" }
                if ($InBlockComment) {
                    if ($Two -eq "*/") {
                        $InBlockComment = $false
                        $i += 2
                    } else {
                        $i += 1
                    }
                } else {
                    if ($Two -eq "/*") {
                        $InBlockComment = $true
                        $i += 2
                    } elseif ($Two -eq "//") {
                        break
                    } else {
                        [void]$CleanBuilder.Append($Raw[$i])
                        $i += 1
                    }
                }
            }

            $Clean = $CleanBuilder.ToString()

            if (-not $InCfgTest -and $Clean -match '#\[\s*cfg\s*\(\s*test\s*\)\s*\]') {
                $PendingCfgTest = $true
                $CfgIsBlock = $false
                $ParenDepth = 0
                $Clean = [Regex]::Replace($Clean, '#\[\s*cfg\s*\(\s*test\s*\)\s*\]', '')
            }

            if ($PendingCfgTest -or $InCfgTest) {
                $Opens = ([Regex]::Matches($Clean, '\{')).Count
                $Closes = ([Regex]::Matches($Clean, '\}')).Count
                if ($PendingCfgTest) {
                    $POpen = ([Regex]::Matches($Clean, '[\(\[]')).Count
                    $PClose = ([Regex]::Matches($Clean, '[\)\]]')).Count
                    $ParenDepth = [Math]::Max(0, $ParenDepth + $POpen - $PClose)
                    if ($Clean -match '(^|[^A-Za-z0-9_])(fn|mod|impl|trait)([^A-Za-z0-9_]|$)') {
                        $CfgIsBlock = $true
                    }
                    if ($Opens -gt 0) {
                        $InCfgTest = $true
                        $PendingCfgTest = $false
                        $CfgIsBlock = $false
                        $ParenDepth = 0
                        $BraceDepth = $Opens - $Closes
                        if ($BraceDepth -le 0) {
                            $InCfgTest = $false
                            $BraceDepth = 0
                        }
                        continue
                    } elseif ($Closes -gt 0) {
                        # Enclosing struct/block closed before any { opened for this #[cfg(test)] item
                        $PendingCfgTest = $false
                        $CfgIsBlock = $false
                        $ParenDepth = 0
                    } elseif ($ParenDepth -eq 0 -and $Clean.Contains(';')) {
                        $PendingCfgTest = $false
                        $CfgIsBlock = $false
                        continue
                    } elseif (-not $CfgIsBlock -and $ParenDepth -eq 0 -and $Clean.Contains(',')) {
                        # Struct field, enum variant, or struct literal field ending with comma
                        $PendingCfgTest = $false
                        $CfgIsBlock = $false
                        continue
                    } else {
                        continue
                    }
                } else {
                    $BraceDepth += ($Opens - $Closes)
                    if ($BraceDepth -le 0) {
                        $InCfgTest = $false
                        $BraceDepth = 0
                    }
                    continue
                }
            }

            if ($Clean -match 'const\s+FORBIDDEN_GPL_ENCODERS') {
                continue
            }

            if ($Clean -match $ForbiddenRegex) {
                $Violations.Add(("{0}:{1}: {2}" -f $RelPath, ($LineIdx + 1), $Raw))
            }
        }
    }

    if ($Violations.Count -gt 0) {
        Write-Error ("LGPL SOURCE CHECK FAILED: Forbidden GPL encoder/flag references found in runtime code:`n" + ($Violations -join "`n"))
        exit 1
    }

    Write-Host ("[OK] LGPL source check passed ({0} runtime Rust source files scanned, 0 GPL violations)." -f $Files.Count)
}

function Test-FfmpegBuildConf {
    param([string]$ExePath)

    if (-not (Test-Path $ExePath)) {
        throw "FFmpeg executable not found: $ExePath"
    }

    $BuildConf = (& $ExePath -hide_banner -buildconf 2>&1) | Out-String
    if ($LASTEXITCODE -ne 0) {
        throw "ffmpeg -buildconf failed with exit code $LASTEXITCODE for $ExePath"
    }

    $Failed = $false
    foreach ($Forbidden in @("--enable-gpl", "--enable-nonfree", "--enable-libx264", "--enable-libx265")) {
        if ($BuildConf -match [Regex]::Escape($Forbidden)) {
            Write-Error "LGPL FFMPEG CHECK FAILED: Found forbidden '$Forbidden' in $ExePath -buildconf"
            $Failed = $true
        }
    }

    if ($Failed) {
        exit 1
    }

    Write-Host "[OK] LGPL FFmpeg check passed ($ExePath): no --enable-gpl, --enable-nonfree, --enable-libx264, or --enable-libx265."
}

function Test-DistDirectory {
    param([string]$DirPath)

    if (-not (Test-Path $DirPath -PathType Container)) {
        throw "Dist directory not found: $DirPath"
    }

    $Dlls = Get-ChildItem -Path $DirPath -Recurse -Filter "*.dll" -File
    $BadDlls = $Dlls | Where-Object { $_.Name -match '(^|[-_.])(lib)?x26[45]' }
    if ($BadDlls) {
        $Names = ($BadDlls | ForEach-Object { $_.FullName }) -join "`n"
        throw "LGPL DIST CHECK FAILED: Forbidden GPL DLLs bundled in ${DirPath}:`n$Names"
    }

    $Dumpbin = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    $LlvmObjdump = Get-Command llvm-objdump.exe -ErrorAction SilentlyContinue
    $PeTargets = Get-ChildItem -Path $DirPath -Recurse -Include "*.exe", "*.dll" -File

    foreach ($Pe in $PeTargets) {
        if ($Dumpbin) {
            $Imports = (& $Dumpbin.Source /dependents $Pe.FullName 2>&1) | Out-String
            if ($Imports -match '(?i)(libx264|libx265)') {
                throw "LGPL DIST CHECK FAILED: $($Pe.FullName) imports forbidden GPL DLL (libx264/libx265)."
            }
        } elseif ($LlvmObjdump) {
            $Imports = (& $LlvmObjdump.Source -p $Pe.FullName 2>&1) | Out-String
            if ($Imports -match '(?i)DLL Name:.*(libx264|libx265)') {
                throw "LGPL DIST CHECK FAILED: $($Pe.FullName) imports forbidden GPL DLL (libx264/libx265)."
            }
        }
    }

    $BundledFfmpeg = Get-ChildItem -Path $DirPath -Recurse -Filter "ffmpeg.exe" -File | Select-Object -First 1
    if ($BundledFfmpeg) {
        Test-FfmpegBuildConf -ExePath $BundledFfmpeg.FullName
    }

    Write-Host ("[OK] LGPL dist check passed ({0}: {1} DLL(s) inspected, 0 libx264/libx265 DLLs)." -f $DirPath, $Dlls.Count)
}

Test-RuntimeSources

if (-not $SourceOnly) {
    if (-not [string]::IsNullOrWhiteSpace($FfmpegExe)) {
        Test-FfmpegBuildConf -ExePath $FfmpegExe
    }
    if (-not [string]::IsNullOrWhiteSpace($DistDir)) {
        Test-DistDirectory -DirPath $DistDir
    }
}

exit 0

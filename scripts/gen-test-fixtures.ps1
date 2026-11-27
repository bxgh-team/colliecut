$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir
$OutDir = Join-Path $RepoRoot "target\test-fixtures"
$FfmpegBin = if ($env:FFMPEG_BIN) { $env:FFMPEG_BIN } else { "ffmpeg" }

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

Write-Host "Probing available video encoders via '$FfmpegBin -hide_banner -encoders'..."
$EncodersOutput = (& $FfmpegBin -hide_banner -encoders) | Out-String
if ($LASTEXITCODE -ne 0) {
    throw "Failed to probe encoders via '$FfmpegBin -hide_banner -encoders' (exit code $LASTEXITCODE)."
}

function Test-HasEncoder {
    param([string]$EncoderName)
    return ($EncodersOutput -match "(?m)^\s*V\S*\s+$([Regex]::Escape($EncoderName))\b")
}

function Test-EncoderWorks {
    param(
        [string]$EncoderName,
        [string[]]$ExtraArgs
    )
    if (-not (Test-HasEncoder $EncoderName)) {
        return $false
    }
    $ProbeArgs = @(
        "-hide_banner", "-loglevel", "error",
        "-f", "lavfi", "-i", "color=c=black:s=256x256:r=30:d=0.05",
        "-frames:v", "1",
        "-c:v", $EncoderName
    ) + $ExtraArgs + @("-f", "null", "-")

    $PrevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        & $FfmpegBin @ProbeArgs 2>$null | Out-Null
        return ($LASTEXITCODE -eq 0)
    } finally {
        $ErrorActionPreference = $PrevEap
    }
}

function Select-H264Encoder {
    $Candidates = @(
        @{ Name = "libx264"; Probe = @("-pix_fmt", "yuv420p", "-preset", "ultrafast", "-crf", "24") },
        @{ Name = "h264_qsv"; Probe = @("-pix_fmt", "nv12", "-b:v", "8M") },
        @{ Name = "h264_mf"; Probe = @("-pix_fmt", "nv12", "-b:v", "8M") },
        @{ Name = "libopenh264"; Probe = @("-pix_fmt", "yuv420p", "-b:v", "8M") }
    )
    foreach ($Candidate in $Candidates) {
        if (Test-EncoderWorks -EncoderName $Candidate.Name -ExtraArgs $Candidate.Probe) {
            return $Candidate.Name
        }
    }
    return $null
}

function Select-Hevc8BitEncoder {
    $Candidates = @(
        @{ Name = "libx265"; Probe = @("-pix_fmt", "yuv420p", "-preset", "ultrafast", "-crf", "26", "-x265-params", "log-level=error") },
        @{ Name = "hevc_qsv"; Probe = @("-pix_fmt", "nv12", "-b:v", "8M") },
        @{ Name = "hevc_mf"; Probe = @("-pix_fmt", "nv12", "-b:v", "8M") }
    )
    foreach ($Candidate in $Candidates) {
        if (Test-EncoderWorks -EncoderName $Candidate.Name -ExtraArgs $Candidate.Probe) {
            return $Candidate.Name
        }
    }
    return $null
}

function Select-Hevc10BitEncoder {
    $Candidates = @(
        @{ Name = "libx265"; Probe = @("-pix_fmt", "yuv420p10le", "-preset", "ultrafast", "-crf", "26", "-x265-params", "log-level=error") },
        @{ Name = "hevc_qsv"; Probe = @("-pix_fmt", "p010le", "-profile:v", "main10", "-b:v", "10M") },
        @{ Name = "hevc_mf"; Probe = @("-pix_fmt", "p010le", "-b:v", "10M") }
    )
    foreach ($Candidate in $Candidates) {
        if (Test-EncoderWorks -EncoderName $Candidate.Name -ExtraArgs $Candidate.Probe) {
            return $Candidate.Name
        }
    }
    return $null
}

$H264Encoder = Select-H264Encoder
if (-not $H264Encoder) {
    [Console]::Error.WriteLine("ERROR: No usable H.264 encoder was found in '$FfmpegBin' (tried: libx264, h264_qsv, h264_mf, libopenh264).")
    [Console]::Error.WriteLine("Set `$env:FFMPEG_BIN to a full development ffmpeg.exe (keeping `$env:FFMPEG_DIR pointed at vendor\ffmpeg-win64-lgpl) and re-run:")
    [Console]::Error.WriteLine('  $env:FFMPEG_BIN = "C:\path\to\dev-ffmpeg\bin\ffmpeg.exe"')
    [Console]::Error.WriteLine('  .\scripts\gen-test-fixtures.ps1')
    exit 1
}

$Hevc8Encoder = Select-Hevc8BitEncoder
if (-not $Hevc8Encoder) {
    [Console]::Error.WriteLine("ERROR: No usable 8-bit HEVC encoder was found in '$FfmpegBin' (tried: libx265, hevc_qsv, hevc_mf).")
    [Console]::Error.WriteLine("The strict-LGPL FFmpeg build installed by setup-windows-ffmpeg-lgpl.ps1 excludes GPL libx265.")
    [Console]::Error.WriteLine("Set `$env:FFMPEG_BIN to a full development ffmpeg.exe and re-run:")
    [Console]::Error.WriteLine('  $env:FFMPEG_BIN = "C:\path\to\dev-ffmpeg\bin\ffmpeg.exe"')
    [Console]::Error.WriteLine('  .\scripts\gen-test-fixtures.ps1')
    exit 1
}

$Hevc10Encoder = Select-Hevc10BitEncoder
if (-not $Hevc10Encoder) {
    [Console]::Error.WriteLine("ERROR: No usable 10-bit HEVC encoder was found in '$FfmpegBin' (tried: libx265, hevc_qsv, hevc_mf).")
    [Console]::Error.WriteLine("Generating 4k_hevc_10bit_hlg.mp4 requires a 10-bit HEVC encoder, and the strict-LGPL FFmpeg build excludes GPL libx265.")
    [Console]::Error.WriteLine("Set `$env:FFMPEG_BIN to a full development ffmpeg.exe (keeping `$env:FFMPEG_DIR pointed at vendor\ffmpeg-win64-lgpl) and re-run:")
    [Console]::Error.WriteLine('  $env:FFMPEG_BIN = "C:\path\to\dev-ffmpeg\bin\ffmpeg.exe"')
    [Console]::Error.WriteLine('  .\scripts\gen-test-fixtures.ps1')
    exit 1
}

Write-Host "Selected encoders: H.264=$H264Encoder, HEVC-8bit=$Hevc8Encoder, HEVC-10bit=$Hevc10Encoder"
Write-Host "Generating synthetic Phase 0 test fixtures in $OutDir..."

function Get-H264VideoArgs {
    param([string]$EncoderName, [int]$Crf)
    switch ($EncoderName) {
        "libx264"     { return @("-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "30", "-preset", "ultrafast", "-crf", "$Crf") }
        "h264_qsv"    { return @("-c:v", "h264_qsv", "-pix_fmt", "nv12", "-g", "30", "-b:v", "12M") }
        "h264_mf"     { return @("-c:v", "h264_mf", "-pix_fmt", "nv12", "-g", "30", "-b:v", "12M") }
        "libopenh264" { return @("-c:v", "libopenh264", "-pix_fmt", "yuv420p", "-g", "30", "-b:v", "12M") }
        default       { throw "Unsupported H.264 encoder: $EncoderName" }
    }
}

function Get-Hevc8VideoArgs {
    param([string]$EncoderName)
    switch ($EncoderName) {
        "libx265"  { return @("-c:v", "libx265", "-pix_fmt", "yuv420p", "-tag:v", "hvc1", "-preset", "ultrafast", "-crf", "26", "-x265-params", "keyint=30:log-level=error") }
        "hevc_qsv" { return @("-c:v", "hevc_qsv", "-pix_fmt", "nv12", "-tag:v", "hvc1", "-g", "30", "-b:v", "10M") }
        "hevc_mf"  { return @("-c:v", "hevc_mf", "-pix_fmt", "nv12", "-tag:v", "hvc1", "-g", "30", "-b:v", "10M") }
        default    { throw "Unsupported 8-bit HEVC encoder: $EncoderName" }
    }
}

function Get-Hevc10HlgVideoArgs {
    param([string]$EncoderName)
    switch ($EncoderName) {
        "libx265" {
            return @(
                "-c:v", "libx265", "-pix_fmt", "yuv420p10le", "-tag:v", "hvc1", "-preset", "ultrafast", "-crf", "26",
                "-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc",
                "-x265-params", "keyint=30:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc:log-level=error"
            )
        }
        "hevc_qsv" {
            return @(
                "-c:v", "hevc_qsv", "-pix_fmt", "p010le", "-profile:v", "main10", "-tag:v", "hvc1", "-g", "30", "-b:v", "12M",
                "-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc"
            )
        }
        "hevc_mf" {
            return @(
                "-c:v", "hevc_mf", "-pix_fmt", "p010le", "-tag:v", "hvc1", "-g", "30", "-b:v", "12M",
                "-color_primaries", "bt2020", "-color_trc", "arib-std-b67", "-colorspace", "bt2020nc"
            )
        }
        default { throw "Unsupported 10-bit HEVC encoder: $EncoderName" }
    }
}

function Invoke-Ffmpeg {
    param([string[]]$Arguments)
    & $FfmpegBin @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "ffmpeg exited with code $LASTEXITCODE"
    }
}

# 1. 4k_h264_30.mp4: 3840x2160, 30fps, H.264, 48 kHz 1 kHz 50 ms click every 1.0s
Invoke-Ffmpeg (@(
    "-y", "-hide_banner", "-loglevel", "error",
    "-f", "lavfi", "-i", "testsrc2=size=3840x2160:rate=30:duration=4",
    "-f", "lavfi", "-i", "aevalsrc=if(lt(mod(t\,1)\,0.05)\,0.7*sin(2*PI*1000*t)\,0)|if(lt(mod(t\,1)\,0.05)\,0.7*sin(2*PI*1000*t)\,0):s=48000:c=stereo:d=4"
) + (Get-H264VideoArgs -EncoderName $H264Encoder -Crf 24) + @(
    "-c:a", "aac", "-ar", "48000", "-ac", "2", "-b:a", "128k",
    "-movflags", "+faststart",
    (Join-Path $OutDir "4k_h264_30.mp4")
))

# 2. 4k_hevc_8bit_30.mp4: 3840x2160, 30fps, 8-bit HEVC, 48 kHz tone
Invoke-Ffmpeg (@(
    "-y", "-hide_banner", "-loglevel", "error",
    "-f", "lavfi", "-i", "testsrc2=size=3840x2160:rate=30:duration=4",
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=4"
) + (Get-Hevc8VideoArgs -EncoderName $Hevc8Encoder) + @(
    "-c:a", "aac", "-ar", "48000", "-ac", "2", "-b:a", "128k",
    "-movflags", "+faststart",
    (Join-Path $OutDir "4k_hevc_8bit_30.mp4")
))

# 3. 4k_hevc_10bit_hlg.mp4: 3840x2160, 30fps, 10-bit HEVC BT.2020 HLG
Invoke-Ffmpeg (@(
    "-y", "-hide_banner", "-loglevel", "error",
    "-f", "lavfi", "-i", "testsrc2=size=3840x2160:rate=30:duration=4",
    "-f", "lavfi", "-i", "sine=frequency=523.25:sample_rate=48000:duration=4"
) + (Get-Hevc10HlgVideoArgs -EncoderName $Hevc10Encoder) + @(
    "-c:a", "aac", "-ar", "48000", "-ac", "2", "-b:a", "128k",
    "-movflags", "+faststart",
    (Join-Path $OutDir "4k_hevc_10bit_hlg.mp4")
))

# 4. vfr_phone_sim.mp4: 1920x1080, variable frame timestamps via setpts, H.264, 44.1 kHz audio
Invoke-Ffmpeg (@(
    "-y", "-hide_banner", "-loglevel", "error",
    "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30:duration=4",
    "-f", "lavfi", "-i", "sine=frequency=660:sample_rate=44100:duration=4",
    "-vf", "settb=1/1000,setpts=(N+0.35*sin(N))/30/TB",
    "-fps_mode", "vfr",
    "-enc_time_base", "1/1000",
    "-video_track_timescale", "1000"
) + (Get-H264VideoArgs -EncoderName $H264Encoder -Crf 23) + @(
    "-c:a", "aac", "-ar", "44100", "-ac", "2", "-b:a", "128k",
    "-movflags", "+faststart",
    (Join-Path $OutDir "vfr_phone_sim.mp4")
))

# 5. silent_video.mp4: 1280x720, 30fps, H.264, no audio stream
Invoke-Ffmpeg (@(
    "-y", "-hide_banner", "-loglevel", "error",
    "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30:duration=4",
    "-an"
) + (Get-H264VideoArgs -EncoderName $H264Encoder -Crf 23) + @(
    "-movflags", "+faststart",
    (Join-Path $OutDir "silent_video.mp4")
))

Write-Host "Generated all 5 fixtures in $OutDir"

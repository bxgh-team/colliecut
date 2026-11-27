#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
OUT_DIR="${REPO_ROOT}/target/test-fixtures"

FFMPEG_BIN="${FFMPEG_BIN:-ffmpeg}"
mkdir -p "${OUT_DIR}"

echo "Generating synthetic Phase 0 test fixtures in ${OUT_DIR}..."

# 1. 4k_h264_30.mp4: 3840x2160, 30fps, yuv420p, H.264, 48 kHz 1 kHz 50 ms click every 1.0s
"${FFMPEG_BIN}" -y -hide_banner -loglevel error \
  -f lavfi -i "testsrc2=size=3840x2160:rate=30:duration=4" \
  -f lavfi -i "aevalsrc=if(lt(mod(t\,1)\,0.05)\,0.7*sin(2*PI*1000*t)\,0)|if(lt(mod(t\,1)\,0.05)\,0.7*sin(2*PI*1000*t)\,0):s=48000:c=stereo:d=4" \
  -c:v libx264 -pix_fmt yuv420p -g 30 -preset ultrafast -crf 24 \
  -c:a aac -ar 48000 -ac 2 -b:a 128k \
  -movflags +faststart \
  "${OUT_DIR}/4k_h264_30.mp4"

# 2. 4k_hevc_8bit_30.mp4: 3840x2160, 30fps, yuv420p, HEVC, 48 kHz tone
"${FFMPEG_BIN}" -y -hide_banner -loglevel error \
  -f lavfi -i "testsrc2=size=3840x2160:rate=30:duration=4" \
  -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=4" \
  -c:v libx265 -pix_fmt yuv420p -tag:v hvc1 -preset ultrafast -crf 26 \
  -x265-params "keyint=30:log-level=error" \
  -c:a aac -ar 48000 -ac 2 -b:a 128k \
  -movflags +faststart \
  "${OUT_DIR}/4k_hevc_8bit_30.mp4"

# 3. 4k_hevc_10bit_hlg.mp4: 3840x2160, 30fps, yuv420p10le, HEVC BT.2020 HLG
"${FFMPEG_BIN}" -y -hide_banner -loglevel error \
  -f lavfi -i "testsrc2=size=3840x2160:rate=30:duration=4" \
  -f lavfi -i "sine=frequency=523.25:sample_rate=48000:duration=4" \
  -c:v libx265 -pix_fmt yuv420p10le -tag:v hvc1 -preset ultrafast -crf 26 \
  -color_primaries bt2020 -color_trc arib-std-b67 -colorspace bt2020nc \
  -x265-params "keyint=30:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc:log-level=error" \
  -c:a aac -ar 48000 -ac 2 -b:a 128k \
  -movflags +faststart \
  "${OUT_DIR}/4k_hevc_10bit_hlg.mp4"

# 4. vfr_phone_sim.mp4: 1920x1080, variable frame timestamps via setpts, H.264, 44.1 kHz audio
"${FFMPEG_BIN}" -y -hide_banner -loglevel error \
  -f lavfi -i "testsrc2=size=1920x1080:rate=30:duration=4" \
  -f lavfi -i "sine=frequency=660:sample_rate=44100:duration=4" \
  -vf "settb=1/1000,setpts=(N+0.35*sin(N))/30/TB" \
  -fps_mode vfr \
  -enc_time_base 1/1000 \
  -video_track_timescale 1000 \
  -c:v libx264 -pix_fmt yuv420p -g 30 -preset ultrafast -crf 23 \
  -c:a aac -ar 44100 -ac 2 -b:a 128k \
  -movflags +faststart \
  "${OUT_DIR}/vfr_phone_sim.mp4"

# 5. silent_video.mp4: 1280x720, 30fps, H.264, no audio stream
"${FFMPEG_BIN}" -y -hide_banner -loglevel error \
  -f lavfi -i "testsrc2=size=1280x720:rate=30:duration=4" \
  -an \
  -c:v libx264 -pix_fmt yuv420p -g 30 -preset ultrafast -crf 23 \
  -movflags +faststart \
  "${OUT_DIR}/silent_video.mp4"

echo "Generated all 5 fixtures in ${OUT_DIR}"

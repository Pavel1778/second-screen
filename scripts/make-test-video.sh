#!/usr/bin/env bash
# Generates deterministic H.264 Annex B test clips with GStreamer.
#
# The clips exist so the Windows client can be judged before any network code
# exists: colour bars for BT.709, small text for readability, motion for latency,
# fine detail for decoder throughput.
#
# Usage:
#   scripts/make-test-video.sh --width 1920 --height 1080 --fps 30 \
#       --seconds 10 --pattern smpte100 --text "second-screen" --out test.h264
set -u

width=1920
height=1080
fps=30
seconds=10
pattern=smpte100
text="second-screen 1920x1080"
out="test.h264"
bitrate=4000
key_int=60

while [ $# -gt 0 ]; do
    case "$1" in
        --width) width="$2"; shift 2 ;;
        --height) height="$2"; shift 2 ;;
        --fps) fps="$2"; shift 2 ;;
        --seconds) seconds="$2"; shift 2 ;;
        --pattern) pattern="$2"; shift 2 ;;
        --text) text="$2"; shift 2 ;;
        --out) out="$2"; shift 2 ;;
        --bitrate) bitrate="$2"; shift 2 ;;
        --key-int) key_int="$2"; shift 2 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

if ! command -v gst-launch-1.0 >/dev/null 2>&1; then
    echo "gst-launch-1.0 not found; install gstreamer1.0-tools" >&2
    exit 1
fi

# textoverlay lives in gstreamer1.0-x on Debian (the pango plugin needs X libs),
# which is easy to miss; check up front instead of failing mid-pipeline.
missing=""
for element in videotestsrc textoverlay x264enc h264parse; do
    gst-inspect-1.0 "$element" >/dev/null 2>&1 || missing="$missing $element"
done
if [ -n "$missing" ]; then
    echo "missing GStreamer elements:$missing" >&2
    echo "on Debian: apt install gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly gstreamer1.0-x fonts-dejavu-core" >&2
    exit 1
fi

frames=$((seconds * fps))
if [ "$frames" -le 0 ]; then
    echo "seconds and fps must be positive" >&2
    exit 2
fi

# Two text layers: a large caption and a small line, because readable small text
# is an explicit acceptance criterion.
gst-launch-1.0 -q -e \
    videotestsrc pattern="$pattern" num-buffers="$frames" ! \
    "video/x-raw,format=I420,width=${width},height=${height},framerate=${fps}/1,colorimetry=bt709" ! \
    textoverlay text="$text" valignment=top halignment=left \
        font-desc="Sans 28" shaded-background=true ! \
    textoverlay text="tiny text 0123456789 abcdefg - qpWy" valignment=bottom halignment=left \
        font-desc="Sans 10" shaded-background=true ! \
    x264enc tune=zerolatency bframes=0 rc-lookahead=0 speed-preset=veryfast \
        bitrate="$bitrate" key-int-max="$key_int" ! \
    h264parse ! "video/x-h264,stream-format=byte-stream,alignment=au" ! \
    filesink location="$out" || {
    echo "encoding failed" >&2
    exit 1
}

printf 'wrote %s (%s bytes, %sx%s@%s, %ss, %s pattern)\n' \
    "$out" "$(wc -c <"$out")" "$width" "$height" "$fps" "$seconds" "$pattern"

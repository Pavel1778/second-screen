#!/usr/bin/env bash
# Tests the parsing logic of scripts/probe-linux.sh against a fake sysfs tree.
# Containers often expose an empty /sys/class, so this is the only way to check
# the display and network parsing without the user's machine.
set -u

here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

failures=0
check() {
    local description="$1" pattern="$2" file="$3"
    if grep -q -- "$pattern" "$file"; then
        printf 'ok   %s\n' "$description"
    else
        printf 'FAIL %s (pattern: %s)\n' "$description" "$pattern"
        failures=$((failures + 1))
    fi
}
check_absent() {
    local description="$1" pattern="$2" file="$3"
    if grep -qE -- "$pattern" "$file"; then
        printf 'FAIL %s (found: %s)\n' "$description" "$pattern"
        failures=$((failures + 1))
    else
        printf 'ok   %s\n' "$description"
    fi
}

class="$tmp/sys/class"

mkdir -p "$class/drm/card1-HDMI-A-1" "$class/drm/card1-eDP-1" "$class/net/eth0" "$class/net/wlan0/wireless"
printf 'connected\n' >"$class/drm/card1-HDMI-A-1/status"
printf 'enabled\n' >"$class/drm/card1-HDMI-A-1/enabled"
printf '1920x1080\n2560x1440\n1280x720\n' >"$class/drm/card1-HDMI-A-1/modes"
printf 'disconnected\n' >"$class/drm/card1-eDP-1/status"
printf 'disabled\n' >"$class/drm/card1-eDP-1/enabled"
: >"$class/drm/card1-eDP-1/modes"
printf '1\n' >"$class/net/eth0/type"
printf 'up\n' >"$class/net/eth0/operstate"
printf '1000\n' >"$class/net/eth0/speed"
printf '1500\n' >"$class/net/eth0/mtu"
printf '1\n' >"$class/net/wlan0/type"
printf 'down\n' >"$class/net/wlan0/operstate"
printf '1200\n' >"$class/net/wlan0/speed"
printf '1500\n' >"$class/net/wlan0/mtu"

report="$tmp/report.txt"
if ! SS_SYSFS_CLASS="$class" "$here/probe-linux.sh" --out "$report" 2>"$tmp/stderr.txt"; then
    echo "FAIL probe-linux.sh exited non-zero"
    cat "$tmp/stderr.txt"
    exit 1
fi

check "reports the connector status" "card1-HDMI-A-1_status *: connected" "$report"
check "reports the second connector" "card1-eDP-1_status *: disconnected" "$report"
check "counts modes" "card1-HDMI-A-1_modes_count *: 3" "$report"
check "detects 1920x1080" "card1-HDMI-A-1_has_1920x1080 *: yes" "$report"
check "reports ethernet" "eth0_medium *: ethernet" "$report"
check "reports link speed" "eth0_speed *: 1000 Mb/s" "$report"
check "reports wifi" "wlan0_medium *: wifi" "$report"
check "reports mtu" "wlan0_mtu *: 1500" "$report"
check "keeps the personal-data note" "no addresses, MAC" "$report"

# Redaction checks: nothing that identifies the machine may appear.
check_absent "no MAC address" '([0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}' "$report"
check_absent "no IPv4 address" '\b([0-9]{1,3}\.){3}[0-9]{1,3}\b' "$report"
check_absent "no user specific path" '/home/|/Users/' "$report"

if [ "$failures" -ne 0 ]; then
    echo "--- report ---"
    cat "$report"
    echo "$failures check(s) failed"
    exit 1
fi
echo "all checks passed"

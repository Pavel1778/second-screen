#!/usr/bin/env bash
# second-screen host diagnostics (Debian / GNOME / Wayland).
#
# Read-only: nothing is installed, started or changed. The report contains
# software and hardware facts only - no host name, user name, IP address, MAC
# address or serial number - so it can be pasted into an issue as is.
#
# Usage:
#   ./scripts/probe-linux.sh                 # print the report
#   ./scripts/probe-linux.sh --out report.txt
set -u

usage() {
    sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
}

out=""
while [ $# -gt 0 ]; do
    case "$1" in
        --out)
            if [ $# -lt 2 ]; then
                echo "--out needs a path" >&2
                exit 2
            fi
            out="$2"
            shift 2
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

# Only overridable so the parsing logic can be tested against a fake sysfs tree
# (CI does this, because containers often export an empty /sys/class).
sysfs_class="${SS_SYSFS_CLASS:-/sys/class}"

section() { printf '\n[%s]\n' "$1"; }
kv() { printf '  %-38s : %s\n' "$1" "$2"; }

# Prints stdout of a command, or "unavailable (...)" if it cannot run.
cmd_out() {
    local output
    if ! output="$("$@" 2>&1)"; then
        printf 'unavailable (%s failed)\n' "$1"
        return
    fi
    printf '%s\n' "$output"
}

first_line() { head -n 1; }

pkg_version() {
    local version
    if ! version="$(dpkg-query -W -f='${Version}' "$1" 2>/dev/null)"; then
        printf 'not installed\n'
        return
    fi
    printf '%s\n' "${version:-not installed}"
}

have() { command -v "$1" >/dev/null 2>&1; }

report() {
    printf 'second-screen host probe (shell) on linux\n'
    kv collected_utc "$(date -u +%Y-%m-%dT%H:%M:%SZ)"

    section system
    if [ -r /etc/os-release ]; then
        # shellcheck disable=SC1091
        os_name="$(. /etc/os-release && printf '%s' "${PRETTY_NAME:-unknown}")"
    else
        os_name="unknown"
    fi
    kv os "$os_name"
    kv kernel "$(uname -r)"
    kv arch "$(uname -m)"
    kv cpu_model "$(awk -F': ' '/^model name/ {print $2; exit}' /proc/cpuinfo 2>/dev/null)"
    kv cpu_threads "$(nproc 2>/dev/null || printf 'unknown')"
    kv memory_total_mib "$(awk '/^MemTotal:/ {printf "%d", $2/1024}' /proc/meminfo 2>/dev/null)"

    section session
    kv session_type "${XDG_SESSION_TYPE:-unset}"
    kv desktop "${XDG_CURRENT_DESKTOP:-unset}"
    if [ -n "${WAYLAND_DISPLAY:-}" ]; then kv wayland_display_set yes; else kv wayland_display_set no; fi
    if [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ]; then kv session_bus_set yes; else kv session_bus_set no; fi

    section gnome
    if have gnome-shell; then
        kv gnome_shell "$(cmd_out gnome-shell --version | first_line)"
    else
        kv gnome_shell "command not found"
    fi
    kv package_mutter "$(pkg_version mutter)"
    kv package_gnome_shell "$(pkg_version gnome-shell)"
    kv package_gnome_remote_desktop "$(pkg_version gnome-remote-desktop)"
    if have gdbus; then
        raw="$(gdbus call --session \
            --dest org.gnome.Mutter.ScreenCast \
            --object-path /org/gnome/Mutter/ScreenCast \
            --method org.freedesktop.DBus.Properties.Get \
            org.gnome.Mutter.ScreenCast Version 2>&1)" || raw=""
        api="$(printf '%s' "$raw" | tr -cd '0-9')"
        if [ -n "$api" ]; then
            kv screencast_api_version "$api"
        else
            kv screencast_api_version "unavailable (${raw:-no answer})"
        fi
    else
        kv screencast_api_version "unavailable (gdbus not found)"
    fi

    section pipewire
    if have pipewire; then
        kv version_line "$(cmd_out pipewire --version | grep -m1 'Compiled with' || printf 'unknown')"
    else
        kv version_line "pipewire command not found"
    fi
    kv package_pipewire "$(pkg_version pipewire)"
    kv package_wireplumber "$(pkg_version wireplumber)"
    if [ -n "${XDG_RUNTIME_DIR:-}" ] && [ -S "${XDG_RUNTIME_DIR}/pipewire-0" ]; then
        kv socket_present yes
    else
        kv socket_present "no (or XDG_RUNTIME_DIR unset)"
    fi

    section gstreamer
    if have gst-inspect-1.0; then
        kv version_line "$(cmd_out gst-inspect-1.0 --version | first_line)"
        for element in pipewiresrc vah264enc vaapih264enc x264enc h264parse videoconvert glupload; do
            if gst-inspect-1.0 "$element" >/dev/null 2>&1; then
                kv "element_${element}" yes
            else
                kv "element_${element}" no
            fi
        done
        va_features="$(gst-inspect-1.0 va 2>/dev/null | grep -Eo '^[[:space:]]*[0-9]+ features' | grep -Eo '[0-9]+' | head -1)"
        kv plugin_va_features "${va_features:-unavailable}"
    else
        kv version_line "gst-inspect-1.0 not found"
    fi

    section va_api
    render_nodes="$(find /dev/dri -maxdepth 1 -name 'renderD*' 2>/dev/null | sort | tr '\n' ' ')"
    kv render_nodes "${render_nodes:-none}"
    if have vainfo; then
        if [ -n "$render_nodes" ]; then
            first_node="${render_nodes%% *}"
            vainfo_out="$(cmd_out vainfo --display drm --device "$first_node")"
        else
            vainfo_out="$(cmd_out vainfo)"
        fi
        kv vainfo_status "$(printf '%s' "$vainfo_out" | first_line)"
        driver="$(printf '%s\n' "$vainfo_out" | sed -n 's/.*Driver version:[[:space:]]*//p' | head -n 1)"
        kv driver "${driver:-unknown}"
        encoders="$(printf '%s\n' "$vainfo_out" | grep 'VAProfileH264' | grep 'VAEntrypointEnc' | tr -s ' ' | tr '\n' ';')"
        decoders="$(printf '%s\n' "$vainfo_out" | grep 'VAProfileH264' | grep 'VAEntrypointVLD' | tr -s ' ' | tr '\n' ';')"
        kv h264_encoders "${encoders:-none}"
        kv h264_decoders "${decoders:-none}"
    else
        kv vainfo "not installed (apt install vainfo)"
    fi

    section displays
    found_connector=no
    for connector in "$sysfs_class"/drm/card*-*; do
        [ -d "$connector" ] || continue
        found_connector=yes
        name="$(basename "$connector")"
        kv "${name}_status" "$(cat "$connector/status" 2>/dev/null || printf '?')"
        kv "${name}_enabled" "$(cat "$connector/enabled" 2>/dev/null || printf '?')"
        modes_file="$connector/modes"
        if [ -r "$modes_file" ]; then
            kv "${name}_modes_count" "$(grep -c . "$modes_file" 2>/dev/null || printf '0')"
            kv "${name}_first_modes" "$(head -n 3 "$modes_file" | tr '\n' ' ')"
            if grep -qx '1920x1080' "$modes_file" 2>/dev/null; then
                kv "${name}_has_1920x1080" yes
            else
                kv "${name}_has_1920x1080" no
            fi
        fi
    done
    if [ "$found_connector" = no ]; then
        kv connectors "none found in ${sysfs_class}/drm"
    fi
    kv note "sysfs lists resolutions without refresh rates; 60 Hz is confirmed in stage 2"

    section network
    found_iface=no
    for iface in "$sysfs_class"/net/*; do
        [ -r "$iface/type" ] || [ -d "$iface" ] || continue
        name="$(basename "$iface")"
        [ "$name" = lo ] && continue
        found_iface=yes
        if [ -d "$iface/wireless" ]; then
            medium=wifi
        elif [ "$(cat "$iface/type" 2>/dev/null)" = 1 ]; then
            medium=ethernet
        else
            medium="link-type $(cat "$iface/type" 2>/dev/null || printf '?')"
        fi
        kv "${name}_medium" "$medium"
        kv "${name}_state" "$(cat "$iface/operstate" 2>/dev/null || printf '?')"
        speed="$(cat "$iface/speed" 2>/dev/null || printf 'unknown')"
        kv "${name}_speed" "${speed} Mb/s"
        kv "${name}_mtu" "$(cat "$iface/mtu" 2>/dev/null || printf '?')"
    done
    if [ "$found_iface" = no ]; then
        kv interfaces "none found in ${sysfs_class}/net"
    fi
    kv note "no addresses, MAC or interface counters are collected"
}

if [ -n "$out" ]; then
    umask 077
    report >"$out" || {
        echo "cannot write $out" >&2
        exit 1
    }
    echo "report written to $out" >&2
else
    report
fi

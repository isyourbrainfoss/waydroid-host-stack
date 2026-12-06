#!/bin/sh
# FP5 Tesla phone-key fixes (2026-12-06). Run as root ONLY with Kristian's yes:
#   run0 sh install.sh [--restart-bridge] [DIR]
#  A) waydroid-bt-host: a guest Disconnect on a dead / early-dropped / reconnecting LE
#     link keeps the held auto-connect arm and the early-reconnect watcher.
#  B) fp5-bt-boot-power.service: after boot-time MAC setup, unblock + power on Bluetooth
#     (retry on Invalid Index).
#   * backs up the old bridge binary to /var/lib/fp5-backup/20261206-tesla-key-fix/ (+ rollback.sh)
#   * --restart-bridge: also `systemctl restart waydroid-bt-host` (Waydroid session restarts,
#     ~20-40 s without Android / phone key). Without it: active after the next reboot.
#   * no reboot, no sysext refresh, no bluetoothd/bootmac/modem/vakthund changes.
set -eu
R=${FP5_TEST_ROOT:-}   # tests only: fake root prefix
RESTART=0
[ "${1:-}" = "--restart-bridge" ] && { RESTART=1; shift; }
HERE=${1:-$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)}
BK=$R/var/lib/fp5-backup/20261206-tesla-key-fix
BIN=$R/var/lib/waydroid-host-stack/bin/waydroid-bt-host
D=$R/etc/fp5/bt-boot-power
UNIT=$R/etc/systemd/system/fp5-bt-boot-power.service
WANT=$R/etc/systemd/system/bluetooth.target.wants/fp5-bt-boot-power.service
# installed 1 Dec 2026 (fix/le-autoconnect-armed f19a77f)
OLD_BIN=020af55a681443e9ae645d90f3ff9baf384e91df4a2b651079b5212808823573

[ "$(id -u)" = 0 ] || [ -n "$R" ] || { echo "run as root (run0 sh install.sh)" >&2; exit 1; }
cd "$HERE"
sha256sum -c SHA256SUMS >/dev/null || { echo "bundle sha256 mismatch - nothing installed" >&2; exit 1; }
[ -e "$BK/manifest" ] && { echo "backup exists already ($BK) - installed before? rollback first" >&2; exit 1; }
[ -e "$UNIT" ] || [ -e "$D" ] && { echo "bt-boot-power already present - nothing installed" >&2; exit 1; }
sum() { sha256sum "$1" | cut -d' ' -f1; }
[ "$(sum "$BIN")" = $OLD_BIN ] || { echo "unexpected $BIN (not the 1 Dec bridge) - nothing installed" >&2; exit 1; }

echo "== backup -> $BK"
mkdir -p "$BK/orig$(dirname "$BIN")"; chmod 700 "$BK"
cp -a "$BIN" "$BK/orig$BIN"
echo "$BIN" > "$BK/manifest.tmp"
cp rollback.sh "$BK/rollback.sh"; chmod 755 "$BK/rollback.sh"
mv "$BK/manifest.tmp" "$BK/manifest"

OWN="-o root -g root"; [ -z "$R" ] || OWN=""
echo "== A: bridge binary"
install $OWN -m 0755 files/waydroid-bt-host "$BIN.new-tesla-key" && mv -f "$BIN.new-tesla-key" "$BIN"
printf '%s  %s\n' "$(sum "$BIN" | cut -c1-12)" "$BIN"

echo "== B: fp5-bt-boot-power"
mkdir -p "$D" "$(dirname "$WANT")"
install $OWN -m 0755 files/fp5-bt-boot-power "$D/fp5-bt-boot-power"
install $OWN -m 0644 files/README-bt-boot-power.md "$D/README.md"
install $OWN -m 0644 files/fp5-bt-boot-power.service "$UNIT"
ln -s /etc/systemd/system/fp5-bt-boot-power.service "$WANT"
[ -n "$R" ] || systemctl daemon-reload
[ -n "$R" ] || "$D/fp5-bt-boot-power" --status || true

if [ $RESTART = 1 ]; then
  echo "== restart waydroid-bt-host (Waydroid session restarts via drop-in)"
  systemctl restart waydroid-bt-host.service
  sleep 3
  grep -q "disconnect-keeps-arm .*pid=$(systemctl show -p MainPID --value waydroid-bt-host.service)\$" \
    $R/run/waydroid-bt/features 2>/dev/null && echo "bridge: new (disconnect-keeps-arm)" \
    || echo "bridge: features not seen yet - check: journalctl -u waydroid-bt-host -n 30"
else
  echo "bridge: new binary on disk; active after the next reboot or 'run0 systemctl restart waydroid-bt-host'"
fi
echo "TESLA_KEY_INSTALL_OK  rollback: run0 sh $BK/rollback.sh"

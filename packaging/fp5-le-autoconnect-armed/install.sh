#!/bin/sh
# FP5 LE auto-connect held while the guest keepalive is attached (2026-12-01).
# Run as root ONLY with Kristian's yes:   run0 sh install.sh [--restart-bridge] [DIR]
#   * backs up /var/lib/waydroid-host-stack/bin/waydroid-bt-host to
#     /var/lib/fp5-backup/20261201-le-autoconnect-armed/ (+ rollback.sh)
#   * replaces it atomically (same path; the running bridge keeps the old inode)
#   * --restart-bridge: also `systemctl restart waydroid-bt-host` (the
#     60-session-restart drop-in then restarts the Waydroid session, ~20-40 s
#     without Android / phone key). Without it: active after the next reboot.
#   * touches nothing else (no HFP, no memory drop-ins, no bluetoothd, no sysext).
set -eu
R=${FP5_TEST_ROOT:-}   # tests only: fake root prefix
RESTART=0
[ "${1:-}" = "--restart-bridge" ] && { RESTART=1; shift; }
HERE=${1:-$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)}
BK=$R/var/lib/fp5-backup/20261201-le-autoconnect-armed
BIN=$R/var/lib/waydroid-host-stack/bin/waydroid-bt-host
# installed since 19 Nov (fp5-frunk-link, commit fbd3236), read on the phone 1 Dec
OLD_BIN=c8cad8f2069b9cdf5ad5264bb1afb8f03444fd4ec25f0aa987cb05223c99a013

[ "$(id -u)" = 0 ] || [ -n "$R" ] || { echo "run as root (run0 sh install.sh)" >&2; exit 1; }
cd "$HERE"
sha256sum -c SHA256SUMS >/dev/null || { echo "bundle sha256 mismatch - nothing installed" >&2; exit 1; }
[ -e "$BK/manifest" ] && { echo "backup exists already ($BK) - installed before? rollback first" >&2; exit 1; }
sum() { sha256sum "$1" | cut -d' ' -f1; }
[ "$(sum "$BIN")" = $OLD_BIN ] || { echo "unexpected $BIN (not the 19 Nov bridge) - nothing installed" >&2; exit 1; }

echo "== backup -> $BK"
mkdir -p "$BK/orig$(dirname "$BIN")"; chmod 700 "$BK"
cp -a "$BIN" "$BK/orig$BIN"
echo "$BIN" > "$BK/manifest.tmp"
cp rollback.sh "$BK/rollback.sh"; chmod 755 "$BK/rollback.sh"
mv "$BK/manifest.tmp" "$BK/manifest"

OWN="-o root -g root"; [ -z "$R" ] || OWN=""
echo "== install"
install $OWN -m 0755 files/waydroid-bt-host "$BIN.new-le-armed" && mv -f "$BIN.new-le-armed" "$BIN"
printf '%s  %s\n' "$(sum "$BIN" | cut -c1-12)" "$BIN"
if [ $RESTART = 1 ]; then
  echo "== restart waydroid-bt-host (Waydroid session restarts via drop-in)"
  systemctl restart waydroid-bt-host.service
  sleep 3
  grep -q "le-autoconnect-held .*pid=$(systemctl show -p MainPID --value waydroid-bt-host.service)\$" \
    $R/run/waydroid-bt/features 2>/dev/null && echo "bridge: new (le-autoconnect-held)" \
    || echo "bridge: features not seen yet - check: journalctl -u waydroid-bt-host -n 30"
else
  echo "bridge: new binary on disk; active after the next reboot or 'run0 systemctl restart waydroid-bt-host'"
fi
echo "LE_ARMED_INSTALL_OK  rollback: run0 sh $BK/rollback.sh"

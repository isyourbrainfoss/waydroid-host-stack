#!/bin/sh
# Roll back the 2026-12-01 LE auto-connect fix (restores the 19 Nov bridge):
#   run0 sh /var/lib/fp5-backup/20261201-le-autoconnect-armed/rollback.sh [--restart-bridge]
set -eu
R=${FP5_TEST_ROOT:-}   # tests only: fake root prefix
BK=$R/var/lib/fp5-backup/20261201-le-autoconnect-armed
[ "$(id -u)" = 0 ] || [ -n "$R" ] || { echo "run as root" >&2; exit 1; }
[ -f "$BK/manifest" ] || { echo "no manifest in $BK" >&2; exit 1; }
while read -r f; do
  [ -n "$f" ] || continue
  cp -a "$BK/orig$f" "$f.rb-le-armed" && mv -f "$f.rb-le-armed" "$f"
  echo "restored $f ($(sha256sum "$f" | cut -c1-12))"
done < "$BK/manifest"
if [ "${1:-}" = "--restart-bridge" ]; then
  systemctl restart waydroid-bt-host.service; echo "bridge restarted (Waydroid session restarts via drop-in)"
else
  echo "old bridge active after reboot or 'run0 systemctl restart waydroid-bt-host'"
fi
mv "$BK" "$BK.rolledback-$(date +%Y%m%d%H%M%S)"
echo "LE_ARMED_ROLLBACK_OK"

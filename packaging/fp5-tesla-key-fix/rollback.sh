#!/bin/sh
# Roll back the 2026-12-06 Tesla phone-key fixes (restores the 1 Dec bridge, removes bt-boot-power):
#   run0 sh /var/lib/fp5-backup/20261206-tesla-key-fix/rollback.sh [--restart-bridge]
set -eu
R=${FP5_TEST_ROOT:-}   # tests only: fake root prefix
BK=$R/var/lib/fp5-backup/20261206-tesla-key-fix
[ "$(id -u)" = 0 ] || [ -n "$R" ] || { echo "run as root" >&2; exit 1; }
[ -f "$BK/manifest" ] || { echo "no manifest in $BK" >&2; exit 1; }
while read -r f; do
  [ -n "$f" ] || continue
  cp -a "$BK/orig$f" "$f.rb-tesla-key" && mv -f "$f.rb-tesla-key" "$f"
  echo "restored $f ($(sha256sum "$f" | cut -c1-12))"
done < "$BK/manifest"
rm -f "$R/etc/systemd/system/bluetooth.target.wants/fp5-bt-boot-power.service" \
      "$R/etc/systemd/system/fp5-bt-boot-power.service"
rm -rf "$R/etc/fp5/bt-boot-power"
[ -n "$R" ] || systemctl daemon-reload
if [ "${1:-}" = "--restart-bridge" ]; then
  systemctl restart waydroid-bt-host.service; echo "bridge restarted (Waydroid session restarts via drop-in)"
else
  echo "old bridge active after reboot or 'run0 systemctl restart waydroid-bt-host'"
fi
mv "$BK" "$BK.rolledback-$(date +%Y%m%d%H%M%S)"
echo "TESLA_KEY_ROLLBACK_OK"

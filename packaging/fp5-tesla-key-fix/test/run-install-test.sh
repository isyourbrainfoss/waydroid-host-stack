#!/bin/sh
# Fake-root install/rollback test (box). OLD=<path to the 1 Dec waydroid-bt-host>
set -eu
HERE=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
OLD=${OLD:?set OLD=path to the 1 Dec waydroid-bt-host}
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
mkdir -p "$T/var/lib/waydroid-host-stack/bin" "$T/bin"
cp "$OLD" "$T/var/lib/waydroid-host-stack/bin/waydroid-bt-host"
printf '#!/bin/sh\necho "systemctl $*" >> "%s/calls"\n' "$T" > "$T/bin/systemctl"; chmod +x "$T/bin/systemctl"
export PATH="$T/bin:$PATH" FP5_TEST_ROOT="$T"
fail() { echo "FAIL: $*"; exit 1; }
# test copy with the OLD hash patched to the fixture's hash
sed "s/^OLD_BIN=.*/OLD_BIN=$(sha256sum "$OLD" | cut -d' ' -f1)/" "$HERE/install.sh" > "$T/install.sh"
cp -r "$HERE/files" "$HERE/rollback.sh" "$HERE/SHA256SUMS" "$T/"
sh "$T/install.sh" "$HERE" | grep -q TESLA_KEY_INSTALL_OK || fail install
cmp -s "$T/var/lib/waydroid-host-stack/bin/waydroid-bt-host" "$HERE/files/waydroid-bt-host" || fail "new binary not in place"
[ -x "$T/etc/fp5/bt-boot-power/fp5-bt-boot-power" ] || fail "helper missing"
[ -L "$T/etc/systemd/system/bluetooth.target.wants/fp5-bt-boot-power.service" ] || fail "wants link missing"
[ ! -e "$T/calls" ] || fail "install without --restart-bridge must not call systemctl"
if sh "$T/install.sh" "$HERE" >/dev/null 2>&1; then fail "second install must refuse"; fi
sh "$T/var/lib/fp5-backup/20261206-tesla-key-fix/rollback.sh" | grep -q TESLA_KEY_ROLLBACK_OK || fail rollback
cmp -s "$T/var/lib/waydroid-host-stack/bin/waydroid-bt-host" "$OLD" || fail "old binary not restored"
[ ! -e "$T/etc/fp5/bt-boot-power" ] && [ ! -e "$T/etc/systemd/system/fp5-bt-boot-power.service" ] && [ ! -L "$T/etc/systemd/system/bluetooth.target.wants/fp5-bt-boot-power.service" ] || fail "B not removed"
cp "$HERE/files/waydroid-bt-host" "$T/var/lib/waydroid-host-stack/bin/waydroid-bt-host"
if sh "$T/install.sh" "$HERE" >/dev/null 2>&1; then fail "must refuse an unexpected installed binary"; fi
# helper: keep-off marker and --status are no-ops
mkdir -p "$T/etc/fp5/bt-boot-power"; touch "$T/etc/fp5/bt-boot-power/keep-off"
sh "$HERE/files/fp5-bt-boot-power" | grep -q keep-off || fail "keep-off"
echo "INSTALL_TEST_OK"

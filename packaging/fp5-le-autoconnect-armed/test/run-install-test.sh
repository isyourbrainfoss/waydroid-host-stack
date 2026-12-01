#!/bin/sh
# Fake-root install/rollback test (box). OLD=<path to the 19 Nov waydroid-bt-host>
set -eu
HERE=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
OLD=${OLD:-$HERE/../fp5-frunk-link/files/waydroid-bt-host}
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
mkdir -p "$T/var/lib/waydroid-host-stack/bin" "$T/bin"
cp "$OLD" "$T/var/lib/waydroid-host-stack/bin/waydroid-bt-host"
printf '#!/bin/sh\necho "systemctl $*" >> "%s/calls"\n' "$T" > "$T/bin/systemctl"; chmod +x "$T/bin/systemctl"
export PATH="$T/bin:$PATH" FP5_TEST_ROOT="$T"
fail() { echo "FAIL: $*"; exit 1; }
sh "$HERE/install.sh" "$HERE" | grep -q LE_ARMED_INSTALL_OK || fail install
cmp -s "$T/var/lib/waydroid-host-stack/bin/waydroid-bt-host" "$HERE/files/waydroid-bt-host" || fail "new binary not in place"
[ ! -e "$T/calls" ] || fail "install without --restart-bridge must not call systemctl"
if sh "$HERE/install.sh" "$HERE" >/dev/null 2>&1; then fail "second install must refuse"; fi
sh "$T/var/lib/fp5-backup/20261201-le-autoconnect-armed/rollback.sh" | grep -q LE_ARMED_ROLLBACK_OK || fail rollback
cmp -s "$T/var/lib/waydroid-host-stack/bin/waydroid-bt-host" "$OLD" || fail "old binary not restored"
cp "$HERE/files/waydroid-bt-host" "$T/var/lib/waydroid-host-stack/bin/waydroid-bt-host"
if sh "$HERE/install.sh" "$HERE" >/dev/null 2>&1; then fail "must refuse an unexpected installed binary"; fi
echo "INSTALL_TEST_OK"

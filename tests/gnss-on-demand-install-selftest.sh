#!/bin/sh
# Installer/rollback selftest. Uses a temp root and a fake systemctl.
# Does not touch the real Waydroid overlay, units, or LXC config.
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

BINDIR=$TMP/prefix/bin
UNITDIR=$TMP/etc/systemd/system
OVERLAY=$TMP/overlay
LXC_DIR=$TMP/lxc/waydroid
LXC_CONFIG=$LXC_DIR/config
SYSCONF=$TMP/etc/waydroid-gnss
BACKUP_ROOT=$TMP/backup
DROPIN=$UNITDIR/waydroid-geoclue-fix.service.d/50-fp5-no-modem-gnss.conf
STATE=$TMP/sc-state
LOG=$TMP/systemctl.log
FAKE=$TMP/fakebin

mkdir -p "$BINDIR" "$UNITDIR/waydroid-geoclue-fix.service.d" "$LXC_DIR" "$FAKE" "$STATE"
printf '%s\n' 'not a real binary' >"$TMP/src-bin"
printf '%s\n' 'not a real apk' >"$TMP/src.apk"
printf '%s\n' 'UNIQUE_FP5_DROPIN accuracy-level 8 while claiming STREET' >"$DROPIN"
cat >"$LXC_CONFIG" <<'EOF'
lxc.include = /usr/share/lxc/config/common.conf
lxc.include = /var/lib/waydroid/lxc/waydroid/config_nodes
lxc.include = /etc/waydroid-bt/lxc-mount.conf
EOF
printf '%s\n' 'waydroid.host.uid=1042' >"$TMP/waydroid.prop"

cat >"$FAKE/systemctl" <<'EOF'
#!/bin/sh
LOG=${WHS_FAKE_SYSTEMCTL_LOG:?}
STATE=${WHS_FAKE_SYSTEMCTL_STATE:?}
cmd=$1
shift || true
{
	printf '%s' "$cmd"
	for a in "$@"; do
		printf ' %s' "$a"
	done
	printf '\n'
} >>"$LOG"
case "$cmd" in
is-enabled)
	name=$1
	if [ -f "$STATE/$name" ]; then
		cat "$STATE/$name"
		exit 0
	fi
	case "$name" in
	waydroid-gps-inject.service | waydroid-geoclue-fix.service)
		echo enabled
		exit 0
		;;
	*)
		echo not-found
		exit 1
		;;
	esac
	;;
show)
	echo "DropInPaths="
	exit 0
	;;
enable | disable)
	for a in "$@"; do
		case "$a" in
		--now | --quiet) continue ;;
		esac
		if [ "$cmd" = enable ]; then
			echo enabled >"$STATE/$a"
		else
			echo disabled >"$STATE/$a"
		fi
	done
	exit 0
	;;
*)
	exit 0
	;;
esac
EOF
chmod 0755 "$FAKE/systemctl"

export PATH="$FAKE:$PATH"
export WHS_FAKE_SYSTEMCTL_LOG=$LOG
export WHS_FAKE_SYSTEMCTL_STATE=$STATE
export WHS_GNSS_ALLOW_NONROOT=1
export WHS_GNSS_SKIP_GUEST=1
export WHS_GNSS_BINDIR=$BINDIR
export WHS_GNSS_UNITDIR=$UNITDIR
export WHS_GNSS_OVERLAY=$OVERLAY
export WHS_GNSS_LXC_CONFIG=$LXC_CONFIG
export WHS_GNSS_BACKUP_ROOT=$BACKUP_ROOT
export WHS_GNSS_SYSCONF=$SYSCONF
export WHS_GNSS_DROPIN_ROOTS=$UNITDIR
export WAYDROID_PROP=$TMP/waydroid.prop
export WAYDROID_UID=1042

fail() {
	echo "FAIL: $*" >&2
	exit 1
}

out1=$(sh "$ROOT/scripts/install-gnss-on-demand.sh" --bin "$TMP/src-bin" --apk "$TMP/src.apk")
printf '%s\n' "$out1"
backup1=$(printf '%s\n' "$out1" | sed -n 's/^BACKUP //p' | head -n1)
[ -n "$backup1" ] || fail "no BACKUP line"
[ -f "$backup1/manifest.tsv" ] || fail "manifest missing"

# A second install must update the live files, not the backup copies.
printf '%s\n' 'binary-v2' >"$TMP/src-bin"
printf '%s\n' 'apk-v2' >"$TMP/src.apk"
out2=$(sh "$ROOT/scripts/install-gnss-on-demand.sh" --bin "$TMP/src-bin" --apk "$TMP/src.apk")
printf '%s\n' "$out2"
backup2=$(printf '%s\n' "$out2" | sed -n 's/^BACKUP //p' | head -n1)
[ -n "$backup2" ] && [ "$backup2" != "$backup1" ] || fail "second backup missing"
grep -qx 'binary-v2' "$BINDIR/waydroid-gnss-host" || fail "second install did not update the binary"
grep -qx 'apk-v2' "$OVERLAY/system/priv-app/WaydroidGnss/WaydroidGnss.apk" || fail "second install did not update the apk"
grep -qx 'not a real binary' "$backup2/files$BINDIR/waydroid-gnss-host" || fail "second backup is not the previous binary"

include="lxc.include = $SYSCONF/lxc-mount.conf"
count=$(grep -cF "$include" "$LXC_CONFIG" || true)
[ "$count" = 1 ] || fail "include count $count"
last=$(tail -n1 "$LXC_CONFIG")
[ "$last" = "$include" ] || fail "include not last: $last"
grep -q 'waydroid-bt/lxc-mount.conf' "$LXC_CONFIG" || fail "bt include dropped"

[ ! -f "$DROPIN" ] || fail "drop-in still present"
grep -q 'UNIQUE_FP5_DROPIN' "$backup1/files$DROPIN" || fail "drop-in not backed up"
grep -q 'FILE'"$(printf '\t')""$DROPIN""$(printf '\t')"'existed' "$backup1/manifest.tsv" || fail "drop-in manifest"
grep -q 'FILE'"$(printf '\t')""$LXC_CONFIG""$(printf '\t')"'existed' "$backup1/manifest.tsv" || fail "lxc manifest"
grep -q 'UNIT'"$(printf '\t')"'waydroid-gps-inject.service'"$(printf '\t')"'enabled' "$backup1/manifest.tsv" || fail "inject unit state"
grep -q 'UNIT'"$(printf '\t')"'waydroid-geoclue-fix.service'"$(printf '\t')"'enabled' "$backup1/manifest.tsv" || fail "geoclue unit state"
grep -q 'UNIT'"$(printf '\t')"'waydroid-gnss-host.service'"$(printf '\t')"'not-found' "$backup1/manifest.tsv" || fail "gnss unit state"

[ -x "$BINDIR/waydroid-gnss-host" ] || fail "binary not installed"
[ -f "$OVERLAY/system/priv-app/WaydroidGnss/WaydroidGnss.apk" ] || fail "apk not installed"
[ -f "$OVERLAY/system/etc/permissions/privapp-permissions-waydroid-gnss.xml" ] || fail "privapp xml"
[ -f "$OVERLAY/system/etc/sysconfig/waydroid-gnss.xml" ] || fail "sysconfig xml"
[ -f "$OVERLAY/system/etc/default-permissions/waydroid-gnss.xml" ] || fail "default-permissions xml"
[ -f "$SYSCONF/lxc-mount.conf" ] || fail "lxc fragment"
unit=$UNITDIR/waydroid-gnss-host.service
grep -q "^ExecStart=$BINDIR/waydroid-gnss-host " "$unit" || fail "unit ExecStart"
grep -q '^User=1042$' "$unit" || fail "unit User (got $(grep '^User=' "$unit" || true))"
grep -q '@BINDIR@\|@WAYDROID_USER@' "$unit" && fail "unsubstituted unit" || true

# First install disables the always-on units before enabling the new one,
# and daemon-reload happens before that enable.
awk '
  /disable --now waydroid-geoclue-fix.service/ && !d { d=NR }
  /daemon-reload/ && !r { r=NR }
  /enable --now waydroid-gnss-host.service/ && !e { e=NR }
  END {
    if (!(d && r && e && d < e && r < e)) exit 1
  }
' "$LOG" || fail "systemctl order: $(tr '\n' ';' <"$LOG")"

# Second manifest must not claim the drop-in (already removed) and must see
# the on-demand unit as enabled.
if grep -q "$DROPIN" "$backup2/manifest.tsv"; then
	fail "second backup recorded the already-removed drop-in"
fi
grep -q 'UNIT'"$(printf '\t')"'waydroid-gnss-host.service'"$(printf '\t')"'enabled' "$backup2/manifest.tsv" || fail "second run did not see gnss enabled"

sh "$ROOT/scripts/rollback-gnss-on-demand.sh" "$backup1"
[ -f "$DROPIN" ] || fail "drop-in not restored"
grep -q UNIQUE_FP5_DROPIN "$DROPIN" || fail "drop-in contents"
if grep -q 'waydroid-gnss' "$LXC_CONFIG"; then
	fail "lxc still has gnss include: $(cat "$LXC_CONFIG")"
fi
grep -q 'waydroid-bt/lxc-mount.conf' "$LXC_CONFIG" || fail "bt include lost on rollback"
[ ! -e "$unit" ] || fail "gnss unit file still present"
[ ! -e "$BINDIR/waydroid-gnss-host" ] || fail "gnss binary still present"
[ ! -e "$OVERLAY/system/priv-app/WaydroidGnss/WaydroidGnss.apk" ] || fail "apk still present"
grep -q 'enable --now waydroid-geoclue-fix.service' "$LOG" || fail "geoclue not re-enabled"
grep -q 'enable --now waydroid-gps-inject.service' "$LOG" || fail "inject not re-enabled"
grep -q ROLLBACK_OK "$TMP/../rollback-marker" 2>/dev/null || true

echo "GNSS_INSTALL_SELFTEST_OK"

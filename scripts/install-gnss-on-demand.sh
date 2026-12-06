#!/bin/sh
# Install GNSS-on-demand and retire the always-on GeoClue client.
#
# Run later, as root, on the phone. Do not run it from a desk checkout against
# the real Waydroid paths. Idempotent. --dry-run prints the mutations and
# does not call systemctl enable/disable/daemon-reload.
#
# Every file this run replaces or removes is copied to
#   $WHS_GNSS_BACKUP_ROOT/gnss-on-demand-<UTC timestamp>/
# with a manifest.tsv. The earliest backup is the one that restores the
# pre-migration host (scripts/rollback-gnss-on-demand.sh).
#
# Overrides (absolute paths; used by tests/gnss-on-demand-install-selftest.sh):
#   WHS_GNSS_BINDIR WHS_GNSS_UNITDIR WHS_GNSS_OVERLAY WHS_GNSS_LXC_CONFIG
#   WHS_GNSS_BACKUP_ROOT WHS_GNSS_SYSCONF WHS_GNSS_DROPIN_ROOTS (colon list)
#   WHS_GNSS_ALLOW_NONROOT=1   WHS_GNSS_SKIP_GUEST=1
#   WAYDROID_UID / WAYDROID_PROP   (lib/paths.sh user resolution)
#
#   sh scripts/install-gnss-on-demand.sh [--dry-run] [--bin PATH] [--apk PATH]
#                                        [--bin-dir DIR]
set -eu

ROOT="$(CDPATH='' cd -- "$(dirname "$0")/.." && pwd)"
# shellcheck source=lib/paths.sh
. "$ROOT/scripts/lib/paths.sh"

DRY=0
BIN_ARG=""
APK_ARG=""
PKG=io.github.isyourbrainfoss.waydroid.gnss
DROPIN_NAME=50-fp5-no-modem-gnss.conf

usage() {
	sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
	case "$1" in
	--dry-run) DRY=1 ;;
	--bin)
		BIN_ARG=${2:?--bin needs a path}
		shift
		;;
	--apk)
		APK_ARG=${2:?--apk needs a path}
		shift
		;;
	--bin-dir)
		WHS_GNSS_BINDIR=${2:?--bin-dir needs a path}
		shift
		;;
	-h | --help)
		usage
		exit 0
		;;
	*)
		echo "unknown argument: $1" >&2
		exit 1
		;;
	esac
	shift
done

if [ "$(id -u)" -ne 0 ] && [ "${WHS_GNSS_ALLOW_NONROOT:-}" != 1 ] && [ "$DRY" != 1 ]; then
	echo "run as root (or pass --dry-run)" >&2
	exit 1
fi
# Unprivileged runs are the selftest. Require every path override so a
# forgotten variable cannot fall through to the real /etc or overlay.
if [ "${WHS_GNSS_ALLOW_NONROOT:-}" = 1 ] && [ "$DRY" != 1 ]; then
	for _need in WHS_GNSS_BINDIR WHS_GNSS_UNITDIR WHS_GNSS_OVERLAY WHS_GNSS_LXC_CONFIG \
		WHS_GNSS_BACKUP_ROOT WHS_GNSS_SYSCONF WHS_GNSS_DROPIN_ROOTS; do
		eval "_val=\${$_need:-}"
		if [ -z "$_val" ]; then
			echo "WHS_GNSS_ALLOW_NONROOT=1 requires $_need" >&2
			exit 1
		fi
	done
	unset _need _val
fi

whs_resolve_paths
BINDIR=${WHS_GNSS_BINDIR:-$BINDIR}
UNITDIR=${WHS_GNSS_UNITDIR:-$UNITDIR}
OVERLAY=${WHS_GNSS_OVERLAY:-/var/lib/waydroid/overlay}
LXC_CONFIG=${WHS_GNSS_LXC_CONFIG:-$WAYDROID_LXC_DIR/config}
SYSCONF=${WHS_GNSS_SYSCONF:-/etc/waydroid-gnss}
BACKUP_ROOT=${WHS_GNSS_BACKUP_ROOT:-/var/lib/waydroid-host-stack/backup}
INCLUDE_LINE="lxc.include = $SYSCONF/lxc-mount.conf"

if [ -n "$BIN_ARG" ]; then
	SRC_BIN=$BIN_ARG
elif [ -f "$ROOT/target/aarch64-unknown-linux-musl/release/waydroid-gnss-host" ]; then
	SRC_BIN=$ROOT/target/aarch64-unknown-linux-musl/release/waydroid-gnss-host
elif [ -f "$ROOT/target/release/waydroid-gnss-host" ]; then
	SRC_BIN=$ROOT/target/release/waydroid-gnss-host
else
	SRC_BIN=""
fi
if [ -n "$APK_ARG" ]; then
	SRC_APK=$APK_ARG
else
	SRC_APK=$ROOT/guest/gnss-app/build/WaydroidGnss.apk
fi

if [ ! -f "$SRC_BIN" ] || [ ! -f "$SRC_APK" ]; then
	echo "missing artifacts: bin=${SRC_BIN:-<none>} apk=$SRC_APK" >&2
	echo "build with: cargo build --release --target aarch64-unknown-linux-musl -p waydroid-bt-host --features vendored-dbus" >&2
	echo "            sh guest/gnss-app/build.sh" >&2
	if [ "$DRY" != 1 ]; then
		exit 1
	fi
	echo "DRY: continuing without copying missing artifacts"
fi

uid=$(whs_waydroid_uid)
user=$(getent passwd "$uid" 2>/dev/null | cut -d: -f1 || true)
[ -n "$user" ] || user=$uid

say() { printf '%s\n' "$*"; }

if [ "$DRY" = 1 ]; then
	say "DRY: would back up under $BACKUP_ROOT/gnss-on-demand-<timestamp>"
	BACKUP=""
	MANIFEST=""
else
	ts=$(date -u +%Y%m%dT%H%M%S%NZ)
	BACKUP=$BACKUP_ROOT/gnss-on-demand-$ts
	if [ -e "$BACKUP" ]; then
		BACKUP=$BACKUP-$$
	fi
	mkdir -p "$BACKUP/files"
	MANIFEST=$BACKUP/manifest.tsv
	{
		echo "# waydroid-host-stack gnss-on-demand backup"
		echo "# created=$ts"
		echo "# The earliest gnss-on-demand-* directory is the pre-migration snapshot."
	} >"$MANIFEST"
	say "BACKUP $BACKUP"
fi

record_file() {
	# Do not assign dest/src: callers still need those after this returns.
	_rf_path=$1
	[ "$DRY" = 1 ] && return 0
	if [ -e "$_rf_path" ]; then
		_rf_dest=$BACKUP/files$_rf_path
		mkdir -p "$(dirname "$_rf_dest")"
		cp -a "$_rf_path" "$_rf_dest"
		printf 'FILE\t%s\texisted\n' "$_rf_path" >>"$MANIFEST"
	else
		printf 'FILE\t%s\tabsent\n' "$_rf_path" >>"$MANIFEST"
	fi
}

# Record a directory only when this install creates it. Rollback rmdirs it
# if it is empty afterwards.
ensure_dir() {
	dir=$1
	[ -n "$dir" ] && [ "$dir" != / ] || return 0
	if [ -d "$dir" ]; then
		return 0
	fi
	if [ "$DRY" = 1 ]; then
		say "DRY: mkdir -p $dir"
		return 0
	fi
	# Parents that already exist are not recorded. Record each missing
	# component so rollback can remove the ones this run created.
	missing=""
	cursor=$dir
	while [ ! -d "$cursor" ] && [ "$cursor" != / ]; do
		missing=$cursor:$missing
		cursor=$(dirname "$cursor")
	done
	oldifs=$IFS
	IFS=:
	# shellcheck disable=SC2086
	set -- $missing
	IFS=$oldifs
	for d in "$@"; do
		[ -n "$d" ] || continue
		printf 'DIR\t%s\tcreated\n' "$d" >>"$MANIFEST"
	done
	mkdir -p "$dir"
}

install_file() {
	src=$1
	dest=$2
	mode=$3
	if [ ! -f "$src" ]; then
		say "SKIP missing source $src -> $dest"
		return 0
	fi
	ensure_dir "$(dirname "$dest")"
	record_file "$dest"
	if [ "$DRY" = 1 ]; then
		say "DRY: install -m $mode $src -> $dest"
		return 0
	fi
	install -m "$mode" "$src" "$dest"
	say "INSTALLED $dest"
}

render_unit() {
	dest=$UNITDIR/waydroid-gnss-host.service
	src=$ROOT/packaging/systemd/waydroid-gnss-host.service
	ensure_dir "$UNITDIR"
	record_file "$dest"
	if [ "$DRY" = 1 ]; then
		say "DRY: render $src -> $dest (BINDIR=$BINDIR USER=$user)"
		return 0
	fi
	sed -e "s|@BINDIR@|$BINDIR|g" -e "s|@WAYDROID_USER@|$user|g" "$src" >"$dest"
	chmod 0644 "$dest"
	say "INSTALLED $dest User=$user"
}

apply_lxc() {
	if [ ! -f "$LXC_CONFIG" ]; then
		# Do not record an absent config. Rollback would delete a config
		# Waydroid created later.
		say "SKIP: $LXC_CONFIG not found (waydroid init, then re-run this installer)"
		return 0
	fi
	record_file "$LXC_CONFIG"
	if [ "$DRY" = 1 ]; then
		say "DRY: append $INCLUDE_LINE at the end of $LXC_CONFIG"
		return 0
	fi
	tmp=$LXC_CONFIG.whs-gnss.$$
	grep -vxF "$INCLUDE_LINE" "$LXC_CONFIG" >"$tmp" || true
	printf '%s\n' "$INCLUDE_LINE" >>"$tmp"
	cat "$tmp" >"$LXC_CONFIG"
	rm -f "$tmp"
	say "LXC_INCLUDE_OK $INCLUDE_LINE"
}

collect_dropins() {
	if [ -n "${WHS_GNSS_DROPIN_ROOTS:-}" ]; then
		oldifs=$IFS
		IFS=:
		# shellcheck disable=SC2086
		set -- $WHS_GNSS_DROPIN_ROOTS
		IFS=$oldifs
	else
		set -- "$UNITDIR" /etc/systemd/system /usr/lib/systemd/system /lib/systemd/system
	fi
	for root in "$@"; do
		[ -n "$root" ] || continue
		f=$root/waydroid-geoclue-fix.service.d/$DROPIN_NAME
		if [ -f "$f" ]; then
			printf '%s\n' "$f"
		fi
	done
	if command -v systemctl >/dev/null 2>&1; then
		systemctl show -p DropInPaths -- waydroid-geoclue-fix.service 2>/dev/null |
			sed -n 's/^DropInPaths=//p' | tr ' ' '\n' |
			grep -F "/$DROPIN_NAME" || true
	fi
}

remove_dropins() {
	list=$(collect_dropins | awk 'NF && !seen[$0]++')
	if [ -z "$list" ]; then
		say "no $DROPIN_NAME drop-in found"
		return 0
	fi
	printf '%s\n' "$list" | while IFS= read -r path; do
		[ -n "$path" ] || continue
		[ -f "$path" ] || continue
		record_file "$path"
		if [ "$DRY" = 1 ]; then
			say "DRY: rm $path"
			continue
		fi
		rm -f "$path"
		say "REMOVED $path"
	done
}

unit_state() {
	name=$1
	if ! command -v systemctl >/dev/null 2>&1; then
		echo not-found
		return 0
	fi
	st=$(systemctl is-enabled "$name" 2>/dev/null || true)
	[ -n "$st" ] || st=not-found
	printf '%s\n' "$st"
}

record_unit() {
	name=$1
	[ "$DRY" = 1 ] && return 0
	st=$(unit_state "$name")
	printf 'UNIT\t%s\t%s\n' "$name" "$st" >>"$MANIFEST"
	say "UNIT_WAS $name $st"
}

sc() {
	if [ "$DRY" = 1 ]; then
		say "DRY: systemctl $*"
		return 0
	fi
	# Missing units and already-disabled units are not a failed install.
	systemctl "$@" || true
}

try_guest_appop() {
	say "Mock-location grant (the priv-app also tries this itself):"
	say "  lxc-attach -n waydroid -- /system/bin/settings put global development_settings_enabled 1"
	say "  lxc-attach -n waydroid -- /system/bin/settings put secure mock_location 1"
	say "  lxc-attach -n waydroid -- /system/bin/appops set $PKG android:mock_location allow"
	say "  lxc-attach -n waydroid -- /system/bin/cmd location set-location-enabled true"
	say "Restart the Waydroid session so the LXC mount and priv-app overlay load:"
	say "  waydroid session stop"
	say "  systemctl restart waydroid-container"
	say "  waydroid session start"
	if [ "$DRY" = 1 ] || [ "${WHS_GNSS_SKIP_GUEST:-}" = 1 ]; then
		return 0
	fi
	if ! command -v lxc-attach >/dev/null 2>&1 || ! command -v lxc-info >/dev/null 2>&1; then
		say "lxc-attach not available; run the appops lines after the session is up"
		return 0
	fi
	state=$(lxc-info -n waydroid -s 2>/dev/null || true)
	case "$state" in
	*RUNNING*) ;;
	*)
		say "container not RUNNING; skip one-shot appops"
		return 0
		;;
	esac
	lxc-attach -n waydroid -- /system/bin/settings put global development_settings_enabled 1 ||
		say "WARN: development_settings_enabled failed"
	lxc-attach -n waydroid -- /system/bin/settings put secure mock_location 1 ||
		say "WARN: mock_location setting failed"
	lxc-attach -n waydroid -- /system/bin/appops set "$PKG" android:mock_location allow ||
		say "WARN: appops mock_location failed"
	lxc-attach -n waydroid -- /system/bin/cmd location set-location-enabled true ||
		say "WARN: set-location-enabled failed"
}

say "BINDIR=$BINDIR"
say "UNITDIR=$UNITDIR"
say "OVERLAY=$OVERLAY"
say "SYSCONF=$SYSCONF"
say "LXC_CONFIG=$LXC_CONFIG"
say "session user=$user (uid $uid)"

install_file "$SRC_BIN" "$BINDIR/waydroid-gnss-host" 0755
render_unit
install_file "$ROOT/lxc/waydroid-gnss-mount.conf" "$SYSCONF/lxc-mount.conf" 0644
install_file "$SRC_APK" "$OVERLAY/system/priv-app/WaydroidGnss/WaydroidGnss.apk" 0644
install_file "$ROOT/guest/gnss-app/privapp-permissions-waydroid-gnss.xml" \
	"$OVERLAY/system/etc/permissions/privapp-permissions-waydroid-gnss.xml" 0644
install_file "$ROOT/guest/gnss-app/sysconfig-waydroid-gnss.xml" \
	"$OVERLAY/system/etc/sysconfig/waydroid-gnss.xml" 0644
install_file "$ROOT/guest/gnss-app/default-permissions-waydroid-gnss.xml" \
	"$OVERLAY/system/etc/default-permissions/waydroid-gnss.xml" 0644
apply_lxc
remove_dropins

# Capture unit state, then stop the always-on clients before starting the
# on-demand daemon so two GeoClue clients do not overlap.
record_unit waydroid-gps-inject.service
record_unit waydroid-geoclue-fix.service
record_unit waydroid-gnss-host.service
sc disable --now waydroid-gps-inject.service
sc disable --now waydroid-geoclue-fix.service
sc daemon-reload
sc enable --now waydroid-gnss-host.service

try_guest_appop
if [ -n "$BACKUP" ]; then
	say "INSTALL_OK backup=$BACKUP"
else
	say "INSTALL_OK dry-run"
fi

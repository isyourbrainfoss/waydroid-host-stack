#!/bin/sh
# Restore a backup written by scripts/install-gnss-on-demand.sh.
#
#   sh scripts/rollback-gnss-on-demand.sh [--dry-run] <backup-dir>
#
# The backup directory is the one printed as "BACKUP ..." (the earliest
# gnss-on-demand-* snapshot returns the host to its pre-migration files and
# unit enablement). WHS_GNSS_ALLOW_NONROOT=1 lets a selftest run unprivileged.
set -eu

DRY=0
if [ "${1:-}" = --dry-run ]; then
	DRY=1
	shift
fi
BACKUP=${1:?usage: rollback-gnss-on-demand.sh [--dry-run] <backup-dir>}
MANIFEST=$BACKUP/manifest.tsv
if [ ! -f "$MANIFEST" ]; then
	echo "no manifest: $MANIFEST" >&2
	exit 1
fi
if [ "$(id -u)" -ne 0 ] && [ "${WHS_GNSS_ALLOW_NONROOT:-}" != 1 ] && [ "$DRY" != 1 ]; then
	echo "run as root (or pass --dry-run)" >&2
	exit 1
fi

say() { printf '%s\n' "$*"; }

sc() {
	if [ "$DRY" = 1 ]; then
		say "DRY: systemctl $*"
		return 0
	fi
	systemctl "$@" || true
}

# Stop the on-demand daemon before putting the old unit files back, so a
# restart cannot race the restore.
sc disable --now waydroid-gnss-host.service

restore_files() {
	while IFS=$(printf '\t') read -r kind path state; do
		case "$kind" in
		FILE) ;;
		*) continue ;;
		esac
		[ -n "$path" ] || continue
		if [ "$DRY" = 1 ]; then
			say "DRY: FILE $path $state"
			continue
		fi
		case "$state" in
		existed)
			src=$BACKUP/files$path
			if [ ! -e "$src" ]; then
				echo "backup missing $src" >&2
				exit 1
			fi
			mkdir -p "$(dirname "$path")"
			cp -a "$src" "$path"
			say "RESTORED $path"
			;;
		absent)
			rm -f "$path"
			say "REMOVED $path"
			;;
		*)
			echo "bad FILE state: $state ($path)" >&2
			exit 1
			;;
		esac
	done <"$MANIFEST"
}

restore_dirs() {
	# Reverse order so a child is removed before its parent.
	dirs=$(awk -F '\t' '$1=="DIR" && $3=="created" { print $2 }' "$MANIFEST" | awk '{ lines[NR]=$0 } END { for (i=NR; i>=1; i--) print lines[i] }')
	if [ -z "$dirs" ]; then
		return 0
	fi
	printf '%s\n' "$dirs" | while IFS= read -r dir; do
		[ -n "$dir" ] && [ "$dir" != / ] || continue
		if [ "$DRY" = 1 ]; then
			say "DRY: rmdir $dir"
			continue
		fi
		rmdir "$dir" 2>/dev/null || true
	done
}

apply_units() {
	while IFS=$(printf '\t') read -r kind name state; do
		case "$kind" in
		UNIT) ;;
		*) continue ;;
		esac
		[ -n "$name" ] || continue
		case "$state" in
		enabled | enabled-runtime | linked | linked-runtime | indirect | generated)
			sc enable --now "$name"
			;;
		disabled)
			sc disable --now "$name"
			;;
		masked | masked-runtime)
			sc mask "$name"
			;;
		static)
			say "UNIT $name static (unchanged)"
			;;
		not-found | bad | "")
			sc disable --now "$name"
			;;
		*)
			echo "unknown unit state $state for $name" >&2
			exit 1
			;;
		esac
	done <"$MANIFEST"
}

restore_files
restore_dirs
sc daemon-reload
apply_units
say "ROLLBACK_OK $BACKUP"

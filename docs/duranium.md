# Image-based hosts (Nura "Duranium", OnePlus 6 / enchilada)

Duranium is an image-based Nura (postmarketOS-derived) system:

| Path | State |
|---|---|
| `/usr` (incl. `/usr/local`, `/opt`) | read-only erofs + sysext overlay |
| `/etc` | confext overlay, writable as root (upper in `/var/lib/extensions.mutable/etc`), **noexec** |
| `/var`, `/` | writable ext4 |
| `/var/lib/extensions`, `/var/lib/confexts` | sysext / confext images |
| `apk` | empty database — packages cannot be added |
| host tools | `lxc-*` present; no `nsenter`, `python3`, `cargo`, `gcc` |

The stack therefore installs into `/var/lib/waydroid-host-stack` and
`/etc/systemd/system`, never shells out to python3/nsenter on the host, and
uses root systemd units instead of `sudo -n` from user hooks.

## Verified baseline (2026-10)

- OnePlus 6 (`oneplus-enchilada`), kernel 7.1 sdm845, BlueZ 5.87, `hci_uart_qca`
- Waydroid 1.6.3, Lineage 20.0 VANILLA, fingerprint
  `waydroid/lineage_waydroid_arm64/waydroid_arm64:13/TQ3A.230901.001`
  → the TQ3A Bluetooth APK restore + JNI patch path applies.

## Build (desk)

```sh
rustup target add aarch64-unknown-linux-musl
cargo install cargo-zigbuild && pip install ziglang
cargo zigbuild --release --target aarch64-unknown-linux-musl \
  -p waydroid-bt-host -p waydroid-bt-guest-probe --features waydroid-bt-host/vendored-dbus
# static binaries in target/aarch64-unknown-linux-musl/release/
```

`vendored-dbus` statically links libdbus so nothing extra is needed on the phone.

## Install (phone)

```sh
# no root
sh scripts/install-host-system.sh --print-paths
sh scripts/install-host-system.sh --dry-run
# root
sudo sh scripts/install-duranium.sh            # = FORCE_IMMUTABLE=1 install-host-system.sh
# restart Waydroid so the LXC include takes effect
waydroid session stop
sudo systemctl restart waydroid-container
waydroid session start
```

Optional sysext instead of `/var/lib/waydroid-host-stack`:

```sh
sh scripts/build-sysext.sh                    # out/waydroid-host-stack.raw (or dir)
sudo sh scripts/install-host-system.sh --sysext out/waydroid-host-stack.raw
sudo reboot                                   # systemd-sysext.service merges it at boot
sudo sh scripts/install-host-system.sh --sysext-activate   # enable + start units
```

By default `--sysext` does **not** run `systemd-sysext refresh`: a refresh
unmerges and re-merges every extension, so anything running from another
sysext (on BengalOS, Waydroid itself ships as one) sees `/usr` change under it.
The extension is only staged in `/var/lib/extensions` (plus `/etc` fragments)
and merged at the next boot. `--refresh` opts into merging immediately and
prints the extensions it will re-merge.

Unsigned extensions are rejected if the image enforces a signed sysext image
policy; use the default install in that case. A sysext pinned with
`--id/--level` must be rebuilt after every OTA.

## Android side (Lineage 20 / TQ3A only)

```sh
sudo $SBINDIR/waydroid-restore-bluetooth-apk.sh Bluetooth.apk libbluetooth_jni.so
sudo $SBINDIR/waydroid-bt-stabilize-adapter.sh
```

Both refuse to run unless `system.img` reports SDK 33 / build id `TQ3A*`.

## NFC

`nfc0` (nxp_nci_i2c) exists, but neard is not in the image and cannot be
apk-installed. The NFC installer reports this and keeps push/fixture/last-tag
delivery; live tags need neard from the image or a sysext.

## Location (on demand)

Always-on GeoClue (`waydroid-geoclue-fix` + `waydroid-gps-inject`) keeps
ModemManager `gps-nmea` running and blocks deep sleep. The replacement is
`waydroid-gnss-host` plus the privileged guest app: GeoClue starts at EXACT
only while Android requests `gps` or `network`, and stops after a short
linger (also on guest disconnect and on container freeze). Install and the
verification steps are in `docs/gps-forward.md`.

```sh
sudo sh scripts/install-gnss-on-demand.sh
```

That disables the two legacy units. Do not enable them again beside
`waydroid-gnss-host`. `install-host-system.sh` will not turn them back on
while the on-demand unit is enabled. `do-root-install.sh` skips the
always-on `mmcli --location-enable-gps-nmea` step when
`waydroid-gnss-host` is already active.

The legacy units are still staged for rollback. They wrote
`/run/waydroid-host-stack/gps-fix` and injected it with `lxc-attach`. The
on-demand daemon still writes that file for compatibility; the guest app
injects over the unix socket instead.

Diagnostics: `sudo sh scripts/do-root-install.sh --diag` writes
`~/waydroid-bt-diag-<UTC>.txt` (+ `.logcat.gz`).

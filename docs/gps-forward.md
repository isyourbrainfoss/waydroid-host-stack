# GNSS on demand

Waydroid on this phone has no GNSS HAL. Location used to come from a GeoClue
client that called `Start()` once and never `Stop()`, with
`DistanceThreshold` and `TimeThreshold` both 0. ModemManager then kept
`gps-nmea` running (~1 Hz NMEA over QRTR) and the phone would not deep-sleep.
`waydroid-gps-inject.sh` polled `/run/waydroid-host-stack/gps-fix` and pushed
it into Android test providers with `lxc-attach`.

GPS is now provided only while Android is actually requesting location, at
GeoClue accuracy level 8 (EXACT). The FP5 drop-in
`waydroid-geoclue-fix.service.d/50-fp5-no-modem-gnss.conf` (forced level 8
while the unit still claimed STREET) is removed by the installer.

## Why a privileged guest app, not a soft GNSS HAL

The image is LineageOS 20 (Android 13, SDK 33), `vendor_type` MAINLINE, with
no GNSS HAL. A soft GNSS HAL would need an AIDL/HIDL service, a VINTF
fragment, and a demand path back to the host. The location framework already
publishes demand: `LocationProviderManager.setProviderRequest()` notifies
every `IProviderRequestListener` whether the provider is real or a test
provider. `LocationManager.addProviderRequestListener` (API 33, `@SystemApi`,
`LOCATION_HARDWARE`) therefore sees app demand on `gps` and `network`,
including fused requests, even when those providers are mocks.

The guest app is that listener and the injector. The host only starts GeoClue
while the app reports demand. A soft HAL would not change the power problem
and would be a much larger surface on an image that already accepts test
providers. The mock flag on injected locations is the tradeoff.

## Pieces

| Piece | Role |
|-------|------|
| `waydroid-gnss-host` | Listens on `/run/waydroid-gnss/host.sock`. Starts and stops GeoClue. |
| `guest/gnss-app` (`io.github.isyourbrainfoss.waydroid.gnss`) | Priv-app. Reports demand, owns the test providers, injects fixes. |
| `lxc/waydroid-gnss-mount.conf` | rbind `/run/waydroid-gnss` into the container. |
| `scripts/install-gnss-on-demand.sh` | Cutover. Disables the always-on units. |
| `protocol/gnss-v1.md` | Line protocol. |

Do not run `waydroid-geoclue-fix` and `waydroid-gnss-host` together. Two
GeoClue clients keep `gps-nmea` up.

## Power behaviour

Demand is active when any non-empty `gps` or `network` request is
outstanding. The minimum interval of those requests is sent in milliseconds.
`gps=1` means the gps provider itself was requested.

While demand is active, the guest is connected, and the container is not
frozen, the host calls GeoClue `Start()`:

- `RequestedAccuracyLevel` 8 (EXACT), including for network-only requests
- `TimeThreshold` = `max(1, interval_ms/1000)` seconds
- `DistanceThreshold` 0
- `DesktopId` `waydroid-gps-forward` (allowed by
  `packaging/geoclue/90-waydroid-host-stack.conf`, `system=true`)

Each `LocationUpdated` is written to the guest immediately. The system bus is
pumped (200 ms) only while that client is running, so an idle phone is not
woken by a GeoClue read loop.

When demand drops, the guest disconnects, or the container is frozen, the
host waits a linger (default 10 s, `--linger-s`) and then `Stop()`. Repeat
inactive events do not extend the linger. Demand that returns during the
linger cancels the stop and leaves the client running (the time threshold is
updated in place). Freeze wins over a still-pending request: after the
linger the client stays stopped until the container thaws. A disconnect
stops the client even if the last demand was active. A failed `Start` is
retried on the next reconcile. A failed `Stop` is retried on the next tick.

The container freezer is watched with inotify on `cgroup.events` (`frozen`
key). Discovery looks at well-known `lxc.payload.waydroid` paths, the LXC
pid (`$lxc_dir/init.pid`, `/run/lxc/waydroid/pid`, …) via `/proc/<pid>/cgroup`,
then a bounded walk of `/sys/fs/cgroup`. A cgroup v1 `freezer.state`
(`FROZEN` / `FREEZING` / `THAWED`) is accepted. If nothing is found the
daemon logs `CGROUP_WATCH_UNAVAILABLE` and does **not** force-stop on freeze
(GNSS follows demand and disconnect only). Pin the file with
`--cgroup-events PATH` or `WAYDROID_CGROUP_EVENTS`. There is no poll loop.

Writes to the guest socket are non-blocking. A frozen guest cannot read, and
a blocking write would delay `Stop()`.

`/run/waydroid-host-stack/gps-fix` is still written in the legacy `|` format
unless `--no-out` is set. Nothing in the new path reads it.

## Guest app

Installed as `/system/priv-app/WaydroidGnss/WaydroidGnss.apk` in the Waydroid
overlay, with:

- `system/etc/permissions/privapp-permissions-waydroid-gnss.xml` —
  `LOCATION_HARDWARE`, `MANAGE_APP_OPS_MODES`, `UPDATE_APP_OPS_STATS`,
  `WRITE_SECURE_SETTINGS`
- `system/etc/sysconfig/waydroid-gnss.xml` — hidden-api whitelist so the
  `@SystemApi` listener reflection is allowed
- `system/etc/default-permissions/waydroid-gnss.xml` — pre-grants the
  location runtime permissions

The app is `android:persistent="true"` and also starts on
`BOOT_COMPLETED` / `LOCKED_BOOT_COMPLETED`. It has no UI and no `INTERNET`.
It is signed with a throwaway test key, not the platform cert, so it does
not use `android:sharedUserId="android.uid.system"`.

It registers one `addProviderRequestListener` (reflection; the method is not
in the public `android.jar`). It adds `gps` and `network` test providers
with altitude, speed, and bearing support, low power, fine accuracy — the
same shape as `waydroid-gps-inject.sh setup`. Fixes use
`setTestProviderLocation`. Network accuracy is at least 30 m. The
`lxc-attach` inject loop is not used.

The mock-location app-op is `android:mock_location`. The app calls
`AppOpsManager.setMode` by reflection and sets the development / mock
settings. The installer also tries, once, if the container is already
`RUNNING`:

```sh
lxc-attach -n waydroid -- /system/bin/settings put global development_settings_enabled 1
lxc-attach -n waydroid -- /system/bin/settings put secure mock_location 1
lxc-attach -n waydroid -- /system/bin/appops set io.github.isyourbrainfoss.waydroid.gnss android:mock_location allow
lxc-attach -n waydroid -- /system/bin/cmd location set-location-enabled true
```

## Socket ownership

The daemon runs as the Waydroid session user (`User=` in the unit). GeoClue
`Start()` as root never replies, because the agent is the Phosh session
agent. `systemd` `RuntimeDirectory=waydroid-gnss` creates
`/run/waydroid-gnss` mode `0755`. The socket is mode `0666`
(`--socket-mode`). Android assigns the priv-app an unpredictable uid, and
the test key cannot put the app in `android.uid.system`, so a group or uid
match is not available. Any local process that can reach the socket can
assert `DEMAND` and turn GNSS on. The directory is not exported off the
phone.

## Install and rollback

Build first (desk or phone). The host binary is a static aarch64 musl build,
same feature set as `waydroid-geoclue-fix`:

```sh
export CC_aarch64_unknown_linux_musl="$HOME/.local/toolchains/aarch64-linux-musl-cross/bin/aarch64-linux-musl-gcc"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$CC_aarch64_unknown_linux_musl"
cargo build --release --target aarch64-unknown-linux-musl \
  -p waydroid-bt-host --features vendored-dbus
sh guest/gnss-app/build.sh
```

`guest/gnss-app/build.sh` uses docker `eclipse-temurin:17-jdk` for javac, a
protocol selftest, d8, keytool, and apksigner. `aapt2` and `zipalign` are
the desk SDK build-tools. The keystore is generated under
`guest/gnss-app/build/` (gitignored) with store password `android`. It is a
test key, not a secret worth keeping.

On the phone, as root, after those artifacts exist:

```sh
sudo sh scripts/install-gnss-on-demand.sh
# or: sudo sh scripts/install-gnss-on-demand.sh --bin PATH --apk PATH
sudo sh scripts/install-gnss-on-demand.sh --dry-run
```

The installer:

- copies the binary, the unit (with `@BINDIR@` and `@WAYDROID_USER@` filled
  in), the LXC fragment, and the overlay apk / xml
- appends `lxc.include = /etc/waydroid-gnss/lxc-mount.conf` at the **end** of
  the Waydroid LXC config when that config already exists (it does not
  record a missing config as absent)
- backs up every replaced or removed file under
  `/var/lib/waydroid-host-stack/backup/gnss-on-demand-<UTC timestamp>/`
  with `manifest.tsv`. The **earliest** of those directories is the
  pre-migration snapshot
- removes `50-fp5-no-modem-gnss.conf` if it is installed (backup first)
- `disable --now` `waydroid-gps-inject.service` and
  `waydroid-geoclue-fix.service`, then `daemon-reload`, then
  `enable --now waydroid-gnss-host.service`
- prints that the Waydroid session must be restarted so the rbind and the
  priv-app overlay load

```sh
waydroid session stop
sudo systemctl restart waydroid-container
waydroid session start
```

Rollback restores files and the previous unit enablement:

```sh
sudo sh scripts/rollback-gnss-on-demand.sh \
  /var/lib/waydroid-host-stack/backup/gnss-on-demand-<timestamp>
```

`install-host-system.sh` may stage `waydroid-gnss-host` when the binary is
already built, but it does not enable that unit. If the on-demand unit is
already enabled, a later host install does not turn the always-on GPS units
back on. `do-root-install.sh` skips the always-on `mmcli` gps-nmea enable
and the legacy inject check when `waydroid-gnss-host` is active.

## Build the guest app

```sh
sh guest/gnss-app/build.sh
# ANDROID_SDK_ROOT=~/Android/Sdk
# ANDROID_BUILD_TOOLS=~/Android/Sdk/build-tools/36.0.0
# GNSS_JDK_IMAGE=eclipse-temurin:17-jdk
```

The script runs `ProtocolSelfTest` (prints `PROTOCOL_SELFTEST_OK`), links
with `aapt2`, dexes with `d8 --min-api 33`, aligns, signs, and checks
`apksigner verify` and `aapt2 dump badging`.

## Verification (on the phone, after install and a session restart)

Do this on the device. It is not part of the desk build.

1. Screen on, no app using location. `mmcli -m any --location-status` shows
   `gps-nmea` **not** enabled. The host log shows demand inactive and the
   GeoClue client stopped (`journalctl -u waydroid-gnss-host`).
2. Open a maps app (or register a listener with `cmd location` /
   `dumpsys location`). Within a few seconds demand is active, `gps-nmea`
   is enabled, and `dumpsys location` shows a last location. The mock flag
   is expected.
3. Close the app. Within the 10 s linger the client stops, `gps-nmea` goes
   off, and `/proc/interrupts` glink-smem irq 270 drops to near zero.
4. Blank the screen so Waydroid freezes the container. The client stops
   even if a request is still pending.
5. `deeptrace.sh` base with the screen blanked: no `LOC.NMEA` in the
   qrtr decode, and sleep holds.

## Legacy

`waydroid-geoclue-fix` is the always-on client. Its CLI
(`--out`, `--desktop-id`, `--accuracy-level`, `--once`) is unchanged.
`scripts/waydroid-gps-inject.sh` is the `lxc-attach` poll loop
(`loop|once|thaw-once|setup|status`). The installer disables both units and
does not delete the binaries. Their selftests still run.

The user-level forwarder is a separate, older path (python GeoClue reader,
`sudo -n waydroid shell`). It is what image-based installs replaced first:

```sh
sh scripts/install-waydroid-gps-forward.sh
waydroid-gps-forward status|enable|disable|once|selftest
```

That loop idles when the root injector is active. Prefer the on-demand
units above; do not enable the user loop next to them.

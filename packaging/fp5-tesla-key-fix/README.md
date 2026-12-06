# FP5: Tesla phone key fixes (2026-12-06)

Branch `fix/disconnect-keeps-arm` (from `fix/le-autoconnect-armed` @ f19a77f; fbd3236 is its parent).

## A) bridge: guest Disconnect no longer drops the arm / early-reconnect

Field data 6 Dec: the guest HAL sends `Disconnect` for a link the car already dropped (or while
the bridge's early reconnect runs). The handler released the held kernel LE auto-connect arm,
aborted the early-reconnect watcher (no `early drop: active reconnect ok/failed` ever logged) and
called `Device1.Disconnect` (bluetoothd's delayed abort kills the next connect).

`linkpolicy::disconnect_kind` (pure, tested) decides: `Dead` (BlueZ Connected=false),
`Reconnecting` (watcher mid early-reconnect), `StaleAfterDrop` (live link <= 5 s after a drop /
reconnect, no notify streams) -> arm and watcher stay, no `Device1.Disconnect`; log
`guest disconnect ignored for arm/watcher (link not live)`. `Real` (live, settled or in use) ->
unchanged: unhold + disconnect. Keepalive loss, host Powered=false and guest soft-off still unhold
(armset, unchanged). Features token `disconnect-keeps-arm` added.

## B) boot: Bluetooth unblocked and powered after bootmac

`bootmac-bluetooth` (`/usr/bin/bootmac --bluetooth`) does `power off`, `public-addr`, then (only
if its rfkill snapshot saw "unblocked") `rfkill unblock` + `power on`. `public-addr` makes the kernel
re-register the controller, so those `btmgmt` calls log `Invalid Index (0x11)` on every boot
(harmless, 32 of 33 boots were fine). On 6 Dec 09:55 the snapshot was empty (bluetooth soft-blocked),
so nothing powered the adapter until 11:49. The unit also has no ordering against bluetoothd.
`fp5-bt-boot-power.service` (After=bootmac-bluetooth + bluetooth, WantedBy=bluetooth.target) waits for
hci0 and bootmac, then unblocks and powers on with retries. Opt-out marker
`/etc/fp5/bt-boot-power/keep-off`. `staged/bootmac-bt-power-retry.patch` is the minimal upstream
bootmac change (needs an image change; not installed).

## Install / rollback / verify

    run0 sh install.sh [--restart-bridge]       # backup: /var/lib/fp5-backup/20261206-tesla-key-fix/
    run0 sh /var/lib/fp5-backup/20261206-tesla-key-fix/rollback.sh [--restart-bridge]
    OLD=<1 Dec waydroid-bt-host> sh test/run-install-test.sh

Verify: `cat /run/waydroid-bt/features` has `disconnect-keeps-arm`; `journalctl -u waydroid-bt-host
| grep -E 'guest disconnect ignored|early drop: active reconnect'`; after a reboot
`journalctl -t fp5-bt-boot-power -b`.

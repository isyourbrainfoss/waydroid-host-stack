# FP5: keep the car's LE auto-connect armed (2026-12-01)

Branch `fix/le-autoconnect-armed` (from `fp5-frunk-link-fix` @ fbd3236). Only the bridge
binary `waydroid-bt-host` changes.

## Problem (1 Dec 16:20, read from the phone journal)

The guest HAL closes its passive-wait socket routinely (122 times this boot): the Android
stack cancels its background LE Create Connection and re-issues it later. Every close dropped
the wait and with it the kernel LE auto-connect entry (MGMT Remove Device). At 16:20:12 the
wait was cancelled and the stack re-issued only at 16:25:26 (314 s), when the Tesla app was
opened. In that gap nothing was armed, so the car could not reconnect by itself.

## Fix

* `host/src/bluez/armset.rs`: kernel auto-connect entries are reference counted (the kernel
  list is not: one Remove Device clears it whoever added it).
* While a guest keepalive is attached and Bluetooth is on, the peer of a passive wait is
  **held** (one extra reference). The routine socket closes then only drop the wait's
  reference; the kernel keeps the car on its accept list and connects as soon as it
  advertises, like the controller accept list on stock Android (autoConnect).
* The held reference is dropped when: the keepalive is lost (Waydroid stopped / HAL gone),
  host Bluetooth is turned off (adapter `Powered=false`), guest Bluetooth is turned off
  (soft-disable), the guest disconnects that peer explicitly, the client owning a *live*
  link vanishes, or the bridge stops (new SIGTERM/SIGINT handler).
* `connect_le` reuses an already connected peer before scanning (a link the kernel brought
  up while no guest request was pending; a connected car does not advertise).
* Link lost: the owner entry is cleared when the guest is told, so the old client closing its
  socket cannot tear down a kernel reconnect.
* `le-connection-abort-by-local` (22 this boot): about a third came 1-4 s after the bridge
  sent `Device1.Disconnect` for a link that was **already down** ("guest client gone"
  after "link lost"); that only starts bluetoothd's delayed disconnect, which aborts the
  next connect. The bridge now skips that call for a dead link. The other aborts (minutes or
  hours after any disconnect) have another cause and are not changed; they need a btmon capture.
* `/run/waydroid-bt/features` gains the token `le-autoconnect-held` (tesla-frunk-root.sh still
  matches `^kick-usr1 .*pid=N$`).

New log lines: `connect_le: passive wait (...) newly_held=.. held=..`,
`keepalive lost: held LE auto-connect arms released`, `host adapter Powered changed (held
auto-connect arms)`, `held LE auto-connect arm released reason=..`,
`guest client gone: its LE link is already down, no disconnect`.
No addresses, VIN or keys are added to any log line.

## Install / rollback (phone)

    run0 sh install.sh [--restart-bridge]        # refuses unless the 19 Nov bridge (c8cad8f2…) is installed
    run0 sh /var/lib/fp5-backup/20261201-le-autoconnect-armed/rollback.sh [--restart-bridge]

`--restart-bridge` restarts the Waydroid session through the 60-session-restart drop-in.

## Tests (box)

* `cargo test -p waydroid-bt-host --features waydroid-bt-host/vendored-dbus` (8 new armset tests,
  incl. `routine_wait_cancel_keeps_car_armed_while_keepalive` = the 16:20 regression)
* `sh packaging/fp5-le-autoconnect-armed/test/run-install-test.sh` (fake-root install/rollback)
* `sh packaging/tesla-frunk/sim/run-sim-tests.sh` (unchanged, still green)

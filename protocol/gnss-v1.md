# GNSS demand protocol v1

Line protocol between the privileged guest app
(`io.github.isyourbrainfoss.waydroid.gnss`) and `waydroid-gnss-host`.
This is not the Bluetooth protobuf envelope in `docs/protocol.md`.

## Transport

- Unix **stream** socket, one UTF-8 message per `\n`-terminated line.
- Host listens on `/run/waydroid-gnss/host.sock` (default mode `0666`).
- Guest dials the same path. The directory is rbind-mounted into the container
  (`lxc/waydroid-gnss-mount.conf`).
- Empty lines and lines whose first token starts with `#` are ignored.
- An unknown command is ignored. A malformed known command is an error
  (the host logs it and does not change demand).
- Host writes to the guest are non-blocking (`MSG_DONTWAIT | MSG_NOSIGNAL`).
  A frozen guest must not stall `GeoClue.Stop()`.

## Hello

Both sides send this on connect:

```
HELLO gnss 1
```

`1` is the major version. A different major is a hard mismatch: the host
closes that guest. Extra tokens are an error. There is no minor version.

## Guest → host

```
DEMAND active=<0|1> interval_ms=<u64> gps=<0|1>
```

Keys may arrive in any order. All three are required. Unknown keys are an
error. `active` and `gps` must be `0` or `1`. The canonical form the guest
writes (and the host logs) is:

```
DEMAND active=1 interval_ms=1000 gps=1
```

| Key | Meaning |
|-----|---------|
| `active` | `1` when any non-empty `gps` or `network` provider request is outstanding |
| `interval_ms` | Minimum interval among those active requests, in milliseconds (`0` if none) |
| `gps` | `1` when the `gps` provider itself is requested |

The host starts GeoClue at accuracy level 8 (EXACT) for **any** active demand,
including network-only (`gps=0`). `TimeThreshold` seconds is
`max(1, interval_ms/1000)`. `DistanceThreshold` stays 0.

## Host → guest

```
FIX <lat> <lon> <acc_m> <alt_m> <speed_mps> <bearing_deg> <unix_ms>
```

Eight fields. `lat`, `lon`, `acc_m`, and `unix_ms` are required.
`alt_m`, `speed_mps`, and `bearing_deg` are `-` when unknown.
`lat` is in `[-90, 90]`, `lon` in `[-180, 180]`, `acc_m >= 0`.
`unix_ms` is milliseconds since the Unix epoch (host clock at the update,
not a GeoClue timestamp property).

Numbers are finite decimals with trailing zeros stripped (`59.93516`, `1.5`,
`0`). `0` and `-0` both render as `0`. Missing optionals are the token `-`.

```
FIX 59.93516 10.946037 1.5 176.8 0 90 1717000000123
FIX 1 2 50 - - - 5
```

On connect the host sends `HELLO`, then the last fix if it is fresh
(default max age 30 s, `--fix-max-age-s`), then waits for `DEMAND`.
Each later `LocationUpdated` is forwarded immediately.

The guest injects `gps` with the reported accuracy and `network` with
`max(accuracy, 30)` metres.

## Compatibility file

When `--out` is set (default `/run/waydroid-host-stack/gps-fix`), the host
also writes the legacy one-line file used by `waydroid-gps-inject.sh`:

```
lat|lon|acc_m|alt_m|speed_mps|bearing_deg|unix_secs|description
```

Empty optional fields are empty, not `-`. `|` and newlines are stripped from
`description`. The default description is `geoclue`. Unix time is seconds
(`unix_ms / 1000`). Example for the bare fix above with description `a|b`:

```
1|2|50||||0|ab
```

`--no-out` skips the file. New installs do not run the legacy injector.

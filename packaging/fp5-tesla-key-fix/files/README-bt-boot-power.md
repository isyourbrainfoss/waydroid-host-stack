FP5 bt-boot-power (6 Dec 2026). Runs once per boot after bootmac-bluetooth/bluetoothd:
waits for hci0, waits for bootmac to finish, then rfkill-unblocks and `btmgmt power on`
(retry on Invalid Index) until the adapter is powered. Opt out: `touch /etc/fp5/bt-boot-power/keep-off`.
Status: /etc/fp5/bt-boot-power/fp5-bt-boot-power --status. Log: journalctl -t fp5-bt-boot-power.
Remove: run0 sh <backup dir>/rollback.sh

NOT installed by install.sh. Upstreamable minimal fix for /usr/bin/bootmac (postmarketOS
bootmac, BengalOS image). Needs an image/sysext change; /usr is immutable on the phone.
Two limits of the patch: it does not help when the rfkill snapshot is empty (the live fix
fp5-bt-boot-power covers that), and it keeps bootmac's "restore only if it was unblocked".

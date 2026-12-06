#!/bin/sh
# Build WaydroidGnss.apk (privileged guest injector).
#
# Reproducible pieces:
#   * javac / d8 / apksigner run in eclipse-temurin:17-jdk (docker)
#   * aapt2 / zipalign are the desk Android SDK build-tools (linux x86_64)
#   * signing key is a throwaway debug keystore generated in the build dir
#     and not committed (guest/gnss-app/build/ is gitignored)
#
#   sh guest/gnss-app/build.sh
#   ANDROID_SDK_ROOT=~/Android/Sdk ANDROID_BUILD_TOOLS=~/Android/Sdk/build-tools/36.0.0 \
#     sh guest/gnss-app/build.sh
#
# Outputs:
#   guest/gnss-app/build/WaydroidGnss.apk
#   guest/gnss-app/build/PROTOCOL_SELFTEST_OK in the docker log
set -eu

APP="$(CDPATH='' cd -- "$(dirname "$0")" && pwd)"
SDK="${ANDROID_SDK_ROOT:-${HOME}/Android/Sdk}"
BT="${ANDROID_BUILD_TOOLS:-$SDK/build-tools/36.0.0}"
JAR="${ANDROID_JAR:-$SDK/platforms/android-34/android.jar}"
OUT="${OUT:-$APP/build}"
IMAGE="${GNSS_JDK_IMAGE:-eclipse-temurin:17-jdk}"

if [ ! -f "$JAR" ]; then
	echo "missing android.jar: $JAR" >&2
	exit 1
fi
if [ ! -x "$BT/aapt2" ] || [ ! -x "$BT/zipalign" ]; then
	echo "missing aapt2/zipalign in $BT" >&2
	exit 1
fi

# A previous docker run may have left root-owned class files. Clean those
# from inside the image, then recreate the tree as this user.
if [ -d "$OUT" ] && ! rm -rf "$OUT" 2>/dev/null; then
	docker run --rm -u 0 -v "$OUT":/out "$IMAGE" \
		rm -rf /out/classes /out/selftest /out/dex /out/unsigned.apk /out/aligned.apk \
			/out/WaydroidGnss.apk /out/WaydroidGnss.apk.idsig /out/testkey.keystore \
			/out/badging.txt
	rm -rf "$OUT"
fi
mkdir -p "$OUT/classes" "$OUT/selftest" "$OUT/dex"

# javac, the protocol selftest, and d8 need a JDK. The desk has none; docker does.
# --user keeps the class files writable by the next rebuild.
docker run --rm --user "$(id -u):$(id -g)" \
	-e ANDROID_JAR=/opt/sdk-jar/android.jar \
	-e D8_JAR=/opt/bt/lib/d8.jar \
	-e HOME=/tmp \
	-v "$APP":/src:ro \
	-v "$JAR":/opt/sdk-jar/android.jar:ro \
	-v "$BT":/opt/bt:ro \
	-v "$OUT":/out \
	-w /src \
	"$IMAGE" \
	bash -ceu '
		find src -name "*.java" ! -name "ProtocolSelfTest.java" > /tmp/apk-sources
		javac -encoding UTF-8 -source 11 -target 11 \
			-classpath "$ANDROID_JAR" -d /out/classes @/tmp/apk-sources
		javac -encoding UTF-8 -source 11 -target 11 -d /out/selftest \
			src/io/github/isyourbrainfoss/waydroid/gnss/Protocol.java \
			src/io/github/isyourbrainfoss/waydroid/gnss/DemandTracker.java \
			src/io/github/isyourbrainfoss/waydroid/gnss/InjectPolicy.java \
			src/io/github/isyourbrainfoss/waydroid/gnss/ProtocolSelfTest.java
		java -cp /out/selftest io.github.isyourbrainfoss.waydroid.gnss.ProtocolSelfTest
		java -cp "$D8_JAR" com.android.tools.r8.D8 --min-api 33 \
			--output /out/dex $(find /out/classes -name "*.class")
	'

"$BT/aapt2" link -o "$OUT/unsigned.apk" \
	--manifest "$APP/AndroidManifest.xml" \
	-I "$JAR" \
	--min-sdk-version 33 \
	--target-sdk-version 33 \
	--version-code 1 \
	--version-name 1.0

python3 - "$OUT/unsigned.apk" "$OUT/dex/classes.dex" <<'PY'
import sys, zipfile
apk, dex = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(apk, "a") as z:
    z.write(dex, "classes.dex")
PY

# 4-byte alignment for uncompressed .so; classes.dex is stored compressed by
# default and zipalign still checks the archive. -p is page-align for .so.
"$BT/zipalign" -f -p 4 "$OUT/unsigned.apk" "$OUT/aligned.apk"

# Throwaway test key. storepass is not a secret; the file is build output.
docker run --rm --user "$(id -u):$(id -g)" \
	-e BT=/opt/bt \
	-e HOME=/tmp \
	-v "$BT":/opt/bt:ro \
	-v "$OUT":/out \
	-w /out \
	"$IMAGE" \
	bash -ceu '
		keytool -genkeypair -keystore /out/testkey.keystore \
			-storepass android -keypass android -alias waydroid-gnss \
			-keyalg RSA -keysize 2048 -validity 10000 \
			-dname "CN=Waydroid GNSS test,O=waydroid-host-stack"
		java -jar "$BT/lib/apksigner.jar" sign \
			--ks /out/testkey.keystore --ks-pass pass:android --key-pass pass:android \
			--ks-key-alias waydroid-gnss \
			--out /out/WaydroidGnss.apk /out/aligned.apk
		java -jar "$BT/lib/apksigner.jar" verify --verbose /out/WaydroidGnss.apk
	'

"$BT/aapt2" dump badging "$OUT/WaydroidGnss.apk" | tee "$OUT/badging.txt" | head -n 20
echo "APK $OUT/WaydroidGnss.apk"

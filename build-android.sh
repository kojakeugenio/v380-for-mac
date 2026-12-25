#!/usr/bin/env bash
# Build and sign V380Viewer.apk. Run from this folder, in Git Bash on Windows or in Terminal on a Mac.
# EMULATOR=1 makes V380Viewer-emulator.apk instead, for the Android emulator on an Intel computer.
set -euo pipefail
source tools/env.sh
if [ "$(uname)" = Darwin ]; then
  BT="$(ls -d "$SDK"/build-tools/* | sort -V | tail -1)"; PYTHON=python3; END=
  export JAVA_HOME="$(/usr/libexec/java_home -v 21)"; KEYTOOL="$JAVA_HOME/bin/keytool"
  cygpath() { echo "$2"; }        # paths need no change here
else
  SDK="$HOME/android-sdk"; BT="$SDK/build-tools/android-16"; PYTHON=python; END=.cmd
  export JAVA_HOME="$(ls -d "/c/Program Files/Java/jdk-21"* | head -1)"; KEYTOOL="$(ls "/c/Program Files/Java/"*/bin/keytool.exe | head -1)"
fi
JAR="$SDK/platforms/android-36/android.jar"; export PATH="$JAVA_HOME/bin:$PATH"
W="$(cygpath -m "$NDK_BIN")"; O=target/apk; T=target/android; APK=V380Viewer.apk; ABIS="arm64-v8a=aarch64-linux-android armeabi-v7a=armv7-linux-androideabi"
if [ -n "${EMULATOR:-}" ]; then O=target/apk-emulator; T=target/android-emulator; APK=V380Viewer-emulator.apk; ABIS="x86_64=x86_64-linux-android"; fi
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$W/aarch64-linux-android26-clang$END"
export CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER="$W/armv7a-linux-androideabi26-clang$END"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$W/x86_64-linux-android26-clang$END"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-Clink-arg=-Wl,-z,max-page-size=16384"
export CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS="$CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS"
for a in $ABIS; do set -- "$@" --target "${a#*=}"; done
cargo build --release --lib "$@" --target-dir "$T"
rm -rf "$O"; mkdir -p "$O/classes"
"$BT/aapt2" compile --dir android/res -o "$O/res.zip"
"$BT/aapt2" link -I "$JAR" --manifest android/AndroidManifest.xml --java "$O/gen" -o "$O/base.apk" "$O/res.zip"
javac -Xlint:-options -nowarn --release 11 -cp "$(cygpath -m "$JAR")" -d "$O/classes" android/java/com/v380viewer/app/*.java "$O"/gen/com/v380viewer/app/R.java
java -cp "$(cygpath -m "$BT/lib/d8.jar")" com.android.tools.r8.D8 --release --min-api 26 --lib "$(cygpath -m "$JAR")" --output "$O" "$O"/classes/com/v380viewer/app/*.class
"$PYTHON" - "$O" "$T" $ABIS <<'P'
import sys, zipfile
o = sys.argv[1]
with zipfile.ZipFile(o + "/base.apk", "a") as z:
    z.write(o + "/classes.dex", "classes.dex", zipfile.ZIP_DEFLATED)
    for abi, target in (a.split("=") for a in sys.argv[3:]):
        z.write(f"{sys.argv[2]}/{target}/release/libv380viewer.so", f"lib/{abi}/libv380viewer.so", zipfile.ZIP_STORED)
P
"$BT/zipalign" -f -P 16 4 "$O/base.apk" "$O/aligned.apk"
# Updates install over the old app only when signed with this same key. Keep both files, and keep them private.
if [ ! -f android/signing.keystore ]; then
  "$PYTHON" -c "import secrets; print(secrets.token_urlsafe(24), end='')" > android/signing.pass
  "$KEYTOOL" -genkeypair -keystore android/signing.keystore -storepass:file android/signing.pass \
    -alias v380viewer -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=v380 Viewer"
fi
java -jar "$(cygpath -m "$BT/lib/apksigner.jar")" sign --ks android/signing.keystore --ks-pass file:android/signing.pass --out "$O/$APK" "$O/aligned.apk"
java -jar "$(cygpath -m "$BT/lib/apksigner.jar")" verify --print-certs "$O/$APK" | head -2
ls -la "$O/$APK"

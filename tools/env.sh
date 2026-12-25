# Tools for building v380 Viewer. Use: source tools/env.sh
if [ "$(uname)" = Darwin ]; then
  # On a Mac: Rust from rustup, and the Android tools where Android Studio puts them.
  export PATH="$HOME/.cargo/bin:$PATH" MACOSX_DEPLOYMENT_TARGET=12.0
  SDK="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
  NDK_BIN="$(ls -d "$SDK"/ndk/*/toolchains/llvm/prebuilt/darwin-x86_64/bin 2>/dev/null | sort -V | tail -1 || true)"      # empty without the Android tools: a Mac build does not need them
  export CC_aarch64_linux_android="$NDK_BIN/aarch64-linux-android26-clang" CC_armv7_linux_androideabi="$NDK_BIN/armv7a-linux-androideabi26-clang" CC_x86_64_linux_android="$NDK_BIN/x86_64-linux-android26-clang"
  export AR_aarch64_linux_android="$NDK_BIN/llvm-ar" AR_armv7_linux_androideabi="$NDK_BIN/llvm-ar" AR_x86_64_linux_android="$NDK_BIN/llvm-ar"
  return 0
fi
NDK_BIN="$HOME/android-sdk/ndk/android-ndk-r28c/toolchains/llvm/prebuilt/windows-x86_64/bin"
RUST_LIB="$HOME/.rustup/toolchains/stable-x86_64-pc-windows-gnu/lib/rustlib/x86_64-pc-windows-gnu/bin"
export V380VIEWER_CLANG="$(cygpath -m "$NDK_BIN/clang.exe")"
export PATH="$HOME/.cargo/bin:$PWD/target/tools:$PATH"
[ -f target/tools/as.exe ] || { mkdir -p target/tools; cp "$RUST_LIB/self-contained/"{dlltool.exe,libwinpthread-1.dll} target/tools/; rustc -O -o target/tools/as.exe tools/as.rs; }
# The encryption library has a little C code: build it with the Android tools' compiler, for Windows.
export CC_x86_64_pc_windows_gnu="$V380VIEWER_CLANG" AR_x86_64_pc_windows_gnu="$(cygpath -m "$NDK_BIN/llvm-ar.exe")"
export CFLAGS_x86_64_pc_windows_gnu="--target=x86_64-w64-windows-gnu -I$(cygpath -m "$PWD")/tools/include"
export CC_aarch64_linux_android="$(cygpath -m "$NDK_BIN")/aarch64-linux-android26-clang.cmd" CC_armv7_linux_androideabi="$(cygpath -m "$NDK_BIN")/armv7a-linux-androideabi26-clang.cmd"
export AR_aarch64_linux_android="$AR_x86_64_pc_windows_gnu" AR_armv7_linux_androideabi="$AR_x86_64_pc_windows_gnu"
# A library we use also builds an unused DLL, which would otherwise export too many names to link.
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-Clink-arg=-Wl,--exclude-all-symbols"

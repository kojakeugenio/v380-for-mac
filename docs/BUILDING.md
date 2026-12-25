# Building v380 Viewer

[Back to the README](../README.md)

Build from this folder in Git Bash on Windows, or in Terminal on a Mac:

- Tests: `source tools/env.sh && cargo test --lib && for t in test_*.cjs; do node "$t" || break; done`
- Windows: `source tools/env.sh && cargo build --release` gives `target/release/V380Viewer.exe`
- Mac (on a Mac): `bash build-mac.sh` gives `target/mac/V380 for Mac.app` and `V380 for Mac.dmg` for this Mac's processor and macOS 12 or later; `UNIVERSAL=1 bash build-mac.sh` builds for Intel and Apple Silicon
- Android: `bash build-android.sh` gives `target/apk/V380Viewer.apk`

Local builds on Windows need Rust (GNU toolchain), the Android tools in `~/android-sdk`, and a JDK. On a Mac they need Rust from rustup.rs with the targets of the build script, Xcode's command line tools, and for Android the SDK and NDK of Android Studio and JDK 21.

The Mac app is not signed with an Apple developer certificate, so on another Mac the first start is refused: allow it in System Settings, Privacy & Security, Open Anyway. `SIGN="Developer ID Application: ..." bash build-mac.sh` signs it with a certificate.

Keep `android/signing.keystore` and `android/signing.pass` private and backed up. Phones accept an update only when it is signed with the same key.

## Publish a Mac release

Update the package version in `Cargo.toml` and the lockfile, commit the tested version and push the branch. Push a new stable tag matching the version, such as `v1.7.6`. The [Mac release workflow](../.github/workflows/mac-release.yml) tests the tag, builds for both architectures, checks the app signature and disk image, and publishes the DMG and SHA-256 checksum together.

Keep the asset names `V380-for-Mac.dmg` and `SHA256SUMS.txt` unchanged so the README links continue to work. The workflow uses ad hoc signing. It does not use a Developer ID or submit a build to Apple for notarization.

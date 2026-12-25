<p align="center"><img src="assets/icon192.png" width="112" alt="v380 Viewer icon"></p>

<h1 align="center">v380 Viewer</h1>

<p align="center">
  <b>Watch, control and record your V380 and ONVIF cameras from one fast desktop and phone app.</b><br>
  Local first. No ads. No account needed on your own network.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-12%2B-0b1e45?logo=apple&logoColor=white" alt="macOS 12 or later">
  <img src="https://img.shields.io/badge/Windows-x64-0b1e45" alt="Windows x64">
  <img src="https://img.shields.io/badge/Android-8%2B-0b1e45?logo=android&logoColor=white" alt="Android 8 or later">
  <img src="https://img.shields.io/badge/built_with-Rust-3a68ae?logo=rust&logoColor=white" alt="Built with Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-94c5ff" alt="MIT license"></a>
</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#connect-your-cameras">Connect</a> ·
  <a href="#privacy-and-security">Privacy</a> ·
  <a href="#development">Development</a>
</p>

<p align="center">
  <a href="docs/media/demo.mp4"><img src="docs/media/demo.webp" width="100%" alt="Walkthrough: six cameras in a grid, one enlarged, then live view, playback and the light theme"></a>
</p>
<p align="center"><sub><a href="docs/media/demo.mp4">Watch the full-quality video (MP4)</a>. All footage on this page is computer-generated and served by simulated cameras.</sub></p>

## Features

| | |
|---|---|
| **Camera grid** | Every camera at once. Fill the window or choose 1 to 4 columns, drag to rearrange, size each one S, M or L, and hold a tile to enlarge it. |
| **Live view** | Snapshots, recording, digital zoom, picture-in-picture, full screen, and side-by-side view for dual-lens cameras. |
| **Pan and tilt** | On-screen pad, arrow keys, adjustable steps and saved positions. |
| **Intercom** | Listen, speak through the camera, or sound its siren. |
| **Playback** | Recordings on this device, on the SD card of older V380 cameras, and in V380 cloud, with a zoomable day timeline. |
| **Motion clips** | Records when something moves and lists it under Events. |
| **Watch from anywhere** | Pair your phone with your home computer over an end-to-end encrypted link, or use your V380 account. |
| **Runs quietly** | Stays in the menu bar or system tray, and can start with your computer. |
| **Android extras** | Home screen widget and app lock with fingerprint, face or PIN. |

What a camera supports depends on its model and how you connect. See [compatibility](#compatibility).

## Screenshots

**Grid**: all your cameras on one page

![Six live cameras in a grid](docs/media/grid.webp)

**Live**: pan and tilt, intercom, light and night vision

![Live view with camera controls](docs/media/live.webp)

**Playback**: every recording on a timeline

![Playback with a list of recordings and a day timeline](docs/media/playback.webp)

<table>
  <tr>
    <td width="50%"><img src="docs/media/arrange.webp" alt="Arranging the grid with one large camera"><br><sub><b>Arrange</b>: drag cameras and choose their size</sub></td>
    <td width="50%"><img src="docs/media/live-light.webp" alt="Live view in the light theme"><br><sub><b>Light theme</b></sub></td>
  </tr>
</table>

**On a phone-sized screen**

<p align="center">
  <img src="docs/media/mobile-live.webp" width="31%" alt="Live view on a phone-sized screen">
  <img src="docs/media/mobile-grid.webp" width="31%" alt="Camera grid on a phone-sized screen">
  <img src="docs/media/mobile-playback.webp" width="31%" alt="Playback on a phone-sized screen">
</p>

## Get started

Clone this repository, open a terminal in its folder, and build for your platform.

| Platform | Command | Result |
|---|---|---|
| macOS | `bash build-mac.sh` | `target/mac/V380Viewer.dmg` |
| Windows (Git Bash) | `source tools/env.sh && cargo build --release` | `target/release/V380Viewer.exe` |
| Android | `bash build-android.sh` | `target/apk/V380Viewer.apk` |

On a Mac you need [Rust](https://rustup.rs) and Xcode's command line tools. Windows and Android need a few more tools, listed in the [build guide](docs/BUILDING.md).

> [!NOTE]
> Builds are not signed with a paid certificate. On another Mac, allow the first start in **System Settings → Privacy & Security → Open Anyway**.

## Connect your cameras

1. Open v380 Viewer, go to **Grid** and press **Add camera**.
2. Pick a camera found on your network, or enter its address and password.
3. To watch away from home, press the server button beside the camera name and choose a route:

| Route | How it works | Needs |
|---|---|---|
| **Local Network** (default) | Talks directly to cameras on your network | Nothing else |
| **PC Pair** | Reaches home through your own computer, encrypted end to end over [iroh](https://github.com/n0-computer/iroh) | v380 Viewer running at home |
| **V380 Servers** | Uses V380's relays and your V380 camera list | A V380 account |

### Compatibility

| Camera | Video | Notes |
|---|---|---|
| V380, current models | H.264, H.265 | Full controls. The newest platform (`pver` 5) may refuse the V380 Servers route. |
| V380, older models | H.264, H.265 | Video, sound, pan and tilt, light, night vision and SD card playback. No Speak or Siren. |
| Other ONVIF cameras | H.264 over RTSP | Controls depend on what the camera offers. |

H.265 plays on Macs as is. Windows needs *HEVC Video Extensions* from the Microsoft Store, and Android needs a phone whose WebView can decode it.

## Privacy and security

- **Local by default.** Remote routes stay off until you set them up.
- **Saved V380 sign-ins are encrypted** with Windows DPAPI, the Mac Keychain or the Android key store.
- **The app's local server is private.** It listens on `127.0.0.1` only, and every request needs a key made for that run.
- **PC Pair is end-to-end encrypted.** A relay may pass the data on but cannot read it.

> [!WARNING]
> V380's own services have weaknesses this app cannot fix. Parts of their protocol, including cloud videos, travel over plain HTTP, and older cameras send weakly protected passwords and video. Prefer **Local Network** or **PC Pair**. [How it works](docs/HOW-IT-WORKS.md) has the details.

Never share `config.json`, `v380.json` or `link.json`: they hold camera settings, tokens and private keys. Git already ignores them. Only connect to cameras you own or have permission to view.

## Development

One Rust engine and one web interface are shared by all three apps.

```text
src/        Engine: V380, ONVIF, RTSP, pairing, recording, local server
ui/         Interface: plain HTML, CSS and JavaScript, no build step
android/    Android app and widget
examples/   Small command-line checks
tools/      Build helpers
```

Run the tests with Rust and Node.js installed:

```bash
cargo test --lib
```

```bash
for t in test_*.cjs; do node "$t" || break; done
```

The tests use simulated cameras and V380 servers, so you do not need any hardware.

**Read more:** [How it works](docs/HOW-IT-WORKS.md) · [Build guide](docs/BUILDING.md) · [Signed Windows releases](docs/RELEASING.md)

### Contributing

Issues and pull requests are welcome. Please run both test commands first, and include your camera model and firmware when reporting a camera problem. Remove passwords, device numbers and private footage from logs and screenshots.

## License and credits

[MIT](LICENSE). v380 Viewer is based on [CamViewer](https://github.com/AleemIqbal/CamViewer) by Aleem Iqbal and contributors. Third-party dependencies and the bundled Microsoft `WebView2Loader.dll` keep their own licenses.

v380 Viewer is an independent project. It is not affiliated with or endorsed by the makers of V380. V380 and other names belong to their owners.

<p align="center">
  <img src="assets/icon192.png" width="82" alt="">
</p>

<h1 align="center">V380 for Mac</h1>

<p align="center">
  Watch your V380 and ONVIF cameras together, talk through a camera, and review motion clips on your Mac.<br>
  <strong>No V380 account needed for local viewing.</strong>
</p>

<p align="center">
  <a href="https://github.com/kojakeugenio/v380-for-mac/releases/latest/download/V380-for-Mac.dmg"><img src="docs/media/download-mac.svg" width="250" alt="Download the universal macOS app"></a><br>
  <sub>macOS 12 or later · Apple silicon and Intel · <a href="https://github.com/kojakeugenio/v380-for-mac/releases/latest">Release notes</a> · <a href="https://github.com/kojakeugenio/v380-for-mac/releases/latest/download/SHA256SUMS.txt">SHA-256</a></sub>
</p>

<p align="center">
  <a href="#get-started">Get started</a> ·
  <a href="#camera-compatibility">Camera compatibility</a> ·
  <a href="#remote-viewing">Remote viewing</a> ·
  <a href="#development">Development</a>
</p>

<p align="center">
  <a href="docs/media/demo.mp4?raw=1"><img src="docs/media/demo.webp" width="100%" alt="Five cameras in Grid. The front porch opens in Live, then zooms in on a cat beside a delivery."></a>
</p>
<p align="center">
  <a href="docs/media/demo.mp4?raw=1"><strong>Watch the 30-second walkthrough</strong></a> ·
  <a href="docs/media/grid.webp">Still image</a> ·
  <a href="#screenshots">More screenshots</a><br>
  <sub>Recorded in the app with simulated cameras and AI-generated stills. No private footage is shown.</sub>
</p>

## Get started

### Install on macOS

1. [Download the universal disk image](https://github.com/kojakeugenio/v380-for-mac/releases/latest/download/V380-for-Mac.dmg).
2. Open **V380-for-Mac.dmg** and drag **V380 for Mac** into **Applications**.
3. Open the app from **Applications** and [connect your first camera](#connect-your-first-camera).

The release is ad hoc signed and has not been notarized by Apple. macOS may block the first launch. To check the download, save [SHA256SUMS.txt](https://github.com/kojakeugenio/v380-for-mac/releases/latest/download/SHA256SUMS.txt) alongside the DMG and run `shasum -a 256 -c SHA256SUMS.txt` in that folder.

<details>
<summary>Build from source instead</summary>


Install [Rust](https://rustup.rs) and the Xcode Command Line Tools (`xcode-select --install`). Run these commands from the project folder.

```bash
bash build-mac.sh
open target/mac/
```

Open the disk image in that folder and drag the app into Applications. The default build targets your Mac’s processor. Local builds use an ad hoc signature unless you supply a Developer ID certificate.

</details>

### Connect your first camera

1. Put your Mac and camera on the same network. Open **Grid → Add camera**.
2. Choose **Find cameras on my network** or enter the camera’s IP address.
3. Enter the camera credentials and select **Save & connect**. For V380 models that need a LAN password, use the one configured on the camera.
4. Open the camera in **Live**. Repeat these steps to add another view to **Grid**.

If a camera appears in the list but won’t play, check its stream format below. For RTSP, select H.264 in the camera settings.

## Camera compatibility

| Camera or connection | Video | What to expect |
| --- | --- | --- |
| Current V380 models | H.264 or H.265 | Pan, tilt, two-way audio and dual-lens views depend on the model. Some newer cameras (`pver` 5) may reject the V380 Servers route. |
| Older V380 models | H.264 or H.265 | Listen, pan and tilt, light controls, night vision and SD card playback on supported models. Speak and Siren are unavailable. |
| ONVIF with RTSP | H.264 | Controls depend on what the camera exposes through ONVIF. |

## Screenshots

### Keep the front porch in view

Choose **Arrange** to drag cameras into place and give the busiest one a larger tile. Press and hold any feed for a closer look without leaving the grid.

[![The porch fills the main tile, with the driveway, garden, garage and patio below](docs/media/grid.webp)](docs/media/grid.webp)

### Check a delivery

Scroll over the picture for digital zoom. Use the arrow keys to move a supported camera, or choose **Focus** to hide the controls. **Small window** keeps the feed above your other apps.

| Dark theme | Light theme |
| --- | --- |
| [![Live view with intercom, pan and tilt controls and recent clips](docs/media/live.webp)](docs/media/live.webp) | [![The same front porch camera and controls in light mode](docs/media/live-light.webp)](docs/media/live-light.webp) |

### Find the moment motion started

Open a clip from **Recents** or **Events**, then zoom the **Playback** timeline from a full day to six hours or one hour. Switch between local recordings, a supported camera’s SD card and V380 cloud recordings.

[![Playback shows the cat investigating the parcel, a list of recordings and the day timeline](docs/media/playback.webp)](docs/media/playback.webp)

<details>
<summary>Grid arrangement and narrow windows</summary>

<p><img src="docs/media/arrange.webp" width="100%" alt="Arrange mode with small, medium and large tile choices"></p>
<p align="center">
  <img src="docs/media/mobile-grid.webp" width="32%" alt="Five cameras in a narrow window">
  <img src="docs/media/mobile-live.webp" width="32%" alt="Live view with controls below the picture">
  <img src="docs/media/mobile-playback.webp" width="32%" alt="Playback with a compact timeline">
</p>
</details>

## Remote viewing

The button beside the camera name selects the connection route. Start with **Local Network**. Remote access is optional.

| Route | When to use it |
| --- | --- |
| **Local Network** | Connect directly at home. If the camera is unreachable, the app can fall back to remote routes you’ve enabled. |
| **PC Pair** | Pair a second device with your home Mac. Leave the Mac running with the app open. The paired devices use an encrypted [iroh](https://github.com/n0-computer/iroh) connection. |
| **V380 Servers** | Sign in to use your V380 camera list and the vendor’s relays. |

> [!WARNING]
> V380 serves cloud recordings over plain HTTP. Older camera protocols also offer limited protection for credentials and video. Prefer **Local Network** or **PC Pair** when possible. See [how connections work](docs/HOW-IT-WORKS.md).

The app stores the encryption key for a remembered V380 login in macOS Keychain. Keep `config.json`, `v380.json` and `link.json` private. They can contain camera credentials, tokens or pairing keys.

## Development

The Rust engine lives in [src/](src/). The interface uses plain HTML, CSS and JavaScript in [ui/](ui/). Rebuild the app after changing the embedded interface.

Run the Rust and JavaScript tests with Rust and Node.js installed. The default test suites use simulated devices.

```bash
cargo test --lib
(for test in test_*.cjs; do node "$test" || exit 1; done)
```

<details>
<summary>Build one app for Apple silicon and Intel</summary>

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
UNIVERSAL=1 bash build-mac.sh
```

</details>

### Other platforms

This branch also builds **v380 Viewer** for Windows and Android. Android includes a home screen widget and app lock.

| Platform | Build command | Output |
| --- | --- | --- |
| Windows (Git Bash) | `source tools/env.sh && cargo build --release` | `target/release/V380Viewer.exe` |
| Android | `bash build-android.sh` | `target/apk/V380Viewer.apk` |

See the [build guide](docs/BUILDING.md), [architecture notes](docs/HOW-IT-WORKS.md) and [Windows release guide](docs/RELEASING.md).

When reporting an issue, include the camera model, firmware, macOS version and connection route. Remove passwords, device numbers and private images from screenshots and logs.

## License

[MIT](LICENSE). Third-party dependencies and the bundled Microsoft WebView2 loader retain their own licenses.

V380 for Mac is an independent project. It is not affiliated with or endorsed by the makers of V380.

#[cfg(target_os = "android")]
mod android;
pub mod app;
pub mod audio;
pub mod cloud;
pub mod decode;
pub mod http;
pub mod link;
pub mod live;
pub mod motion;
pub mod mp4;
pub mod old;
pub mod onvif;
pub mod replay;
pub mod rtsp;
pub mod scan;
pub mod sd;
pub mod settings;
#[cfg(windows)]
pub mod startup;
#[cfg(target_os = "macos")]
#[path = "startup_mac.rs"]
pub mod startup;
pub mod util;
pub mod v380;
pub mod vault;

/// The Windows and Mac apps can stay in the background and be the home PC that phones pair with.
pub const DESKTOP: bool = cfg!(any(windows, target_os = "macos"));

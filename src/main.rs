#![windows_subsystem = "windows"]
//! The Windows window. The Mac's is in mac.rs.
#[cfg(windows)]
fn main() {
    if let Err(e) = window::run() {
        use windows::{core::*, Win32::UI::WindowsAndMessaging::*};
        unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(format!("v380 Viewer could not start.\n\n{e}")),
                w!("v380 Viewer"),
                MB_ICONERROR,
            );
        }
    }
}
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
fn main() {
    if let Err(e) = mac::run() {
        mac::ask("V380 for Mac could not start.", &e.to_string(), &["OK"]);
    }
}
#[cfg(not(any(windows, target_os = "macos")))]
fn main() {}

/// The web view's loader travels inside this program, so there is a single file to keep.
#[cfg(windows)]
mod loader {
    use std::ffi::c_void;
    use windows::{core::*, Win32::System::LibraryLoader::*};
    type Create =
        unsafe extern "system" fn(*const u16, *const u16, *mut c_void, *mut c_void) -> HRESULT;
    #[no_mangle]
    unsafe extern "system" fn CreateCoreWebView2EnvironmentWithOptions(
        browser: *const u16,
        data: *const u16,
        options: *mut c_void,
        done: *mut c_void,
    ) -> HRESULT {
        match load() {
            Ok(f) => f(browser, data, options, done),
            Err(e) => e.code(),
        }
    }
    unsafe fn load() -> Result<Create> {
        const FILE: &[u8] = include_bytes!("../assets/webview2/WebView2Loader.dll");
        let folder = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
            .join("V380Viewer");
        std::fs::create_dir_all(&folder)?;
        let path = folder.join("WebView2Loader.dll");
        if std::fs::read(&path).ok().as_deref() != Some(FILE) {
            std::fs::write(&path, FILE)?
        }
        let library = LoadLibraryExW(&HSTRING::from(path.as_path()), None, LOAD_LIBRARY_FLAGS(0))?;
        let f = GetProcAddress(library, s!("CreateCoreWebView2EnvironmentWithOptions"))
            .ok_or_else(Error::from_win32)?;
        Ok(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            Create,
        >(f))
    }
    #[used]
    #[export_name = "__imp_CreateCoreWebView2EnvironmentWithOptions"]
    static IMPORT: Create = CreateCoreWebView2EnvironmentWithOptions;
}

#[cfg(windows)]
mod window {
    use v380viewer::app::App;
    use v380viewer::util::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
    use tao::platform::windows::WindowExtWindows;
    use tao::window::{Fullscreen, Theme, Window, WindowBuilder};
    use wry::{WebContext, WebView, WebViewBuilder};

    /// Beside the program when possible, so it finds the settings and recordings already there.
    fn folder() -> PathBuf {
        if let Some(d) = std::env::var_os("V380VIEWER_DATA") {
            return d.into();
        }
        let own =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("V380Viewer");
        let Some(beside) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from))
        else {
            return own;
        };
        let probe = beside.join(".v380viewer-write-test");
        let writable = std::fs::write(&probe, b"").is_ok();
        let _ = std::fs::remove_file(probe);
        if writable {
            beside
        } else {
            own
        }
    }
    /// One v380 Viewer per settings folder. A copy kept for tests does not mix with the user's own.
    fn name(what: &str) -> windows::core::HSTRING {
        let test = std::env::var("V380VIEWER_DATA")
            .unwrap_or_default()
            .replace(['\\', '/', ':'], "-");
        windows::core::HSTRING::from(format!("Local\\V380Viewer-{what}{test}"))
    }
    /// Another v380 Viewer is running, perhaps without a window. Ask it to show itself, unless this start is a quiet one.
    fn already_open(quiet: bool) -> bool {
        use windows::Win32::{Foundation::*, System::Threading::*, UI::WindowsAndMessaging::*};
        unsafe {
            let _keep = std::mem::ManuallyDrop::new(CreateMutexW(None, false, &name("app")));
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return false;
            }
            if quiet {
                return true;
            }
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            if let Ok(e) = OpenEventW(EVENT_MODIFY_STATE, false, &name("show")) {
                let _ = SetEvent(e);
            }
            true
        }
    }
    /// Wait for a second start of the program, and show the window then.
    fn listen(send: EventLoopProxy<String>) {
        use windows::Win32::System::Threading::*;
        std::thread::spawn(move || unsafe {
            let Ok(asked) = CreateEventW(None, false, false, &name("show")) else {
                return;
            };
            while WaitForSingleObject(asked, INFINITE).0 == 0 {
                if send.send_event("show".into()).is_err() {
                    return;
                }
            }
        });
    }
    /// Start with Windows, without a window. A copy with its own test folder leaves Windows alone.
    fn startup(on: bool) -> Res<()> {
        if std::env::var_os("V380VIEWER_DATA").is_some() {
            return Ok(());
        }
        let program = std::env::current_exe()
            .map_err(|_| other("v380 Viewer could not find its own program file."))?;
        let command = format!("\"{}\" --background", program.display());
        v380viewer::startup::set("V380Viewer", on.then_some(command.as_str()))
    }

    /// The icon next to the clock.
    mod tray {
        use v380viewer::app::App;
        use std::sync::{Arc, Mutex, OnceLock};
        use tao::event_loop::EventLoopProxy;
        use windows::{
            core::*,
            Win32::{
                Foundation::*,
                System::LibraryLoader::GetModuleHandleW,
                UI::{Shell::*, WindowsAndMessaging::*},
            },
        };
        const CALL: u32 = WM_APP + 1;
        static SEND: OnceLock<(Mutex<EventLoopProxy<String>>, Arc<App>)> = OnceLock::new();
        fn say(what: &str) {
            if let Some((s, _)) = SEND.get() {
                let _ = s.lock().unwrap().send_event(what.into());
            }
        }
        fn data(window: HWND) -> NOTIFYICONDATAW {
            NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: window,
                uID: 1,
                ..Default::default()
            }
        }
        fn write(to: &mut [u16], text: &str) {
            for (a, b) in to.iter_mut().zip(text.encode_utf16().chain([0])) {
                *a = b
            }
        }
        unsafe fn add(window: HWND) {
            let mut d = data(window);
            d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            d.uCallbackMessage = CALL;
            let own = GetModuleHandleW(None).ok().and_then(|m| {
                LoadImageW(
                    Some(m.into()),
                    PCWSTR(1 as _),
                    IMAGE_ICON,
                    GetSystemMetrics(SM_CXSMICON),
                    GetSystemMetrics(SM_CYSMICON),
                    LR_SHARED,
                )
                .ok()
            });
            d.hIcon = own.map_or_else(
                || LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
                |i| HICON(i.0),
            );
            write(&mut d.szTip, "v380 Viewer");
            let _ = Shell_NotifyIconW(NIM_ADD, &d);
        }
        unsafe fn menu(window: HWND) {
            let Ok(m) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(m, MF_STRING, 1, w!("Open v380 Viewer"));
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(m, MF_STRING, 2, w!("Quit"));
            let _ = SetMenuDefaultItem(m, 1, 0);
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            let _ = SetForegroundWindow(window); // or the menu stays when the user clicks elsewhere
            let picked = TrackPopupMenu(
                m,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                at.x,
                at.y,
                None,
                window,
                None,
            );
            let _ = DestroyMenu(m);
            match picked.0 {
                1 => say("show"),
                2 => say("quit"),
                _ => {}
            }
        }
        unsafe extern "system" fn hear(window: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            static BAR: OnceLock<u32> = OnceLock::new();
            match m {
                CALL => match l.0 as u32 {
                    WM_LBUTTONUP | NIN_BALLOONUSERCLICK => say("show"),
                    WM_RBUTTONUP => menu(window),
                    _ => {}
                },
                WM_QUERYENDSESSION => return LRESULT(1),
                // Windows is shutting down: finish the recordings first.
                WM_ENDSESSION => {
                    if let (true, Some((_, app))) = (w.0 != 0, SEND.get()) {
                        app.close()
                    }
                }
                // Explorer started again and forgot its icons.
                m if m == *BAR.get_or_init(|| RegisterWindowMessageW(w!("TaskbarCreated"))) => {
                    add(window)
                }
                _ => return DefWindowProcW(window, m, w, l),
            }
            LRESULT(0)
        }
        pub struct Tray(HWND);
        impl Tray {
            pub fn new(send: EventLoopProxy<String>, app: Arc<App>) -> Result<Tray> {
                let _ = SEND.set((Mutex::new(send), app));
                unsafe {
                    let module = GetModuleHandleW(None)?;
                    RegisterClassW(&WNDCLASSW {
                        lpfnWndProc: Some(hear),
                        hInstance: module.into(),
                        lpszClassName: w!("V380ViewerTray"),
                        ..Default::default()
                    });
                    let window = CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        w!("V380ViewerTray"),
                        w!("v380 Viewer tray"),
                        WINDOW_STYLE(0),
                        0,
                        0,
                        0,
                        0,
                        None,
                        None,
                        Some(module.into()),
                        None,
                    )?;
                    add(window);
                    Ok(Tray(window))
                }
            }
            pub fn tell(&self, title: &str, text: &str) {
                let mut d = data(self.0);
                d.uFlags = NIF_INFO;
                write(&mut d.szInfoTitle, title);
                write(&mut d.szInfo, text);
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
                }
            }
            pub fn remove(&self) {
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &data(self.0));
                }
            }
        }
    }

    const REST: Duration = Duration::from_millis(700);
    const SMALLEST: LogicalSize<f64> = LogicalSize::new(360., 480.);
    type Place = (
        tao::dpi::PhysicalPosition<i32>,
        tao::dpi::PhysicalSize<u32>,
        bool,
    );

    /// Picture in picture: a small window without a frame, above all others. It opens where it was left last time,
    /// or in the corner of the same screen when there is no such place or its screen is gone.
    fn shrink(window: &Window, last: Option<[i32; 4]>) -> Place {
        use windows::Win32::{
            Foundation::{HWND, POINT},
            Graphics::Gdi::*,
        };
        let maximized = window.is_maximized();
        if maximized {
            window.set_maximized(false)
        }
        let before = (
            window.outer_position().unwrap_or_default(),
            window.inner_size(),
            maximized,
        );
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (screen, here) = unsafe {
            let there = last
                .map(|[x, y, w, h]| {
                    MonitorFromPoint(
                        POINT {
                            x: x + w / 2,
                            y: y + h / 2,
                        },
                        MONITOR_DEFAULTTONULL,
                    )
                })
                .filter(|m| !m.is_invalid());
            (
                there.unwrap_or_else(|| {
                    MonitorFromWindow(HWND(window.hwnd() as _), MONITOR_DEFAULTTONEAREST)
                }),
                there.is_some(),
            )
        };
        let found = unsafe { GetMonitorInfoW(screen, &mut info) }.as_bool();
        let scale = window.scale_factor();
        let gap = (16. * scale) as i32;
        let (mut w, mut h) = last.map_or(((400. * scale) as i32, (225. * scale) as i32), |p| {
            (p[2], p[3])
        });
        if found {
            (w, h) = (
                w.min(info.rcWork.right - info.rcWork.left),
                h.min(info.rcWork.bottom - info.rcWork.top),
            )
        }
        window.set_decorations(false);
        window.set_always_on_top(true);
        window.set_min_inner_size(Some(LogicalSize::new(200., 112.)));
        // Move first: a screen with another scale would change the size afterwards.
        if let (true, Some([x, y, ..])) = (here, last) {
            window.set_outer_position(tao::dpi::PhysicalPosition::new(x, y))
        }
        window.set_inner_size(tao::dpi::PhysicalSize::new(w, h));
        if found && !here {
            window.set_outer_position(tao::dpi::PhysicalPosition::new(
                info.rcWork.right - w - gap,
                info.rcWork.bottom - h - gap,
            ))
        }
        before
    }
    /// The small window's place, as `shrink` takes it.
    fn pip_place(window: &Window) -> Option<[i32; 4]> {
        if minimized(window) {
            return None;
        }
        let (at, size) = (window.outer_position().ok()?, window.inner_size());
        Some([at.x, at.y, size.width as i32, size.height as i32])
    }
    fn restore(window: &Window, (position, size, maximized): Place) {
        window.set_always_on_top(false);
        window.set_decorations(true);
        window.set_min_inner_size(Some(SMALLEST));
        window.set_inner_size(size);
        window.set_outer_position(position);
        if maximized {
            window.set_maximized(true)
        }
        window.set_focus();
    }
    fn minimized(window: &Window) -> bool {
        use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::IsIconic};
        unsafe { IsIconic(HWND(window.hwnd() as _)).as_bool() }
    }
    /// Let Windows move the small window, or resize it by one edge, until the mouse button is let go.
    fn grab(window: &Window, edge: &str) {
        use windows::Win32::{
            Foundation::*,
            UI::{Input::KeyboardAndMouse::ReleaseCapture, WindowsAndMessaging::*},
        };
        let part = match edge {
            "n" => HTTOP,
            "s" => HTBOTTOM,
            "e" => HTRIGHT,
            "w" => HTLEFT,
            "ne" => HTTOPRIGHT,
            "nw" => HTTOPLEFT,
            "se" => HTBOTTOMRIGHT,
            "sw" => HTBOTTOMLEFT,
            _ => HTCAPTION,
        };
        let mut at = POINT::default();
        unsafe {
            if GetCursorPos(&mut at).is_err() {
                return;
            }
            let _ = ReleaseCapture();
            let at = (at.x as u16 as u32 | (at.y as u16 as u32) << 16) as isize;
            let _ = PostMessageW(
                Some(HWND(window.hwnd() as _)),
                WM_NCLBUTTONDOWN,
                WPARAM(part as usize),
                LPARAM(at),
            );
        }
    }
    /// Open the page in Chrome, or in the usual browser when Chrome is not installed.
    fn open_chrome(address: &str) {
        use windows::{
            core::*,
            Win32::UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
        };
        let address = HSTRING::from(address);
        for (file, extra) in [
            (w!("chrome.exe"), PCWSTR(address.as_ptr())),
            (PCWSTR(address.as_ptr()), PCWSTR::null()),
        ] {
            let mut info = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_FLAG_NO_UI,
                lpFile: file,
                lpParameters: extra,
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            if unsafe { ShellExecuteExW(&mut info) }.is_ok() {
                return;
            }
        }
    }
    /// The page exists only while the window is open, so in the background v380 Viewer uses little memory and no graphics.
    fn page(
        window: &Window,
        context: &mut WebContext,
        address: &str,
        send: EventLoopProxy<String>,
    ) -> wry::Result<WebView> {
        let home = address.split("/?").next().unwrap_or("").to_string();
        WebViewBuilder::new_with_web_context(context).with_url(address)
            .with_background_color((13, 16, 15, 255))
            .with_navigation_handler(move |u| u.starts_with(&home) || u.starts_with("blob:"))
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_ipc_handler(move |m| { let _ = send.send_event(m.body().clone()); })
            .with_initialization_script("document.addEventListener('fullscreenchange',()=>window.ipc.postMessage(document.fullscreenElement?'fullscreen':'window'))")
            .build(window)
    }
    pub fn run() -> Result<(), Box<dyn std::error::Error>> {
        let quiet = std::env::args().any(|a| a == "--background");
        if already_open(quiet) {
            return Ok(());
        }
        let (app, address) = App::start(&folder())?;
        app.desktop(startup);
        let events = EventLoopBuilder::<String>::with_user_event().build();
        let send = events.create_proxy();
        listen(send.clone());
        let screen = events
            .primary_monitor()
            .map(|m| m.size().to_logical::<f64>(m.scale_factor()));
        let (w, h) = screen.map_or((1280., 800.), |s| {
            ((s.width * 0.9).min(1440.), (s.height * 0.85).min(900.))
        });
        let icon =
            tao::window::Icon::from_rgba(include_bytes!("../assets/icon64.rgba").to_vec(), 64, 64)?;
        let window = WindowBuilder::new()
            .with_title("v380 Viewer")
            .with_theme(Some(Theme::Dark))
            .with_window_icon(Some(icon))
            .with_inner_size(tao::dpi::LogicalSize::new(w, h))
            .with_min_inner_size(SMALLEST)
            .with_visible(false)
            .build(&events)?;
        let mut context = WebContext::new(Some(
            PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
                .join("V380Viewer")
                .join("WebView"),
        ));
        let tray = tray::Tray::new(send.clone(), app.clone()).ok();
        let mut view = None;
        if !quiet || tray.is_none() {
            view = Some(page(&window, &mut context, &address, send.clone())?);
            window.set_visible(true);
        }
        let mut before = None;
        let mut opened = None; // the small window's place when it opened
        let mut moved: Option<Instant> = None; // it was moved or resized since, last at this time
        events.run(move |event, _, flow| {
            let mut quit = false;
            // Keep the place once the window rests, and at once when it is about to go.
            let leaving = match &event {
                Event::UserEvent(m) => matches!(m.as_str(), "pip-off" | "show" | "quit"),
                Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => true,
                _ => false,
            };
            if before.is_some() && moved.is_some_and(|t| leaving || t.elapsed() >= REST) {
                moved = None;
                if let Some(p) = pip_place(&window).filter(|p| Some(*p) != opened) { app.keep_pip_place(p); opened = None }
            }
            match event {
                Event::UserEvent(said) => match said.as_str() {
                    "fullscreen" => window.set_fullscreen(Some(Fullscreen::Borderless(None))),
                    "window" => window.set_fullscreen(None),
                    "pip-on" => if before.is_none() { before = Some(shrink(&window, app.pip_place())); (opened, moved) = (pip_place(&window), None) },
                    "auto-pip" if before.is_none() && minimized(&window) && app.pip_on_minimize() => {
                        if let Some(page) = &view {
                            // Restore first so shrink saves the actual window bounds.
                            use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};
                            unsafe { let _ = ShowWindow(HWND(window.hwnd() as _), SW_RESTORE); }
                            let _ = page.evaluate_script("window.desktopPip?.(true)");
                            before = Some(shrink(&window, app.pip_place()));
                            (opened, moved) = (pip_place(&window), None);
                        }
                    }
                    "pip-off" => if let Some(b) = before.take() { restore(&window, b) },
                    m if m.starts_with("move-") && before.is_some() => grab(&window, &m[5..]),
                    "chrome" => open_chrome(&address),
                    "show" => {
                        if view.is_none() { view = page(&window, &mut context, &address, send.clone()).ok() }
                        // Without its page the window would stay empty: say so instead.
                        if view.is_none() { if let Some(t) = &tray { t.tell("v380 Viewer could not open its window", "Quit v380 Viewer here and open it again.") } }
                        else {
                            window.set_visible(true);
                            window.set_minimized(false);
                            if let Some(b) = before.take() {
                                restore(&window, b);
                                if let Some(page) = &view { let _ = page.evaluate_script("window.desktopPip?.(false)"); }
                            }
                            window.set_focus();
                        }
                    }
                    "quit" => quit = true,
                    _ => {}
                },
                Event::WindowEvent { event: WindowEvent::Resized(_) | WindowEvent::Moved(_), .. } if before.is_some() => moved = Some(Instant::now()),
                Event::WindowEvent { event: WindowEvent::Resized(_), .. }
                    if view.is_some() && before.is_none() && minimized(&window) && app.pip_on_minimize() => {
                    // Defer until Windows has finished processing the minimize command.
                    let _ = send.send_event("auto-pip".into());
                }
                Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                    window.set_visible(false);
                    match &tray {
                        Some(t) if app.keeps_running() => {
                            view = None;
                            window.set_fullscreen(None);
                            if let Some(b) = before.take() { restore(&window, b); window.set_visible(false) }
                            if app.window_closed() {
                                t.tell("v380 Viewer is still running", "Click this icon to open it. Right-click it to quit. You can change this in Settings, App.");
                            }
                        }
                        _ => quit = true,
                    }
                }
                _ => {}
            }
            *flow = match moved.filter(|_| before.is_some()) { Some(t) => ControlFlow::WaitUntil(t + REST), None => ControlFlow::Wait };
            if quit {
                window.set_visible(false);
                if let Some(t) = &tray { t.remove() }
                app.close();
                *flow = ControlFlow::Exit;
            }
        })
    }
}

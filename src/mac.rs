//! The Mac window, its menus and the icon in the menu bar.
use block2::{Block, RcBlock};
use v380viewer::app::App;
use v380viewer::util::*;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{class, msg_send, sel};
use objc2_foundation::{NSRect, NSString};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::macos::{
    ActivationPolicy, EventLoopExtMacOS, EventLoopWindowTargetExtMacOS, MonitorHandleExtMacOS,
    WindowExtMacOS,
};
use tao::window::{Fullscreen, Theme, Window, WindowBuilder};
use tray_icon::menu::{
    accelerator::Accelerator, AboutMetadata, Menu, MenuEvent, MenuItem,
    PredefinedMenuItem as Usual, Submenu,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use wry::{WebView, WebViewBuilder, WebViewExtMacOS};

type Failed = Box<dyn std::error::Error>;
type Send = EventLoopProxy<String>;

/// A message or question in the Mac's own box. True when the user picks the first button.
pub fn ask(title: &str, text: &str, buttons: &[&str]) -> bool {
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, activateIgnoringOtherApps: true];
        let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
        let _: () = msg_send![&*alert, setMessageText: &*NSString::from_str(title)];
        let _: () = msg_send![&*alert, setInformativeText: &*NSString::from_str(text)];
        for b in buttons {
            let _: *mut AnyObject = msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(b)];
        }
        let picked: isize = msg_send![&*alert, runModal];
        picked == 1000
    }
}
/// The same, once the event at hand has been dealt with: the box runs a loop of its own.
fn tell_later(title: &'static str, text: &'static str) {
    let block = RcBlock::new(move || {
        ask(title, text, &["OK"]);
    });
    unsafe {
        let queue: *mut AnyObject = msg_send![class!(NSOperationQueue), mainQueue];
        let _: () = msg_send![queue, addOperationWithBlock: &*block];
    }
}

fn folder() -> PathBuf {
    if let Some(d) = std::env::var_os("V380VIEWER_DATA") {
        return d.into();
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join("Library/Application Support/V380ForMac")
}
/// One V380 for Mac per settings folder. Gives the file that says so, to be kept open, or None after asking the other one
/// to show itself, unless this start is a quiet one.
fn only_one(folder: &Path, quiet: bool) -> std::io::Result<Option<std::fs::File>> {
    let lock = std::fs::File::create(folder.join(".lock"))?;
    if lock.try_lock().is_ok() {
        return Ok(Some(lock));
    }
    if !quiet {
        let _ = UnixStream::connect(folder.join(".show"));
    }
    Ok(None)
}
/// Wait for a second start of the program, and show the window then.
fn listen(folder: &Path, send: Send) {
    let path = folder.join(".show");
    let _ = std::fs::remove_file(&path);
    let Ok(asked) = UnixListener::bind(path) else {
        return;
    };
    std::thread::spawn(move || {
        for one in asked.incoming() {
            if one.is_ok() && send.send_event("show".into()).is_err() {
                return;
            }
        }
    });
}
/// Open at login, without a window. A copy with its own test folder leaves the Mac alone, and so does one that
/// was opened without being installed: its place is gone after a restart.
fn startup(on: bool) -> Res<()> {
    if std::env::var_os("V380VIEWER_DATA").is_some() {
        return Ok(());
    }
    let program = std::env::current_exe()
        .map_err(|_| other("V380 for Mac could not find its own program file."))?;
    let passing =
        program.starts_with("/Volumes") || program.to_string_lossy().contains("/AppTranslocation/");
    if on && passing {
        return Ok(());
    }
    v380viewer::startup::set(on.then_some(program.as_path()))
}
/// A Mac lets a program opened from the Finder have 256 files and connections. Looking for cameras takes more.
fn more_connections() {
    unsafe {
        let mut r: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) != 0 {
            return;
        }
        r.rlim_cur = r.rlim_max.min(4096).max(r.rlim_cur);
        libc::setrlimit(libc::RLIMIT_NOFILE, &r);
    }
}
/// Without this macOS slows the program down while its window is closed, and motion clips would have gaps.
/// The Mac itself may still go to sleep.
fn stay_awake() {
    const USER_INITIATED_BUT_MAY_SLEEP: u64 = 0x00EF_FFFF;
    unsafe {
        let info: *mut AnyObject = msg_send![class!(NSProcessInfo), processInfo];
        let hold: Retained<AnyObject> = msg_send![info, beginActivityWithOptions: USER_INITIATED_BUT_MAY_SLEEP, reason: &*NSString::from_str("Watching the camera")];
        std::mem::forget(hold);
    }
}

/// The menus at the top. Copy and paste work in the page only when an Edit menu has them.
fn menus() -> Result<Menu, Failed> {
    let about = AboutMetadata {
        name: Some("V380 for Mac".into()),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        ..Default::default()
    };
    let line = Usual::separator;
    let own = Submenu::with_items(
        "V380 for Mac",
        true,
        &[
            &Usual::about(None, Some(about)),
            &line(),
            &Usual::hide(None),
            &Usual::hide_others(None),
            &Usual::show_all(None),
            &line(),
            &MenuItem::with_id(
                "quit",
                "Quit V380 for Mac",
                true,
                Some("Cmd+Q".parse::<Accelerator>()?),
            ),
        ],
    )?;
    let edit = Submenu::with_items(
        "Edit",
        true,
        &[
            &Usual::undo(None),
            &Usual::redo(None),
            &line(),
            &Usual::cut(None),
            &Usual::copy(None),
            &Usual::paste(None),
            &Usual::select_all(None),
        ],
    )?;
    let window = Submenu::with_items(
        "Window",
        true,
        &[&Usual::minimize(None), &Usual::close_window(None)],
    )?;
    let all = Menu::with_items(&[&own, &edit, &window])?;
    all.init_for_nsapp();
    window.set_as_windows_menu_for_nsapp();
    Ok(all)
}
/// The icon in the menu bar: the ring and dot of the app's own icon, which macOS colours to fit the bar.
fn tray() -> Result<TrayIcon, Failed> {
    const SIZE: usize = 36;
    let mut picture = Vec::with_capacity(SIZE * SIZE * 4);
    for i in 0..SIZE * SIZE {
        let from = |n: usize| n as f64 + 0.5 - SIZE as f64 / 2.;
        let far = from(i % SIZE).hypot(from(i / SIZE));
        let ink = (3. - (far - 13.5).abs()).max(5. - far).clamp(0., 1.);
        picture.extend([0, 0, 0, (ink * 255.) as u8]);
    }
    let menu = Menu::with_items(&[
        &MenuItem::with_id("show", "Open V380 for Mac", true, None),
        &Usual::separator(),
        &MenuItem::with_id("quit", "Quit", true, None),
    ])?;
    Ok(TrayIconBuilder::new()
        .with_icon(Icon::from_rgba(picture, SIZE as u32, SIZE as u32)?)
        .with_icon_as_template(true)
        .with_tooltip("V380 for Mac")
        .with_menu(Box::new(menu))
        .build()?)
}

const REST: Duration = Duration::from_millis(700);
const SMALLEST: LogicalSize<f64> = LogicalSize::new(360., 480.);
type Place = (PhysicalPosition<i32>, PhysicalSize<u32>);

/// The size of what is inside the window. The window library asks its own view, which the page has replaced, and that
/// one keeps its first size.
fn size(window: &Window) -> PhysicalSize<u32> {
    let inside: NSRect = unsafe {
        let view: *mut AnyObject = msg_send![window.ns_window() as *mut AnyObject, contentView];
        msg_send![view, frame]
    };
    LogicalSize::new(inside.size.width, inside.size.height).to_physical(window.scale_factor())
}
/// Picture in picture: a small window without a frame, above all others. It opens where it was left last time,
/// or in the corner of the same screen when there is no such place or its screen is gone.
fn shrink(window: &Window, last: Option<[i32; 4]>) -> Place {
    let before = (window.outer_position().unwrap_or_default(), size(window));
    let there = last.is_some_and(|[x, y, w, h]| {
        window.available_monitors().any(|m| {
            let (at, size, x, y) = (m.position(), m.size(), x + w / 2, y + h / 2);
            (at.x..at.x + size.width as i32).contains(&x)
                && (at.y..at.y + size.height as i32).contains(&y)
        })
    });
    let scale = window.scale_factor();
    let (w, h) = last.map_or(((400. * scale) as i32, (225. * scale) as i32), |p| {
        (p[2], p[3])
    });
    window.set_decorations(false);
    window.set_always_on_top(true);
    window.set_visible_on_all_workspaces(true);
    window.set_min_inner_size(Some(LogicalSize::new(200., 112.)));
    window.set_inner_size(PhysicalSize::new(w, h));
    if let (true, Some([x, y, ..])) = (there, last) {
        window.set_outer_position(PhysicalPosition::new(x, y))
    } else if let Some(m) = window.current_monitor() {
        let (at, size, gap) = (m.position(), m.size(), 16. * scale);
        let (right, bottom) = m
            .ns_screen()
            .map_or((0., 0.), |s| unsafe { edges(s.cast()) }); // the Dock
        window.set_outer_position(PhysicalPosition::new(
            at.x + size.width as i32 - w - (right * scale + gap) as i32,
            at.y + size.height as i32 - h - (bottom * scale + gap) as i32,
        ));
    }
    before
}
/// How much of a screen the Dock takes at the right and at the bottom.
unsafe fn edges(screen: *mut AnyObject) -> (f64, f64) {
    let all: NSRect = msg_send![screen, frame];
    let free: NSRect = msg_send![screen, visibleFrame];
    (
        all.origin.x + all.size.width - free.origin.x - free.size.width,
        free.origin.y - all.origin.y,
    )
}
/// The small window's place, as `shrink` takes it.
fn pip_place(window: &Window) -> Option<[i32; 4]> {
    if window.is_minimized() {
        return None;
    }
    let (at, size) = (window.outer_position().ok()?, size(window));
    Some([at.x, at.y, size.width as i32, size.height as i32])
}
fn restore(window: &Window, (position, size): Place) {
    window.set_always_on_top(false);
    window.set_visible_on_all_workspaces(false);
    window.set_decorations(true);
    window.set_min_inner_size(Some(SMALLEST));
    window.set_inner_size(size);
    window.set_outer_position(position);
    window.set_focus();
}
/// Adding or removing the frame takes the keyboard away from the page, a moment later on the same queue. Ask for it
/// back after that, so Esc leaves the small window.
fn keys(send: &Send) {
    let send = send.clone();
    dispatch2::DispatchQueue::main().exec_async(move || {
        let _ = send.send_event("keys".into());
    });
}
/// Say so when the user minimizes the window.
fn on_minimize(window: &Window, send: Send) {
    let block = RcBlock::new(move |_: *mut AnyObject| {
        let _ = send.send_event("auto-pip".into());
    });
    unsafe {
        let center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
        let nothing: *mut AnyObject = std::ptr::null_mut();
        let _: *mut AnyObject = msg_send![center, addObserverForName: &*NSString::from_str("NSWindowDidMiniaturizeNotification"),
            object: window.ns_window() as *mut AnyObject, queue: nothing, usingBlock: &*block];
    }
}
/// Open the page in Chrome, or in the usual browser when Chrome is not installed.
fn open_chrome(address: &str) {
    let address = address.to_string();
    std::thread::spawn(move || {
        let open = |more: &[&str]| {
            std::process::Command::new("/usr/bin/open")
                .args(more)
                .arg(&address)
                .status()
                .is_ok_and(|s| s.success())
        };
        open(&["-b", "com.google.Chrome"]) || open(&[])
    });
}

/// The page asks before it deletes something. The web view library leaves that question out on a Mac, and the answer
/// would always be no, so this adds it.
extern "C-unwind" fn confirm(
    _: &AnyObject,
    _: Sel,
    _: *mut AnyObject,
    question: &NSString,
    _: *mut AnyObject,
    answer: &Block<dyn Fn(Bool)>,
) {
    answer.call((Bool::new(ask(&question.to_string(), "", &["OK", "Cancel"])),));
}
fn answer_questions(view: &WebView) {
    unsafe {
        let view = view.webview();
        let helper: *mut AnyObject = msg_send![&*view, UIDelegate];
        let Some(own) = helper.as_ref() else { return };
        let kind: *const AnyClass = own.class();
        let imp: Imp = std::mem::transmute(
            confirm
                as extern "C-unwind" fn(
                    &AnyObject,
                    Sel,
                    *mut AnyObject,
                    &NSString,
                    *mut AnyObject,
                    &Block<dyn Fn(Bool)>,
                ),
        );
        objc2::ffi::class_addMethod(
            kind.cast_mut(),
            sel!(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:),
            imp,
            c"v@:@@@@?".as_ptr(),
        );
        // The web view looks at what its helper can do only when it is given one.
        let nothing: *mut AnyObject = std::ptr::null_mut();
        let _: () = msg_send![&*view, setUIDelegate: nothing];
        let _: () = msg_send![&*view, setUIDelegate: helper];
    }
}
/// The page exists only while the window is open, so in the background V380 for Mac uses little memory and no graphics.
fn page(window: &Window, address: &str, send: Send) -> wry::Result<WebView> {
    let home = address.split("/?").next().unwrap_or("").to_string();
    let (from, done) = (home.clone(), send.clone());
    let view = WebViewBuilder::new().with_url(address)
        .with_background_color((13, 16, 15, 255))
        .with_accept_first_mouse(true)
        .with_navigation_handler(move |u| u.starts_with(&home) || u.starts_with("blob:"))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_download_started_handler(move |u, _| u.starts_with(&from))
        .with_download_completed_handler(move |_, _, saved| if saved {
            let _ = done.send_event("saved".into());
        } else {
            tell_later("The file could not be saved.", "Allow V380 for Mac to use the Downloads folder: System Settings, Privacy & Security, Files & Folders. Then try again.")
        })
        .with_ipc_handler(move |m| { let _ = send.send_event(m.body().clone()); })
        .build(window)?;
    answer_questions(&view);
    Ok(view)
}

pub fn run() -> Result<(), Failed> {
    let quiet = std::env::args().any(|a| a == "--background");
    let folder = folder();
    std::fs::create_dir_all(&folder)?;
    let Some(only) = only_one(&folder, quiet)? else {
        return Ok(());
    };
    more_connections();
    stay_awake();
    let (app, address) = App::start(&folder)?;
    app.desktop(startup);
    let mut events = EventLoopBuilder::<String>::with_user_event().build();
    if quiet {
        events.set_activation_policy(ActivationPolicy::Accessory)
    }
    let send = events.create_proxy();
    listen(&folder, send.clone());
    let picked = Mutex::new(send.clone());
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let _ = picked.lock().unwrap().send_event(e.id.0);
    }));
    let screen = events
        .primary_monitor()
        .map(|m| m.size().to_logical::<f64>(m.scale_factor()));
    let (w, h) = screen.map_or((1280., 800.), |s| {
        ((s.width * 0.9).min(1440.), (s.height * 0.85).min(900.))
    });
    let window = WindowBuilder::new()
        .with_title("V380 for Mac")
        .with_theme(Some(Theme::Dark))
        .with_inner_size(LogicalSize::new(w, h))
        .with_min_inner_size(SMALLEST)
        .with_visible(false)
        .build(&events)?;
    on_minimize(&window, send.clone());
    let (mut bar, mut view) = ((None, None), None); // the menus at the top and the icon in the menu bar
    let mut before = None;
    let mut full = false; // the camera grid asked for the whole screen
    let mut kept = None; // the small window's place when it opened or was last kept
    let mut moved: Option<Instant> = None; // it was moved or resized since, last at this time
    events.run(move |event, here, flow| {
        let _ = &only;
        let mut quit = false;
        // Keep the place once the window rests, and at once when it is about to go.
        let leaving = match &event {
            Event::UserEvent(m) => matches!(m.as_str(), "pip-off" | "show" | "quit"),
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } | Event::LoopDestroyed => true,
            _ => false,
        };
        if before.is_some() && moved.is_some_and(|t| leaving || t.elapsed() >= REST) {
            moved = None;
            if let Some(p) = pip_place(&window) {
                if kept.is_some_and(|k| k != p) { app.keep_pip_place(p) }
                kept = Some(p);
            }
        }
        match event {
            // The Mac takes menus only once the program runs.
            Event::NewEvents(StartCause::Init) => {
                bar = (menus().ok(), tray().ok());
                if !quiet || bar.1.is_none() { let _ = send.send_event("show".into()); }
            }
            Event::UserEvent(said) => match said.as_str() {
                "pip-on" => if before.is_none() { before = Some(shrink(&window, app.pip_place())); (kept, moved) = (None, Some(Instant::now())); keys(&send) },
                "auto-pip" if before.is_none() && window.is_minimized() && app.pip_on_minimize() => {
                    if let Some(page) = &view {
                        window.set_minimized(false);
                        let _ = WebView::evaluate_script(page, "window.desktopPip?.(true)");
                        before = Some(shrink(&window, app.pip_place()));
                        (kept, moved) = (None, Some(Instant::now()));
                        keys(&send);
                    }
                }
                "pip-off" => if let Some(b) = before.take() { restore(&window, b); keys(&send) },
                "full-on" => if before.is_none() { full = true; window.set_fullscreen(Some(Fullscreen::Borderless(None))) },
                "full-off" => { full = false; window.set_fullscreen(None) }
                "keys" => if let Some(page) = &view { let _ = page.focus(); },
                // The Mac itself resizes the small window by its edges.
                m if m.starts_with("move-") && before.is_some() => { let _ = window.drag_window(); }
                "chrome" => open_chrome(&address),
                "saved" => if let Some(page) = &view { let _ = page.evaluate_script("window.fileSaved?.()"); },
                "show" => {
                    if view.is_none() { view = page(&window, &address, send.clone()).ok() }
                    // Without its page the window would stay empty: say so instead.
                    if view.is_none() { tell_later("V380 for Mac could not open its window.", "Quit V380 for Mac from its icon in the menu bar and open it again.") }
                    else {
                        here.set_activation_policy_at_runtime(ActivationPolicy::Regular);
                        window.set_visible(true);
                        window.set_minimized(false);
                        if let Some(b) = before.take() {
                            restore(&window, b);
                            keys(&send);
                            if let Some(page) = &view { let _ = page.evaluate_script("window.desktopPip?.(false)"); }
                        }
                        window.set_focus();
                    }
                }
                "quit" => quit = true,
                _ => {}
            },
            // Its icon in the Dock, or the program itself, was opened again.
            Event::Reopen { .. } => { let _ = send.send_event("show".into()); }
            Event::WindowEvent { event: WindowEvent::Resized(_) | WindowEvent::Moved(_), .. } if before.is_some() => moved = Some(Instant::now()),
            // The user left full screen with the green button or the menu: the grid shows its page around it again.
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } if full && window.fullscreen().is_none() => {
                full = false;
                if let Some(page) = &view { let _ = page.evaluate_script("window.leaveGridFull?.()"); }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                if full { full = false; window.set_fullscreen(None) }
                window.set_visible(false);
                if bar.1.is_some() && app.keeps_running() {
                    view = None;
                    if let Some(b) = before.take() { restore(&window, b); window.set_visible(false) }
                    here.set_activation_policy_at_runtime(ActivationPolicy::Accessory);
                    if app.window_closed() {
                        tell_later("V380 for Mac is still running", "Its icon is in the menu bar at the top of the screen. Click it to open V380 for Mac or to quit. You can change this in Settings, App.");
                    }
                } else { quit = true }
            }
            // Also when the user quits from the Dock, logs out or shuts the Mac down: finish the recordings first.
            Event::LoopDestroyed => app.close(),
            _ => {}
        }
        *flow = match moved.filter(|_| before.is_some()) { Some(t) => ControlFlow::WaitUntil(t + REST), None => ControlFlow::Wait };
        if quit {
            window.set_visible(false);
            *flow = ControlFlow::Exit;
        }
    })
}

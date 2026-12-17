//! AlphaCode Native Desktop Window Host using `tao` + `wry`
//!
//! Provides a dedicated native desktop window embedding Microsoft Edge WebView2
//! on Windows and WKWebView on macOS.
//!
//! Characteristics:
//! - Native window with dedicated title, icon, and sizing (1320x840)
//! - Zero browser chrome (no tabs, no URL bar, no browser menus)
//! - Isolated WebView2 profile in `%LOCALAPPDATA%\AlphaCode\webview_data`

#[cfg(any(windows, target_os = "macos"))]
use anyhow::Context;
use anyhow::Result;
#[cfg(any(windows, target_os = "macos"))]
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::{Mutex, OnceLock};

#[cfg(windows)]
static DIALOG_OWNER_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Native owner for modal Windows dialogs opened by bridge worker threads.
#[cfg(windows)]
pub(crate) fn dialog_owner_hwnd() -> Option<isize> {
    let hwnd = DIALOG_OWNER_HWND.load(std::sync::atomic::Ordering::Acquire);
    (hwnd != 0).then_some(hwnd)
}

/// Check if the current process was launched directly from Windows Explorer (double-click)
/// rather than from an existing terminal/console shell.
#[cfg(windows)]
pub fn is_launched_from_explorer() -> bool {
    unsafe {
        use windows_sys::Win32::System::Console::GetConsoleProcessList;
        let mut pids = [0u32; 2];
        let count = GetConsoleProcessList(pids.as_mut_ptr(), 2);
        count <= 1
    }
}

#[cfg(not(windows))]
pub fn is_launched_from_explorer() -> bool {
    false
}

/// Hide the console window if this process was launched directly from Windows Explorer.
#[cfg(windows)]
pub fn hide_console_if_standalone() {
    if is_launched_from_explorer() {
        unsafe {
            use windows_sys::Win32::System::Console::GetConsoleWindow;
            use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
            let hwnd = GetConsoleWindow();
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
    }
}

#[cfg(not(windows))]
pub fn hide_console_if_standalone() {}

/// Resolve persistent webview data directory for storing session state,
/// local storage, and caching across app restarts.
#[cfg(any(windows, target_os = "macos"))]
fn get_webview_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .filter(|path| path.is_absolute())
        .map(|path| path.join("AlphaCode").join("webview_data"))
        .unwrap_or_else(|| std::env::temp_dir().join("alphacode-webview-data"))
}

#[cfg(any(windows, target_os = "macos", test))]
fn initial_window_size(screen_width: f64, screen_height: f64) -> (f64, f64) {
    if !screen_width.is_finite()
        || !screen_height.is_finite()
        || screen_width <= 0.0
        || screen_height <= 0.0
    {
        return (1320.0, 840.0);
    }
    (
        (screen_width * 0.92).clamp(1.0, 1320.0),
        (screen_height * 0.88).clamp(1.0, 840.0),
    )
}

#[cfg(any(windows, target_os = "macos", test))]
fn external_link_allowed(raw: &str) -> bool {
    url::Url::parse(raw)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "mailto" | "tel"))
}

#[cfg(any(windows, target_os = "macos"))]
fn open_desktop_link(raw: &str) {
    if !external_link_allowed(raw) {
        return;
    }
    let url = raw.to_owned();
    if let Err(error) = std::thread::Builder::new()
        .name("alphacode-open-link".to_string())
        .spawn(move || {
            if let Err(error) = open::that(url) {
                crate::logging::warn(&format!("could not open desktop link: {error}"));
            }
        })
    {
        crate::logging::warn(&format!("could not start desktop link handler: {error}"));
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[derive(Debug, Clone, Copy)]
pub enum UserEvent {
    Minimize,
    Maximize,
    Close,
    ConfirmClose,
    CancelClose,
    Drag,
    BringToFront(u32),
}

#[cfg(windows)]
static DIALOG_OWNER_PROXY: std::sync::OnceLock<tao::event_loop::EventLoopProxy<UserEvent>> =
    std::sync::OnceLock::new();

#[cfg(windows)]
static DIALOG_ACTIVATION_ACK: OnceLock<Mutex<Option<std::sync::mpsc::SyncSender<bool>>>> =
    OnceLock::new();

/// Request activation on the GUI event-loop thread before opening a native dialog.
#[cfg(windows)]
pub(crate) fn activate_dialog_owner() -> bool {
    let Some(proxy) = DIALOG_OWNER_PROXY.get() else {
        return false;
    };
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    let ack = DIALOG_ACTIVATION_ACK.get_or_init(|| Mutex::new(None));
    let sent = if let Ok(mut slot) = ack.lock() {
        *slot = Some(tx);
        proxy
            .send_event(UserEvent::BringToFront(std::process::id()))
            .is_ok()
    } else {
        false
    };
    let foregrounded = sent
        && rx
            .recv_timeout(std::time::Duration::from_millis(750))
            .unwrap_or(false);
    if let Ok(mut slot) = ack.lock() {
        *slot = None;
    }
    foregrounded
}

#[cfg(any(windows, target_os = "macos"))]
fn load_desktop_icon() -> Option<tao::window::Icon> {
    const ICON_PNG: &[u8] = include_bytes!("../../../assets/app-icons/alphacode.png");
    let decoded = image::load_from_memory(ICON_PNG).ok()?.into_rgba8();
    let (width, height) = decoded.dimensions();
    tao::window::Icon::from_rgba(decoded.into_raw(), width, height).ok()
}

/// Launch the native desktop window using `tao` and `wry`.
/// This runs the event loop on the calling thread on supported platforms.
#[cfg(any(windows, target_os = "macos"))]
pub fn run_desktop_window(url: &str) -> Result<()> {
    hide_console_if_standalone();

    #[cfg(windows)]
    unsafe {
        // Enable Windows Per-Monitor V2 DPI awareness for crisp WebView2 rendering.
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SetProcessDpiAwarenessContext(value: isize) -> i32;
        }
        let _ = SetProcessDpiAwarenessContext(-4);
    }

    use tao::dpi::LogicalSize;
    use tao::event::Event;
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    #[cfg(target_os = "windows")]
    use tao::platform::windows::EventLoopBuilderExtWindows;
    #[cfg(target_os = "windows")]
    use tao::platform::windows::WindowBuilderExtWindows;
    use tao::window::WindowBuilder;
    use wry::WebViewBuilder;

    let mut builder = EventLoopBuilder::<UserEvent>::with_user_event();
    #[cfg(target_os = "windows")]
    builder.with_any_thread(true);
    let event_loop = builder.build();
    let proxy = event_loop.create_proxy();
    #[cfg(windows)]
    let _ = DIALOG_OWNER_PROXY.set(proxy.clone());

    // Determine initial dimensions relative to monitor resolution
    let (initial_width, initial_height) = {
        let monitor = event_loop
            .primary_monitor()
            .or_else(|| event_loop.available_monitors().next());
        if let Some(m) = monitor {
            let screen_logical = m.size().to_logical::<f64>(m.scale_factor());
            initial_window_size(screen_logical.width, screen_logical.height)
        } else {
            (1320.0, 840.0)
        }
    };

    let app_icon = load_desktop_icon();
    let mut window_builder = WindowBuilder::new()
        .with_title("AlphaCode")
        .with_inner_size(LogicalSize::new(initial_width, initial_height))
        .with_min_inner_size(LogicalSize::new(
            480.0_f64.min(initial_width),
            360.0_f64.min(initial_height),
        ))
        .with_resizable(true)
        .with_decorations(false)
        .with_window_icon(app_icon.clone())
        .with_background_color((12, 14, 20, 255));

    #[cfg(target_os = "windows")]
    {
        window_builder = window_builder.with_taskbar_icon(app_icon);
    }

    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::WindowBuilderExtMacOS;
        window_builder = window_builder
            .with_decorations(true)
            .with_title_hidden(true)
            .with_titlebar_transparent(true)
            .with_fullsize_content_view(true)
            .with_has_shadow(true)
            .with_movable_by_window_background(true);
    }

    let window = window_builder.build(&event_loop)?;

    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GWL_STYLE, GetWindowLongW, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
            SetWindowLongW, SetWindowPos, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_THICKFRAME,
        };

        let hwnd = window.hwnd() as windows_sys::Win32::Foundation::HWND;
        DIALOG_OWNER_HWND.store(hwnd as isize, std::sync::atomic::Ordering::Release);
        unsafe {
            let mut style = GetWindowLongW(hwnd, GWL_STYLE);
            style |= (WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX) as i32;
            SetWindowLongW(hwnd, GWL_STYLE, style);
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            );
        }
    }

    let webview_data = get_webview_data_dir();
    std::fs::create_dir_all(&webview_data).with_context(|| {
        format!(
            "Could not create the desktop browser profile at {}",
            webview_data.display()
        )
    })?;
    let mut web_context = wry::WebContext::new(Some(webview_data));

    let proxy_clone = proxy.clone();
    let app_origin = url::Url::parse(url)
        .context("Invalid desktop workspace URL")?
        .origin();
    let webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_url(url)
        .with_background_color((12, 14, 20, 255))
        .with_new_window_req_handler(|target| {
            open_desktop_link(&target);
            false
        })
        .with_navigation_handler(move |target| {
            if target.starts_with("about:") || target.starts_with("blob:") {
                return true;
            }
            if url::Url::parse(&target).is_ok_and(|url| url.origin() == app_origin) {
                return true;
            }
            open_desktop_link(&target);
            false
        })
        .with_ipc_handler(move |req| {
            let body = req.body().trim();
            match body {
                "minimize" => {
                    let _ = proxy_clone.send_event(UserEvent::Minimize);
                }
                "maximize" => {
                    let _ = proxy_clone.send_event(UserEvent::Maximize);
                }
                "close" => {
                    let _ = proxy_clone.send_event(UserEvent::Close);
                }
                "close-confirmed" => {
                    let _ = proxy_clone.send_event(UserEvent::ConfirmClose);
                }
                "close-cancelled" => {
                    let _ = proxy_clone.send_event(UserEvent::CancelClose);
                }
                "drag" => {
                    let _ = proxy_clone.send_event(UserEvent::Drag);
                }
                _ => {}
            }
        })
        .build(&window)
        .context(if cfg!(windows) {
            "Could not start the desktop web view. Check that the Microsoft Edge WebView2 Runtime is installed and up to date"
        } else {
            "Could not start the macOS desktop web view"
        })?;

    let mut webview = Some(webview);
    let mut close_pending = false;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(UserEvent::Minimize) => {
                #[cfg(windows)]
                unsafe {
                    use tao::platform::windows::WindowExtWindows;
                    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, ShowWindow};
                    let hwnd = window.hwnd() as windows_sys::Win32::Foundation::HWND;
                    ShowWindow(hwnd, SW_MINIMIZE);
                }
                #[cfg(not(windows))]
                window.set_minimized(true);
            }
            Event::UserEvent(UserEvent::Maximize) => {
                #[cfg(windows)]
                unsafe {
                    use tao::platform::windows::WindowExtWindows;
                    use windows_sys::Win32::UI::WindowsAndMessaging::{
                        IsZoomed, SW_MAXIMIZE, SW_RESTORE, ShowWindow,
                    };
                    let hwnd = window.hwnd() as windows_sys::Win32::Foundation::HWND;
                    if IsZoomed(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    } else {
                        ShowWindow(hwnd, SW_MAXIMIZE);
                    }
                }
                #[cfg(not(windows))]
                window.set_maximized(!window.is_maximized());
            }
            Event::UserEvent(UserEvent::Drag) => {
                #[cfg(windows)]
                unsafe {
                    use tao::platform::windows::WindowExtWindows;
                    use windows_sys::Win32::UI::WindowsAndMessaging::{
                        SendMessageW, WM_SYSCOMMAND,
                    };
                    unsafe extern "system" {
                        fn ReleaseCapture() -> i32;
                    }
                    let hwnd = window.hwnd() as windows_sys::Win32::Foundation::HWND;
                    ReleaseCapture();
                    SendMessageW(hwnd, WM_SYSCOMMAND, 0xF012, 0);
                }
                #[cfg(not(windows))]
                let _ = window.drag_window();
            }
            Event::UserEvent(UserEvent::BringToFront(dialog_process_id)) => {
                #[cfg(windows)]
                unsafe {
                    use tao::platform::windows::WindowExtWindows;
                    use windows_sys::Win32::UI::WindowsAndMessaging::{
                        AllowSetForegroundWindow, BringWindowToTop, GetForegroundWindow,
                        SetForegroundWindow, SW_RESTORE, ShowWindow,
                    };
                    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
                    let hwnd = window.hwnd() as windows_sys::Win32::Foundation::HWND;
                    ShowWindow(hwnd, SW_RESTORE);
                    BringWindowToTop(hwnd);
                    let foregrounded = SetForegroundWindow(hwnd) != 0
                        || GetForegroundWindow() == hwnd;
                    // The native picker runs in a bridge child process.
                    // Grant it the foreground lease earned by this
                    // user-initiated GUI event so the owned COM dialog can
                    // activate instead of flashing on the taskbar.
                    let foreground_granted = AllowSetForegroundWindow(dialog_process_id) != 0;
                    SetActiveWindow(hwnd);
                    SetFocus(hwnd);
                    if let Some(ack) = DIALOG_ACTIVATION_ACK.get()
                        && let Ok(mut slot) = ack.lock()
                        && let Some(tx) = slot.take()
                    {
                        let _ = tx.send(foregrounded || foreground_granted);
                    }
                }
                #[cfg(not(windows))]
                let _ = dialog_process_id;
            }
            Event::UserEvent(UserEvent::Close)
            | Event::WindowEvent {
                event: tao::event::WindowEvent::CloseRequested,
                ..
            } => {
                if close_pending {
                    return;
                }
                close_pending = true;
                // Let the mounted UI protect unsaved edits and flush drafts.
                // Before React mounts, dispatch succeeds without a handler and
                // the window can still close normally.
                let result = webview.as_ref().map(|view| {
                    view.evaluate_script(
                        "try { if (window.dispatchEvent(new Event('alphacode:request-close', {cancelable:true}))) { window.ipc.postMessage('close-confirmed'); } } catch (error) { window.ipc.postMessage('close-cancelled'); console.error('Close request failed', error); }",
                    )
                });
                if let Some(Err(error)) = result {
                    crate::logging::warn(&format!("desktop close request failed: {error}"));
                    drop(webview.take());
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(UserEvent::CancelClose) => {
                close_pending = false;
            }
            Event::UserEvent(UserEvent::ConfirmClose) => {
                // Wry closes the WebView2 controller on drop. Do it while the
                // parent window and the native message loop are still alive.
                #[cfg(windows)]
                DIALOG_OWNER_HWND.store(0, std::sync::atomic::Ordering::Release);
                drop(webview.take());
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn run_desktop_window(_url: &str) -> Result<()> {
    anyhow::bail!("Native WebView desktop window is only supported on Windows and macOS")
}

#[cfg(test)]
mod tests {
    use super::{external_link_allowed, initial_window_size};

    #[test]
    fn desktop_links_only_open_browser_mail_and_phone_destinations() {
        for link in [
            "https://example.com/docs",
            "http://localhost:8080",
            "mailto:help@example.com",
            "tel:+123456789",
        ] {
            assert!(external_link_allowed(link));
        }
        for link in [
            "javascript:alert(1)",
            "file:///C:/secret.txt",
            "data:text/html,test",
            "relative/path",
        ] {
            assert!(!external_link_allowed(link));
        }
    }

    #[test]
    fn initial_window_fits_small_and_high_dpi_displays() {
        for (width, height) in [(800.0, 600.0), (640.0, 480.0), (1920.0, 1080.0)] {
            let (window_width, window_height) = initial_window_size(width, height);
            assert!(window_width < width && window_height < height);
            assert!(window_width <= 1320.0 && window_height <= 840.0);
        }
        assert_eq!(initial_window_size(f64::NAN, 600.0), (1320.0, 840.0));
        assert_eq!(initial_window_size(0.0, 0.0), (1320.0, 840.0));
    }
}

//! `kc room`: the Kairos room in a window of its own.
//!
//! On Windows the window is a WebView2 (Edge's engine, which every Windows 10/11 machine has) through `wry`
//! and `tao`. Elsewhere `kc room` opens the room in the default browser instead, so Linux builds need no
//! WebKitGTK.

use std::path::PathBuf;

/// What the window shows and where it keeps its browser data (the room's saved layout lives there).
pub struct Window {
    pub url: String,
    pub title: String,
    pub data_dir: Option<PathBuf>,
}

/// Opens the room and blocks until its window is closed. Must run on the main thread.
#[cfg(windows)]
pub fn open(w: Window) -> Result<(), String> {
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::window::WindowBuilder;
    use wry::{WebContext, WebViewBuilder};

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title(&w.title)
        .with_inner_size(LogicalSize::new(1600.0, 940.0))
        .with_min_inner_size(LogicalSize::new(960.0, 600.0))
        .build(&event_loop)
        .map_err(|e| format!("can't open a window: {e}"))?;
    let mut context = WebContext::new(w.data_dir.clone());
    let _webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(&w.url)
        .with_devtools(true)
        .build(&window)
        .map_err(|e| {
            format!("can't start WebView2 ({e}); is the WebView2 runtime installed? kc room --browser opens a browser instead")
        })?;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            *flow = ControlFlow::Exit;
        }
    })
}

/// Opens the room in the default browser; returns once the browser has it.
pub fn open_in_browser(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.status()
        .map_err(|e| format!("can't open a browser: {e}"))
        .and_then(|s| {
            if s.success() {
                Ok(())
            } else {
                Err(format!(
                    "the browser launcher failed ({s}); open {url} yourself"
                ))
            }
        })
}

/// Without WebView2, the window is the default browser.
#[cfg(not(windows))]
pub fn open(w: Window) -> Result<(), String> {
    open_in_browser(&w.url)
}

/// True when the room opens in a window of its own here, not a browser tab.
pub const HAS_WINDOW: bool = cfg!(windows);

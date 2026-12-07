//! The UI Automation worker. COM objects stay on this one thread; tools send it jobs and wait.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fmt::Write as _;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use uiautomation::inputs::{Keyboard, Mouse};
use uiautomation::patterns::{
    UIExpandCollapsePattern, UIInvokePattern, UISelectionItemPattern, UITogglePattern,
    UIValuePattern, UIWindowPattern,
};
use uiautomation::types::{ControlType, ExpandCollapseState, Handle, Point, Rect, ToggleState};
use uiautomation::{UIAutomation, UIElement, UITreeWalker};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsIconic, SW_RESTORE, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
};

const JOB_TIMEOUT: Duration = Duration::from_secs(45);
/// Time for the UI to settle after an action before anyone reads it again.
const SETTLE: Duration = Duration::from_millis(400);
const MAX_NAME: usize = 80;
const MAX_VALUE: usize = 80;

pub type R<T> = Result<T, String>;

fn e(err: uiautomation::Error) -> String {
    err.to_string()
}

/// A top-level window.
#[derive(Clone, Debug)]
pub struct Win {
    pub hwnd: isize,
    pub title: String,
    /// The program's file name without `.exe`, lower case: what permission rules name.
    pub app: String,
}

impl std::fmt::Display for Win {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "[{}] {} \"{}\"",
            self.hwnd,
            self.app,
            clip(&self.title, 100)
        )
    }
}

struct Elem {
    el: UIElement,
    win: Win,
}

pub struct State {
    auto: UIAutomation,
    walker: UITreeWalker,
    /// The last tree's elements; an id is the index plus one.
    elems: Vec<Elem>,
    /// How much the last screenshot of each window was scaled, for coordinates read off it.
    scales: HashMap<isize, f64>,
}

type Job = Box<dyn FnOnce(&mut State) + Send>;

pub struct Desktop {
    tx: Mutex<Sender<Job>>,
}

/// The worker, started on first use.
pub fn desktop() -> R<&'static Desktop> {
    static D: OnceLock<R<Desktop>> = OnceLock::new();
    D.get_or_init(start).as_ref().map_err(Clone::clone)
}

fn start() -> R<Desktop> {
    let (tx, rx) = mpsc::channel::<Job>();
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("kc-desktop".into())
        .spawn(move || {
            // Physical pixels everywhere: UI Automation's rectangles, the cursor and the screen capture
            // then agree on a scaled display. Fails harmlessly if the process already chose.
            unsafe {
                let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            }
            let state = UIAutomation::new().map_err(e).and_then(|auto| {
                let walker = auto.get_control_view_walker().map_err(e)?;
                Ok(State {
                    auto,
                    walker,
                    elems: Vec::new(),
                    scales: HashMap::new(),
                })
            });
            match state {
                Ok(mut s) => {
                    let _ = ready_tx.send(Ok(()));
                    for job in rx {
                        job(&mut s);
                    }
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(format!("UI Automation didn't start: {err}")));
                }
            }
        })
        .map_err(|err| err.to_string())?;
    ready_rx
        .recv()
        .map_err(|_| "the desktop worker stopped".to_string())??;
    Ok(Desktop { tx: Mutex::new(tx) })
}

impl Desktop {
    /// Runs `f` on the worker and waits for its answer.
    pub fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut State) -> R<T> + Send + 'static,
    ) -> R<T> {
        let (rtx, rrx) = mpsc::channel();
        self.tx
            .lock()
            .map_err(|_| "the desktop worker failed".to_string())?
            .send(Box::new(move |s| {
                let _ = rtx.send(f(s));
            }))
            .map_err(|_| "the desktop worker stopped".to_string())?;
        rrx.recv_timeout(JOB_TIMEOUT).map_err(|_| {
            format!(
                "the desktop didn't answer in {} s (an app may be hung)",
                JOB_TIMEOUT.as_secs()
            )
        })?
    }
}

pub fn clip(s: &str, max: usize) -> String {
    let s = s.replace(['\r', '\n'], " ");
    if s.chars().count() <= max {
        return s;
    }
    let mut t: String = s.chars().take(max).collect();
    t.push('…');
    t
}

fn hwnd_of(h: isize) -> HWND {
    HWND(h as *mut c_void)
}

/// The program behind a process id, as rules name it: `notepad`, `calculatorapp`.
fn app_name(pid: u32) -> String {
    let name = unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return format!("pid{pid}");
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return format!("pid{pid}");
        }
        String::from_utf16_lossy(&buf[..len as usize])
    };
    std::path::Path::new(&name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or(name)
}

impl State {
    fn children(&self, el: &UIElement) -> Vec<UIElement> {
        let mut out = Vec::new();
        let mut next = self.walker.get_first_child(el).ok();
        while let Some(c) = next {
            next = self.walker.get_next_sibling(&c).ok();
            out.push(c);
        }
        out
    }

    /// Describes a top-level window. A store app's frame belongs to ApplicationFrameHost; the app is the
    /// process of the content inside it.
    fn win_of(&self, el: &UIElement) -> Option<Win> {
        let hwnd = el.get_native_window_handle().ok()?;
        let h: HWND = hwnd.into();
        let pid = el.get_process_id().ok()?;
        let mut app = app_name(pid);
        if app == "applicationframehost"
            && let Some(inner) = self
                .children(el)
                .into_iter()
                .find_map(|c| c.get_process_id().ok().filter(|p| *p != pid))
        {
            app = app_name(inner);
        }
        Some(Win {
            hwnd: h.0 as isize,
            title: el.get_name().unwrap_or_default(),
            app,
        })
    }

    pub fn windows(&self) -> R<Vec<Win>> {
        let root = self.auto.get_root_element().map_err(e)?;
        Ok(self
            .children(&root)
            .iter()
            .filter(|w| !w.get_name().unwrap_or_default().trim().is_empty())
            .filter(|w| !w.is_offscreen().unwrap_or(true))
            .filter_map(|w| self.win_of(w))
            .filter(|w| w.hwnd != 0)
            .collect())
    }

    /// A window by handle, or by name: an app's name (`notepad`), or text in the title.
    pub fn window(&self, spec: &str) -> R<(UIElement, Win)> {
        let spec = spec.trim().trim_start_matches('[').trim_end_matches(']');
        if let Ok(h) = spec.parse::<isize>() {
            let el = self
                .auto
                .element_from_handle(Handle::from(hwnd_of(h)))
                .map_err(|_| format!("no window {h}; desktop_windows lists them"))?;
            let win = self.win_of(&el).ok_or("that window is gone")?;
            return Ok((el, win));
        }
        let wins = self.windows()?;
        let low = spec.to_lowercase();
        let found = wins
            .iter()
            .find(|w| w.app == low)
            .or_else(|| wins.iter().find(|w| w.title.to_lowercase().contains(&low)))
            .ok_or_else(|| format!("no window matches {spec:?}; desktop_windows lists them"))?;
        self.window(&found.hwnd.to_string())
    }

    pub fn element(&self, id: u64) -> R<(UIElement, Win)> {
        let el = self
            .elems
            .get((id as usize).wrapping_sub(1))
            .ok_or_else(|| format!("no element {id}: ids come from the last desktop_tree"))?;
        Ok((el.el.clone(), el.win.clone()))
    }

    /// What a tool's arguments point at: an element (`id`), else a window (`window`).
    pub fn target(&self, id: Option<u64>, window: Option<&str>) -> R<(UIElement, Win, bool)> {
        match (id, window) {
            (Some(id), _) => self.element(id).map(|(el, w)| (el, w, true)),
            (None, Some(w)) => self.window(w).map(|(el, w)| (el, w, false)),
            (None, None) => Err("name an element (`id`) or a window (`window`)".into()),
        }
    }

    pub fn tree(&mut self, window: &str, max_nodes: usize, max_depth: usize) -> R<String> {
        let (root, win) = self.window(window)?;
        self.elems.clear();
        let mut out = String::new();
        let mut count = 0;
        let mut hidden = 0;
        self.walk(
            &root,
            &win,
            0,
            0,
            max_depth,
            max_nodes,
            &mut count,
            &mut hidden,
            &mut out,
        );
        let mut head = format!("{win}: {count} elements");
        if count >= max_nodes {
            head.push_str(&format!(
                " (stopped at {max_nodes}; ask for more with max_nodes, or a subtree with root)"
            ));
        }
        if hidden > 0 {
            head.push_str(&format!(", {hidden} offscreen left out"));
        }
        head.push_str(". Ids hold until the next desktop_tree.\n");
        Ok(head + &out)
    }

    /// The tree under one element of the last tree. Its elements get new ids after the existing ones, so
    /// the ids already handed out still hold.
    pub fn subtree(&mut self, id: u64, max_nodes: usize, max_depth: usize) -> R<String> {
        let (root, win) = self.element(id)?;
        let mut out = String::new();
        let (mut count, mut hidden) = (0, 0);
        self.walk(
            &root,
            &win,
            0,
            0,
            max_depth,
            max_nodes,
            &mut count,
            &mut hidden,
            &mut out,
        );
        Ok(format!(
            "{win}, under element {id}: {count} elements (new ids; earlier ones still hold).\n{out}"
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &mut self,
        el: &UIElement,
        win: &Win,
        indent: usize,
        depth: usize,
        max_depth: usize,
        max_nodes: usize,
        count: &mut usize,
        hidden: &mut usize,
        out: &mut String,
    ) {
        if depth >= max_depth {
            return;
        }
        for c in self.children(el) {
            if *count >= max_nodes {
                return;
            }
            if c.is_offscreen().unwrap_or(false) {
                *hidden += 1;
                continue;
            }
            let name = c.get_name().unwrap_or_default();
            let ty = c.get_control_type().unwrap_or(ControlType::Custom);
            // Unnamed containers are layout: their children go up a level.
            let layout = name.trim().is_empty()
                && matches!(
                    ty,
                    ControlType::Pane | ControlType::Group | ControlType::Custom
                );
            if layout {
                self.walk(
                    &c,
                    win,
                    indent,
                    depth + 1,
                    max_depth,
                    max_nodes,
                    count,
                    hidden,
                    out,
                );
                continue;
            }
            let line = describe(&c, ty, &name);
            self.elems.push(Elem {
                el: c.clone(),
                win: win.clone(),
            });
            *count += 1;
            let _ = writeln!(out, "{}[{}] {line}", "  ".repeat(indent), self.elems.len());
            self.walk(
                &c,
                win,
                indent + 1,
                depth + 1,
                max_depth,
                max_nodes,
                count,
                hidden,
                out,
            );
        }
    }

    /// Brings a window to the front (restoring it if minimised). Input that isn't a UI Automation pattern
    /// goes wherever the focus is, so it only proceeds when the window really is in front.
    fn front(&self, win: &Win) -> R<()> {
        let h = hwnd_of(win.hwnd);
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
        std::thread::sleep(Duration::from_millis(150));
        if self.in_front(win) {
            return Ok(());
        }
        // Windows refuses SetForegroundWindow to a process that isn't in front; UI Automation's focus can.
        if let Ok((w, _)) = self.window(&win.hwnd.to_string()) {
            let _ = w.set_focus();
            std::thread::sleep(Duration::from_millis(250));
        }
        if self.in_front(win) {
            Ok(())
        } else {
            Err(format!(
                "couldn't bring {win} to the front, so mouse and keyboard input would go to another window; \
                 use invoke, select, toggle, expand or set_value, which don't need it"
            ))
        }
    }

    fn in_front(&self, win: &Win) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        // A dialog or popup of the same app counts.
        fg.0 as isize == win.hwnd
            || self
                .auto
                .element_from_handle(Handle::from(fg))
                .ok()
                .and_then(|el| self.win_of(&el))
                .is_some_and(|w| w.app == win.app)
    }

    pub fn act(&mut self, a: &Action) -> R<String> {
        let (el, win, is_elem) = self.target(a.id, a.window.as_deref())?;
        let what = if is_elem {
            let name = el.get_name().unwrap_or_default();
            let ty = el.get_control_type().unwrap_or(ControlType::Custom);
            format!(
                "element {} ({})",
                a.id.unwrap_or_default(),
                describe(&el, ty, &name)
            )
        } else {
            win.to_string()
        };
        let msg = match a.action.as_str() {
            "invoke" => {
                // Whatever "press it" means for this control, without the mouse when possible.
                let how = if let Ok(p) = el.get_pattern::<UIInvokePattern>() {
                    p.invoke().map_err(e)?;
                    "invoked"
                } else if let Ok(p) = el.get_pattern::<UISelectionItemPattern>() {
                    p.select().map_err(e)?;
                    "selected"
                } else if let Ok(p) = el.get_pattern::<UITogglePattern>() {
                    p.toggle().map_err(e)?;
                    "toggled"
                } else if let Ok(p) = el.get_pattern::<UIExpandCollapsePattern>() {
                    match p.get_state() {
                        Ok(ExpandCollapseState::Expanded) => p.collapse().map_err(e)?,
                        _ => p.expand().map_err(e)?,
                    }
                    "expanded or collapsed"
                } else {
                    self.front(&win)?;
                    el.click().map_err(e)?;
                    "clicked (it has no invoke pattern)"
                };
                format!("{how} {what}")
            }
            "click" | "double_click" | "right_click" => {
                self.front(&win)?;
                match (a.x, a.y) {
                    (Some(x), Some(y)) => {
                        let p = self.point(&el, &win, x, y)?;
                        let m = Mouse::new();
                        match a.action.as_str() {
                            "click" => m.click(&p).map_err(e)?,
                            "double_click" => m.double_click(&p).map_err(e)?,
                            _ => m.right_click(&p).map_err(e)?,
                        }
                    }
                    _ if !is_elem => {
                        return Err("a click needs an element `id`, or `x` and `y`".into());
                    }
                    _ => match a.action.as_str() {
                        "click" => el.click().map_err(e)?,
                        "double_click" => el.double_click().map_err(e)?,
                        _ => el.right_click().map_err(e)?,
                    },
                }
                format!("{} on {what}", a.action.replace('_', " "))
            }
            "toggle" => {
                el.get_pattern::<UITogglePattern>()
                    .map_err(|_| format!("{what} can't be toggled; try invoke"))?
                    .toggle()
                    .map_err(e)?;
                format!("toggled {what}")
            }
            "select" => {
                el.get_pattern::<UISelectionItemPattern>()
                    .map_err(|_| format!("{what} can't be selected; try invoke"))?
                    .select()
                    .map_err(e)?;
                format!("selected {what}")
            }
            "expand" | "collapse" => {
                let p = el
                    .get_pattern::<UIExpandCollapsePattern>()
                    .map_err(|_| format!("{what} doesn't expand; try invoke"))?;
                if a.action == "expand" {
                    p.expand().map_err(e)?
                } else {
                    p.collapse().map_err(e)?
                }
                format!("{}ed {what}", a.action.trim_end_matches('e'))
            }
            "set_value" => {
                let text = a.text.as_deref().ok_or("set_value needs `text`")?;
                el.get_pattern::<UIValuePattern>()
                    .map_err(|_| format!("{what} has no value to set; try focus and type"))?
                    .set_value(text)
                    .map_err(e)?;
                format!("set the value of {what}")
            }
            "type" | "key" => {
                self.front(&win)?;
                if is_elem {
                    el.set_focus().map_err(e)?;
                }
                let text = a.text.as_deref().ok_or("type and key need `text`")?;
                let kb = Keyboard::new().interval(10);
                if a.action == "type" {
                    kb.send_text(text).map_err(e)?;
                    format!("typed {} characters into {what}", text.chars().count())
                } else {
                    kb.send_keys(&crate::key_notation(text)?).map_err(e)?;
                    format!("pressed {text} in {what}")
                }
            }
            "scroll" => {
                self.front(&win)?;
                let r = el.get_bounding_rectangle().map_err(e)?;
                let p = Point::new(
                    (r.get_left() + r.get_right()) / 2,
                    (r.get_top() + r.get_bottom()) / 2,
                );
                Mouse::new().move_to(&p).map_err(e)?;
                let amount = a.amount.unwrap_or(3).clamp(1, 50) as i32;
                let down = a.text.as_deref().unwrap_or("down") != "up";
                wheel(if down { -amount } else { amount });
                format!("scrolled {what} {}", if down { "down" } else { "up" })
            }
            "focus" => {
                self.front(&win)?;
                if is_elem {
                    el.set_focus().map_err(e)?;
                }
                format!("focused {what}")
            }
            "close" => {
                let (w, _) = self.window(&win.hwnd.to_string())?;
                w.get_pattern::<UIWindowPattern>()
                    .map_err(|_| "that window can't be closed through UI Automation".to_string())?
                    .close()
                    .map_err(e)?;
                std::thread::sleep(SETTLE);
                return Ok(format!("closed {win}"));
            }
            other => return Err(format!("unknown action {other:?}")),
        };
        std::thread::sleep(SETTLE);
        // The element's state now, so a change that didn't take shows at once.
        let now = if is_elem {
            match (el.get_name(), el.get_control_type()) {
                (Ok(name), Ok(ty)) => format!(" Now: {}.", describe(&el, ty, &name)),
                _ => " The element is gone now (the view changed).".into(),
            }
        } else {
            String::new()
        };
        Ok(format!("{msg}.{now} desktop_tree shows the rest."))
    }

    /// Screen coordinates for `x`, `y` given in the last screenshot of the window (or in window pixels when
    /// there was none).
    fn point(&self, el: &UIElement, win: &Win, x: f64, y: f64) -> R<Point> {
        let (w, _) = self
            .window(&win.hwnd.to_string())
            .unwrap_or((el.clone(), win.clone()));
        let r = w.get_bounding_rectangle().map_err(e)?;
        let s = self.scales.get(&win.hwnd).copied().unwrap_or(1.0);
        Ok(Point::new(
            r.get_left() + (x / s).round() as i32,
            r.get_top() + (y / s).round() as i32,
        ))
    }

    /// Captures a window (or element, or with neither the whole desktop) as PNG, longest side at most
    /// `max_side`. Returns the PNG, its size, the original size and what was captured.
    pub fn capture(&mut self, id: Option<u64>, window: Option<&str>, max_side: u32) -> R<Capture> {
        let (rect, label, hwnd) = if id.is_none() && window.is_none() {
            let shot = uiautomation::screenshots::Screenshot::capture_desktop().map_err(e)?;
            return encode(
                shot,
                max_side,
                "the whole desktop".into(),
                None,
                &mut self.scales,
            );
        } else {
            let (el, win, is_elem) = self.target(id, window)?;
            self.front(&win)?;
            std::thread::sleep(Duration::from_millis(250));
            let r: Rect = el.get_bounding_rectangle().map_err(e)?;
            let label = if is_elem {
                format!("element {} of {win}", id.unwrap_or_default())
            } else {
                win.to_string()
            };
            (r, label, (!is_elem).then_some(win.hwnd))
        };
        if rect.get_width() <= 0 || rect.get_height() <= 0 {
            return Err(format!("{label} has no area on screen"));
        }
        let shot = uiautomation::screenshots::Screenshot::capture_rect(rect).map_err(e)?;
        encode(shot, max_side, label, hwnd, &mut self.scales)
    }

    /// Starts an app the way the Run box would (`notepad`, `calc`, `ms-settings:display`, a path) and
    /// waits up to `wait` for a new window.
    pub fn launch(&mut self, app: &str, wait: Duration) -> R<String> {
        let ok = |c: char| c.is_alphanumeric() || " ._-:\\/".contains(c);
        if app.trim().is_empty() || !app.chars().all(ok) {
            return Err("app may hold letters, digits, spaces and . _ - : \\ / only".into());
        }
        let before: HashSet<isize> = self.windows()?.iter().map(|w| w.hwnd).collect();
        shell_open(app.trim()).map_err(|err| {
            format!(
                "couldn't start {app}: {}. Give the program's name (calc, notepad, mspaint), a full path, \
                 or a URI such as ms-settings:display",
                err.trim_end_matches('.')
            )
        })?;
        let t0 = Instant::now();
        while t0.elapsed() < wait {
            std::thread::sleep(Duration::from_millis(300));
            let new: Vec<Win> = self
                .windows()?
                .into_iter()
                .filter(|w| !before.contains(&w.hwnd))
                .collect();
            if !new.is_empty() {
                std::thread::sleep(Duration::from_millis(500));
                let list: Vec<String> = new.iter().map(ToString::to_string).collect();
                return Ok(format!("started {app}; new window: {}", list.join(", ")));
            }
        }
        Ok(format!(
            "started {app}, but no new window appeared in {} s (it may have opened in an existing one); \
             desktop_windows lists them",
            wait.as_secs()
        ))
    }
}

pub struct Capture {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub label: String,
}

fn encode(
    shot: uiautomation::screenshots::Screenshot,
    max_side: u32,
    label: String,
    hwnd: Option<isize>,
    scales: &mut HashMap<isize, f64>,
) -> R<Capture> {
    let rgba = shot.to_rgba();
    let (w, h) = (rgba.width(), rgba.height());
    let img = image::RgbaImage::from_raw(w, h, rgba.pixels().to_vec())
        .ok_or("the capture had the wrong size")?;
    let scale = (max_side as f64 / w.max(h) as f64).min(1.0);
    let img = if scale < 1.0 {
        image::imageops::resize(
            &img,
            ((w as f64 * scale).round() as u32).max(1),
            ((h as f64 * scale).round() as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };
    if let Some(hw) = hwnd {
        scales.insert(hw, scale);
    }
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(img.clone())
        .to_rgb8()
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|err| err.to_string())?;
    Ok(Capture {
        png,
        width: img.width(),
        height: img.height(),
        label,
    })
}

/// Opens a program, path or URI as the Run box does, without the error dialog it would show for a name it
/// can't find (that dialog would wait for a click nobody makes).
fn shell_open(target: &str) -> R<()> {
    let file: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: windows::core::PCWSTR(verb.as_ptr()),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|err| err.message())
}

fn wheel(clicks: i32) {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: (clicks * 120) as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

fn toggle_word(s: ToggleState) -> &'static str {
    match s {
        ToggleState::On => "on",
        ToggleState::Off => "off",
        _ => "mixed",
    }
}

/// One element as a line: `Button "Save"`, `Edit "Name" = "Ada"`, `CheckBox "Wrap" [on]`.
fn describe(c: &UIElement, ty: ControlType, name: &str) -> String {
    let mut s = format!("{ty:?}");
    if !name.trim().is_empty() {
        s.push_str(&format!(" \"{}\"", clip(name.trim(), MAX_NAME)));
    }
    if matches!(
        ty,
        ControlType::Edit | ControlType::ComboBox | ControlType::Spinner
    ) && !c.is_password().unwrap_or(false)
        && let Ok(v) = c
            .get_pattern::<UIValuePattern>()
            .and_then(|p| p.get_value())
    {
        s.push_str(&format!(" = \"{}\"", clip(&v, MAX_VALUE)));
    }
    if matches!(
        ty,
        ControlType::CheckBox | ControlType::Button | ControlType::MenuItem | ControlType::ListItem
    ) && let Ok(t) = c
        .get_pattern::<UITogglePattern>()
        .and_then(|p| p.get_toggle_state())
    {
        s.push_str(&format!(" [{}]", toggle_word(t)));
    }
    if matches!(
        ty,
        ControlType::ListItem
            | ControlType::TabItem
            | ControlType::RadioButton
            | ControlType::TreeItem
            | ControlType::DataItem
    ) && c
        .get_pattern::<UISelectionItemPattern>()
        .and_then(|p| p.is_selected())
        .unwrap_or(false)
    {
        s.push_str(" [selected]");
    }
    if matches!(
        ty,
        ControlType::MenuItem
            | ControlType::TreeItem
            | ControlType::ComboBox
            | ControlType::SplitButton
            | ControlType::Group
            | ControlType::Button
    ) && let Ok(st) = c
        .get_pattern::<UIExpandCollapsePattern>()
        .and_then(|p| p.get_state())
    {
        match st {
            ExpandCollapseState::Expanded => s.push_str(" [expanded]"),
            ExpandCollapseState::Collapsed => s.push_str(" [collapsed]"),
            _ => {}
        }
    }
    if !c.is_enabled().unwrap_or(true) {
        s.push_str(" [disabled]");
    }
    if c.has_keyboard_focus().unwrap_or(false) {
        s.push_str(" [focused]");
    }
    s
}

/// What `desktop_act` was asked to do.
pub struct Action {
    pub action: String,
    pub id: Option<u64>,
    pub window: Option<String>,
    pub text: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub amount: Option<u64>,
}

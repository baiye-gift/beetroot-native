use super::*;
use std::{
    fs::File,
    io::{Cursor, Read},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{w, PCWSTR, PWSTR},
    Win32::{
        Foundation::*,
        Storage::FileSystem::{
            GetDriveTypeW, GetFinalPathNameByHandleW, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED, FILE_SHARE_READ,
        },
        System::{
            DataExchange::*,
            LibraryLoader::GetModuleHandleW,
            Memory::*,
            Registry::*,
            Threading::{
                GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        UI::{Controls::Dialogs::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};

mod smoke;
pub use smoke::{run_runtime_smoke, run_runtime_target};

const CLASS: PCWSTR = w!("BeetrootNative.ClipboardHost.v2");
const WAKE: u32 = WM_APP + 41;
const TRAY: u32 = WM_APP + 42;
const OPEN: u32 = WM_APP + 43;
const HOTKEY_ID: i32 = 7001;
const TRAY_OPEN: usize = 100;
const TRAY_PAUSE: usize = 101;
const TRAY_SETTINGS: usize = 102;
const TRAY_QUIT: usize = 103;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn hwnd(value: isize) -> HWND {
    HWND(value as *mut _)
}

enum Command {
    Hotkey(String, Operation),
    Write(ClipboardContent, Operation),
    Stop,
}

struct Operation {
    reply: mpsc::SyncSender<Result<(), String>>,
    state: Arc<AtomicU32>, // 0: queued, 1: executing, 2: cancelled before execution
}

fn apply_pause(paused: &AtomicBool, generation: &AtomicU32, value: bool) {
    generation.fetch_add(1, Ordering::SeqCst);
    paused.store(value, Ordering::SeqCst);
}

fn request_pause(paused: &AtomicBool, generation: &AtomicU32, value: bool) {
    // A pause takes effect immediately. Resume is only a request: the UI may
    // reject it while importing/restoring, and must acknowledge via set_paused.
    if value {
        apply_pause(paused, generation, true);
    }
}
impl Operation {
    fn begin(&self) -> bool {
        self.state
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }
    fn complete(self, result: Result<(), String>) {
        let _ = self.reply.send(result);
    }
}

pub struct NativeHost {
    window: isize,
    paused: Arc<AtomicBool>,
    pause_generation: Arc<AtomicU32>,
    own_sequence: Arc<AtomicU32>,
    target: Arc<Mutex<Option<Target>>>,
    commands: mpsc::Sender<Command>,
    worker: Option<thread::JoinHandle<()>>,
    _instance: File,
}

impl NativeHost {
    pub fn start(
        hotkey: &str,
        capture: bool,
        callback: impl Fn(Event) + Send + 'static,
    ) -> Result<Self, String> {
        parse_hotkey(hotkey)?;
        // Keep process coordination outside Store's profile roots (including isolated profiles).
        let root = dirs_next::data_local_dir()
            .ok_or("Local application data directory unavailable")?
            .join("BeetrootNativeHost");
        std::fs::create_dir_all(&root).map_err(error)?;
        let instance = std::fs::OpenOptions::new().create(true).read(true).write(true).share_mode(0).open(root.join("instance.lock")).map_err(|e| {
            unsafe { if let Ok(window) = FindWindowW(CLASS, PCWSTR::null()) { let _ = PostMessageW(window, OPEN, WPARAM(0), LPARAM(0)); } }
            format!("Another Beetroot Native instance is running or its instance lock is unavailable: {e}")
        })?;
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let paused = Arc::new(AtomicBool::new(!capture));
        let pause_generation = Arc::new(AtomicU32::new(0));
        let target = Arc::new(Mutex::new(None));
        let worker_target = target.clone();
        let worker_generation = pause_generation.clone();
        let initial_sequence=unsafe{GetClipboardSequenceNumber()};
        let own_sequence = Arc::new(AtomicU32::new(initial_sequence));
        let worker_own_sequence=own_sequence.clone();
        let worker_paused = paused.clone();
        let initial_hotkey = hotkey.to_owned();
        let worker = thread::Builder::new()
            .name("beetroot-native-host".into())
            .spawn(move || unsafe {
                let mut state = Box::new(State {
                    callback: Box::new(callback),
                    paused: worker_paused,
                    pause_generation: worker_generation,
                    target: worker_target,
                    own_sequence:worker_own_sequence,
                    last_sequence:initial_sequence,
                    commands: rx,
                    hotkey: initial_hotkey,
                    hotkey_id: HOTKEY_ID,
                    registered: false,
                    tray: false,
                    listener: false,
                    icon: HICON::default(),
                    taskbar_message: 0,
                });
                let result = setup(&mut state);
                match result {
                    Ok(window) => {
                        let _ = ready_tx.send(Ok(window.0 as isize));
                        let mut message = MSG::default();
                        loop {
                            let received = GetMessageW(&mut message, None, 0, 0).0;
                            if received <= 0 {
                                if received < 0 {
                                    (state.callback)(Event::Warning(
                                        "Native message loop failed".into(),
                                    ));
                                }
                                break;
                            }
                            let _ = TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                        cleanup(window, &mut state);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(error)?;
        let window = ready_rx.recv().map_err(error)??;
        Ok(Self {
            window,
            paused,
            pause_generation,
            own_sequence,
            target,
            commands: tx,
            worker: Some(worker),
            _instance: instance,
        })
    }

    pub fn set_paused(&self, paused: bool) {
        if !paused {self.own_sequence.store(unsafe{GetClipboardSequenceNumber()},Ordering::SeqCst);}
        apply_pause(&self.paused, &self.pause_generation, paused);
    }

    fn request(&self, command: Command) -> Result<(), String> {
        self.commands.send(command).map_err(error)?;
        unsafe { PostMessageW(hwnd(self.window), WAKE, WPARAM(0), LPARAM(0)).map_err(error) }
    }

    pub fn set_hotkey(&self, value: &str) -> Result<(), String> {
        parse_hotkey(value)?;
        self.transact(
            |operation| Command::Hotkey(value.to_owned(), operation),
            Duration::from_secs(3),
        )
    }

    pub fn write(&self, content: &ClipboardContent) -> Result<(), String> {
        self.transact(
            |operation| Command::Write(content.clone(), operation),
            Duration::from_secs(5),
        )
    }

    fn transact(
        &self,
        make: impl FnOnce(Operation) -> Command,
        timeout: Duration,
    ) -> Result<(), String> {
        let (tx, rx) = mpsc::sync_channel(1);
        let state = Arc::new(AtomicU32::new(0));
        if let Err(e) = self.request(make(Operation {
            reply: tx,
            state: state.clone(),
        })) {
            if state
                .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return Err(e);
            }
            return rx.recv().map_err(error)?;
        }
        match rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if state
                    .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    Err("Native operation timed out before execution; no change was made".into())
                } else {
                    rx.recv().map_err(error)?
                }
            }
            Err(e) => Err(error(e)),
        }
    }

    /// Returns false when the safe handoff cannot be established; content remains copied.
    pub fn paste_to(&self, target: isize) -> Result<bool, String> {
        unsafe {
            let saved =
                (*self.target.lock().map_err(error)?).filter(|saved| saved.window == target);
            let Some(saved) = saved else { return Ok(false) };
            if !saved.alive() {
                return Ok(false);
            }
            let current = foreground();
            if current != target && !belongs_to_self(current) {
                return Ok(false);
            }
            if current != target {
                if !SetForegroundWindow(hwnd(target)).as_bool() {return Ok(false);}
            }
            let started = Instant::now();
            loop {
                let current = foreground();
                if !saved.alive() || (current != target && !belongs_to_self(current)) {
                    return Ok(false);
                }
                let held = modifiers_down();
                // Foreground handoff to another UI thread is asynchronous.
                // Wait for that thread to restore the saved focused control;
                // every actual input still requires exact foreground + focus.
                if paste_allowed(target, current, true, held) && saved.same_focus() {
                    // Recheck immediately before SendInput; never inject into an unrelated window.
                    if foreground() != target
                        || modifiers_down()
                        || !saved.alive()
                        || !saved.same_focus()
                    {
                        return Ok(false);
                    }
                    let key = |vk, flags| INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: vk,
                                dwFlags: flags,
                                ..Default::default()
                            },
                        },
                    };
                    let inputs = [
                        key(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
                        key(VK_V, KEYBD_EVENT_FLAGS(0)),
                        key(VK_V, KEYEVENTF_KEYUP),
                        key(VK_CONTROL, KEYEVENTF_KEYUP),
                    ];
                    let sent = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
                    if sent != 4 {
                        // Release only; partial injection must not leave synthetic Ctrl/V held.
                        if sent > 0 {
                            let release =
                                [key(VK_V, KEYEVENTF_KEYUP), key(VK_CONTROL, KEYEVENTF_KEYUP)];
                            let _ = SendInput(&release, std::mem::size_of::<INPUT>() as i32);
                        }
                        return Err(format!("Windows accepted {sent}/4 paste key events"));
                    }
                    return Ok(true);
                }
                if started.elapsed() >= Duration::from_millis(750) {
                    return Ok(false);
                }
                thread::sleep(Duration::from_millis(15));
            }
        }
    }
}

impl Drop for NativeHost {
    fn drop(&mut self) {
        let _ = self.request(Command::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct State {
    callback: Box<dyn Fn(Event) + Send>,
    paused: Arc<AtomicBool>,
    pause_generation: Arc<AtomicU32>,
    target: Arc<Mutex<Option<Target>>>,
    own_sequence: Arc<AtomicU32>,
    last_sequence: u32,
    commands: mpsc::Receiver<Command>,
    hotkey: String,
    hotkey_id: i32,
    registered: bool,
    tray: bool,
    listener: bool,
    icon: HICON,
    taskbar_message: u32,
}

unsafe fn setup(state: &mut State) -> Result<HWND, String> {
    let instance = GetModuleHandleW(None).map_err(error)?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(procedure),
        hInstance: instance.into(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    if RegisterClassW(&class) == 0 {
        return Err(format!("RegisterClass failed: {:?}", GetLastError()));
    }
    let window = match CreateWindowExW(
        WINDOW_EX_STYLE::default(),
        CLASS,
        w!("Beetroot Native Host"),
        WINDOW_STYLE::default(),
        0,
        0,
        0,
        0,
        None,
        None,
        instance,
        Some(state as *mut _ as _),
    ) {
        Ok(window) => window,
        Err(e) => {
            let _ = UnregisterClassW(CLASS, instance);
            return Err(error(e));
        }
    };
    let result = (|| {
        AddClipboardFormatListener(window).map_err(error)?;
        state.listener = true;
        let (modifiers, key) = parse_hotkey(&state.hotkey)?;
        RegisterHotKey(window, HOTKEY_ID, HOT_KEY_MODIFIERS(modifiers), key)
            .map_err(|e| format!("Cannot register {}: {e}", state.hotkey))?;
        state.registered = true;
        state.icon = load_app_icon()?;
        state.taskbar_message = RegisterWindowMessageW(w!("TaskbarCreated"));
        add_tray(window, state.icon)?;
        state.tray = true;
        Ok(())
    })();
    if let Err(e) = result {
        cleanup(window, state);
        return Err(e);
    }
    Ok(window)
}

fn tray_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    }
}

unsafe fn load_app_icon() -> Result<HICON, String> {
    let ico = include_bytes!("../../ui/icons/app.ico");
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    for entry in ico[6..].chunks_exact(16).take(count) {
        if entry[0] == 32 && entry[1] == 32 {
            let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
            let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
            let data = ico
                .get(offset..offset + size)
                .ok_or("Invalid packaged app icon")?;
            return CreateIconFromResourceEx(data, true, 0x00030000, 32, 32, IMAGE_FLAGS(0))
                .map_err(error);
        }
    }
    Err("Packaged app icon has no 32px entry".into())
}

unsafe fn add_tray(window: HWND, icon: HICON) -> Result<(), String> {
    let mut data = tray_data(window);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = TRAY;
    data.hIcon = icon;
    for (slot, ch) in data.szTip.iter_mut().zip("花笺 PetalClip".encode_utf16()) {
        *slot = ch;
    }
    if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
        return Err("Windows notification area rejected Beetroot tray icon".into());
    }
    Ok(())
}

unsafe fn cleanup(window: HWND, state: &mut State) {
    if state.tray {
        let _ = Shell_NotifyIconW(NIM_DELETE, &tray_data(window));
        state.tray = false;
    }
    if state.listener {
        let _ = RemoveClipboardFormatListener(window);
        state.listener = false;
    }
    if state.registered {
        let _ = UnregisterHotKey(window, state.hotkey_id);
        state.registered = false;
    }
    if !state.icon.is_invalid() {
        let _ = DestroyIcon(state.icon);
        state.icon = HICON::default();
    }
    let _ = DestroyWindow(window);
    if let Ok(instance) = GetModuleHandleW(None) {
        let _ = UnregisterClassW(CLASS, instance);
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let create = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
    }
    let pointer = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut State;
    if pointer.is_null() {
        return DefWindowProcW(window, message, wparam, lparam);
    }
    let state = &mut *pointer;
    if state.taskbar_message != 0 && message == state.taskbar_message {
        if let Err(e) = add_tray(window, state.icon) {
            (state.callback)(Event::Warning(e));
        }
        return LRESULT(0);
    }
    match message {
        WM_CLIPBOARDUPDATE => {
            let generation = state.pause_generation.load(Ordering::SeqCst);
            if !state.paused.load(Ordering::SeqCst) {
                let sequence = GetClipboardSequenceNumber();
                // CloseClipboard may synthesize text/locale formats and advance
                // the sequence after our locked sample. Ownership still proves
                // that this is our write, without suppressing a foreign owner.
                if consume_sequence(sequence,&mut state.last_sequence) && sequence != state.own_sequence.load(Ordering::SeqCst) && GetClipboardOwner().ok()!=Some(window) {
                    match capture(window, sequence) {
                        Ok(Some(capture))
                            if !state.paused.load(Ordering::SeqCst)
                                && generation == state.pause_generation.load(Ordering::SeqCst) =>
                        {
                            (state.callback)(Event::Clipboard(capture))
                        }
                        Err(e) => (state.callback)(Event::Warning(e)),
                        _ => {}
                    }
                }
            }
        }
        WM_HOTKEY if wparam.0 == state.hotkey_id as usize => {
            let target = foreground();
            if let Ok(mut saved) = state.target.lock() {
                *saved = Target::snapshot(target);
            }
            (state.callback)(Event::Toggle { target });
        }
        OPEN => {
            if std::env::args().any(|a|a=="--diagnostics"){eprintln!("native diagnostic: host received Open");}
            (state.callback)(Event::Open)
        },
        WAKE => {
            while let Ok(command) = state.commands.try_recv() {
                match command {
                    Command::Stop => {
                        PostQuitMessage(0);
                        break;
                    }
                    Command::Write(content, operation) => {
                        if operation.begin() {
                            operation.complete(write_clipboard(
                                window,
                                &content,
                                &state.own_sequence,
                            ));
                        }
                    }
                    Command::Hotkey(value, operation) => {
                        if operation.begin() {
                            operation.complete(change_hotkey(window, state, &value));
                        }
                    }
                }
            }
        }
        TRAY => match lparam.0 as u32 {
            WM_LBUTTONDBLCLK => (state.callback)(Event::Open),
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                // TrackPopupMenu runs a nested message loop. End the State borrow
                // before entering it, so reentrant clipboard/menu messages are safe.
                let paused = state.paused.load(Ordering::SeqCst);
                tray_menu(window, paused);
            }
            _ => {}
        },
        WM_COMMAND => match wparam.0 & 0xffff {
            TRAY_OPEN => (state.callback)(Event::Open),
            TRAY_SETTINGS => (state.callback)(Event::Settings),
            TRAY_PAUSE => {
                let paused = !state.paused.load(Ordering::SeqCst);
                request_pause(&state.paused, &state.pause_generation, paused);
                (state.callback)(Event::Pause(paused));
            }
            TRAY_QUIT => (state.callback)(Event::Quit),
            _ => {}
        },
        WM_CLOSE => {
            PostQuitMessage(0);
        }
        _ => return DefWindowProcW(window, message, wparam, lparam),
    }
    LRESULT(0)
}

unsafe fn change_hotkey(window: HWND, state: &mut State, value: &str) -> Result<(), String> {
    if value.eq_ignore_ascii_case(&state.hotkey) {
        return Ok(());
    }
    let (modifiers, key) = parse_hotkey(value)?;
    if parse_hotkey(&state.hotkey)? == (modifiers, key) {
        state.hotkey = value.to_owned();
        return Ok(());
    }
    // Register the replacement before releasing the old hotkey; failure preserves it.
    let replacement_id = if state.hotkey_id == HOTKEY_ID {
        HOTKEY_ID + 1
    } else {
        HOTKEY_ID
    };
    RegisterHotKey(window, replacement_id, HOT_KEY_MODIFIERS(modifiers), key)
        .map_err(|e| if e.code()==windows::core::HRESULT::from_win32(1409){format!("快捷键 {value} 已被占用，请换一组；原快捷键仍然有效")}else{format!("无法设置快捷键 {value}：{e}；原快捷键仍然有效")})?;
    if let Err(e) = UnregisterHotKey(window, state.hotkey_id) {
        let _ = UnregisterHotKey(window, replacement_id);
        return Err(error(e));
    }
    state.hotkey_id = replacement_id;
    state.hotkey = value.to_owned();
    Ok(())
}

unsafe fn tray_menu(window: HWND, paused: bool) {
    if let Ok(menu) = CreatePopupMenu() {
        let pause = if paused {
            w!("Resume capture")
        } else {
            w!("Pause capture")
        };
        for (id, label) in [
            (TRAY_OPEN, w!("打开花笺")),
            (TRAY_PAUSE, pause),
            (TRAY_SETTINGS, w!("Settings")),
            (TRAY_QUIT, w!("Quit")),
        ] {
            let _ = AppendMenuW(menu, MF_STRING, id, label);
        }
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(window);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, point.x, point.y, 0, window, None);
        let _ = PostMessageW(window, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

pub fn foreground() -> isize {
    unsafe { GetForegroundWindow().0 as isize }
}
pub fn activate_window(window: isize) {
    unsafe {
        if IsWindow(hwnd(window)).as_bool() {
            let _ = SetForegroundWindow(hwnd(window));
        }
    }
}
pub fn configure_window(window: isize, always_on_top: bool) {
    unsafe {
        let _ = SetWindowPos(
            hwnd(window),
            if always_on_top {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    round_window(window);
}
const FRAME_BITS: u32 = WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;
const FRAME_SUBCLASS: usize = 1;

// Capture overlays can trigger a non-client repaint without a resize or a
// style change. Only the Slint window is frameless, never its native dialogs.
unsafe extern "system" fn frameless_proc(
    window: HWND, message: u32, wp: WPARAM, lp: LPARAM, id: usize, _: usize,
) -> LRESULT {
    match message {
        WM_STYLECHANGING if wp.0 as i32 == GWL_STYLE.0 && lp.0 != 0 => {
            let result = DefSubclassProc(window, message, wp, lp);
            (*(lp.0 as *mut STYLESTRUCT)).styleNew &= !FRAME_BITS;
            return result;
        }
        WM_NCCALCSIZE | WM_NCPAINT => return LRESULT(0),
        // winit tracks focus here. Forward the event with the Win32
        // no-repaint sentinel so activation still reaches text inputs.
        WM_NCACTIVATE => return DefSubclassProc(window, message, wp, LPARAM(-1)),
        WM_PRINT => {
            return DefSubclassProc(window, message, wp, LPARAM(lp.0 & !(PRF_NONCLIENT as isize)));
        }
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(window, Some(frameless_proc), id);
        }
        _ => {}
    }
    DefSubclassProc(window, message, wp, lp)
}

pub fn round_window(window:isize){
    use windows::Win32::{Graphics::{Dwm::*,Gdi::*},UI::HiDpi::GetDpiForWindow};
    unsafe{
        if !belongs_to_self(window){return;}
        // A restored native caption consumes part of the frameless Slint client.
        // Recalculate non-client metrics only when decoration bits reappear.
        let handle = hwnd(window);
        let style = GetWindowLongW(handle, GWL_STYLE) as u32;
        // Same callback and ID update the existing registration on repeated shows.
        let _ = SetWindowSubclass(handle, Some(frameless_proc), FRAME_SUBCLASS, 0);
        let frame = FRAME_BITS;
        if style & frame != 0 {
            SetWindowLongW(handle, GWL_STYLE, (style & !frame) as i32);
            let _ = SetWindowPos(handle, HWND::default(), 0, 0, 0, 0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        let preference=DWMWCP_ROUND;
        let _=DwmSetWindowAttribute(hwnd(window),DWMWA_WINDOW_CORNER_PREFERENCE,(&preference as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),std::mem::size_of_val(&preference) as u32);
        // Frameless software-rendered windows may have no DWM frame to round.
        // A native region guarantees the shape and is refreshed only on resize/show.
        if IsZoomed(hwnd(window)).as_bool(){SetWindowRgn(hwnd(window),HRGN::default(),true);return;}
        let mut rect=RECT::default();if GetWindowRect(hwnd(window),&mut rect).is_err(){return;}
        let (width,height)=(rect.right-rect.left,rect.bottom-rect.top);if width<=0||height<=0{return;}
        let dpi=GetDpiForWindow(hwnd(window)).max(96);
        let diameter=(24*dpi/96) as i32;
        let region=CreateRoundRectRgn(0,0,width+1,height+1,diameter,diameter);
        if !region.is_invalid() && SetWindowRgn(hwnd(window),region,true)==0 {let _=DeleteObject(region);}
    }
}
pub fn wait_for_parent(process:u32)->Result<(),String>{
    use windows::Win32::System::Threading::{PROCESS_SYNCHRONIZE,WaitForSingleObject};
    unsafe{
        let handle=match OpenProcess(PROCESS_SYNCHRONIZE,false,process){Ok(handle)=>handle,Err(e) if e.code()==windows::core::HRESULT::from_win32(87)=>return Ok(()),Err(e)=>return Err(error(e))};
        let result=WaitForSingleObject(handle,15000);let _=CloseHandle(handle);
        if result!=WAIT_OBJECT_0{return Err("原进程尚未退出，未打开第二个配置实例".into());}
        Ok(())
    }
}
pub fn pick_folder_owned(title:&str,owner:isize)->Result<Option<PathBuf>,String>{
    use windows::Win32::System::Com::*;
    unsafe{
        if !belongs_to_self(owner) || !IsWindow(hwnd(owner)).as_bool(){return Err("目录选择器没有有效的所属窗口".into());}
        CoInitializeEx(None,COINIT_APARTMENTTHREADED).ok().map_err(error)?;
        let result=(||{
            let dialog:IFileOpenDialog=CoCreateInstance(&FileOpenDialog,None,CLSCTX_INPROC_SERVER).map_err(error)?;
            let options=dialog.GetOptions().map_err(error)?;
            dialog.SetOptions(options|FOS_PICKFOLDERS|FOS_FORCEFILESYSTEM|FOS_PATHMUSTEXIST|FOS_NOCHANGEDIR|FOS_DONTADDTORECENT).map_err(error)?;
            let title=wide(title);dialog.SetTitle(PCWSTR(title.as_ptr())).map_err(error)?;
            if let Err(e)=dialog.Show(hwnd(owner)){if e.code()==windows::core::HRESULT::from_win32(1223){return Ok(None);}return Err(error(e));}
            let item=dialog.GetResult().map_err(error)?;
            let name=item.GetDisplayName(SIGDN_FILESYSPATH).map_err(error)?;
            let value=name.to_string().map_err(error);CoTaskMemFree(Some(name.0.cast()));
            value.map(|value|Some(PathBuf::from(value)))
        })();
        CoUninitialize();result
    }
}
unsafe fn belongs_to_self(window: isize) -> bool {
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd(window), Some(&mut pid));
    window != 0 && pid == GetCurrentProcessId()
}
unsafe fn alive_external(window: isize) -> bool {
    window != 0
        && IsWindow(hwnd(window)).as_bool()
        && IsWindowVisible(hwnd(window)).as_bool()
        && !belongs_to_self(window)
}
unsafe fn modifiers_down() -> bool {
    [
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LMENU,
        VK_RMENU,
        VK_LWIN,
        VK_RWIN,
    ]
    .iter()
    .any(|key| GetAsyncKeyState(key.0 as i32) < 0)
}

#[derive(Clone, Copy)]
struct Target {
    window: isize,
    pid: u32,
    thread: u32,
    focus: isize,
}
impl Target {
    unsafe fn snapshot(window: isize) -> Option<Self> {
        if !alive_external(window) {
            return None;
        }
        let mut pid = 0;
        let thread = GetWindowThreadProcessId(hwnd(window), Some(&mut pid));
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(thread, &mut info).ok()?;
        Some(Self {
            window,
            pid,
            thread,
            focus: info.hwndFocus.0 as isize,
        })
    }
    unsafe fn alive(self) -> bool {
        if !alive_external(self.window) {
            return false;
        }
        let mut pid = 0;
        let thread = GetWindowThreadProcessId(hwnd(self.window), Some(&mut pid));
        thread == self.thread
            && pid == self.pid
            && (self.focus == 0 || IsWindow(hwnd(self.focus)).as_bool())
    }
    unsafe fn same_focus(self) -> bool {
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(self.thread, &mut info).is_ok() && info.hwndFocus.0 as isize == self.focus
    }
}

struct ClipboardLock;
impl ClipboardLock {
    unsafe fn open(window: HWND) -> Result<Self, String> {
        for attempt in 0..4 {
            if OpenClipboard(window).is_ok() {
                return Ok(Self);
            }
            if attempt != 3 {
                thread::sleep(Duration::from_millis(20));
            }
        }
        Err("Clipboard is busy; this change was skipped".into())
    }
}
impl Drop for ClipboardLock {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

unsafe fn formats() -> Result<Vec<(u32, String)>, String> {
    let mut previous = 0;
    let mut formats = Vec::new();
    loop {
        SetLastError(ERROR_SUCCESS);
        let format = EnumClipboardFormats(previous);
        if format == 0 {
            if GetLastError() != ERROR_SUCCESS {
                return Err("Clipboard format enumeration was incomplete; capture skipped".into());
            }
            return Ok(formats);
        }
        if formats.len() >= 512 {
            return Err("Clipboard format enumeration limit exceeded; capture skipped".into());
        }
        let name = if format >= 0xc000 {
            let mut buffer = [0u16; 1024];
            let size = GetClipboardFormatNameW(format, &mut buffer);
            if size <= 0 || size as usize >= buffer.len() - 1 {
                return Err("Cannot identify every clipboard format; capture skipped".into());
            }
            String::from_utf16(&buffer[..size as usize]).map_err(error)?
        } else {
            String::new()
        };
        formats.push((format, name));
        previous = format;
    }
}

unsafe fn bytes(format: u32, limit: usize) -> Result<Vec<u8>, String> {
    let handle = GetClipboardData(format).map_err(error)?;
    let memory = HGLOBAL(handle.0);
    let size = GlobalSize(memory);
    if size == 0 || size > limit {
        return Err("Clipboard data exceeds the capture limit or is empty".into());
    }
    let pointer = GlobalLock(memory);
    if pointer.is_null() {
        return Err("Cannot lock clipboard data".into());
    }
    let result = std::slice::from_raw_parts(pointer as *const u8, size).to_vec();
    let _ = GlobalUnlock(memory);
    Ok(result)
}

unsafe fn capture(window: HWND, sequence: u32) -> Result<Option<Capture>, String> {
    let lock = ClipboardLock::open(window)?;
    if GetClipboardSequenceNumber() != sequence {
        return Ok(None);
    }
    let formats = formats()?;
    if formats.iter().any(|(_, name)| excluded_format(name)) {
        return Ok(None);
    }
    for (format, name) in &formats {
        if (name.eq_ignore_ascii_case("CanIncludeInClipboardHistory")
            || name.eq_ignore_ascii_case("CanUploadToCloudClipboard"))
            && exclusion_flag(&bytes(*format, 4)?)?
        {
            return Ok(None);
        }
    }
    let owner = GetClipboardOwner().unwrap_or_default();
    let (source_app, source_title) = source_metadata(owner);
    let content = if formats.iter().any(|(id, _)| *id == 15) {
        let Some(path) = clipboard_png_drop()? else {
            return Ok(None);
        };
        drop(lock);
        let png = read_local_png_file(&path)?;
        ClipboardContent::Image { png }
    } else if formats.iter().any(|(id, _)| *id == 13) {
        let raw = bytes(13, TEXT_LIMIT * 2 + 2)?;
        if raw.len() % 2 != 0 {
            return Err("Invalid Unicode clipboard data".into());
        }
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .take_while(|c| *c != 0)
            .collect();
        let text = String::from_utf16(&units).map_err(error)?;
        if text.len() > TEXT_LIMIT {
            return Err("Clipboard text exceeds 1 MiB".into());
        }
        if text.is_empty() {
            return Ok(None);
        }
        let html = if let Some((format, _)) = formats.iter().find(|(_, name)| name == "HTML Format")
        {
            let raw = bytes(*format, TEXT_LIMIT + 4096)?;
            html_fragment(&raw)
        } else {
            None
        };
        drop(lock);
        ClipboardContent::Text { text, html }
    } else if let Some((format, _)) = formats.iter().find(|(_, name)| {
        name.eq_ignore_ascii_case("PNG") || name.eq_ignore_ascii_case("image/png")
    }) {
        let png = bytes(*format, PNG_LIMIT)?;
        drop(lock);
        validate_png(&png)?;
        ClipboardContent::Image { png }
    } else if let Some((format, _)) = formats
        .iter()
        .find(|(id, _)| *id == 17)
        .or_else(|| formats.iter().find(|(id, _)| *id == 8))
    {
        let dib = bytes(*format, PIXEL_LIMIT as usize * 4 + 4096)?;
        drop(lock);
        let image = decode_dib(&dib)?;
        let png = encode_png(image)?;
        ClipboardContent::Image { png }
    } else {
        return Ok(None);
    };
    if GetClipboardSequenceNumber() != sequence {
        return Ok(None);
    }
    Ok(Some(Capture {
        content,
        source_app,
        source_title,
    }))
}

unsafe fn source_metadata(window: HWND) -> (Option<String>, Option<String>) {
    let mut title = [0u16; 512];
    let size = GetWindowTextW(window, &mut title);
    let title = if size > 0 {
        Some(String::from_utf16_lossy(&title[..size as usize]))
    } else {
        None
    };
    let mut pid = 0;
    GetWindowThreadProcessId(window, Some(&mut pid));
    let app = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
        .ok()
        .and_then(|process| {
            let mut path = [0u16; 2048];
            let mut length = path.len() as u32;
            let result = QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut length,
            );
            let _ = CloseHandle(process);
            result
                .ok()
                .map(|_| String::from_utf16_lossy(&path[..length as usize]))
                .and_then(|p| {
                    PathBuf::from(p)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
        });
    (app, title)
}

fn local_png_candidate(value: &str) -> Result<PathBuf, String> {
    let normal = value.replace('/', "\\");
    let normal = normal.strip_prefix("\\\\?\\").unwrap_or(&normal);
    let bytes = normal.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || bytes[2] != b'\\'
        || normal[2..].contains(':')
        || normal.contains('\0')
    {
        return Err("Clipboard image must use an absolute local drive path".into());
    }
    let path = PathBuf::from(normal);
    if path.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )
    }) {
        return Err("Clipboard image path cannot contain traversal components".into());
    }
    if !path
        .extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| x.eq_ignore_ascii_case("png"))
    {
        return Err("Only PNG clipboard files are supported".into());
    }
    let lower = normal.to_lowercase();
    let relative = &lower[3..];
    let first = relative.split('\\').next().unwrap_or("");
    let under = |parent: &str| {
        lower == parent
            || lower
                .strip_prefix(parent)
                .is_some_and(|tail| tail.starts_with('\\'))
    };
    if first.starts_with('$')
        || [
            "windows",
            "winnt",
            "program files",
            "program files (x86)",
            "programdata",
        ]
        .contains(&first)
        || relative.starts_with("users\\all users\\")
    {
        return Err("Clipboard image cannot be read from a system directory".into());
    }
    for variable in [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ] {
        if let Some(root) = std::env::var_os(variable) {
            let root = root
                .to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_lowercase();
            if under(&root) {
                return Err("Clipboard image cannot be read from a system directory".into());
            }
        }
    }
    Ok(path)
}

/// Validate the bounded DROPFILES payload before passing its handle to the shell API.
/// Multiple files and ANSI lists are skipped; no pathname is dereferenced here.
fn single_drop_path(raw: &[u8]) -> Result<Option<String>, String> {
    if raw.len() < 24 {
        return Err("Truncated clipboard file list".into());
    }
    let offset = u32::from_le_bytes(raw[0..4].try_into().unwrap()) as usize;
    let wide = u32::from_le_bytes(raw[16..20].try_into().unwrap());
    if wide != 1 {
        return Ok(None);
    }
    if offset < 20 || offset >= raw.len() || offset % 2 != 0 || (raw.len() - offset) % 2 != 0 {
        return Err("Invalid clipboard file-list layout".into());
    }
    let units: Vec<u16> = raw[offset..]
        .chunks_exact(2)
        .map(|x| u16::from_le_bytes([x[0], x[1]]))
        .collect();
    let Some(end) = units.iter().position(|x| *x == 0) else {
        return Err("Unterminated clipboard file list".into());
    };
    if end == 0 {
        return Ok(None);
    }
    if units.len() < end + 2 || *units.last().unwrap() != 0 {
        return Err("Unterminated clipboard file list".into());
    }
    if units[end..].iter().any(|x| *x != 0) {
        return Ok(None);
    }
    Ok(Some(String::from_utf16(&units[..end]).map_err(error)?))
}

unsafe fn clipboard_png_drop() -> Result<Option<PathBuf>, String> {
    let raw = bytes(15, 64 * 1024)?;
    let Some(expected) = single_drop_path(&raw)? else {
        return Ok(None);
    };
    if !expected.to_ascii_lowercase().ends_with(".png") {
        return Ok(None);
    }
    let handle = GetClipboardData(15).map_err(error)?;
    let drop = HDROP(handle.0);
    if DragQueryFileW(drop, u32::MAX, None) != 1 {
        return Ok(None);
    }
    let length = DragQueryFileW(drop, 0, None) as usize;
    if length == 0 || length > 32767 {
        return Err("Clipboard PNG path exceeds the path limit".into());
    }
    let mut path = vec![0u16; length + 1];
    if DragQueryFileW(drop, 0, Some(&mut path)) as usize != length {
        return Err("Cannot read complete clipboard PNG path".into());
    }
    let actual = String::from_utf16(&path[..length]).map_err(error)?;
    if actual != expected {
        return Err("Clipboard file list changed while reading".into());
    }
    local_png_candidate(&actual).map(Some)
}

fn read_local_png_file(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let candidate = local_png_candidate(path.to_str().ok_or("Clipboard PNG path is not Unicode")?)?;
    let drive = wide(&candidate.to_string_lossy()[..3]);
    if !matches!(
        unsafe { GetDriveTypeW(PCWSTR(drive.as_ptr())) },
        2 | 3 | 5 | 6
    ) {
        return Err("Clipboard PNG must be on a local drive".into());
    }
    // Reject junctions, symlinks and cloud placeholders before opening their target.
    for ancestor in candidate.ancestors() {
        let metadata = std::fs::symlink_metadata(ancestor).map_err(error)?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err("Clipboard PNG paths cannot traverse reparse points".into());
        }
    }
    let canonical = candidate.canonicalize().map_err(error)?;
    let canonical = local_png_candidate(
        canonical
            .to_str()
            .ok_or("Canonical PNG path is not Unicode")?,
    )?;
    // Deny concurrent writers/deletion while reading and do not follow a replaced leaf symlink.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(&canonical)
        .map_err(error)?;
    let metadata = file.metadata().map_err(error)?;
    if !metadata.is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
        || metadata.len() > PNG_LIMIT as u64
    {
        return Err("Clipboard PNG is not a regular bounded file".into());
    }
    let mut final_path = vec![0u16; 32768];
    let size = unsafe {
        GetFinalPathNameByHandleW(
            HANDLE(file.as_raw_handle()),
            &mut final_path,
            FILE_NAME_NORMALIZED,
        )
    } as usize;
    if size == 0 || size >= final_path.len() {
        return Err("Cannot validate opened clipboard PNG path".into());
    }
    let final_path = String::from_utf16(&final_path[..size]).map_err(error)?;
    let final_path = local_png_candidate(&final_path)?;
    if !final_path
        .to_string_lossy()
        .eq_ignore_ascii_case(&canonical.to_string_lossy())
    {
        return Err("Clipboard PNG path changed during validation".into());
    }
    let mut png = Vec::with_capacity(metadata.len() as usize);
    file.take(PNG_LIMIT as u64 + 1)
        .read_to_end(&mut png)
        .map_err(error)?;
    if png.len() > PNG_LIMIT {
        return Err("Clipboard PNG exceeds 16 MiB".into());
    }
    validate_png(&png)?;
    Ok(png)
}

fn validate_png(png: &[u8]) -> Result<image::RgbaImage, String> {
    use image::ImageDecoder;
    if png.len() > PNG_LIMIT {
        return Err("PNG exceeds 16 MiB".into());
    }
    let reader = image::ImageReader::with_format(Cursor::new(png), image::ImageFormat::Png);
    let (w, h) = reader.into_dimensions().map_err(error)?;
    if !image_dimensions_ok(w, h) {
        return Err("Image exceeds 16,777,216 decoded pixels".into());
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(PIXEL_LIMIT * 4);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(error)?;
    if decoder.total_bytes() > PIXEL_LIMIT * 4 {
        return Err("Decoded PNG exceeds 64 MiB".into());
    }
    image::DynamicImage::from_decoder(decoder)
        .map(|image| image.into_rgba8())
        .map_err(error)
}

fn encode_png(image: image::RgbaImage) -> Result<Vec<u8>, String> {
    let mut output = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut output, image::ImageFormat::Png)
        .map_err(error)?;
    let png = output.into_inner();
    if png.len() > PNG_LIMIT {
        return Err("Encoded PNG exceeds 16 MiB".into());
    }
    Ok(png)
}

fn decode_dib(dib: &[u8]) -> Result<image::RgbaImage, String> {
    let u32at = |offset| {
        dib.get(offset..offset + 4)
            .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
            .ok_or("Truncated DIB")
    };
    let u16at = |offset| {
        dib.get(offset..offset + 2)
            .map(|s| u16::from_le_bytes(s.try_into().unwrap()))
            .ok_or("Truncated DIB")
    };
    let header = u32at(0)? as usize;
    let width = u32at(4)? as i32;
    let signed_height = u32at(8)? as i32;
    let height = signed_height.unsigned_abs();
    let bits = u16at(14)?;
    let compression = u32at(16)?;
    if header < 40
        || header > dib.len()
        || width <= 0
        || !image_dimensions_ok(width as u32, height)
        || u16at(12)? != 1
        || ![24, 32].contains(&bits)
        || ![0, 3].contains(&compression)
    {
        return Err("Unsupported or oversized clipboard bitmap".into());
    }
    let mut offset = header;
    if compression == 3 {
        if bits != 32 {
            return Err("Unsupported bitmap bit masks".into());
        }
        let masks = if header >= 52 {
            40
        } else {
            offset += 12;
            40
        };
        if u32at(masks)? != 0x00ff0000
            || u32at(masks + 4)? != 0x0000ff00
            || u32at(masks + 8)? != 0x000000ff
        {
            return Err("Unsupported bitmap color masks".into());
        }
    }
    let colors = u32at(32)? as usize;
    offset = offset
        .checked_add(colors.checked_mul(4).ok_or("Bitmap palette overflow")?)
        .ok_or("Bitmap offset overflow")?;
    let stride = (width as usize * bits as usize).div_ceil(32) * 4;
    let required = offset
        .checked_add(
            stride
                .checked_mul(height as usize)
                .ok_or("Bitmap size overflow")?,
        )
        .ok_or("Bitmap size overflow")?;
    if required > dib.len() {
        return Err("Truncated bitmap pixels".into());
    }
    let mut image = image::RgbaImage::new(width as u32, height);
    for y in 0..height {
        let source_y = if signed_height > 0 { height - 1 - y } else { y };
        for x in 0..width as u32 {
            let pixel = offset + source_y as usize * stride + x as usize * (bits as usize / 8);
            let alpha = if header >= 56 && compression == 3 && u32at(52)? == 0xff000000 {
                dib[pixel + 3]
            } else {
                255
            };
            image.put_pixel(
                x,
                y,
                image::Rgba([dib[pixel + 2], dib[pixel + 1], dib[pixel], alpha]),
            );
        }
    }
    Ok(image)
}

fn dib_v5(image: &image::RgbaImage) -> Vec<u8> {
    let mut data = vec![0u8; 124];
    for (offset, value) in [
        (0, 124),
        (4, image.width()),
        (8, (image.height() as i32).wrapping_neg() as u32),
        (16, 3),
        (20, image.width() * image.height() * 4),
        (40, 0x00ff0000),
        (44, 0x0000ff00),
        (48, 0x000000ff),
        (52, 0xff000000),
        (56, 0x73524742),
        (108, 4),
    ] {
        data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    data[12..14].copy_from_slice(&1u16.to_le_bytes());
    data[14..16].copy_from_slice(&32u16.to_le_bytes());
    for pixel in image.pixels() {
        data.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    data
}

unsafe fn set_bytes(format: u32, data: &[u8]) -> Result<(), String> {
    let memory = GlobalAlloc(GMEM_MOVEABLE, data.len()).map_err(error)?;
    let pointer = GlobalLock(memory);
    if pointer.is_null() {
        let _ = GlobalFree(memory);
        return Err("Cannot allocate clipboard memory".into());
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), pointer as *mut u8, data.len());
    let _ = GlobalUnlock(memory);
    if let Err(e) = SetClipboardData(format, HANDLE(memory.0)) {
        let _ = GlobalFree(memory);
        return Err(error(e));
    }
    Ok(())
}

unsafe fn write_clipboard(
    window: HWND,
    content: &ClipboardContent,
    own_sequence: &AtomicU32,
) -> Result<(), String> {
    // Prepare all data before EmptyClipboard so validation failures preserve the clipboard.
    let mut payloads = Vec::new();
    match content {
        ClipboardContent::Text { text, html } => {
            if text.len() > TEXT_LIMIT || text.contains('\0') {
                return Err("Text exceeds 1 MiB or contains NUL".into());
            }
            payloads.push((
                13,
                text.encode_utf16()
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<u8>>(),
            ));
            if let Some(html) = html {
                if html.len() > TEXT_LIMIT {
                    return Err("HTML exceeds 1 MiB".into());
                }
                let format = RegisterClipboardFormatW(w!("HTML Format"));
                if format == 0 {
                    return Err("Cannot register HTML clipboard format".into());
                }
                payloads.push((format, cf_html(html)));
            }
        }
        ClipboardContent::Image { png } => {
            let image = validate_png(png)?;
            let format = RegisterClipboardFormatW(w!("PNG"));
            if format == 0 {
                return Err("Cannot register PNG clipboard format".into());
            }
            payloads.push((format, png.clone()));
            payloads.push((17, dib_v5(&image)));
        }
    }
    let _lock = ClipboardLock::open(window)?;
    EmptyClipboard().map_err(error)?;
    let result = payloads
        .iter()
        .try_for_each(|(format, data)| set_bytes(*format, data));
    // Sequence is sampled while locked; another process cannot change it before this record.
    own_sequence.store(GetClipboardSequenceNumber(), Ordering::SeqCst);
    result
}

pub fn pick_file(save: bool, title: &str, extension: &str) -> Result<Option<PathBuf>, String> {
    pick_file_owned(save, title, extension, 0)
}

pub fn pick_file_owned(
    save: bool,
    title: &str,
    extension: &str,
    owner: isize,
) -> Result<Option<PathBuf>, String> {
    if owner != 0 && unsafe { !IsWindow(hwnd(owner)).as_bool() || !belongs_to_self(owner) } {
        return Err("File picker owner must be a live Beetroot window".into());
    }
    if extension.is_empty() || !extension.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("Invalid file extension".into());
    }
    let title = wide(title);
    let extension = wide(extension);
    let ext = String::from_utf16_lossy(&extension[..extension.len() - 1]);
    let filter: Vec<u16> = format!("Beetroot files (*.{ext})\0*.{ext}\0All files (*.*)\0*.*\0\0")
        .encode_utf16()
        .collect();
    let mut path = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd(owner),
        lpstrTitle: PCWSTR(title.as_ptr()),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(path.as_mut_ptr()),
        nMaxFile: path.len() as u32,
        lpstrDefExt: PCWSTR(extension.as_ptr()),
        Flags: OFN_EXPLORER
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | if save {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            },
        ..Default::default()
    };
    unsafe {
        let selected = if save {
            GetSaveFileNameW(&mut dialog)
        } else {
            GetOpenFileNameW(&mut dialog)
        };
        if !selected.as_bool() {
            let code = CommDlgExtendedError();
            if code != COMMON_DLG_ERRORS(0) {
                return Err(format!("File picker failed: {code:?}"));
            }
            return Ok(None);
        }
    }
    let end = path
        .iter()
        .position(|c| *c == 0)
        .ok_or("Invalid selected path")?;
    Ok(Some(PathBuf::from(
        String::from_utf16(&path[..end]).map_err(error)?,
    )))
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let executable = if enabled {
        Some(std::env::current_exe().map_err(error)?)
    } else {
        None
    };
    unsafe {
        let mut key = HKEY::default();
        let status = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            KEY_SET_VALUE,
            &mut key,
        );
        status.ok().map_err(error)?;
        let result = if enabled {
            let executable = executable
                .as_ref()
                .ok_or("Missing executable for autostart")?;
            let value = wide(&format!(
                "\"{}\" --background",
                executable.to_string_lossy()
            ));
            let bytes = std::slice::from_raw_parts(value.as_ptr() as *const u8, value.len() * 2);
            RegSetValueExW(key, w!("BeetrootNative"), 0, REG_SZ, Some(bytes))
                .ok()
                .map_err(error)
        } else {
            let status = RegDeleteValueW(key, w!("BeetrootNative"));
            if status == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                status.ok().map_err(error)
            }
        };
        let _ = RegCloseKey(key);
        result
    }
}

#[cfg(test)]
mod bitmap_tests {
    use super::*;
    #[test]
    fn explorer_png_path_policy_rejects_network_system_device_and_traversal() {
        for bad in [
            r"\\server\share\x.png",
            r"\\?\UNC\server\share\x.png",
            r"\\.\C:\x.png",
            r"C:\Windows\x.png",
            r"D:\Program Files\x.png",
            r"C:\ProgramData\x.png",
            r"C:\Users\All Users\x.png",
            r"C:\$Recycle.Bin\x.png",
            r"C:\Users\a\..\x.png",
            r"C:\Users\a\x.png:stream",
            r"C:relative.png",
            r"C:\Users\a\x.jpg",
        ] {
            assert!(local_png_candidate(bad).is_err(), "{bad}");
        }
        assert!(local_png_candidate(r"C:\Users\a\Screenshot.PNG").is_ok());
        assert!(local_png_candidate(r"\\?\C:\Users\a\Screenshot.png").is_ok());
        assert!(local_png_candidate(r"C:\WindowsPictures\x.png").is_ok());
    }
    #[test]
    fn dropfiles_policy_requires_one_complete_unicode_path() {
        let payload = |paths: &[&str]| {
            let mut raw = vec![0u8; 20];
            raw[..4].copy_from_slice(&20u32.to_le_bytes());
            raw[16..20].copy_from_slice(&1u32.to_le_bytes());
            for path in paths {
                for unit in path.encode_utf16().chain(Some(0)) {
                    raw.extend_from_slice(&unit.to_le_bytes());
                }
            }
            raw.extend_from_slice(&[0, 0]);
            raw
        };
        assert_eq!(
            single_drop_path(&payload(&[r"C:\Users\a\🥕.png"]))
                .unwrap()
                .unwrap(),
            r"C:\Users\a\🥕.png"
        );
        assert!(single_drop_path(&payload(&[r"C:\a.png", r"C:\b.png"]))
            .unwrap()
            .is_none());
        assert!(single_drop_path(&[0; 10]).is_err());
        let mut raw = payload(&[r"C:\a.png"]);
        raw.truncate(raw.len() - 2);
        assert!(single_drop_path(&raw).is_err());
    }
    #[test]
    fn bounded_explorer_png_read_preserves_source_and_rejects_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.PNG");
        let png = encode_png(image::RgbaImage::from_pixel(
            3,
            2,
            image::Rgba([1, 2, 3, 255]),
        ))
        .unwrap();
        std::fs::write(&path, &png).unwrap();
        assert_eq!(read_local_png_file(&path).unwrap(), png);
        assert_eq!(std::fs::read(&path).unwrap(), png);
        std::fs::write(&path, b"not png").unwrap();
        assert!(read_local_png_file(&path).is_err());
        let file = File::create(&path).unwrap();
        file.set_len(PNG_LIMIT as u64 + 1).unwrap();
        drop(file);
        assert!(read_local_png_file(&path).is_err());
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            PNG_LIMIT as u64 + 1
        );
    }
    #[test]
    fn picker_rejects_invalid_owner_before_opening_any_dialog() {
        assert!(pick_file_owned(false, "test", "json", -1).is_err());
        assert!(pick_file_owned(true, "test", "../json", 0).is_err());
        let _: fn(bool, &str, &str, isize) -> Result<Option<PathBuf>, String> = pick_file_owned;
    }
    #[test]
    fn tray_resume_stays_paused_until_main_acknowledges() {
        let paused = AtomicBool::new(true);
        let generation = AtomicU32::new(4);
        request_pause(&paused, &generation, false);
        assert!(paused.load(Ordering::SeqCst));
        assert_eq!(generation.load(Ordering::SeqCst), 4);
        apply_pause(&paused, &generation, false);
        assert!(!paused.load(Ordering::SeqCst));
        assert_eq!(generation.load(Ordering::SeqCst), 5);
        request_pause(&paused, &generation, true);
        assert!(paused.load(Ordering::SeqCst));
        assert_eq!(generation.load(Ordering::SeqCst), 6);
    }
    #[test]
    fn cancelled_queued_operations_cannot_start_later() {
        let (reply, _) = mpsc::sync_channel(1);
        let state = Arc::new(AtomicU32::new(0));
        let operation = Operation {
            reply,
            state: state.clone(),
        };
        assert!(state
            .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok());
        assert!(!operation.begin());
    }
    #[test]
    fn started_operations_keep_authoritative_acknowledgement() {
        let (reply, rx) = mpsc::sync_channel(1);
        let state = Arc::new(AtomicU32::new(0));
        let operation = Operation {
            reply,
            state: state.clone(),
        };
        assert!(operation.begin());
        assert!(state
            .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst)
            .is_err());
        operation.complete(Ok(()));
        assert!(rx.recv().unwrap().is_ok());
    }
    #[test]
    fn transparent_bitmap_round_trip_preserves_pixels() {
        let image =
            image::RgbaImage::from_raw(2, 1, vec![255, 12, 13, 0, 11, 255, 15, 128]).unwrap();
        let bytes = dib_v5(&image);
        assert_eq!(decode_dib(&bytes).unwrap(), image);
    }
    #[test]
    fn malicious_bitmap_headers_are_bounded_before_allocation() {
        let mut dib = vec![0u8; 40];
        dib[..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_dib(&dib).is_err());
        assert!(decode_dib(&[]).is_err());
    }
    #[test]
    fn encoded_png_round_trip_is_validated() {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]));
        let png = encode_png(image.clone()).unwrap();
        assert_eq!(validate_png(&png).unwrap(), image);
        assert!(validate_png(b"not png").is_err());
    }
}

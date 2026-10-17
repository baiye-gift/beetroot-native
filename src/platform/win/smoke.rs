//! Explicit runtime acceptance only: never called by unit tests or ordinary startup.
use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Stdio},
};
use windows::{
    
    Win32::System::{Com::*, Ole::*},
};

struct SavedFormat { format: u32, medium: STGMEDIUM, digest: Option<Vec<u8>> }
struct ClipboardSnapshot { formats: Vec<SavedFormat>, restored: bool, owner: HWND }
impl ClipboardSnapshot {
    unsafe fn preserve() -> Result<Self,String> {
        let owner=CreateWindowExW(WINDOW_EX_STYLE::default(),w!("STATIC"),w!("Beetroot snapshot owner"),WINDOW_STYLE::default(),0,0,0,0,None,None,None,None).map_err(error)?;
        let mut snapshot=Self{formats:Vec::new(),restored:false,owner};
        let result=(|| {
            let _lock=ClipboardLock::open(owner)?;
            let mut allocated=0usize;
            for (format,name) in formats()? {
                // OLE bridge bookkeeping is recreated by OLE; it is not payload.
                if ["DataObject","Ole Private Data","Ole Clipboard Persist On Flush"].contains(&name.as_str()) {continue;}
                let handle=GetClipboardData(format).map_err(error)?;
                let (medium,digest)=if [2,3,9,14].contains(&format) {
                    let copy=OleDuplicateData(handle,CLIPBOARD_FORMAT(format as u16),GMEM_MOVEABLE);
                    if copy.is_invalid(){return Err("Cannot duplicate original GDI clipboard format; no test writes".into());}
                    let mut medium=STGMEDIUM::default();
                    match format {2|9=>{medium.tymed=TYMED_GDI.0 as u32;medium.u.hBitmap=windows::Win32::Graphics::Gdi::HBITMAP(copy.0);},3=>{medium.tymed=TYMED_MFPICT.0 as u32;medium.u.hMetaFilePict=copy.0;},14=>{medium.tymed=TYMED_ENHMF.0 as u32;medium.u.hEnhMetaFile=windows::Win32::Graphics::Gdi::HENHMETAFILE(copy.0);},_=>unreachable!()}
                    (medium,None)
                } else {
                    use sha2::Digest;
                    let payload=bytes(format,128*1024*1024).map_err(|e|format!("Cannot materialize clipboard format {format} ({name}); no test writes: {e}"))?;
                    allocated=allocated.checked_add(payload.len()).ok_or("Clipboard snapshot overflow")?;
                    if allocated>256*1024*1024{return Err("Clipboard snapshot exceeds 256 MiB; no test writes".into());}
                    let memory=GlobalAlloc(GMEM_MOVEABLE,payload.len()).map_err(error)?;
                    let pointer=GlobalLock(memory);
                    if pointer.is_null(){let _=GlobalFree(memory);return Err("Cannot allocate clipboard snapshot".into());}
                    std::ptr::copy_nonoverlapping(payload.as_ptr(),pointer as *mut u8,payload.len());
                    let _=GlobalUnlock(memory);
                    let mut medium=STGMEDIUM::default();medium.tymed=TYMED_HGLOBAL.0 as u32;medium.u.hGlobal=memory;
                    (medium,Some(sha2::Sha256::digest(&payload).to_vec()))
                };
                snapshot.formats.push(SavedFormat{format,medium,digest});
            }
            Ok::<_,String>(())
        })();
        if let Err(e)=result {snapshot.restored=true;return Err(e);}
        Ok(snapshot)
    }
    unsafe fn restore(&mut self)->Result<(),String> {
        use sha2::Digest;
        if self.restored{return Ok(());}
        let _lock=ClipboardLock::open(self.owner)?;
        EmptyClipboard().map_err(error)?;
        for saved in &mut self.formats {
            let raw=match saved.medium.tymed {v if v==TYMED_HGLOBAL.0 as u32=>saved.medium.u.hGlobal.0,v if v==TYMED_GDI.0 as u32=>saved.medium.u.hBitmap.0,v if v==TYMED_MFPICT.0 as u32=>saved.medium.u.hMetaFilePict,v if v==TYMED_ENHMF.0 as u32=>saved.medium.u.hEnhMetaFile.0,_=>return Err("Invalid saved clipboard medium".into())};
            SetClipboardData(saved.format,HANDLE(raw)).map_err(error)?;
            saved.medium.tymed=TYMED_NULL.0 as u32; // Windows now owns this duplicated handle.
            if let Some(expected)=&saved.digest {
                let actual=bytes(saved.format,128*1024*1024)?;
                if sha2::Sha256::digest(&actual).as_slice()!=expected.as_slice(){return Err("Restored clipboard bytes failed SHA256 verification".into());}
            }
        }
        self.restored=true;Ok(())
    }
}
impl Drop for ClipboardSnapshot {
    fn drop(&mut self){unsafe{
        if !self.restored {if let Err(e)=self.restore(){eprintln!("Clipboard restoration failed: {e}");}}
        for saved in &mut self.formats {if saved.medium.tymed!=TYMED_NULL.0 as u32 {ReleaseStgMedium(&mut saved.medium);}}
        let _=DestroyWindow(self.owner);
    }}
}
struct OwnedTarget {
    child: Child,
    window: isize,
}

struct OwnedPng(PathBuf);
impl OwnedPng {
    fn create(png: &[u8]) -> Result<Self, String> {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(error)?
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "beetroot-native-runtime-{}-{unique}.png",
            std::process::id()
        ));
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .map_err(error)?;
        let owned = Self(path);
        file.write_all(png).map_err(error)?;
        drop(file);
        Ok(owned)
    }
}
impl Drop for OwnedPng {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
impl Drop for OwnedTarget {
    fn drop(&mut self) {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd(self.window), Some(&mut pid));
            if self.window != 0 && IsWindow(hwnd(self.window)).as_bool() && pid == self.child.id() {
                let _ = PostMessageW(hwnd(self.window), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        let started = Instant::now();
        loop {
            if self.child.try_wait().ok().flatten().is_some() {
                break;
            }
            if started.elapsed() > Duration::from_secs(2) {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn expect_capture(rx: &mpsc::Receiver<Event>) -> Result<Capture, String> {
    let started = Instant::now();
    loop {
        let remaining = Duration::from_secs(3)
            .checked_sub(started.elapsed())
            .ok_or("Capture event timed out")?;
        match rx.recv_timeout(remaining).map_err(error)? {
            Event::Clipboard(capture) => return Ok(capture),
            Event::Warning(warning) => return Err(warning),
            _ => {}
        }
    }
}
fn expect_quiet(rx: &mpsc::Receiver<Event>) -> Result<(), String> {
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(250) {
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(Event::Clipboard(c)) => return Err(match c.content {
                ClipboardContent::Text{text,..} if text=="Beetroot runtime 汉字 🥕"=>"Duplicate earlier external capture".into(),
                ClipboardContent::Text{text,..} if text=="Beetroot own-write suppression"=>"Own write was recaptured".into(),
                _=>"Unexpected clipboard capture (payload omitted)".into(),
            }),
            Ok(Event::Warning(warning)) => return Err(warning),
            _ => {}
        }
    }
    Ok(())
}

/// Runs only under explicit CLI acceptance. Owns a separate process and edit window,
/// preserves all original OLE clipboard formats, and closes/restores on error too.
pub fn run_runtime_smoke() -> Result<Vec<String>, String> {
    unsafe {
        let mut snapshot = ClipboardSnapshot::preserve()?;
        // Clipboard ownership sends synchronous messages to this window. Keep its
        // STA thread pumping while the test worker waits on the native host.
        let source = CreateWindowExW(WINDOW_EX_STYLE::default(), w!("STATIC"), w!("Beetroot owned clipboard test"), WINDOW_STYLE::default(),0,0,0,0,None,None,None,None).map_err(error)?;
        let source_value=source.0 as isize;
        let worker=thread::spawn(move || run_owned_smoke_body(hwnd(source_value)));
        while !worker.is_finished() {
            let mut message=MSG::default();
            while PeekMessageW(&mut message,None,0,0,PM_REMOVE).as_bool() {let _=TranslateMessage(&message);DispatchMessageW(&message);}
            thread::sleep(Duration::from_millis(5));
        }
        let result=worker.join().map_err(|_|"Runtime test worker panicked".to_string()).and_then(|r|r);
        let restored=snapshot.restore();
        let _=DestroyWindow(source);
        let mut checks=result?;
        restored?;
        eprintln!("PASS all original clipboard data formats restored; HGLOBAL payload SHA256 verified");checks.push("all original clipboard data formats restored; HGLOBAL payload SHA256 verified".into());
        Ok(checks)
    }
}
unsafe fn run_owned_smoke_body(source: HWND) -> Result<Vec<String>,String> {
        let executable = std::env::current_exe().map_err(error)?;
        let child = std::process::Command::new(executable)
            .arg("--target")
            .stdout(Stdio::piped())
            .spawn()
            .map_err(error)?;
        let mut target = OwnedTarget { child, window: 0 };
        let stdout = target.child.stdout.take().ok_or("Missing helper stdout")?;
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let result = reader.read_line(&mut line).map(|_| line).map_err(error);
            let _ = ready_tx.send(result);
        });
        let line = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(error)??;
        let window = line
            .trim()
            .strip_prefix("READY ")
            .ok_or("Target process failed to create owned window")?
            .parse::<isize>()
            .map_err(error)?;
        target.window = window;
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd(window), Some(&mut pid));
        if pid != target.child.id() || !IsWindow(hwnd(window)).as_bool() {
            return Err("Owned target process/window identity mismatch".into());
        }
        let (tx, rx) = mpsc::channel();
        let host = NativeHost::start("Ctrl+Alt+Shift+F11", true, move |event| {
            let _ = tx.send(event);
        })?;
        let mut checks = vec!["listener, native tray and global hotkey initialized".into()];
        expect_quiet(&rx)?;
        eprintln!("PASS startup did not capture existing clipboard");checks.push("startup did not capture existing clipboard".into());
        let content = ClipboardContent::Text {
            text: "Beetroot runtime 汉字 🥕".into(),
            html: Some("<b>Beetroot runtime 汉字 🥕</b>".into()),
        };
        write_clipboard(source, &content, &AtomicU32::new(0))?;
        let captured = expect_capture(&rx)?;
        if !matches!(captured.content,ClipboardContent::Text {text,html:Some(html)} if text=="Beetroot runtime 汉字 🥕" && html=="<b>Beetroot runtime 汉字 🥕</b>")
        {
            return Err("Text/HTML capture mismatch".into());
        }
        eprintln!("PASS real Unicode text and HTML capture");checks.push("real Unicode text and HTML capture".into());
        host.write(&ClipboardContent::Text {
            text: "Beetroot own-write suppression".into(),
            html: None,
        })?;
        expect_quiet(&rx)?;
        eprintln!("PASS own clipboard sequence suppressed");checks.push("own clipboard sequence suppressed".into());
        host.set_paused(true);
        write_clipboard(
            source,
            &ClipboardContent::Text {
                text: "Beetroot paused".into(),
                html: None,
            },
            &AtomicU32::new(0),
        )?;
        expect_quiet(&rx)?;
        host.set_paused(false);
        expect_quiet(&rx)?;
        eprintln!("PASS pause and resume do not capture paused content");checks.push("pause and resume do not capture paused content".into());
        {
            let _lock = ClipboardLock::open(source)?;
            EmptyClipboard().map_err(error)?;
            let text: Vec<u8> = "Beetroot private sentinel"
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            set_bytes(13, &text)?;
            let marker =
                RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
            if marker == 0 {
                return Err("Cannot register exclusion marker".into());
            }
            set_bytes(marker, &[1, 0, 0, 0])?;
        }
        expect_quiet(&rx)?;
        eprintln!("PASS privacy exclusion marker prevents capture");checks.push("privacy exclusion marker prevents capture".into());
        let png = encode_png(image::RgbaImage::from_pixel(
            3,
            2,
            image::Rgba([210, 20, 90, 255]),
        ))?;
        write_clipboard(
            source,
            &ClipboardContent::Image { png: png.clone() },
            &AtomicU32::new(0),
        )?;
        if !matches!(expect_capture(&rx)?.content,ClipboardContent::Image {png:actual} if actual==png)
        {
            return Err("PNG capture mismatch".into());
        }
        eprintln!("PASS real PNG capture");checks.push("real PNG capture".into());
        let png_file = OwnedPng::create(&png)?;
        {
            let _lock = ClipboardLock::open(source)?;
            EmptyClipboard().map_err(error)?;
            let mut dropfiles = vec![0u8; 20];
            dropfiles[..4].copy_from_slice(&20u32.to_le_bytes());
            dropfiles[16..20].copy_from_slice(&1u32.to_le_bytes());
            for unit in png_file.0.to_string_lossy().encode_utf16().chain([0, 0]) {
                dropfiles.extend_from_slice(&unit.to_le_bytes());
            }
            set_bytes(15, &dropfiles)?;
        }
        if !matches!(expect_capture(&rx)?.content,ClipboardContent::Image {png:actual} if actual==png)
        {
            return Err("Explorer PNG file-copy capture mismatch".into());
        }
        if std::fs::read(&png_file.0).map_err(error)? != png {
            return Err("Explorer PNG source changed during read".into());
        }
        eprintln!("PASS real CF_HDROP single PNG capture preserves its source file");checks.push("real CF_HDROP single PNG capture preserves its source file".into());
        drop(png_file);
        // A second host must fail and signal Open without changing the working first host.
        if NativeHost::start("Ctrl+Alt+Shift+F12", true, |_| {}).is_ok() {
            return Err("Single-instance enforcement failed".into());
        }
        eprintln!("PASS single instance lock enforced");checks.push("single instance lock enforced".into());
        // A registered conflicting key must not discard the current working key.
        RegisterHotKey(None, 999, HOT_KEY_MODIFIERS(0x4007), 0x7b).map_err(error)?;
        let conflict = host.set_hotkey("Ctrl+Alt+Shift+F12");
        let _ = UnregisterHotKey(None, 999);
        if conflict.is_ok() {
            return Err("Hotkey conflict unexpectedly succeeded".into());
        }
        eprintln!("PASS hotkey conflict preserves old registration");checks.push("hotkey conflict preserves old registration".into());
        let _ = SetForegroundWindow(hwnd(window));
        thread::sleep(Duration::from_millis(100));
        if foreground() != window || modifiers_down() {
            return Err(
                "Owned paste target cannot be focused, or user is holding modifiers; no input sent"
                    .into(),
            );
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
            key(VK_MENU, KEYBD_EVENT_FLAGS(0)),
            key(VK_SHIFT, KEYBD_EVENT_FLAGS(0)),
            key(VK_F11, KEYBD_EVENT_FLAGS(0)),
            key(VK_F11, KEYEVENTF_KEYUP),
            key(VK_SHIFT, KEYEVENTF_KEYUP),
            key(VK_MENU, KEYEVENTF_KEYUP),
            key(VK_CONTROL, KEYEVENTF_KEYUP),
        ];
        let mut owner = 0;
        GetWindowThreadProcessId(hwnd(window), Some(&mut owner));
        if foreground() != window
            || owner != target.child.id()
            || !IsWindow(hwnd(window)).as_bool()
            || modifiers_down()
        {
            return Err("Owned target changed before hotkey test; no input sent".into());
        }
        let sent = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        if sent != 8 {
            if sent > 0 {
                let release = [
                    key(VK_F11, KEYEVENTF_KEYUP),
                    key(VK_SHIFT, KEYEVENTF_KEYUP),
                    key(VK_MENU, KEYEVENTF_KEYUP),
                    key(VK_CONTROL, KEYEVENTF_KEYUP),
                ];
                let _ = SendInput(&release, std::mem::size_of::<INPUT>() as i32);
            }
            return Err("Owned target hotkey injection failed".into());
        }
        let started = Instant::now();
        loop {
            if started.elapsed() > Duration::from_secs(3) {
                return Err("Registered hotkey did not produce toggle".into());
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Event::Toggle { target }) if target == window => break,
                Ok(Event::Warning(e)) => return Err(e),
                _ => {}
            }
        }
        eprintln!("PASS real registered global hotkey invokes saved owned target");checks.push("real registered global hotkey invokes saved owned target".into());
        host.write(&ClipboardContent::Text {
            text: "Beetroot controlled paste ✓".into(),
            html: None,
        })?;
        if !host.paste_to(window)? {
            return Err("Owned-window paste refused".into());
        }
        thread::sleep(Duration::from_millis(100));
        let edit = GetDlgItem(hwnd(window), 1).map_err(error)?;
        let mut buffer = [0u16; 256];
        let mut result = 0;
        if SendMessageTimeoutW(
            edit,
            WM_GETTEXT,
            WPARAM(buffer.len()),
            LPARAM(buffer.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG,
            1000,
            Some(&mut result),
        )
        .0 == 0
        {
            return Err("Cannot read owned edit result".into());
        }
        let actual = String::from_utf16_lossy(&buffer[..result.min(buffer.len())]);
        if actual != "Beetroot controlled paste ✓" {
            return Err(format!("Owned edit paste mismatch: {actual:?}"));
        }
        eprintln!("PASS real SendInput Ctrl+V reached only the owned edit control");checks.push("real SendInput Ctrl+V reached only the owned edit control".into());
        if host.paste_to(0)? || host.paste_to(-1)? {
            return Err("Invalid paste target was accepted".into());
        }
        eprintln!("PASS invalid paste targets remain copy-only");checks.push("invalid paste targets remain copy-only".into());
        drop(host);
        if let Some(path) = std::env::args().collect::<Vec<_>>().windows(2).find(|pair| pair[0] == "--app-exe").map(|pair| PathBuf::from(&pair[1])) {
            run_app_acceptance(&path, &mut target, source, &mut checks)?;
        }
        drop(target);
        Ok(checks)
}

struct OwnedApp { child: Child, host: isize }
impl Drop for OwnedApp {
    fn drop(&mut self) {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd(self.host), Some(&mut pid));
            if self.host != 0 && pid == self.child.id() && IsWindow(hwnd(self.host)).as_bool() {
                let _ = PostMessageW(hwnd(self.host), WM_COMMAND, WPARAM(TRAY_QUIT), LPARAM(0));
            }
        }
        let deadline = Instant::now();
        while self.child.try_wait().ok().flatten().is_none() {
            if deadline.elapsed() > Duration::from_secs(5) { let _ = self.child.kill(); let _ = self.child.wait(); break; }
            thread::sleep(Duration::from_millis(20));
        }
    }
}
unsafe fn start_owned_app(exe: &std::path::Path, profile: &std::path::Path) -> Result<OwnedApp,String> {
    let child = std::process::Command::new(exe).args(["--diagnostics","--background", "--no-import", "--profile"]).arg(profile).arg("--snapshot").arg(profile.join("runtime-window.png")).spawn().map_err(error)?;
    let mut app = OwnedApp {child,host:0};
    let start = Instant::now();
    loop {
        if let Ok(window) = FindWindowW(CLASS, PCWSTR::null()) {
            let mut pid=0; GetWindowThreadProcessId(window,Some(&mut pid));
            if pid == app.child.id() { app.host=window.0 as isize; return Ok(app); }
        }
        if app.child.try_wait().map_err(error)?.is_some() || start.elapsed()>Duration::from_secs(10) { return Err("Real app did not initialize its owned host".into()); }
        thread::sleep(Duration::from_millis(30));
    }
}
unsafe fn run_app_acceptance(exe: &std::path::Path, target: &mut OwnedTarget, source: HWND, checks: &mut Vec<String>) -> Result<(),String> {
    use crate::{settings::Settings,store::Store};
    let unique=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(error)?.as_nanos();
    let profile=std::env::temp_dir().join(format!("beetroot-native-e2e-{}-{unique}",std::process::id()));
    drop(Store::open(&profile).map_err(error)?);
    let settings=Settings {hotkey:"Ctrl+Alt+Shift+F10".into(),..Settings::default()};
    settings.save(&profile).map_err(error)?;
    let app=start_owned_app(exe,&profile)?;
    if foreground()!=target.window { let _=SetForegroundWindow(hwnd(target.window)); }
    thread::sleep(Duration::from_millis(100));
    let sentinel="Beetroot native end-to-end 汉字 ✓";
    write_clipboard(source,&ClipboardContent::Text{text:sentinel.into(),html:None},&AtomicU32::new(0))?;
    let start=Instant::now();
    loop {
        let db=Store::open(&profile).map_err(error)?;
        if db.all().map_err(error)?.iter().any(|item|item.content==sentinel) {break;}
        if start.elapsed()>Duration::from_secs(5) {return Err("Real app capture was not persisted".into());}
        thread::sleep(Duration::from_millis(30));
    }
    eprintln!("PASS real application captured Unicode text into its isolated SQLite profile");checks.push("real application captured Unicode text into its isolated SQLite profile".into());
    let edit=GetDlgItem(hwnd(target.window),1).map_err(error)?;
    let mut pid=0; GetWindowThreadProcessId(hwnd(target.window),Some(&mut pid));
    if pid!=target.child.id() || !IsWindow(hwnd(target.window)).as_bool() || foreground()!=target.window || modifiers_down() {return Err("Owned target changed before real app hotkey; no input sent".into());}
    let mut ignored=0;
    if SendMessageTimeoutW(edit,WM_SETTEXT,WPARAM(0),LPARAM(w!("").as_ptr() as isize),SMTO_ABORTIFHUNG,1000,Some(&mut ignored)).0==0 {return Err("Cannot clear owned target".into());}
    let key=|vk,flags|INPUT{r#type:INPUT_KEYBOARD,Anonymous:INPUT_0{ki:KEYBDINPUT{wVk:vk,dwFlags:flags,..Default::default()}}};
    let input=[key(VK_CONTROL,KEYBD_EVENT_FLAGS(0)),key(VK_MENU,KEYBD_EVENT_FLAGS(0)),key(VK_SHIFT,KEYBD_EVENT_FLAGS(0)),key(VK_F10,KEYBD_EVENT_FLAGS(0)),key(VK_F10,KEYEVENTF_KEYUP),key(VK_SHIFT,KEYEVENTF_KEYUP),key(VK_MENU,KEYEVENTF_KEYUP),key(VK_CONTROL,KEYEVENTF_KEYUP)];
    if foreground()!=target.window || modifiers_down() {return Err("Target changed immediately before hotkey; no input sent".into());}
    if SendInput(&input,std::mem::size_of::<INPUT>() as i32)!=input.len() as u32 {let release=[key(VK_F10,KEYEVENTF_KEYUP),key(VK_SHIFT,KEYEVENTF_KEYUP),key(VK_MENU,KEYEVENTF_KEYUP),key(VK_CONTROL,KEYEVENTF_KEYUP)];let _=SendInput(&release,std::mem::size_of::<INPUT>() as i32);return Err("Real app hotkey input failed".into());}
    let start=Instant::now();
    let app_window=loop {
        let window=GetForegroundWindow(); let mut owner=0;GetWindowThreadProcessId(window,Some(&mut owner));
        if owner==app.child.id() && IsWindowVisible(window).as_bool(){break window;}
        if start.elapsed()>Duration::from_secs(4){return Err("Real Slint window did not open from its registered hotkey".into());}
        thread::sleep(Duration::from_millis(30));
    };
    thread::sleep(Duration::from_millis(150));
    let mut owner=0;GetWindowThreadProcessId(app_window,Some(&mut owner));
    if owner!=app.child.id() || GetForegroundWindow()!=app_window || !IsWindow(app_window).as_bool() || modifiers_down(){return Err("Real app window ownership changed before Enter; no input sent".into());}
    let input=[key(VK_RETURN,KEYBD_EVENT_FLAGS(0)),key(VK_RETURN,KEYEVENTF_KEYUP)];
    if SendInput(&input,std::mem::size_of::<INPUT>() as i32)!=2 {let _=SendInput(&[key(VK_RETURN,KEYEVENTF_KEYUP)],std::mem::size_of::<INPUT>() as i32);return Err("Owned app Enter failed".into());}
    let start=Instant::now();
    loop {
        let mut buffer=[0u16;256];let mut length=0;
        if SendMessageTimeoutW(edit,WM_GETTEXT,WPARAM(buffer.len()),LPARAM(buffer.as_mut_ptr() as isize),SMTO_ABORTIFHUNG,1000,Some(&mut length)).0==0{return Err("Cannot read owned end-to-end target".into());}
        if String::from_utf16_lossy(&buffer[..length.min(buffer.len())])==sentinel{break;}
        if start.elapsed()>Duration::from_secs(5){return Err("Real app Enter did not paste into owned target".into());}
        thread::sleep(Duration::from_millis(30));
    }
    // The owned target may consume SendInput before the app UI thread resumes.
    // Observe the eventual hide rather than racing those two independent threads.
    let hidden_started=Instant::now();
    while IsWindowVisible(app_window).as_bool(){
        if hidden_started.elapsed()>Duration::from_secs(3){return Err("Real app did not hide after successful paste".into());}
        thread::sleep(Duration::from_millis(10));
    }
    eprintln!("PASS real Slint hotkey, Enter, foreground restore and paste reached only the owned edit target");checks.push("real Slint hotkey, Enter, foreground restore and paste reached only the owned edit target".into());
    for cycle in 0..2 {
        let mut owner=0;GetWindowThreadProcessId(hwnd(app.host),Some(&mut owner));
        if owner!=app.child.id(){return Err("Owned application host changed before reopen".into());}
        PostMessageW(hwnd(app.host),OPEN,WPARAM(0),LPARAM(0)).map_err(error)?;
        let started=Instant::now();
        while !IsWindowVisible(app_window).as_bool(){if started.elapsed()>Duration::from_secs(3){return Err(format!("Application did not reopen after hide cycle {cycle}"));}thread::sleep(Duration::from_millis(20));}
        PostMessageW(app_window,WM_CLOSE,WPARAM(0),LPARAM(0)).map_err(error)?;
        let started=Instant::now();
        while IsWindowVisible(app_window).as_bool(){if started.elapsed()>Duration::from_secs(3){return Err("Native close did not hide the application".into());}thread::sleep(Duration::from_millis(20));}
    }
    checks.push("native tray Open and close-to-tray repeated twice after paste".into());
    drop(app);
    let reopened=start_owned_app(exe,&profile)?;
    let rows=Store::open(&profile).map_err(error)?.all().map_err(error)?;
    if rows.iter().filter(|item|item.content==sentinel).count()!=1 {return Err("Restart persistence/deduplication mismatch".into());}
    eprintln!("PASS real application restart retained one deduplicated persisted history record");checks.push("real application restart retained one deduplicated persisted history record".into());
    drop(reopened);
    // Keep this synthetic-only profile for reproducible inspection, without deleting any user directory.
    Ok(())
}

unsafe extern "system" fn target_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_SETFOCUS => {
            if let Ok(edit) = GetDlgItem(window, 1) {
                let _ = SetFocus(edit);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(window);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

pub fn run_runtime_target() -> Result<(), String> {
    unsafe {
        let class = w!("BeetrootNative.OwnedRuntimeTarget");
        let instance = GetModuleHandleW(None).map_err(error)?;
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(target_procedure),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&window_class) == 0 {
            return Err("Cannot register owned runtime target".into());
        }
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("Beetroot native acceptance — owned target"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            100,
            100,
            640,
            240,
            None,
            None,
            instance,
            None,
        )
        .map_err(error)?;
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WINDOW_STYLE(ES_MULTILINE as u32),
            10,
            10,
            600,
            170,
            window,
            HMENU(1 as *mut _),
            instance,
            None,
        )
        .map_err(error)?;
        let _ = SetFocus(edit);
        let _ = SetForegroundWindow(window);
        println!("READY {}", window.0 as isize);
        std::io::stdout().flush().map_err(error)?;
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = UnregisterClassW(class, instance);
        Ok(())
    }
}



#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use beetroot_native::{
    commands::{Capture, ClipboardContent, ClipboardItem},
    interaction::Interaction,
    platform::{self, Event, NativeHost},
    settings::Settings,
    store::{self, Store},
    text_tools, view_model, thumbnails,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{
    cell::RefCell,
    collections::{HashSet,HashMap},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::Duration,
};
slint::include_modules!();

enum Job {
    Capture(Capture),
    Prune,
    Barrier(mpsc::SyncSender<()>),
}
enum DataOutcome { Message(String), Relocated(PathBuf) }
struct ThumbJob {id:i64,path:PathBuf,root:PathBuf,generation:u64}
struct App {
    store: Store,
    settings: Settings,
    worker_settings: Arc<Mutex<Settings>>,
    host: Option<NativeHost>,
    jobs: Option<mpsc::SyncSender<Job>>,
    worker: Option<std::thread::JoinHandle<()>>,
    data_worker: Option<std::thread::JoinHandle<()>>,
    capture_gate: Arc<AtomicBool>,
    rows_model:Rc<VecModel<ClipRow>>,
    thumbs:HashMap<i64,slint::Image>,
    thumb_order:thumbnails::CacheOrder,
    thumb_pending:HashSet<i64>,
    thumb_failed:HashSet<i64>,
    thumb_generation:u64,
    thumb_tx:Option<mpsc::SyncSender<ThumbJob>>,
    thumb_worker:Option<std::thread::JoinHandle<()>>,
    all: Vec<ClipboardItem>,
    visible: Vec<ClipboardItem>,
    apps: Vec<String>,
    query: String,
    filter: i32,
    app_filter: String,
    checked: HashSet<i64>,
    target: isize,
    paused: bool,
    interaction: Interaction,
    pending_delete: Vec<i64>,
    themes: Vec<serde_json::Value>,
}
thread_local! {static ACTIVE: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };}
fn diagnostic(message: impl std::fmt::Display) {
    if std::env::args().any(|s|s=="--diagnostics") { eprintln!("native diagnostic: {message}"); }
}
fn post(
    weak: slint::Weak<NativeWindow>,
    action: impl FnOnce(&NativeWindow, &Rc<RefCell<App>>) + Send + 'static,
) {
    let queued = weak.upgrade_in_event_loop(move |ui| {
        diagnostic("UI dispatch");
        ACTIVE.with(|slot| {
            if let Some(app) = slot.borrow().as_ref().cloned() {
                action(&ui, &app);
            } else { diagnostic("UI dispatch has no active application"); }
        })
    });
    if let Err(e)=queued {diagnostic(format!("UI queue failed: {e}"));}
}
fn fail(ui: &NativeWindow, error: impl std::fmt::Display) {
    let message = error.to_string();
    ui.set_error(message.clone().into());
    ui.set_status(message.into());
}
fn hwnd(ui: &NativeWindow) -> isize {
    let handle = ui.window().window_handle();
    match handle.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}
fn hide(ui: &NativeWindow, app: &mut App) {
    clear_thumbnails(app);
    app.interaction.close();
    ui.set_window_active(false);
    ui.invoke_prepare_hide();
    ui.set_modal(0);
    ui.set_preview_image(slint::Image::default());
    ui.set_preview_text("".into());
    app.target = 0;
    let _ = ui.hide();
}
fn show(ui: &NativeWindow, app: &mut App, target: isize) {
    diagnostic("show requested");
    app.target = target;
    ui.set_window_active(true);
    ui.set_modal(0);
    ui.set_query("".into());
    app.query.clear();
    app.app_filter.clear();
    app.checked.clear();
    ui.set_batch_mode(false);
    app.filter = 0;
    ui.set_filter(0);
    reload(ui, app, true);
    if let Err(e)=ui.show(){fail(ui,e);diagnostic("show failed");return;}
    diagnostic("show completed");
    let window = hwnd(ui);
    platform::configure_window(window, app.settings.always_on_top);
    platform::activate_window(window);
    // Let enabled/visible bindings and the native focus event settle after a
    // tray/background show before moving focus out of the hidden parking item.
    let weak=ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(50),move ||{
        if let Some(ui)=weak.upgrade(){if ui.get_window_active() { platform::round_window(hwnd(&ui)); if ui.get_modal()==0 {ui.invoke_prepare_show();} }}
    });
}
fn reload(ui: &NativeWindow, app: &mut App, reset: bool) {
    match app.store.all() {
        Ok(items) => app.all = items,
        Err(e) => {
            fail(ui, e);
            return;
        }
    }
    refresh(ui, app, reset && ui.get_modal() == 0);
}
fn refresh(ui: &NativeWindow, app: &mut App, reset: bool) {
    let previous = ui.get_selected_index().max(0) as usize;
    let id = if reset {
        None
    } else {
        app.visible.get(previous).map(|i| i.id)
    };
    let (rows, bad_regex) = view_model::filtered(
        &app.all,
        &app.query,
        &app.settings.search_mode,
        app.filter,
        &app.app_filter,
    );
    app.visible = rows;
    app.checked.retain(|id| app.all.iter().any(|i| i.id == *id));
    let selected = if reset {
        0
    } else {
        view_model::selected_after_refresh(&app.visible, id, previous)
    };
    let model = app
        .visible
        .iter()
        .map(|item| ClipRow {
            key: item.id.to_string().into(),
            content: item
                .content
                .chars()
                .take(240)
                .collect::<String>()
                .replace(['\n', '\r'], " ")
                .into(),
            note: item
                .note
                .clone()
                .unwrap_or_default()
                .chars()
                .take(100)
                .collect::<String>()
                .into(),
            kind: item.content_type.clone().into(),
            source: item.source_app.clone().unwrap_or_default().into(),
            starred: item.starred,
            checked: app.checked.contains(&item.id),
            thumbnail:app.thumbs.get(&item.id).cloned().unwrap_or_default(),
            has_thumbnail:app.thumbs.contains_key(&item.id),
        })
        .collect::<Vec<_>>();
    app.rows_model=Rc::new(VecModel::from(model));
    ui.set_rows(ModelRc::from(app.rows_model.clone()));
    ui.set_selected_index(selected);
    ui.set_selected_is_image(
        app.visible
            .get(selected as usize)
            .is_some_and(|i| i.content_type == "image"),
    );
    ui.set_total_count(app.all.len() as i32);
    ui.set_starred_count(app.all.iter().filter(|i| i.starred).count() as i32);
    ui.set_text_count(app.all.iter().filter(|i| i.content_type != "image").count() as i32);
    ui.set_image_count(app.all.iter().filter(|i| i.content_type == "image").count() as i32);
    ui.set_note_count(
        app.all
            .iter()
            .filter(|i| i.note.as_ref().is_some_and(|n| !n.is_empty()))
            .count() as i32,
    );
    ui.set_checked_count(app.checked.len() as i32);
    let mut apps = app
        .all
        .iter()
        .filter_map(|i| i.source_app.clone())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    apps.sort();
    apps.dedup();
    apps.insert(0, "全部应用".into());
    app.apps = apps;
    ui.set_apps(ModelRc::new(VecModel::from(
        app.apps.iter().map(SharedString::from).collect::<Vec<_>>(),
    )));
    ui.set_app_index(
        app.apps
            .iter()
            .position(|s| s == &app.app_filter)
            .unwrap_or(0) as i32,
    );
    if reset {
        ui.invoke_reset_list();
    }
    ui.set_status(if bad_regex {
        "正则表达式有误".into()
    } else if app.paused {
        "采集已暂停".into()
    } else {
        format!("{} 条记录", app.visible.len()).into()
    });
    request_thumbnails(ui,app);
}
fn clear_thumbnails(app:&mut App){
    app.thumb_generation=app.thumb_generation.wrapping_add(1);app.thumbs.clear();app.thumb_order.clear();app.thumb_pending.clear();app.thumb_failed.clear();
    for index in 0..app.rows_model.row_count(){if let Some(mut row)=app.rows_model.row_data(index){if row.has_thumbnail{row.has_thumbnail=false;row.thumbnail=slint::Image::default();app.rows_model.set_row_data(index,row);}}}
}
fn request_thumbnails(ui:&NativeWindow,app:&mut App){
    if !ui.get_window_active(){return;}
    let start=ui.get_viewport_first().max(0) as usize;
    let count=ui.get_viewport_count().clamp(1,32) as usize;
    for item in app.visible.iter().skip(start).take(count){
        if item.content_type!="image"{continue;}
        if app.thumbs.contains_key(&item.id){app.thumb_order.touch(item.id);continue;}
        if app.thumb_pending.contains(&item.id)||app.thumb_failed.contains(&item.id){continue;}
        let Some(path)=item.image_path.as_ref()else{continue;};
        let job=ThumbJob{id:item.id,path:PathBuf::from(path),root:app.store.root().join("images"),generation:app.thumb_generation};
        if let Some(tx)=&app.thumb_tx{match tx.try_send(job){Ok(())=>{app.thumb_pending.insert(item.id);},Err(_)=>break}}
    }
}
fn finish_thumbnail(ui:&NativeWindow,app:&mut App,id:i64,generation:u64,result:Result<thumbnails::Thumbnail,String>){
    if generation!=app.thumb_generation{return;}
    app.thumb_pending.remove(&id);
    if !ui.get_window_active(){return;}
    if !app.all.iter().any(|item|item.id==id&&item.content_type=="image"){return;}
    match result{
        Ok(thumb)=>{
            let buffer=slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&thumb.rgba,thumb.width,thumb.height);
            let image=slint::Image::from_rgba8(buffer);
            app.thumbs.insert(id,image.clone());
            if let Some(evicted)=app.thumb_order.touch(id){app.thumbs.remove(&evicted);if let Some(index)=app.visible.iter().position(|item|item.id==evicted){if let Some(mut row)=app.rows_model.row_data(index){row.has_thumbnail=false;row.thumbnail=slint::Image::default();app.rows_model.set_row_data(index,row);}}}
            if let Some(index)=app.visible.iter().position(|item|item.id==id){if let Some(mut row)=app.rows_model.row_data(index){row.has_thumbnail=true;row.thumbnail=image;app.rows_model.set_row_data(index,row);}}
        }
        Err(_)=>{app.thumb_failed.insert(id);}
    }
    request_thumbnails(ui,app);
}
fn selected(ui: &NativeWindow, app: &App) -> Option<ClipboardItem> {
    app.interaction.current(
        &app.visible,
        ui.get_selected_index().max(0) as usize,
        ui.get_modal() != 0,
    )
}
fn close_modal(ui: &NativeWindow, app: &mut App) {
    app.interaction.close();
    ui.set_modal(0);
    ui.set_preview_image(slint::Image::default());
    ui.set_preview_text("".into());
    ui.set_error("".into());
    ui.set_note_draft("".into());
}
fn preview(ui: &NativeWindow, app: &mut App, index: i32) {
    let Some(item) = app.visible.get(index.max(0) as usize).cloned() else {
        return;
    };
    app.interaction.freeze(item.clone());
    ui.set_selected_index(index.max(0));
    ui.set_error("".into());
    ui.set_preview_title(
        format!(
            "记录 {} · {}",
            item.id,
            item.source_app.as_deref().unwrap_or("本地")
        )
        .into(),
    );
    ui.set_preview_text(item.content.clone().into());
    ui.set_preview_is_image(item.content_type == "image");
    ui.set_preview_image(slint::Image::default());
    if item.content_type == "image" {
        let Some(path) = item.image_path.as_ref() else {
            fail(ui, "图片文件不存在");
            return;
        };
        match owned_image(&app.store, path)
            .and_then(|p| slint::Image::load_from_path(&p).map_err(|e| e.to_string()))
        {
            Ok(image) => ui.set_preview_image(image),
            Err(e) => {
                fail(ui, e);
                return;
            }
        }
    }
    ui.set_modal(1);
}
fn owned_image(store: &Store, path: &str) -> Result<PathBuf, String> {
    let root = store
        .root()
        .join("images")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let path = Path::new(path).canonicalize().map_err(|e| e.to_string())?;
    if !path.starts_with(root) || !path.is_file() {
        return Err("图片路径不属于历史目录".into());
    }
    Ok(path)
}
fn content(
    store: &Store,
    item: &ClipboardItem,
    original: bool,
) -> Result<ClipboardContent, String> {
    if item.content_type == "image" {
        let path = owned_image(store, item.image_path.as_deref().ok_or("没有图片路径")?)?;
        if std::fs::metadata(&path).map_err(|e| e.to_string())?.len() > 16 * 1024 * 1024 {
            return Err("图片过大".into());
        }
        Ok(ClipboardContent::Image {
            png: std::fs::read(path).map_err(|e| e.to_string())?,
        })
    } else {
        Ok(ClipboardContent::Text {
            text: item.content.clone(),
            html: if original {
                item.html_content.clone()
            } else {
                None
            },
        })
    }
}
fn activate(ui: &NativeWindow, app: &mut App, index: i32, copy_only: bool) {
    if app.interaction.data_busy {
        fail(ui, "请等待当前操作完成");
        return;
    }
    let Some(item) = (if ui.get_modal() != 0 {
        selected(ui, app)
    } else {
        app.visible.get(index.max(0) as usize).cloned()
    }) else {
        return;
    };
    let result = (|| -> Result<bool, String> {
        let value = content(&app.store, &item, app.settings.paste_format == "original")?;
        let host = app.host.as_ref().ok_or("测试模式不写入系统剪贴板")?;
        host.write(&value)?;
        if copy_only || app.settings.paste_mode == "copy" {
            return Ok(false);
        }
        let target = app.target;
        let pasted = host.paste_to(target)?;
        if pasted {
            clear_thumbnails(app);
            ui.set_window_active(false);
            ui.invoke_prepare_hide();
            ui.hide().map_err(|e| e.to_string())?;
        }
        Ok(pasted)
    })();
    match result {
        Ok(pasted) => {
            let _ = app.store.touch(item.id);
            close_modal(ui, app);
            ui.set_status(
                if pasted {
                    "已粘贴"
                } else if !copy_only && app.settings.paste_mode == "auto" {
                    "已复制，请在目标窗口手动粘贴"
                } else {
                    "已复制"
                }
                .into(),
            );
            if pasted {
                app.target = 0;
            }
        }
        Err(e) => {
            ui.set_window_active(true);
            let _ = ui.show();
            platform::round_window(hwnd(ui));
            fail(ui, e);
        }
    }
}
fn pause(ui: &NativeWindow, app: &mut App, value: bool) {
    if app.interaction.data_busy {
        app.capture_gate.store(true, Ordering::SeqCst);
        if let Some(host) = &app.host {
            host.set_paused(true);
        }
        return;
    }
    app.paused = value;
    app.capture_gate.store(value, Ordering::SeqCst);
    if let Some(host) = &app.host {
        host.set_paused(value);
    }
    ui.set_paused(value);
    ui.set_status(
        if value {
            "采集已暂停"
        } else {
            "采集已恢复"
        }
        .into(),
    );
}
fn settings_ui(ui: &NativeWindow, app: &mut App) {
    ui.set_settings_page(0);
    close_modal(ui, app);
    ui.set_setting_hotkey(app.settings.hotkey.clone().into());
    ui.set_setting_history(app.settings.max_history as i32);
    ui.set_setting_days(app.settings.auto_delete_days as i32);
    ui.set_setting_font(app.settings.font_size as i32);
    ui.set_setting_exclusions(app.settings.excluded_apps.clone().into());
    ui.set_setting_accent(app.settings.accent_color.clone().into());
    ui.set_setting_theme(
        app.themes
            .iter()
            .position(|t| t["id"].as_str() == Some(&app.settings.theme))
            .or_else(|| app.themes.iter().position(|t| t["id"] == "beetroot-dark"))
            .unwrap_or(0) as i32,
    );
    ui.set_setting_paste(if app.settings.paste_mode == "copy" {
        1
    } else {
        0
    });
    ui.set_setting_format(if app.settings.paste_format == "original" {
        1
    } else {
        0
    });
    ui.set_setting_search(match app.settings.search_mode.as_str() {
        "regex" => 1,
        "plain" => 2,
        _ => 0,
    });
    ui.set_setting_top(app.settings.always_on_top);
    ui.set_setting_autostart(app.settings.autostart);
    ui.set_error("".into());
    ui.set_modal(2);
}
fn color(hex: &str) -> Option<slint::Color> {
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    Some(slint::Color::from_rgb_u8(
        u8::from_str_radix(&hex[0..2], 16).ok()?,
        u8::from_str_radix(&hex[2..4], 16).ok()?,
        u8::from_str_radix(&hex[4..6], 16).ok()?,
    ))
}
fn apply_theme(ui: &NativeWindow, app: &App) {
    let t = app
        .themes
        .iter()
        .find(|t| t["id"].as_str() == Some(&app.settings.theme))
        .or_else(|| app.themes.iter().find(|t| t["id"] == "beetroot-dark"))
        .unwrap_or(&app.themes[0]);
    let c = &t["colors"];
    let theme = ui.global::<Theme>();
    theme.set_wash(t["wash"].as_str().unwrap_or_default().into());
    macro_rules! set {
        ($method:ident,$key:literal) => {
            if let Some(color) = c[$key].as_str().and_then(color) {
                theme.$method(color);
            }
        };
    }
    set!(set_background, "--bg-app");
    set!(set_panel, "--bg-panel");
    set!(set_hover, "--bg-hover");
    set!(set_active, "--bg-active");
    set!(set_foreground, "--text-primary");
    set!(set_muted, "--text-muted");
    set!(set_accent, "--accent-main");
    set!(set_border, "--border-base");
    set!(set_star, "--state-star");
    if let Some(accent) = color(&app.settings.accent_color) {
        theme.set_accent(accent);
    }
    let bg = theme.get_background();
    ui.set_light_theme(u32::from(bg.red()) + u32::from(bg.green()) + u32::from(bg.blue()) > 480);
    ui.set_font_px(app.settings.font_size);
}
fn save_settings(ui: &NativeWindow, app: &mut App) {
    ui.set_recording_hotkey(false);
    if !mutation(ui, app) {
        return;
    }
    let mut next = app.settings.clone();
    next.hotkey = ui.get_setting_hotkey().trim().into();
    next.max_history = ui.get_setting_history().max(1) as usize;
    next.auto_delete_days = ui.get_setting_days().max(0) as u32;
    next.font_size = ui.get_setting_font() as f32;
    next.excluded_apps = ui.get_setting_exclusions().trim().into();
    next.accent_color = ui.get_setting_accent().trim().into();
    next.theme = app
        .themes
        .get(ui.get_setting_theme().max(0) as usize)
        .and_then(|t| t["id"].as_str())
        .unwrap_or("beetroot-dark")
        .into();
    next.paste_mode = if ui.get_setting_paste() == 1 {
        "copy"
    } else {
        "auto"
    }
    .into();
    next.paste_format = if ui.get_setting_format() == 1 {
        "original"
    } else {
        "plain"
    }
    .into();
    next.search_mode = match ui.get_setting_search() {
        1 => "regex",
        2 => "plain",
        _ => "fuzzy",
    }
    .into();
    next.always_on_top = ui.get_setting_top();
    next.autostart = ui.get_setting_autostart();
    let result = (|| -> Result<(), String> {
        next.validate().map_err(|e| e.to_string())?;
        if let Some(host) = &app.host {
            if next.hotkey != app.settings.hotkey {
                host.set_hotkey(&next.hotkey)?;
            }
        }
        if next.autostart != app.settings.autostart {
            if let Err(e) = platform::set_autostart(next.autostart) {
                if let Some(host) = &app.host {
                    let _ = host.set_hotkey(&app.settings.hotkey);
                }
                return Err(e);
            }
        }
        if let Err(e) = next.save(app.store.root()) {
            if let Some(host) = &app.host {
                let _ = host.set_hotkey(&app.settings.hotkey);
            }
            if next.autostart != app.settings.autostart {
                let _ = platform::set_autostart(app.settings.autostart);
            }
            return Err(e.to_string());
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            app.settings = next.clone();
            *app.worker_settings.lock().unwrap() = next;
            apply_theme(ui, app);
            platform::configure_window(hwnd(ui), app.settings.always_on_top);
            if let Some(jobs) = &app.jobs {
                let _ = jobs.try_send(Job::Prune);
            }
            close_modal(ui, app);
            refresh(ui, app, true);
            ui.set_status("设置已保存".into());
        }
        Err(e) => fail(ui, e),
    }
}
fn handle_event(ui: &NativeWindow, app: &Rc<RefCell<App>>, event: Event) {
    diagnostic("native event delivered");
    let mut app = app.borrow_mut();
    match event {
        Event::Toggle { target } => {
            if ui.get_modal()==2 && ui.get_recording_hotkey() && platform::foreground()==hwnd(ui) {
                // Windows consumes the already-registered chord before Slint sees its main key.
                ui.set_setting_hotkey(app.settings.hotkey.clone().into());
                ui.set_recording_hotkey(false);
                ui.set_error("".into());
                return;
            }
            if ui.get_window_active() && platform::foreground() == hwnd(ui) {
                hide(ui, &mut app);
            } else {
                show(ui, &mut app, target);
            }
        }
        Event::Open => show(ui, &mut app, 0),
        Event::Settings => {
            show(ui, &mut app, 0);
            settings_ui(ui, &mut app);
        }
        Event::Pause(value) => pause(ui, &mut app, value),
        Event::Quit => {
            request_quit(ui, &app);
        }
        Event::Warning(e) => fail(ui, e),
        Event::Clipboard(_) => {}
    }
}
fn mutation(ui: &NativeWindow, app: &App) -> bool {
    if app.interaction.may_mutate() {
        true
    } else {
        fail(ui, "历史数据操作进行中，请稍后再试");
        false
    }
}
fn request_quit(ui: &NativeWindow, app: &App) {
    if app.interaction.may_quit() {
        let _ = slint::quit_event_loop();
    } else {
        fail(ui, "正在保存历史数据，完成后才能退出");
    }
}
fn data_action(ui: &NativeWindow, app: &Rc<RefCell<App>>, action: String) {
    if app.borrow().interaction.data_busy || ui.get_ocr_busy() {
        fail(ui, "请等待当前操作完成");
        return;
    }
    if action=="relocate" && !ui.get_can_relocate(){fail(ui,"独立配置目录由启动参数指定，不能修改默认数据位置");return;}
    // Native dialogs run a nested Windows loop: never hold an App borrow here.
    let picked = match action.as_str() {
        "export" => platform::pick_file_owned(true, "导出剪贴板历史", "json", hwnd(ui)),
        "import" => platform::pick_file_owned(false, "导入剪贴板历史", "json", hwnd(ui)),
        "legacy" => platform::pick_file_owned(false, "选择旧版 clipboard.db", "db", hwnd(ui)),
        "relocate" => platform::pick_folder_owned("选择空文件夹：复制历史和设置后重启",hwnd(ui)),
        _ => Ok(None),
    };
    let path = match picked {
        Ok(p) => p,
        Err(e) => {
            fail(ui, e);
            return;
        }
    };
    if action != "backup" && path.is_none() {
        return;
    }
    let (root, jobs, previous, weak) = {
        let mut a = app.borrow_mut();
        if let Err(e) = a.interaction.begin_data(ui.get_ocr_busy()) {
            fail(ui, e);
            return;
        }
        if let Some(previous_worker) = a.data_worker.take() {
            let _ = previous_worker.join();
        }
        let previous = a.paused;
        a.paused = true;
        a.capture_gate.store(true, Ordering::SeqCst);
        if let Some(host) = &a.host {
            host.set_paused(true);
        }
        ui.set_paused(true);
        ui.set_data_busy(true);
        ui.set_error("".into());
        ui.set_status("正在处理历史数据…".into());
        (
            a.store.root().to_owned(),
            a.jobs.clone(),
            previous,
            ui.as_weak(),
        )
    };
    let handle = std::thread::spawn(move || {
        let result = (|| -> Result<DataOutcome, String> {
            if let Some(jobs) = jobs {
                let (tx, rx) = mpsc::sync_channel(1);
                jobs.send(Job::Barrier(tx)).map_err(|e| e.to_string())?;
                rx.recv_timeout(Duration::from_secs(10))
                    .map_err(|e| e.to_string())?;
            }
            let mut store = Store::open(&root).map_err(|e| e.to_string())?;
            if action=="relocate"{return store.copy_profile_to(path.as_ref().unwrap()).map(DataOutcome::Relocated).map_err(|e|e.to_string());}
            let message=match action.as_str() {
                "backup" => store
                    .backup()
                    .map(|p| format!("备份已保存：{}", p.display()))
                    .map_err(|e| e.to_string()),
                "export" => store
                    .export_json(path.as_ref().unwrap())
                    .map(|_| "历史已导出".into())
                    .map_err(|e| e.to_string()),
                "import" => store
                    .import_json(path.as_ref().unwrap())
                    .map(|n| format!("已导入 {n} 条记录"))
                    .map_err(|e| e.to_string()),
                "legacy" => store
                    .import_legacy(path.as_ref().unwrap())
                    .map(|n| format!("已导入旧版 {n} 条记录"))
                    .map_err(|e| e.to_string()),
                _ => Err("未知数据操作".into()),
            }?;
            Ok(DataOutcome::Message(message))
        })();
        post(weak, move |ui, app| {
            let mut a = app.borrow_mut();
            a.interaction.end_data();
            let mut result=result;
            if let Ok(DataOutcome::Relocated(target))=&result {
                match restart_at(target){
                    Ok(())=>{ui.set_status("数据已验证，正在从新目录重启…".into());let _=slint::quit_event_loop();return;},
                    Err(e)=>result=Err(e),
                }
            }
            ui.set_data_busy(false);
            a.paused = previous;
            if let Some(host) = &a.host {
                host.set_paused(previous);
            }
            a.capture_gate.store(previous, Ordering::SeqCst);
            ui.set_paused(previous);
            reload(ui, &mut a, false);
            match result {
                Ok(DataOutcome::Message(message)) => {
                    ui.set_status(message.clone().into());
                    ui.set_error(message.into());
                }
                Err(e) => fail(ui, e),
                Ok(DataOutcome::Relocated(_))=>{},
            }
        });
    });
    app.borrow_mut().data_worker = Some(handle);
}

fn restart_at(target:&Path)->Result<(),String>{
    let executable=std::env::current_exe().map_err(|e|e.to_string())?;
    let pointer=beetroot_native::profile_location::pointer_file().map_err(|e|e.to_string())?;
    beetroot_native::profile_location::activate(&pointer,target,||{
        std::process::Command::new(executable).args(["--restart-after",&std::process::id().to_string(),"--view","settings","--settings-page","2"]).spawn().map(|_|()).map_err(|e|e.to_string())
    }).map_err(|e|e.to_string())?;
    Ok(())
}

fn legacy_path() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("APPDATA")?).join("com.beetroot.desktop");
    let custom = std::fs::read_to_string(base.join("data_path.txt"))
        .ok()
        .map(|s| PathBuf::from(s.trim_start_matches('\u{feff}').trim()));
    let root = custom
        .filter(|p| p.is_absolute() && p.is_dir() && !p.to_string_lossy().starts_with("\\\\"))
        .unwrap_or(base);
    let db = root.join("clipboard.db");
    db.is_file().then_some(db)
}
fn main() {
    if let Err(error) = run() {
        eprintln!("花笺 PetalClip: {error}");
        if !std::env::args().any(|a| a == "--smoke" || a == "--exit-after") {
            unsafe {
                let message = format!("花笺 PetalClip 无法启动：\n{error}")
                    .encode_utf16()
                    .chain(Some(0))
                    .collect::<Vec<_>>();
                let title = "花笺 PetalClip"
                    .encode_utf16()
                    .chain(Some(0))
                    .collect::<Vec<_>>();
                let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                    None,
                    windows::core::PCWSTR(message.as_ptr()),
                    windows::core::PCWSTR(title.as_ptr()),
                    windows::Win32::UI::WindowsAndMessaging::MB_OK
                        | windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
                );
            }
        }
        std::process::exit(1);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().collect::<Vec<_>>();
    let arg = |key: &str| args.windows(2).find(|p| p[0] == key).map(|p| p[1].clone());
    if let Some(parent)=arg("--restart-after"){platform::wait_for_parent(parent.parse()?)?;}
    let smoke = args.iter().any(|s| s == "--smoke");
    let ui_checks=args.iter().any(|s|s=="--ui-checks");
    if ui_checks && !smoke { return Err("--ui-checks requires --smoke and an isolated --profile".into()); }
    if !smoke {
        // A normal second launch only brings the existing instance forward.
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_APP};
            if let Ok(window) = FindWindowW(windows::core::w!("BeetrootNative.ClipboardHost.v2"), windows::core::PCWSTR::null()) {
                let _ = PostMessageW(window, WM_APP + 43, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
                return Ok(());
            }
        }
    }
    let profile = arg("--profile")
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(store::default_profile)?;
    if smoke && arg("--profile").is_none() {
        return Err("--smoke requires an isolated --profile".into());
    }
    let fresh = !profile.join("clipboard.db").exists();
    let mut store = Store::open(&profile)?;
    if ui_checks {
        store.insert(&Capture{content:ClipboardContent::Text{text:"UI pointer fixture".into(),html:None},source_app:Some("SyntheticFixture".into()),source_title:None})?;
        let mut png=std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(3,2,image::Rgba([220,70,120,255])).write_to(&mut png,image::ImageFormat::Png)?;
        store.insert(&Capture{content:ClipboardContent::Image{png:png.into_inner()},source_app:Some("SyntheticFixture".into()),source_title:None})?;
    }
    let settings = Settings::load(&profile)?;
    let mut startup_status = None;
    if fresh && !smoke && !args.iter().any(|a| a == "--no-import") {
        if let Some(db) = legacy_path() {
            match store.import_legacy(&db) {
                Ok(n) => startup_status = Some(format!("已导入旧版 {n} 条历史，原库保留")),
                Err(e) => startup_status = Some(format!("旧版导入未完成：{e}；可在设置中重试")),
            }
        }
    }
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(arg("--renderer").unwrap_or_else(|| "software".into()))
        .select()?;
    let ui = NativeWindow::new()?;
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    if args.iter().any(|s|s=="--background"){ui.set_window_active(false);}
    let themes: Vec<serde_json::Value> = serde_json::from_str(include_str!("../ui/themes.json"))?;
    ui.set_theme_washes(ModelRc::new(VecModel::from(
        themes
            .iter()
            .map(|t| SharedString::from(t["wash"].as_str().unwrap_or_default()))
            .collect::<Vec<_>>(),
    )));
    ui.set_theme_names(ModelRc::new(VecModel::from(
        themes
            .iter()
            .map(|t| SharedString::from(t["name"].as_str().unwrap_or("主题")))
            .collect::<Vec<_>>(),
    )));
    let display_path=profile.to_string_lossy();
    ui.set_data_path(display_path.strip_prefix(r"\\?\").unwrap_or(&display_path).into());
    ui.set_can_relocate(arg("--profile").is_none()&&!smoke);
    let worker_settings = Arc::new(Mutex::new(settings.clone()));
    let capture_gate = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::sync_channel(8);
    let worker = if !smoke {
        let root = profile.clone();
        let weak = ui.as_weak();
        let prefs = worker_settings.clone();
        let gate = capture_gate.clone();
        Some(std::thread::spawn(move || {
            let mut db = match Store::open(&root) {
                Ok(s) => s,
                Err(e) => {
                    let message = e.to_string();
                    post(weak, move |ui, _| fail(ui, message));
                    return;
                }
            };
            for job in rx {
                let result = match job {
                    Job::Capture(c) => {
                        if gate.load(Ordering::SeqCst) {
                            continue;
                        }
                        db.insert(&c).map(|_| ())
                    }
                    Job::Prune => {
                        if gate.load(Ordering::SeqCst) {
                            continue;
                        }
                        Ok(())
                    }
                    Job::Barrier(reply) => {
                        let _ = reply.send(());
                        continue;
                    }
                };
                let result = result.and_then(|_| {
                    let p = prefs.lock().unwrap().clone();
                    db.prune(p.max_history, p.auto_delete_days).map(|_| ())
                });
                let result = result.map_err(|e| e.to_string());
                let weak = weak.clone();
                post(weak, move |ui, app| {
                    let mut app = app.borrow_mut();
                    match result {
                                Ok(()) => reload(ui, &mut app, !ui.get_window_active()),
                        Err(e) => fail(ui, e),
                    }
                });
            }
        }))
    } else {
        None
    };
    let (thumb_tx,thumb_rx)=mpsc::sync_channel::<ThumbJob>(8);
    let thumb_weak=ui.as_weak();
    let thumb_worker=std::thread::spawn(move||{
        for job in thumb_rx{
            let result=thumbnails::decode_owned(&job.root,&job.path);
            post(thumb_weak.clone(),move|ui,app|finish_thumbnail(ui,&mut app.borrow_mut(),job.id,job.generation,result));
        }
    });
    let app = Rc::new(RefCell::new(App {
        store,
        settings,
        worker_settings,
        host: None,
        jobs: if smoke { None } else { Some(tx.clone()) },
        worker,
        data_worker: None,
        capture_gate: capture_gate.clone(),
        rows_model:Rc::new(VecModel::from(Vec::new())),thumbs:HashMap::new(),thumb_order:thumbnails::CacheOrder::new(48),thumb_pending:HashSet::new(),thumb_failed:HashSet::new(),thumb_generation:0,thumb_tx:Some(thumb_tx),thumb_worker:Some(thumb_worker),
        all: vec![],
        visible: vec![],
        apps: vec![],
        query: String::new(),
        filter: 0,
        app_filter: String::new(),
        checked: HashSet::new(),
        target: 0,
        paused: false,
        interaction: Interaction::default(),
        pending_delete: vec![],
        themes,
    }));
    ACTIVE.with(|slot| *slot.borrow_mut() = Some(app.clone()));
    {let weak=ui.as_weak();ui.on_frame_resized(move||{let weak=weak.clone();slint::Timer::single_shot(Duration::ZERO,move||{if let Some(ui)=weak.upgrade(){if ui.get_window_active(){platform::round_window(hwnd(&ui));}}});});}
    {
        let weak=ui.as_weak();let app=app.clone();
        ui.on_viewport_changed(move||{
            let weak=weak.clone();let app=app.clone();
            slint::Timer::single_shot(Duration::ZERO,move||{if let Some(ui)=weak.upgrade(){request_thumbnails(&ui,&mut app.borrow_mut());}});
        });
    }
    apply_theme(&ui, &app.borrow());
    {
        let weak=ui.as_weak();
        ui.on_hotkey_started(move||{if let Some(ui)=weak.upgrade(){ui.set_error("".into());}});
        let weak=ui.as_weak();
        ui.on_hotkey_key(move|text,ctrl,alt,shift,meta|{
            if let Some(ui)=weak.upgrade(){
                match platform::record_hotkey(&text,ctrl,alt,shift,meta){
                    Ok(Some(value))=>{ui.set_setting_hotkey(value.into());ui.set_recording_hotkey(false);ui.set_error("".into());}
                    Ok(None)=>{},
                    Err(e)=>ui.set_error(e.into()),
                }
            }
        });
    }
    reload(&ui, &mut app.borrow_mut(), true);
    if !smoke {
        let weak = ui.as_weak();
        let hotkey = app.borrow().settings.hotkey.clone();
        let preferences = app.borrow().worker_settings.clone();
        let host = NativeHost::start(&hotkey, true, move |event| match event {
            Event::Clipboard(c) => {
                if preferences.lock().unwrap().excludes(c.source_app.as_deref()) { return; }
                if !capture_gate.load(Ordering::SeqCst) && tx.try_send(Job::Capture(c)).is_err() {
                    post(weak.clone(), |ui, _| {
                        fail(ui, "记录保存队列已满，请稍后再试")
                    });
                }
            }
            other => post(weak.clone(), move |ui, app| handle_event(ui, app, other)),
        })?;
        app.borrow_mut().host = Some(host);
    }
    macro_rules! wire {($method:ident,|$u:ident,$a:ident $(,$p:ident)*| $body:block)=>{{let weak=ui.as_weak();let app=app.clone();ui.$method(move|$($p),*|{if let Some($u)=weak.upgrade(){#[allow(unused_mut)] let mut $a=app.borrow_mut();$body}});}};}
    wire!(on_search_changed, |ui, a, q| {
        a.query = q.to_string();
        refresh(&ui, &mut a, true);
    });
    wire!(on_filter_changed, |ui, a, f| {
        a.filter = f;
        ui.set_filter(f);
        refresh(&ui, &mut a, true);
    });
    wire!(on_app_changed, |ui, a, index| {
        a.app_filter = if index > 0 {
            a.apps.get(index as usize).cloned().unwrap_or_default()
        } else {
            String::new()
        };
        refresh(&ui, &mut a, true);
    });
    wire!(on_select_row, |ui, a, index| {
        ui.set_selected_index(index);
        ui.set_selected_is_image(
            a.visible
                .get(index.max(0) as usize)
                .is_some_and(|i| i.content_type == "image"),
        );
    });
    wire!(on_activate_row, |ui, a, index, copy| {
        activate(&ui, &mut a, index, copy);
    });
    wire!(on_preview_row, |ui, a, index| {
        preview(&ui, &mut a, index);
    });
    wire!(on_star_row, |ui, a, index| {
        if !mutation(&ui, &a) {
            return;
        }
        if let Some(id) = a.visible.get(index.max(0) as usize).map(|i| i.id) {
            match a.store.toggle_star(id) {
                Ok(()) => reload(&ui, &mut a, false),
                Err(e) => fail(&ui, e),
            }
        }
    });
    wire!(on_toggle_checked, |ui, a, index| {
        if let Some(id) = a.visible.get(index.max(0) as usize).map(|i| i.id) {
            if !a.checked.remove(&id) {
                a.checked.insert(id);
            }
            refresh(&ui, &mut a, false);
        }
    });
    wire!(on_batch_changed, |ui, a, value| {
        a.checked.clear();
        ui.set_batch_mode(value);
        refresh(&ui, &mut a, false);
    });
    wire!(on_batch_copy, |ui, a| {
        if !mutation(&ui, &a) {
            return;
        }
        let rows = a
            .all
            .iter()
            .filter(|i| a.checked.contains(&i.id))
            .collect::<Vec<_>>();
        if rows.iter().any(|i| i.content_type == "image") {
            fail(&ui, "批量复制仅支持文本，请取消图片项");
        } else if !rows.is_empty() {
            let text = rows
                .iter()
                .map(|i| i.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            match a.host.as_ref().ok_or("测试模式不写剪贴板").and_then(|h| {
                h.write(&ClipboardContent::Text { text, html: None })
                    .map_err(|_| "复制失败")
            }) {
                Ok(()) => ui.set_status("所选文本已复制".into()),
                Err(e) => fail(&ui, e),
            }
        }
    });
    wire!(on_delete_request, |ui, a| {
        if !mutation(&ui, &a) {
            return;
        }
        a.pending_delete = if ui.get_batch_mode() && ui.get_modal() == 0 {
            a.checked.iter().copied().collect()
        } else {
            selected(&ui, &a).map(|i| vec![i.id]).unwrap_or_default()
        };
        if !a.pending_delete.is_empty() {
            ui.set_delete_message(
                format!(
                    "删除选中的 {} 条记录？此操作也会删除选中的收藏。",
                    a.pending_delete.len()
                )
                .into(),
            );
            ui.set_error("".into());
            ui.set_modal(6);
        }
    });
    wire!(on_delete_confirm, |ui, a| {
        if !mutation(&ui, &a) {
            return;
        }
        let ids = std::mem::take(&mut a.pending_delete);
        let result = ids.into_iter().try_for_each(|id| a.store.delete(id));
        match result {
            Ok(()) => {
                a.checked.clear();
                close_modal(&ui, &mut a);
                reload(&ui, &mut a, false);
            }
            Err(e) => fail(&ui, e),
        }
    });
    wire!(on_note_request, |ui, a| {
        if !mutation(&ui, &a) {
            return;
        }
        if let Some(item) = selected(&ui, &a) {
            a.interaction.freeze(item.clone());
            ui.set_note_draft(item.note.unwrap_or_default().into());
            ui.set_error("".into());
            ui.set_modal(3);
        }
    });
    wire!(on_note_save, |ui, a, note| {
        if !mutation(&ui, &a) {
            return;
        }
        if let Some(item) = selected(&ui, &a) {
            if !a.all.iter().any(|row| row.id == item.id) {
                fail(&ui, "原记录已被清理，未保存备注");
                return;
            }
            match a.store.set_note(item.id, note.as_str()) {
                Ok(()) => {
                    close_modal(&ui, &mut a);
                    reload(&ui, &mut a, false);
                }
                Err(e) => fail(&ui, e),
            }
        }
    });
    ui.on_close_modal({
        let weak = ui.as_weak();
        let app = app.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                close_modal(&ui, &mut app.borrow_mut());
            }
        }
    });
    wire!(on_hide_app, |ui, a| {
        hide(&ui, &mut a);
    });
    wire!(on_quit_app, |ui, a| {
        request_quit(&ui, &a);
    });
    wire!(on_pause_toggle, |ui, a| {
        let value = !a.paused;
        pause(&ui, &mut a, value);
    });
    wire!(on_settings_request, |ui, a| {
        settings_ui(&ui, &mut a);
    });
    wire!(on_settings_save, |ui, a| {
        save_settings(&ui, &mut a);
    });
    {
        let weak = ui.as_weak();
        let app = app.clone();
        ui.on_data_action(move |action| {
            if let Some(ui) = weak.upgrade() {
                data_action(&ui, &app, action.to_string());
            }
        });
    }
    wire!(on_tools_request, |ui, a| {
        if !mutation(&ui, &a) {
            return;
        }
        if let Some(item) = selected(&ui, &a) {
            if item.content_type == "image" {
                fail(&ui, "请选择文本记录");
                return;
            }
            a.interaction.freeze(item);
            ui.set_error("".into());
            ui.set_modal(4);
        }
    });
    wire!(on_tool_apply, |ui, a, index| {
        if !mutation(&ui, &a) {
            return;
        }
        if let Some(item) = selected(&ui, &a) {
            if item.content_type == "image" {
                fail(&ui, "请选择文本记录");
            } else if let Some((id, _)) = text_tools::TOOLS.get(index.max(0) as usize) {
                match text_tools::apply(id, &item.content) {
                    Ok(text) => {
                        let capture = Capture {
                            content: ClipboardContent::Text {
                                text: text.clone(),
                                html: None,
                            },
                            source_app: Some("本地工具".into()),
                            source_title: None,
                        };
                        match a.store.insert(&capture) {
                            Ok(_) => {
                                if let Some(host) = &a.host {
                                    if let Err(e) = host.write(&capture.content) {
                                        fail(&ui, e);
                                        return;
                                    }
                                }
                                close_modal(&ui, &mut a);
                                reload(&ui, &mut a, true);
                                ui.set_status("处理结果已保存并复制".into());
                            }
                            Err(e) => fail(&ui, e),
                        }
                    }
                    Err(e) => fail(&ui, e),
                }
            }
        }
    });
    {
        let weak = ui.as_weak();
        let app = app.clone();
        ui.on_ocr_request(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if ui.get_ocr_busy() {
                return;
            }
            let a = app.borrow();
            if !mutation(&ui, &a) {
                return;
            }
            let Some(item) = selected(&ui, &a) else {
                return;
            };
            let source_id = item.id;
            let generation = a.interaction.generation;
            let Some(path) = item.image_path else {
                return;
            };
            let root = a.store.root().join("images");
            ui.set_ocr_busy(true);
            ui.set_error("".into());
            let weak = ui.as_weak();
            std::thread::spawn(move || {
                let result = beetroot_native::ocr::recognize_text(&root, Path::new(&path));
                post(weak, move |ui, app| {
                    ui.set_ocr_busy(false);
                    match result {
                        Ok(text) => {
                            let mut a = app.borrow_mut();
                            let present = ui.get_modal() == 1
                                && a.interaction.accepts_ocr(source_id, generation);
                            let capture = Capture {
                                content: ClipboardContent::Text {
                                    text: text.clone(),
                                    html: None,
                                },
                                source_app: Some("Windows OCR".into()),
                                source_title: None,
                            };
                            let id = match a.store.insert(&capture) {
                                Ok(id) => id,
                                Err(e) => {
                                    fail(ui, e);
                                    return;
                                }
                            };
                            reload(ui, &mut a, false);
                            if present {
                                if let Some(item) = a.all.iter().find(|i| i.id == id).cloned() {
                                    a.interaction.freeze(item);
                                }
                                ui.set_preview_title("识别文字".into());
                                ui.set_preview_is_image(false);
                                ui.set_preview_image(slint::Image::default());
                                ui.set_preview_text(text.into());
                            }
                            ui.set_status("识别完成，文字已保存".into());
                        }
                        Err(e) => {
                            if app.borrow().interaction.accepts_ocr(source_id, generation) {
                                fail(ui, e);
                            } else {
                                ui.set_status(format!("之前的图片识别未完成：{e}").into());
                            }
                        }
                    }
                });
            });
        });
    }
    ui.window().on_close_requested({
        let weak = ui.as_weak();
        let app = app.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                hide(&ui, &mut app.borrow_mut());
            }
            slint::CloseRequestResponse::KeepWindowShown
        }
    });
    if let Some(status) = startup_status {
        ui.set_status(status.into());
    }
    if let Some(query) = arg("--query") {
        ui.set_query(query.clone().into());
        app.borrow_mut().query = query;
        refresh(&ui, &mut app.borrow_mut(), true);
    }
    if arg("--view").as_deref() == Some("settings") {
        settings_ui(&ui, &mut app.borrow_mut());
        if let Some(page)=arg("--settings-page").and_then(|p|p.parse::<i32>().ok()){ui.set_settings_page(page.clamp(0,3));}
    }
    if arg("--view").as_deref() == Some("about") {
        ui.set_modal(5);
    }
    if let Some(index) = arg("--preview-index").and_then(|s| s.parse().ok()) {
        preview(&ui, &mut app.borrow_mut(), index);
    }
    if let (Some(w), Some(h)) = (
        arg("--width").and_then(|s| s.parse().ok()),
        arg("--height").and_then(|s| s.parse().ok()),
    ) {
        ui.window().set_size(slint::LogicalSize::new(w, h));
    }
    if let Some(file) = arg("--snapshot") {
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(1500), move || {
            if let Some(ui) = weak.upgrade() {
                match ui.window().take_snapshot() {
                    Ok(p) => {
                        if let Err(e) = image::save_buffer(
                            file,
                            p.as_bytes(),
                            p.width(),
                            p.height(),
                            image::ColorType::Rgba8,
                        ) {
                            eprintln!("snapshot: {e}");
                        }
                    }
                    Err(e) => eprintln!("snapshot: {e}"),
                }
            }
        });
    }
    if let Some(seconds) = arg("--exit-after").and_then(|s| s.parse().ok()) {
        slint::Timer::single_shot(Duration::from_secs(seconds), || {
            let _ = slint::quit_event_loop();
        });
    }
    if let Some(seconds) = arg("--hide-after").and_then(|s| s.parse().ok()) {
        let weak = ui.as_weak();
        let app = app.clone();
        slint::Timer::single_shot(Duration::from_secs(seconds), move || {
            if let Some(ui) = weak.upgrade() {
                hide(&ui, &mut app.borrow_mut());
            }
        });
    }
    if let Some(file) = arg("--ocr-file") {
        let images=profile.join("images");
        let text = std::thread::spawn(move || beetroot_native::ocr::recognize_text(&images, Path::new(&file)))
            .join().map_err(|_|"OCR worker failed")??;
        println!("OCR characters={}", text.chars().count());
    }
    if args.iter().any(|a| a == "--background") {
        ui.set_window_active(false);
        ui.invoke_prepare_hide();
    } else {
        ui.show()?;
        let topmost = app.borrow().settings.always_on_top;
        platform::configure_window(hwnd(&ui), topmost);
        // Applying an explicit startup size may recreate the native handle
        // when winit processes its initial events. Attach to the final HWND.
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(50), move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_window_active() {
                    platform::configure_window(hwnd(&ui), topmost);
                }
            }
        });
    }
    let ui_check_failed=Rc::new(std::cell::Cell::new(false));
    if ui_checks {
        schedule_ui_checks(ui.as_weak(),profile.clone(),ui_check_failed.clone(),std::time::Instant::now());
    }
    slint::run_event_loop_until_quit()?;
    let mut a = app.borrow_mut();
    a.thumb_tx.take();
    if let Some(worker)=a.thumb_worker.take(){let _=worker.join();}
    if let Some(worker) = a.data_worker.take() {
        let _ = worker.join();
    }
    a.host.take();
    a.jobs.take();
    if let Some(worker) = a.worker.take() {
        let _ = worker.join();
    }
    ACTIVE.with(|slot| slot.borrow_mut().take());
    if ui_check_failed.get(){return Err("UI pointer acceptance failed".into());}
    Ok(())
}

fn schedule_ui_checks(weak:slint::Weak<NativeWindow>,profile:PathBuf,failed:Rc<std::cell::Cell<bool>>,started:std::time::Instant){
    slint::Timer::single_shot(Duration::from_millis(25),move||{
        if let Some(ui)=weak.upgrade(){
            let ready=ui.get_rows().iter().any(|row|row.kind=="image"&&row.has_thumbnail);
            if !ready && started.elapsed()<Duration::from_secs(5){schedule_ui_checks(weak,profile,failed,started);return;}
            println!("UI asynchronous thumbnail wait_ms={}",started.elapsed().as_millis());
            if let Err(e)=run_ui_checks(&ui,&profile){eprintln!("UI CHECK FAIL: {e}");failed.set(true);}
        }else{failed.set(true);}
        let _=slint::quit_event_loop();
    });
}

fn run_ui_checks(ui:&NativeWindow,profile:&Path)->Result<(),String> {
    use slint::{Model,platform::{WindowEvent,PointerEventButton}};
    #[cfg(windows)]
    unsafe {
        use windows::Win32::{Foundation::{HWND, RECT, LPARAM, WPARAM}, UI::WindowsAndMessaging::*};
        let handle = HWND(hwnd(ui) as _);
        let style = GetWindowLongW(handle, GWL_STYLE);
        let decorations = WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0 | WS_MINIMIZEBOX.0;
        SetWindowLongW(handle, GWL_STYLE, style | decorations as i32);
        for active in [0, 1, 0, 1] {
            SendMessageW(handle, WM_NCACTIVATE, WPARAM(active), LPARAM(0));
            SendMessageW(handle, WM_NCPAINT, WPARAM(1), LPARAM(0));
        }
        if GetWindowLongW(handle, GWL_STYLE) as u32 & decorations != 0 {
            return Err("Native decorations returned without a resize".into());
        }
        let mut client = RECT::default();
        let mut outer = RECT::default();
        GetClientRect(handle, &mut client).map_err(|e|e.to_string())?;
        GetWindowRect(handle, &mut outer).map_err(|e|e.to_string())?;
        if client.right != outer.right - outer.left || client.bottom != outer.bottom - outer.top
            || GetWindowLongW(handle, GWL_STYLE) as u32 & WS_CAPTION.0 != 0 {
            return Err("Unexpected non-client border after restore".into());
        }
        println!("UI PASS caption blocked during activation and repaint without resize");
    }
    let click=|x:f32,y:f32|{
        let started=std::time::Instant::now();
        let position=slint::LogicalPosition::new(x,y);
        ui.window().dispatch_event(WindowEvent::PointerMoved{position});
        ui.window().dispatch_event(WindowEvent::PointerPressed{position,button:PointerEventButton::Left});
        ui.window().dispatch_event(WindowEvent::PointerReleased{position,button:PointerEventButton::Left});
        println!("UI pointer ({x},{y}) dispatch_us={}",started.elapsed().as_micros());
    };
    if !ui.get_rows().iter().any(|row|row.kind=="image"&&row.has_thumbnail&&!row.thumbnail.size().is_empty()){return Err("Visible image thumbnail was not delivered by the worker".into());}
    println!("UI PASS image thumbnail delivered asynchronously");
    let snapshot=ui.window().take_snapshot().map_err(|e|e.to_string())?;
    image::save_buffer(profile.join("ui-acceptance.png"),snapshot.as_bytes(),snapshot.width(),snapshot.height(),image::ColorType::Rgba8).map_err(|e|e.to_string())?;
    click(290.,67.);
    if ui.get_filter()!=3 || ui.get_rows().row_count()!=1 {return Err(format!("Image tab did not filter on first click: filter={} rows={}",ui.get_filter(),ui.get_rows().row_count()));}
    println!("UI PASS image filter on first pointer click");
    click(210.,67.);
    if ui.get_filter()!=2 || ui.get_rows().row_count()!=1 {return Err("Text tab did not filter on first click".into());}
    println!("UI PASS text filter on first pointer click");
    click(130.,67.);
    if ui.get_filter()!=1 || ui.get_rows().row_count()!=0{return Err("Favorites tab did not filter on first click".into());}
    click(365.,67.);
    if ui.get_filter()!=4 || ui.get_rows().row_count()!=0{return Err("Notes tab did not filter on first click".into());}
    click(55.,67.);
    if ui.get_filter()!=0 || ui.get_rows().row_count()!=2{return Err("All tab did not restore rows on first click".into());}
    println!("UI PASS favorites, notes and all filters on first pointer click");
    click(688.,110.);
    if ui.get_starred_count()!=1{return Err("Row favorite button did not respond on first click".into());}
    click(688.,110.);
    if ui.get_starred_count()!=0{return Err("Row favorite button did not undo on first click".into());}
    click(726.,110.);
    if ui.get_modal()!=1{return Err("Row preview did not open on first click".into());}
    click(708.,52.);
    if ui.get_modal()!=0{return Err("Preview did not close on first click".into());}
    println!("UI PASS row favorite and preview on first pointer click");
    click(580.,538.);
    if !ui.get_batch_mode(){return Err("Multi-select did not respond on first click".into());}
    click(580.,538.);
    if ui.get_batch_mode(){return Err("Multi-select did not exit on first click".into());}
    click(625.,538.);
    if ui.get_modal()!=3{return Err("Note editor did not open on first click".into());}
    click(300.,200.);
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:"NATIVE_NOTE_FIXTURE".into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:"NATIVE_NOTE_FIXTURE".into()});
    if ui.get_note_draft()!="NATIVE_NOTE_FIXTURE"{return Err("Note editor did not accept keyboard input in its visible area".into());}
    let snapshot=ui.window().take_snapshot().map_err(|e|e.to_string())?;
    image::save_buffer(profile.join("note-editor.png"),snapshot.as_bytes(),snapshot.width(),snapshot.height(),image::ColorType::Rgba8).map_err(|e|e.to_string())?;
    click(668.,504.);
    if ui.get_modal()!=0 || !Store::open(profile).map_err(|e|e.to_string())?.all().map_err(|e|e.to_string())?.iter().any(|item|item.note.as_deref()==Some("NATIVE_NOTE_FIXTURE")){return Err("Note was not persisted".into());}
    click(625.,538.);
    if ui.get_modal()!=3 || ui.get_note_draft()!="NATIVE_NOTE_FIXTURE"{return Err("Saved note did not reopen".into());}
    click(300.,200.);
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:slint::platform::Key::Control.into()});
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:"a".into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:"a".into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:slint::platform::Key::Control.into()});
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:slint::platform::Key::Backspace.into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:slint::platform::Key::Backspace.into()});
    click(668.,504.);
    if ui.get_modal()!=0 || ui.get_note_count()!=0{return Err("Cleared note did not save".into());}
    println!("UI PASS note typing, save, reopen and clear");
    println!("UI PASS multi-select and note editor on first pointer click");
    click(725.,538.);
    if ui.get_modal()!=2 {return Err("Settings did not open on first click".into());}
    println!("UI PASS settings on first pointer click");
    for (page,y) in [(1,150.),(2,194.),(3,238.),(0,106.)]{
        click(90.,y);
        if ui.get_settings_page()!=page{return Err(format!("Settings category {page} did not open on first click"));}
    }
    println!("UI PASS settings appearance, data, about and general navigation");
    click(450.,177.);
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:slint::platform::Key::Control.into()});
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:slint::platform::Key::Alt.into()});
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:"v".into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:"v".into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:slint::platform::Key::Alt.into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:slint::platform::Key::Control.into()});
    if ui.get_setting_hotkey()!="Ctrl+Alt+V" {return Err("Keyboard chord was handled as text/paste instead of recording a shortcut".into());}
    if ui.get_recording_hotkey() || ui.get_modal()!=2{return Err("Recording did not finish inside settings".into());}
    println!("UI PASS hotkey records Ctrl+Alt+V from keyboard events");
    click(450.,177.);
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:slint::platform::Key::Shift.into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:slint::platform::Key::Shift.into()});
    if !ui.get_recording_hotkey() || ui.get_setting_hotkey()!="Ctrl+Alt+V"{return Err("A modifier-only press changed the saved chord".into());}
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:slint::platform::Key::Escape.into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:slint::platform::Key::Escape.into()});
    if ui.get_recording_hotkey() || ui.get_modal()!=2 || ui.get_setting_hotkey()!="Ctrl+Alt+V"{return Err("Esc did not cancel recording without closing settings".into());}
    click(450.,177.);
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:"z".into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:"z".into()});
    if ui.get_error().is_empty() || !ui.get_recording_hotkey() || ui.get_setting_hotkey()!="Ctrl+Alt+V"{return Err("Plain typing was accepted as a global shortcut".into());}
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:slint::platform::Key::Escape.into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:slint::platform::Key::Escape.into()});
    click(450.,177.);
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:slint::platform::Key::Control.into()});
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:slint::platform::Key::Shift.into()});
    ui.window().dispatch_event(WindowEvent::KeyPressed{text:"~".into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:"~".into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:slint::platform::Key::Shift.into()});
    ui.window().dispatch_event(WindowEvent::KeyReleased{text:slint::platform::Key::Control.into()});
    if ui.get_setting_hotkey()!="Ctrl+Shift+Backquote"{return Err("Shifted backquote was not normalized".into());}
    let snapshot=ui.window().take_snapshot().map_err(|e|e.to_string())?;
    image::save_buffer(profile.join("hotkey-settings.png"),snapshot.as_bytes(),snapshot.width(),snapshot.height(),image::ColorType::Rgba8).map_err(|e|e.to_string())?;
    click(668.,504.);
    if ui.get_modal()!=0 || Settings::load(profile).map_err(|e|e.to_string())?.hotkey!="Ctrl+Shift+Backquote"{return Err("Recorded shortcut was not saved to settings".into());}
    println!("UI PASS modifier-only wait, Esc cancel, plain-key rejection and recorded backquote persistence");
    click(725.,538.);
    if ui.get_modal()!=2 || ui.get_setting_hotkey()!="Ctrl+Shift+Backquote"{return Err("Settings did not reload the recorded shortcut".into());}
    click(708.,52.);
    if ui.get_modal()!=0 {return Err("Modal close button did not close on first click".into());}
    println!("UI PASS modal close on first pointer click");
    click(675.,538.);
    if !ui.get_paused(){return Err("Pause did not respond on first click".into());}
    click(675.,538.);
    if ui.get_paused(){return Err("Resume did not respond on first click".into());}
    println!("UI PASS pause and resume on first pointer click");
    if ui.global::<Theme>().get_keyboard_navigation(){return Err("Pointer activation left a keyboard focus highlight".into());}
    println!("UI PASS mouse actions leave no keyboard focus highlight");
    let themes: Vec<serde_json::Value> = serde_json::from_str(include_str!("../ui/themes.json")).map_err(|e| e.to_string())?;
    let washes = themes.iter().enumerate().filter(|(_, theme)| theme["wash"].is_string());
    if washes.clone().count() != 5 {
        return Err("Expected five wash themes".into());
    }
    let original = Settings::load(profile).map_err(|e| e.to_string())?.theme;
    for (index, theme) in washes
        .chain(themes.iter().enumerate().filter(|(_, theme)| theme["id"].as_str() == Some(original.as_str())))
    {
        click(725., 538.);
        click(90., 150.);
        ui.set_setting_theme(index as i32);
        click(668., 504.);
        let saved = Settings::load(profile).map_err(|e| e.to_string())?;
        if ui.get_modal() != 0
            || Some(saved.theme.as_str()) != theme["id"].as_str()
            || ui.global::<Theme>().get_wash().as_str() != theme["wash"].as_str().unwrap_or_default()
        {
            return Err(format!("Theme was not applied and persisted: {}", theme["id"]));
        }
    }
    println!("UI PASS all five wash themes and original theme apply and persist");
    click(736.,24.);
    if ui.get_window_active(){return Err("Top close button did not hide on first click".into());}
    println!("UI PASS top close on first pointer click");
    Ok(())
}

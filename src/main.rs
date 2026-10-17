#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod commands;
#[allow(dead_code)]
mod search;
mod store;

use commands::ClipboardItem;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, path::PathBuf, rc::Rc, time::{Duration, Instant}};
slint::include_modules!();

struct State {
    store: store::Store,
    all: Vec<ClipboardItem>,
    visible: Vec<ClipboardItem>,
    query: String,
    filter: i32,
}

fn refresh(ui: &NativeWindow, state: &mut State) {
    let began = Instant::now();
    let (results, _) = search::run_search(&state.all, &state.query, "fuzzy");
    state.visible = results.into_iter().map(|r| r.item).filter(|item| match state.filter {
        1 => item.starred, 2 => item.content_type != "image", 3 => item.content_type == "image",
        4 => item.note.as_ref().is_some_and(|note| !note.is_empty()), _ => true,
    }).collect();
    let rows = state.visible.iter().map(|item| ClipRow {
        key: item.id.to_string().into(),
        content: item.content.chars().take(200).collect::<String>().replace(['\n','\r'], " ").into(),
        note: item.note.clone().unwrap_or_default().into(),
        kind: item.content_type.clone().into(),
        source: item.source_app.clone().unwrap_or_default().into(),
        starred: item.starred,
    }).collect::<Vec<_>>();
    ui.set_rows(ModelRc::new(VecModel::from(rows)));
    ui.set_selected_index(0);
    ui.set_total_count(state.all.len() as i32);
    ui.set_starred_count(state.all.iter().filter(|i| i.starred).count() as i32);
    ui.set_image_count(state.all.iter().filter(|i| i.content_type == "image").count() as i32);
    ui.set_text_count(state.all.iter().filter(|i| i.content_type != "image").count() as i32);
    ui.set_note_count(state.all.iter().filter(|i| i.note.as_ref().is_some_and(|n| !n.is_empty())).count() as i32);
    ui.set_status(format!("{} 条记录", state.visible.len()).into());
    println!("search_results={} search_ms={:.3}", state.visible.len(), began.elapsed().as_secs_f64()*1000.0);
}

fn preview(ui: &NativeWindow, state: &State, index: i32) {
    let Some(item) = usize::try_from(index).ok().and_then(|i| state.visible.get(i)) else { return; };
    ui.set_preview_title(format!("记录 {} · {}", item.id, item.source_app.as_deref().unwrap_or("本地")).into());
    ui.set_preview_is_image(item.content_type == "image");
    ui.set_preview_text(item.content.clone().into());
    if item.content_type == "image" {
        match item.image_path.as_ref().map(|p| slint::Image::load_from_path(std::path::Path::new(p))) {
            Some(Ok(image)) => ui.set_preview_image(image),
            _ => { ui.set_status("图片读取失败".into()); return; }
        }
    }
    ui.set_preview_open(true);
}

fn main() {
    if let Err(error) = run() { eprintln!("Native preview failed: {error}"); std::process::exit(1); }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().collect();
    let argument = |name: &str| args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone());
    let renderer = argument("--renderer").unwrap_or_else(|| "software".into());
    let profile = argument("--profile").map(PathBuf::from).map(Ok).unwrap_or_else(store::default_profile)?;
    let store = store::Store::open(&profile)?;
    let all = store.all()?;
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name(renderer.clone()).select()?;
    let ui = NativeWindow::new()?;
    if let (Some(width), Some(height)) = (argument("--width").and_then(|s|s.parse::<f32>().ok()), argument("--height").and_then(|s|s.parse::<f32>().ok())) {
        ui.window().set_size(slint::LogicalSize::new(width, height));
    }
    let state = Rc::new(RefCell::new(State {store, all, visible: Vec::new(), query: String::new(), filter:0}));
    refresh(&ui, &mut state.borrow_mut());
    if let Some(query) = argument("--query") {
        ui.set_query(query.clone().into());
        state.borrow_mut().query = query;
        refresh(&ui, &mut state.borrow_mut());
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_search_changed(move |query| {if let Some(ui)=weak.upgrade() {let mut state=state.borrow_mut();state.query=query.to_string();refresh(&ui,&mut state);}});
    }
    {
        let weak = ui.as_weak(); let state = state.clone();
        ui.on_filter_changed(move |filter| {if let Some(ui)=weak.upgrade() {ui.set_filter(filter);let mut state=state.borrow_mut();state.filter=filter;refresh(&ui,&mut state);}});
    }
    {let weak=ui.as_weak(); ui.on_select_row(move |index| {if let Some(ui)=weak.upgrade() {ui.set_selected_index(index);}});}
    {let weak=ui.as_weak(); let state=state.clone();ui.on_preview_row(move |index| {if let Some(ui)=weak.upgrade() {preview(&ui,&state.borrow(),index);}});}
    {
        let weak=ui.as_weak();let state=state.clone();
        ui.on_star_row(move |index| {if let Some(ui)=weak.upgrade() {
            let mut state=state.borrow_mut();
            let id=usize::try_from(index).ok().and_then(|i|state.visible.get(i)).map(|item|item.id);
            if let Some(id)=id {match state.store.toggle_star(id).and_then(|_|state.store.all()) {
                Ok(items)=>{state.all=items;refresh(&ui,&mut state);},Err(error)=>ui.set_status(format!("收藏失败：{error}").into()),
            }}
        }});
    }
    {let weak=ui.as_weak();ui.on_close_preview(move || {if let Some(ui)=weak.upgrade(){ui.set_preview_open(false);ui.set_preview_image(slint::Image::default());ui.set_preview_text(SharedString::default());}});}
    ui.on_close_app(|| {let _=slint::quit_event_loop();});
    if args.iter().any(|arg| arg == "--about") { ui.set_about_open(true); }
    let scroll_timer = slint::Timer::default();
    if args.iter().any(|arg| arg == "--scroll-benchmark") {
        let weak = ui.as_weak();
        let mut previous = Instant::now();
        let mut intervals = Vec::new();
        scroll_timer.start(slint::TimerMode::Repeated, Duration::from_millis(16), move || {
            let now = Instant::now();
            intervals.push((now - previous).as_secs_f64()*1000.0);
            previous = now;
            if let Some(ui) = weak.upgrade() { ui.invoke_select_row((intervals.len() as i32 * 3) % 500); }
            if intervals.len() == 190 {
                let mut steady = intervals[10..].to_vec();
                steady.sort_by(f64::total_cmp);
                println!("scroll_event_loop_ticks={} median_ms={:.3} p95_ms={:.3} max_ms={:.3}",steady.len(),steady[steady.len()/2],steady[steady.len()*95/100],steady[steady.len()-1]);
                let _ = slint::quit_event_loop();
            }
        });
    }
    if args.iter().any(|arg| arg == "--exercise") {
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(500), move || {
            let ui = weak.upgrade().expect("Live UI");
            ui.invoke_search_changed("中文".into());
            assert!(ui.get_rows().row_count() > 0);
            ui.invoke_search_changed("unmatched_987654321".into());
            assert_eq!(ui.get_rows().row_count(), 0);
            ui.invoke_search_changed("".into());
            ui.invoke_filter_changed(3);
            assert_eq!(ui.get_rows().row_count(), 20);
            ui.invoke_preview_row(0);
            assert!(ui.get_preview_open() && ui.get_preview_is_image());
            ui.invoke_close_preview();
            assert!(!ui.get_preview_open());
            ui.invoke_filter_changed(0);
            let starred = ui.get_rows().row_data(0).unwrap().starred;
            ui.invoke_star_row(0);
            assert_eq!(ui.get_rows().row_data(0).unwrap().starred, !starred);
            ui.invoke_star_row(0);
            assert_eq!(ui.get_rows().row_data(0).unwrap().starred, starred);
            ui.invoke_select_row(100);
            assert_eq!(ui.get_selected_index(), 100);
            ui.invoke_select_row(0);
            println!("ui_callback_exercise=passed chinese_search empty_results image_filter image_preview star_toggle selection");
        });
    }
    let first_frame=Rc::new(std::cell::Cell::new(false));
    let flag=first_frame.clone();
    let _=ui.window().set_rendering_notifier(move |stage,_| {if matches!(stage, slint::RenderingState::AfterRendering) && !flag.replace(true) {println!("first_frame_ms={:.3}",started.elapsed().as_secs_f64()*1000.0);}});
    if let Some(index)=argument("--preview-index").and_then(|i|i.parse::<i32>().ok()) {preview(&ui,&state.borrow(),index);}
    if let Some(seconds)=argument("--close-preview-after").and_then(|s|s.parse::<u64>().ok()) {
        let weak=ui.as_weak();
        slint::Timer::single_shot(Duration::from_secs(seconds), move || {if let Some(ui)=weak.upgrade(){ui.invoke_close_preview();}});
    }
    if let Some(snapshot)=argument("--snapshot") {
        let weak=ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(1200),move || {if let Some(ui)=weak.upgrade() {
            match ui.window().take_snapshot() {
                Ok(pixels)=>{if let Err(error)=image::save_buffer(&snapshot,pixels.as_bytes(),pixels.width(),pixels.height(),image::ColorType::Rgba8){eprintln!("snapshot error: {error}");} else {println!("snapshot_saved={snapshot}");}},
                Err(error)=>eprintln!("snapshot error: {error}"),
            }
        }});
    }
    if let Some(seconds)=argument("--exit-after").and_then(|s|s.parse::<u64>().ok()) {slint::Timer::single_shot(Duration::from_secs(seconds),||{let _=slint::quit_event_loop();});}
    if let Some(seconds)=argument("--hide-after").and_then(|s|s.parse::<u64>().ok()) {let weak=ui.as_weak();slint::Timer::single_shot(Duration::from_secs(seconds),move ||{if let Some(ui)=weak.upgrade(){let _=ui.hide();}});}
    println!("renderer={renderer} fixture_count={} profile={}",state.borrow().all.len(),profile.display());
    ui.show()?;
    if argument("--hide-after").is_some() { slint::run_event_loop_until_quit()?; }
    else { slint::run_event_loop()?; }
    Ok(())
}

use crate::{
    JobStatus, MainWindow, conversion, editor,
    encoder::Cancel,
    job_queue::{self, Queue},
    language::Language,
    settings,
    windows::TaskbarProgress,
};
use slint::{
    ComponentHandle, LogicalPosition, Model,
    platform::{
        EventLoopProxy, Platform, PointerEventButton, WindowAdapter, WindowEvent,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};
use std::{
    path::Path,
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
};

type Event = Box<dyn FnOnce() + Send>;

struct HeadlessPlatform(Rc<MinimalSoftwareWindow>, mpsc::Sender<Event>);

impl Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(HeadlessProxy(self.1.clone())))
    }
}

struct HeadlessProxy(mpsc::Sender<Event>);

impl EventLoopProxy for HeadlessProxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, event: Event) -> Result<(), slint::EventLoopError> {
        self.0
            .send(event)
            .map_err(|_| slint::EventLoopError::EventLoopTerminated)
    }
}

#[test]
fn dropped_files_render_in_queue() {
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(render_dropped_files)
        .unwrap()
        .join()
        .unwrap();
}

fn render_dropped_files() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let (send, events) = mpsc::channel();
    slint::platform::set_platform(Box::new(HeadlessPlatform(window.clone(), send))).unwrap();
    let ui = MainWindow::new().unwrap();
    let directory =
        std::env::temp_dir().join(format!("videoencoder-ui-drop-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let settings_path = directory.join("settings.json");
    std::fs::write(&settings_path, r#"{"encoder":0}"#).unwrap();
    settings::setup(&ui, settings_path.clone());
    assert_eq!(Language::current(&ui), Language::system());
    std::fs::write(
        &settings_path,
        r#"{"encoder":0,"language":"EN","output_folder":"encode"}"#,
    )
    .unwrap();
    let settings = settings::setup(&ui, settings_path.clone());
    assert_eq!(Language::current(&ui), Language::En);
    assert_eq!(ui.get_conversion_output_folder(), "encode");
    let workers = Arc::new(Mutex::new(Vec::new()));
    let queue = Queue::new(&ui, Cancel::default(), workers.clone());
    let taskbar = TaskbarProgress::new();
    conversion::setup(
        &ui,
        Cancel::default(),
        Cancel::default(),
        workers.clone(),
        taskbar.clone(),
    );
    job_queue::setup(
        &ui,
        queue.clone(),
        Cancel::default(),
        workers.clone(),
        taskbar.clone(),
    );
    crate::merge::setup(&ui, Cancel::default(), workers.clone(), taskbar.clone());
    let preview = editor::setup(&ui, queue.clone(), Cancel::default(), workers, taskbar);
    ui.set_ffmpeg_path("".into());
    window.set_size(slint::PhysicalSize::new(900, 800));
    ui.show().unwrap();
    let mut pixels = vec![slint::Rgb8Pixel::default(); 900 * 800];
    let mut render = || {
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, 900);
        });
        pixels[345 * 900 + 250..345 * 900 + 650].to_vec()
    };
    let click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    let before_about = render();
    click(450.0, 34.0);
    assert_ne!(render(), before_about);
    // The padding below the close button is still inside the popup.
    click(320.0, 552.0);
    assert_ne!(render(), before_about);
    click(450.0, 532.0);
    assert_eq!(render(), before_about);
    click(450.0, 34.0);
    assert_ne!(render(), before_about);
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: slint::platform::Key::Escape.into(),
    });
    assert_eq!(render(), before_about);
    ui.set_cut_mode(1);
    assert_eq!(ui.get_conversion_format(), 2);
    let toggle_language = || click(812.0, 34.0);
    toggle_language();
    render();
    assert!(ui.get_korean());
    assert_eq!(ui.get_cut_mode(), 1);
    assert_eq!(ui.get_conversion_format(), 2);
    assert!(!ui.get_dark_mode());
    ui.set_conversion_format(1);
    ui.set_conversion_mode(1);
    ui.set_conversion_suffix("_convert".into());
    ui.set_conversion_output_folder("convert".into());
    ui.set_image_format(7);
    ui.set_image_lossless(true);
    ui.set_image_quality(78.0);
    ui.set_image_compression(2);
    settings.save(&ui).unwrap();
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    assert_eq!(saved["language"], "KO");
    assert_eq!(saved["conversion_format"], 1);
    assert_eq!(saved["output_folder"], "encode");
    assert_eq!(saved["conversion_output_folder"], "convert");
    ui.set_conversion_format(2);
    ui.set_conversion_mode(0);
    ui.set_conversion_suffix("".into());
    ui.set_conversion_output_folder("".into());
    ui.set_image_format(0);
    ui.set_image_lossless(false);
    ui.set_image_quality(90.0);
    ui.set_image_compression(1);
    settings::setup(&ui, settings_path.clone());
    ui.set_ffmpeg_path("".into());
    toggle_language();
    render();
    assert!(!ui.get_korean());
    assert_eq!(ui.get_cut_mode(), 1);
    assert_eq!(ui.get_conversion_format(), 1);
    assert_eq!(ui.get_conversion_mode(), 1);
    assert_eq!(ui.get_conversion_suffix(), "_convert");
    assert_eq!(ui.get_output_folder(), "encode");
    assert_eq!(ui.get_conversion_output_folder(), "convert");
    assert_eq!(ui.get_image_format(), 7);
    assert!(ui.get_image_lossless());
    assert_eq!(ui.get_image_quality(), 78.0);
    assert_eq!(ui.get_image_compression(), 2);
    ui.set_conversion_mode(0);
    ui.set_conversion_suffix("".into());
    ui.set_conversion_format(0);
    let path = directory.join(format!(
        "긴 파일명_日本語_{}.mp4",
        "long_filename_".repeat(10)
    ));
    std::fs::write(&path, []).unwrap();
    ui.invoke_files_dropped(path.to_string_lossy().as_ref().into());
    assert_eq!(queue.files.row_count(), 1);
    assert_eq!(ui.get_job_list().row_count(), 1);
    render();
    ui.invoke_files_dropped(directory.to_string_lossy().as_ref().into());
    assert_eq!(queue.files.row_count(), 2);
    render();
    ui.invoke_move_job(0, 1);
    render();
    ui.invoke_remove_job(0);
    assert_eq!(ui.get_job_list().row_count(), 1);
    render();
    window.set_size(slint::PhysicalSize::new(800, 760));
    render();
    let pending_path = path.with_file_name("pending.mp4");
    queue.add_files(&ui, vec![pending_path.clone()]);
    let encoding_jobs = ui.get_job_list();
    let mut completed_job = encoding_jobs.row_data(0).unwrap();
    completed_job.status = JobStatus::Done;
    encoding_jobs.set_row_data(0, completed_job);
    ui.set_selected_index(1);
    ui.invoke_remove_completed_jobs();
    assert_eq!(ui.get_selected_index(), 0);
    assert_eq!(encoding_jobs.row_count(), 1);
    assert_eq!(
        encoding_jobs.row_data(0).unwrap().status,
        JobStatus::Waiting
    );
    assert_eq!(queue.files.row_count(), 1);
    assert_eq!(
        queue.files.row_data(0).unwrap().as_str(),
        pending_path.to_str().unwrap()
    );
    ui.invoke_clear_list();
    assert_eq!(ui.get_job_list().row_count(), 0);
    render();
    ui.set_active_tab(2);
    assert!(ui.get_merge_tab_active());
    let ten = directory.join("clip10.mp4");
    let two = directory.join("clip2.mp4");
    std::fs::write(&ten, []).unwrap();
    std::fs::write(&two, []).unwrap();
    ui.invoke_files_dropped(
        format!("{}|{}|{}", ten.display(), two.display(), ten.display()).into(),
    );
    assert_eq!(ui.get_merge_files().row_count(), 2);
    assert_eq!(
        ui.get_merge_files().row_data(0).unwrap().as_str(),
        two.to_str().unwrap()
    );
    render();
    ui.invoke_sort_merge();
    assert_eq!(
        ui.get_merge_files().row_data(0).unwrap().as_str(),
        ten.to_str().unwrap()
    );
    ui.invoke_remove_merge(0);
    assert_eq!(ui.get_merge_files().row_count(), 1);
    ui.invoke_clear_merge();
    assert_eq!(ui.get_merge_files().row_count(), 0);
    std::fs::remove_file(two).unwrap();
    std::fs::remove_file(ten).unwrap();
    ui.set_active_tab(3);
    assert!(ui.get_conversion_tab_active());
    let other = directory.join("second.gif");
    std::fs::write(&other, []).unwrap();
    ui.invoke_files_dropped(format!("{}|{}", path.display(), other.display()).into());
    assert_eq!(ui.get_conversion_jobs().row_count(), 2);
    assert_eq!(
        ui.get_conversion_jobs().row_data(0).unwrap().path.as_str(),
        path.to_string_lossy()
    );
    assert_eq!(queue.files.row_count(), 0);
    ui.invoke_move_conversion_job(0, 1);
    assert_eq!(
        ui.get_conversion_jobs().row_data(0).unwrap().path.as_str(),
        other.to_string_lossy()
    );
    ui.set_ffmpeg_path("ffmpeg".into());
    ui.set_conversion_mode(1);
    render();
    ui.set_conversion_suffix("/invalid".into());
    ui.invoke_start_conversion(false);
    assert!(ui.get_conversion_status().english.contains("suffix"));
    ui.set_conversion_mode(0);
    ui.set_conversion_suffix("".into());
    ui.set_conversion_height("0".into());
    ui.invoke_start_conversion(false);
    assert!(!ui.get_conversion_busy());
    assert!(ui.get_conversion_status().korean.contains("세로"));
    assert!(ui.get_conversion_status().english.contains("Height"));
    render();
    ui.invoke_remove_conversion_job(0);
    assert_eq!(ui.get_conversion_jobs().row_count(), 1);
    ui.invoke_clear_conversion_list();
    assert_eq!(ui.get_conversion_jobs().row_count(), 0);
    if std::env::var_os("VIDEOENCODER_TEST_BATCH").is_some() {
        check_conversion_batch(&ui, &events);
        render();
    }
    ui.set_active_tab(0);
    check_named_presets(&ui, &settings_path);
    ui.set_dark_mode(true);
    click(400.0, 34.0);
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: slint::platform::Key::Escape.into(),
    });
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(400.0, 20.0),
    });
    render();
    assert_eq!(pixels[20 * 900 + 400], pixels[20 * 900 + 200]);
    ui.hide().unwrap();
    preview.stop_playback();
    std::fs::remove_file(path).unwrap();
    std::fs::remove_file(other).unwrap();
    std::fs::remove_file(settings_path).unwrap();
    std::fs::remove_dir(directory).unwrap();
}

fn check_named_presets(ui: &MainWindow, path: &Path) {
    let read_settings =
        || -> serde_json::Value { serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap() };
    let settings = settings::setup(ui, path.to_owned());
    slint::platform::update_timers_and_animations();
    ui.set_korean(false);
    ui.set_encoder_index(0);
    ui.set_crf_value(24.0);
    ui.set_output_suffix("_cpu".into());
    ui.set_conversion_format(1);
    ui.set_conversion_output_folder("preset-convert".into());
    ui.set_preset_name("  고화질  ".into());
    ui.invoke_save_preset();
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_preset_index(), 1);
    assert_eq!(ui.get_preset_names().row_data(0).unwrap(), "-");
    assert_eq!(ui.get_preset_names().row_data(1).unwrap(), "고화질");
    assert_eq!(read_settings()["presets"][0]["options"]["crf"], 24.0);

    ui.set_encoder_index(1);
    ui.set_cq_value(28.0);
    ui.set_conversion_output_folder("".into());
    ui.set_preset_name("NVENC".into());
    ui.invoke_save_preset();
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_preset_index(), 2);
    assert_eq!(ui.get_preset_names().row_count(), 3);

    ui.set_korean(true);
    ui.invoke_select_preset(1);
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_preset_index(), 1);
    assert!(ui.get_korean());
    assert_eq!(ui.get_encoder_index(), 0);
    assert_eq!(ui.get_output_suffix(), "_cpu");
    assert_eq!(ui.get_conversion_format(), 1);
    assert_eq!(ui.get_conversion_output_folder(), "preset-convert");
    assert_eq!(ui.get_preset_name(), "고화질");

    ui.set_crf_value(22.0);
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_preset_index(), 0);
    assert_eq!(ui.get_preset_name(), "고화질");
    ui.invoke_delete_preset();
    assert_eq!(ui.get_preset_names().row_count(), 3);

    ui.invoke_save_preset();
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_preset_index(), 1);
    assert_eq!(ui.get_preset_names().row_count(), 3);
    assert_eq!(read_settings()["presets"][0]["options"]["crf"], 22.0);

    ui.set_crf_value(31.0);
    settings.save(ui).unwrap();
    assert_eq!(read_settings()["presets"].as_array().unwrap().len(), 2);
    settings::setup(ui, path.to_owned());
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_crf_value(), 31.0);
    assert_eq!(ui.get_preset_names().row_data(2).unwrap(), "NVENC");
    ui.invoke_select_preset(1);
    assert_eq!(ui.get_crf_value(), 22.0);
    ui.invoke_select_preset(2);
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_preset_index(), 2);
    assert_eq!(ui.get_encoder_index(), 1);
    assert_eq!(ui.get_cq_value(), 28.0);
    assert!(ui.get_conversion_output_folder().is_empty());

    ui.set_conversion_format(0);
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_preset_index(), 0);
    ui.invoke_select_preset(1);
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_preset_index(), 1);
    ui.invoke_reset_options();
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_preset_index(), 0);

    ui.invoke_select_preset(1);
    slint::platform::update_timers_and_animations();
    ui.invoke_delete_preset();
    assert_eq!(ui.get_preset_index(), 0);
    assert!(ui.get_preset_name().is_empty());
    assert_eq!(ui.get_crf_value(), 22.0);
    assert_eq!(ui.get_preset_names().row_data(1).unwrap(), "NVENC");
    let saved = read_settings();
    assert_eq!(saved["presets"].as_array().unwrap().len(), 1);
    assert_eq!(saved["presets"][0]["name"], "NVENC");

    settings::setup(ui, path.to_owned());
    slint::platform::update_timers_and_animations();
    assert_eq!(ui.get_preset_names().row_count(), 2);
    ui.invoke_select_preset(1);
    assert_eq!(ui.get_cq_value(), 28.0);
    ui.invoke_delete_preset();
    assert_eq!(ui.get_preset_names().row_count(), 1);
    assert!(read_settings().get("presets").is_none());
}

fn check_conversion_batch(ui: &MainWindow, events: &mpsc::Receiver<Event>) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _runtime_guard = runtime.enter();
    let scratch = crate::encoder::integration_tests::TestDir::new();
    let converted = scratch.0.join("converted");
    std::fs::create_dir(&converted).unwrap();
    let sources = [scratch.0.join("first.mkv"), scratch.0.join("second.mkv")];
    for (source, size) in sources.iter().zip(["96x64", "64x48"]) {
        let fixture = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size={size}:rate=10:duration=0.4"))
            .args(["-c:v", "ffv1"])
            .arg(source)
            .output()
            .unwrap();
        assert!(
            fixture.status.success(),
            "{}",
            String::from_utf8_lossy(&fixture.stderr)
        );
    }
    let invalid = scratch.0.join("invalid.mkv");
    std::fs::write(&invalid, []).unwrap();
    ui.set_active_tab(0);
    ui.invoke_files_dropped(format!("{}|{}", sources[0].display(), sources[1].display()).into());
    let encoding_jobs = ui.get_job_list();
    assert_eq!(encoding_jobs.row_count(), 2);
    ui.invoke_move_job(0, 1);
    while encoding_jobs
        .iter()
        .any(|job| job.source_info.korean == "원본 정보 읽는 중…")
    {
        events
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()();
    }
    assert_eq!(
        encoding_jobs.row_data(0).unwrap().source_info.english,
        "64 × 48 px · 00:00:00.400"
    );
    assert_eq!(
        encoding_jobs.row_data(1).unwrap().source_info.english,
        "96 × 64 px · 00:00:00.400"
    );
    ui.set_active_tab(3);
    ui.set_conversion_height("".into());
    ui.set_conversion_width("48".into());
    ui.set_output_folder(scratch.0.to_string_lossy().as_ref().into());
    ui.set_conversion_output_folder(converted.to_string_lossy().as_ref().into());
    ui.invoke_files_dropped(
        format!(
            "{}|{}|{}",
            sources[0].display(),
            invalid.display(),
            sources[1].display()
        )
        .into(),
    );
    let jobs = ui.get_conversion_jobs();
    assert_eq!(jobs.row_count(), 3);
    ui.invoke_move_conversion_job(2, -1);
    while jobs
        .iter()
        .any(|job| job.source_info.korean == "원본 정보 읽는 중…")
    {
        events
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()();
    }
    assert_eq!(
        jobs.row_data(0).unwrap().source_info.english,
        "96 × 64 px · 00:00:00.400"
    );
    assert_eq!(
        jobs.row_data(1).unwrap().source_info.english,
        "64 × 48 px · 00:00:00.400"
    );
    ui.invoke_move_conversion_job(2, -1);
    ui.invoke_start_conversion(false);
    assert!(ui.get_conversion_busy());
    while ui.get_conversion_busy() {
        events
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()();
    }
    assert_eq!(jobs.row_data(0).unwrap().status, JobStatus::Done);
    assert_eq!(jobs.row_data(1).unwrap().status, JobStatus::Failed);
    assert_eq!(jobs.row_data(2).unwrap().status, JobStatus::Done);
    assert!(converted.join("first.gif").is_file());
    assert!(converted.join("second.gif").is_file());
    assert!(!scratch.0.join("first.gif").exists());

    ui.set_output_folder(scratch.0.join("encoding").to_string_lossy().as_ref().into());
    slint::platform::update_timers_and_animations();
    assert_eq!(jobs.row_data(0).unwrap().status, JobStatus::Done);
    for change_option in [
        (|ui: &MainWindow| ui.set_conversion_format(2)) as fn(&MainWindow),
        |ui| ui.set_conversion_width("40".into()),
        |ui| ui.set_conversion_height("32".into()),
    ] {
        change_option(ui);
        slint::platform::update_timers_and_animations();
        assert_eq!(jobs.row_data(0).unwrap().status, JobStatus::Waiting);
        assert!(jobs.row_data(0).unwrap().detail.english.is_empty());
        assert_eq!(jobs.row_data(1).unwrap().status, JobStatus::Failed);
        assert_eq!(jobs.row_data(2).unwrap().status, JobStatus::Waiting);
        assert_eq!(ui.get_conversion_progress(), 0.0);
        ui.invoke_start_conversion(false);
        assert!(ui.get_conversion_busy());
        while ui.get_conversion_busy() {
            events
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()();
        }
        assert_eq!(jobs.row_data(0).unwrap().status, JobStatus::Done);
        assert_eq!(jobs.row_data(2).unwrap().status, JobStatus::Done);
    }
    assert!(converted.join("first.avif").is_file());
    assert!(converted.join("first (2).avif").is_file());

    ui.invoke_remove_completed_conversion_jobs();
    assert_eq!(jobs.row_count(), 1);
    assert_eq!(jobs.row_data(0).unwrap().status, JobStatus::Failed);
    assert!(converted.join("first.avif").is_file());
    assert!(converted.join("second.avif").is_file());

    let images = scratch.0.join("images");
    std::fs::create_dir(&images).unwrap();
    image::RgbImage::new(20, 12)
        .save(images.join("picture.png"))
        .unwrap();
    std::fs::write(images.join("video.mp4"), []).unwrap();
    ui.invoke_clear_conversion_list();
    ui.set_conversion_mode(1);
    ui.set_image_format(7);
    ui.set_image_lossless(true);
    ui.set_conversion_suffix("_still".into());
    ui.set_conversion_output_folder("".into());
    ui.invoke_files_dropped(images.to_string_lossy().as_ref().into());
    assert_eq!(jobs.row_count(), 1);
    ui.invoke_start_conversion(false);
    assert!(ui.get_conversion_busy());
    while ui.get_conversion_busy() {
        events
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()();
    }
    assert_eq!(jobs.row_data(0).unwrap().status, JobStatus::Done);
    assert!(images.join("picture_still.jxl").is_file());
}

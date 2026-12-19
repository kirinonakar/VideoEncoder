use crate::{
    LocalizedText, MainWindow,
    encoder::{self, Cancel, Progress},
    language::{diagnostic, message},
    output,
    probe::{self, Media, Stream},
    windows::TaskbarProgress,
};
use anyhow::{Context, Result, ensure};
use slint::{ComponentHandle, Model, SharedString, VecModel};
use std::{
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::{process::Command, task::JoinHandle};

fn audio(media: &Media) -> impl Iterator<Item = &Stream> {
    media.streams.iter().filter(|s| s.codec_type == "audio")
}

// The concat demuxer uses stream indices and the first input's time bases.
fn compatible(a: &Stream, b: &Stream) -> bool {
    a.index == b.index
        && a.codec_name == b.codec_name
        && a.time_base == b.time_base
        && a.extradata_hash == b.extradata_hash
        && a.width == b.width
        && a.height == b.height
        && a.pix_fmt == b.pix_fmt
        && a.sample_aspect_ratio == b.sample_aspect_ratio
        && a.side_data_list.iter().find_map(|s| s.rotation)
            == b.side_data_list.iter().find_map(|s| s.rotation)
        && a.sample_rate == b.sample_rate
        && a.channels == b.channels
        && a.channel_layout == b.channel_layout
}

fn manifest(files: &[PathBuf]) -> Result<tempfile::NamedTempFile> {
    let mut list = tempfile::NamedTempFile::new()?;
    writeln!(list, "ffconcat version 1.0")?;
    for path in files {
        let absolute = std::path::absolute(path)?;
        let name = absolute
            .to_str()
            .filter(|s| !s.contains(['\r', '\n']))
            .context(message!(
                "Unsupported file name",
                "지원하지 않는 파일명입니다"
            ))?;
        #[cfg(windows)]
        let name = name.replace('\\', "/");
        writeln!(list, "file 'file:{}'", name.replace('\'', "'\\''"))?;
    }
    list.flush()?;
    Ok(list)
}

fn reencode(cmd: &mut Command, files: &[PathBuf], media: &[Media]) -> Result<()> {
    let first = media[0].video()?;
    let (mut w, mut h) = (
        first.width.next_multiple_of(2),
        first.height.next_multiple_of(2),
    );
    if first
        .side_data_list
        .iter()
        .any(|s| s.rotation.is_some_and(|r| r.abs() % 180.0 == 90.0))
    {
        std::mem::swap(&mut w, &mut h);
    }
    let sound = media.iter().any(|m| audio(m).next().is_some());
    let mut graph = String::new();
    let mut pads = String::new();
    for (i, m) in media.iter().enumerate() {
        cmd.arg("-i").arg(&files[i]);
        let v = m.video()?.index;
        graph += &format!(
            "[{i}:{v}]setpts=PTS-STARTPTS,scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,format=yuv420p[v{i}];"
        );
        pads += &format!("[v{i}]");
        if sound {
            if let Some(a) = audio(m).next() {
                graph += &format!(
                    "[{i}:{}]asetpts=PTS-STARTPTS,aresample=48000,aformat=channel_layouts=stereo[a{i}];",
                    a.index
                );
            } else {
                let duration = m.duration();
                ensure!(
                    duration > 0.0,
                    message!("Unknown video duration", "영상 길이를 확인할 수 없습니다")
                );
                graph += &format!("anullsrc=r=48000:cl=stereo:d={duration}[a{i}];");
            }
            pads += &format!("[a{i}]");
        }
    }
    graph += &format!(
        "{pads}concat=n={}:v=1:a={}[v]",
        files.len(),
        u8::from(sound)
    );
    if sound {
        graph += "[a]";
    }
    cmd.args([
        "-filter_complex",
        &graph,
        "-map",
        "[v]",
        "-c:v",
        "libx264",
        "-crf",
        "18",
        "-fps_mode",
        "vfr",
    ]);
    if sound {
        cmd.args(["-map", "[a]", "-c:a", "aac", "-b:a", "192k"]);
    }
    Ok(())
}

struct Job {
    ffmpeg: String,
    files: Vec<PathBuf>,
    folder: PathBuf,
    fallback: bool,
}

impl Job {
    async fn run(
        &self,
        cancel: &Cancel,
        status: impl Fn(LocalizedText),
        progress: impl Fn(Progress),
    ) -> Result<PathBuf> {
        let files = &self.files;
        ensure!(
            files.len() >= 2,
            message!("Add at least two videos", "영상을 두 개 이상 추가하세요")
        );
        ensure!(
            !self.ffmpeg.is_empty(),
            message!(
                "Select FFmpeg on the Encode tab",
                "인코딩 탭에서 FFmpeg를 선택하세요"
            )
        );
        let mut media: Vec<Media> = Vec::new();
        let mut copy = true;
        for (i, path) in files.iter().enumerate() {
            ensure!(!cancel.stopped(), message!("Cancelled", "취소됨"));
            status(message!(
                "Checking {}/{}",
                "호환성 확인 중 {}/{}",
                i + 1,
                files.len()
            ));
            let m = probe::analyze(&self.ffmpeg, path, cancel)
                .await
                .with_context(|| path.display().to_string())?;
            let video = m.video().with_context(|| path.display().to_string())?;
            if let Some(first) = media.first() {
                if !compatible(first.video()?, video)
                    || audio(first).count() != audio(&m).count()
                    || !audio(first).zip(audio(&m)).all(|(a, b)| compatible(a, b))
                {
                    ensure!(
                        self.fallback,
                        message!(
                            "Cannot stream copy {}. Video or audio settings differ. Enable re-encoding to merge.",
                            "무인코딩 불가 · {}의 영상 또는 오디오 설정이 다릅니다. 재인코딩을 허용하면 합칠 수 있습니다.",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        )
                    );
                    copy = false;
                }
            }
            media.push(m);
        }
        let mut cmd = encoder::command(&self.ffmpeg);
        cmd.args([
            "-hide_banner",
            "-nostdin",
            "-nostats",
            "-y",
            "-loglevel",
            "error",
        ]);
        let list;
        let ext = if copy {
            status(message!(
                "Merging without re-encoding",
                "무인코딩으로 합치는 중"
            ));
            list = manifest(files)?;
            cmd.args([
                "-f",
                "concat",
                "-safe",
                "0",
                "-protocol_whitelist",
                "file",
                "-i",
            ])
            .arg(list.path())
            .arg("-map")
            .arg(format!("0:{}", media[0].video()?.index))
            .args(["-map", "0:a?", "-c", "copy"]);
            match files[0]
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase()
                .as_str()
            {
                "mp4" | "m4v" => "mp4",
                "mov" => "mov",
                "webm" => "webm",
                _ => "mkv",
            }
        } else {
            status(message!(
                "Merging with H.264 encoding",
                "H.264로 재인코딩하여 합치는 중"
            ));
            // Stream copy needs FFmpeg's timestamp correction for overlapping AAC priming packets.
            cmd.arg("-xerror");
            reencode(&mut cmd, files, &media)?;
            "mp4"
        };
        let folder = output::directory(&files[0], &self.folder);
        std::fs::create_dir_all(folder)?;
        let stem = files[0].file_stem().unwrap_or_default().to_string_lossy();
        let target = folder.join(format!("{stem}_merged.{ext}"));
        encoder::run_to_output(
            cmd,
            &target,
            media.iter().map(Media::duration).sum(),
            cancel,
            progress,
        )
        .await
    }
}

fn paths(ui: &MainWindow) -> Vec<PathBuf> {
    ui.get_merge_files()
        .iter()
        .map(|s| PathBuf::from(s.as_str()))
        .collect()
}

fn refresh(ui: &MainWindow, mut files: Vec<PathBuf>) {
    fn name(p: &std::path::Path) -> &str {
        p.file_name().and_then(|s| s.to_str()).unwrap_or_default()
    }
    files.sort_by(|a, b| natord::compare_ignore_case(name(a), name(b)).then_with(|| a.cmp(b)));
    files.dedup();
    if ui.get_merge_descending() {
        files.reverse();
    }
    let rows: Vec<SharedString> = files
        .iter()
        .map(|p| p.to_string_lossy().as_ref().into())
        .collect();
    ui.set_merge_files(VecModel::from_slice(&rows));
    ui.set_merge_status(Default::default());
    ui.set_merge_progress(0.0);
}

const VIDEO: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "avi", "wmv", "webm", "flv", "mpg", "mpeg", "ts", "mts", "m2ts",
];

fn add(ui: &MainWindow, inputs: impl IntoIterator<Item = PathBuf>) {
    let mut files = paths(ui);
    let supported = |p: &PathBuf| {
        p.is_file()
            && p.extension()
                .is_some_and(|ext| VIDEO.iter().any(|v| ext.eq_ignore_ascii_case(v)))
    };
    for path in inputs {
        if path.is_dir() {
            if let Ok(entries) = std::fs::read_dir(path) {
                files.extend(entries.flatten().map(|e| e.path()).filter(supported));
            }
        } else if supported(&path) {
            files.push(path);
        }
    }
    refresh(ui, files);
}

pub fn setup(
    ui: &MainWindow,
    cancel: Cancel,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
    taskbar: TaskbarProgress,
) {
    let weak = ui.as_weak();
    let idle = move || weak.upgrade().filter(|ui| !ui.get_merge_busy());
    let window = idle.clone();
    ui.on_merge_files_dropped(move |s| {
        if let Some(ui) = window() {
            add(&ui, s.split('|').map(PathBuf::from));
        }
    });
    let window = idle.clone();
    ui.on_pick_merge_files(move || {
        if let Some(ui) = window() {
            if let Some(files) = rfd::FileDialog::new()
                .add_filter("Video", VIDEO)
                .pick_files()
            {
                add(&ui, files);
            }
        }
    });
    let window = idle.clone();
    ui.on_pick_merge_folder(move || {
        if let Some(ui) = window() {
            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                add(&ui, [path]);
            }
        }
    });
    let window = idle.clone();
    ui.on_choose_merge_output(move || {
        if let Some(ui) = window() {
            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                ui.set_merge_folder(path.to_string_lossy().as_ref().into());
            }
        }
    });
    let window = idle.clone();
    ui.on_sort_merge(move || {
        if let Some(ui) = window() {
            ui.set_merge_descending(!ui.get_merge_descending());
            refresh(&ui, paths(&ui));
        }
    });
    let window = idle.clone();
    ui.on_remove_merge(move |index| {
        if let Some(ui) = window() {
            let mut files = paths(&ui);
            if (index as usize) < files.len() {
                files.remove(index as usize);
                refresh(&ui, files);
            }
        }
    });
    let window = idle.clone();
    ui.on_clear_merge(move || {
        if let Some(ui) = window() {
            refresh(&ui, vec![]);
        }
    });
    let stop = cancel.clone();
    ui.on_cancel_merge(move || stop.stop());
    ui.on_start_merge(move || {
        let Some(ui) =
            idle().filter(|ui| ui.get_jobs_idle() && ui.get_merge_files().row_count() >= 2)
        else {
            return;
        };
        let job = Job {
            ffmpeg: ui.get_ffmpeg_path().into(),
            files: paths(&ui),
            folder: PathBuf::from(ui.get_merge_folder().as_str().trim()),
            fallback: ui.get_merge_fallback(),
        };
        cancel.reset();
        ui.set_merge_busy(true);
        ui.set_merge_progress(0.0);
        let weak = ui.as_weak();
        let cancel = cancel.clone();
        let taskbar = taskbar.clone();
        let worker = tokio::spawn(async move {
            taskbar.set_progress(0.0);
            let result = job
                .run(
                    &cancel,
                    |s| {
                        let _ = weak.upgrade_in_event_loop(move |ui| ui.set_merge_status(s));
                    },
                    |p| {
                        taskbar.set_progress(p.fraction);
                        let _ =
                            weak.upgrade_in_event_loop(move |ui| ui.set_merge_progress(p.fraction));
                    },
                )
                .await;
            taskbar.clear();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_merge_busy(false);
                ui.set_merge_status(match result {
                    Ok(path) => {
                        ui.set_merge_progress(1.0);
                        message!("Saved · {}", "합치기 완료 · {}", path.display())
                    }
                    Err(_) if cancel.stopped() => message!("Cancelled", "합치기 취소됨"),
                    Err(e) => diagnostic(&e),
                });
            });
        });
        let mut handles = workers.lock().unwrap();
        handles.retain(|h| !h.is_finished());
        handles.push(worker);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    async fn fixture(path: &Path, color: &str, size: &str, sound: bool) {
        let mut cmd = encoder::command("ffmpeg");
        cmd.args(["-v", "error", "-f", "lavfi", "-i"])
            .arg(format!("color={color}:s={size}:r=10:d=0.5"));
        if sound {
            cmd.args(["-f", "lavfi", "-i", "sine=d=0.5", "-c:a", "aac"]);
        }
        let out = cmd
            .args(["-c:v", "libx264"])
            .arg(path)
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    async fn packets(path: &Path) -> Vec<u8> {
        let out = encoder::command("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args([
                "-map",
                "0:v",
                "-c",
                "copy",
                "-bsf:v",
                "h264_mp4toannexb",
                "-f",
                "h264",
                "pipe:1",
            ])
            .output()
            .await
            .unwrap();
        assert!(out.status.success() && !out.stdout.is_empty());
        out.stdout
    }

    #[tokio::test]
    #[ignore = "requires FFmpeg with libx264 and ffprobe"]
    async fn merge_copy_and_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("영상 '2.mp4");
        let b = dir.path().join("영상 10.mp4");
        let c = dir.path().join("silent.mp4");
        fixture(&a, "red", "96x64", true).await;
        fixture(&b, "blue", "96x64", true).await;
        fixture(&c, "green", "64x48", false).await;
        let mut job = Job {
            ffmpeg: "ffmpeg".into(),
            files: vec![a.clone(), b.clone()],
            folder: PathBuf::new(),
            fallback: false,
        };
        let cancel = Cancel::default();
        let copied = job.run(&cancel, |_| {}, |_| {}).await.unwrap();
        let expected = [packets(&a).await, packets(&b).await].concat();
        assert_eq!(packets(&copied).await, expected);
        let info = probe::analyze("ffmpeg", &copied, &cancel).await.unwrap();
        assert!((info.duration() - 1.0).abs() < 0.1);
        assert_eq!(audio(&info).count(), 1);
        job.files[1] = c;
        assert!(job.run(&cancel, |_| {}, |_| {}).await.is_err());
        job.fallback = true;
        let encoded = job.run(&cancel, |_| {}, |_| {}).await.unwrap();
        assert_ne!(encoded, copied);
        let info = probe::analyze("ffmpeg", &encoded, &cancel).await.unwrap();
        assert_eq!(info.video().unwrap().width, 96);
        assert!((info.duration() - 1.0).abs() < 0.1);
        assert_eq!(audio(&info).count(), 1);
    }
}

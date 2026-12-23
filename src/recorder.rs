use std::{
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use device_query::{DeviceQuery, DeviceState};
use image::{
    RgbaImage,
    imageops::{self, FilterType},
};
use xcap::Monitor;

#[derive(Clone)]
pub struct MonitorInfo {
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

impl MonitorInfo {
    pub fn label(&self) -> String {
        let primary = if self.is_primary { " (primary)" } else { "" };
        format!("{} · {}×{}{}", self.name, self.width, self.height, primary)
    }
}

pub struct RecordingOptions {
    pub monitor_id: u32,
    pub fps: u32,
    pub auto_zoom: bool,
    pub output: PathBuf,
}

pub enum RecordingEvent {
    Finished(Result<PathBuf, String>),
}

pub fn list_monitors() -> Result<Vec<MonitorInfo>, String> {
    Monitor::all()
        .map_err(|error| format!("Could not enumerate displays: {error}"))?
        .into_iter()
        .map(|monitor| {
            Ok(MonitorInfo {
                id: monitor
                    .id()
                    .map_err(|error| format!("Could not read display ID: {error}"))?,
                name: monitor
                    .name()
                    .map_err(|error| format!("Could not read display name: {error}"))?,
                width: monitor
                    .width()
                    .map_err(|error| format!("Could not read display width: {error}"))?,
                height: monitor
                    .height()
                    .map_err(|error| format!("Could not read display height: {error}"))?,
                is_primary: monitor
                    .is_primary()
                    .map_err(|error| format!("Could not read primary display status: {error}"))?,
            })
        })
        .collect()
}

pub fn new_recording_path() -> Result<PathBuf, String> {
    let videos = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .ok_or_else(|| "Could not find your home directory.".to_owned())?
        .join("Videos")
        .join("Framer");
    std::fs::create_dir_all(&videos)
        .map_err(|error| format!("Could not create {}: {error}", videos.display()))?;
    let filename = format!(
        "framer-{}.mp4",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    );
    Ok(videos.join(filename))
}

pub fn start(options: RecordingOptions) -> Result<(Sender<()>, Receiver<RecordingEvent>), String> {
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| format!("FFmpeg is required and must be on PATH: {error}"))?
        .success()
        .then_some(())
        .ok_or_else(|| "FFmpeg could not start successfully.".to_owned())?;

    let (stop_sender, stop_receiver) = mpsc::channel();
    let (event_sender, event_receiver) = mpsc::channel();
    thread::spawn(move || {
        let result = record(options, stop_receiver);
        let _ = event_sender.send(RecordingEvent::Finished(result));
    });

    Ok((stop_sender, event_receiver))
}

fn record(options: RecordingOptions, stop: Receiver<()>) -> Result<PathBuf, String> {
    let monitor = Monitor::all()
        .map_err(|error| format!("Could not enumerate displays: {error}"))?
        .into_iter()
        .find(|monitor| monitor.id().ok() == Some(options.monitor_id))
        .ok_or_else(|| "The selected display is no longer available.".to_owned())?;
    let (x, y) = (
        monitor.x().map_err(|error| error.to_string())?,
        monitor.y().map_err(|error| error.to_string())?,
    );
    let width = monitor.width().map_err(|error| error.to_string())?;
    let height = monitor.height().map_err(|error| error.to_string())?;

    let mut child = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-y",
            "-f",
            "rawvideo",
            "-pixel_format",
            "rgba",
            "-video_size",
            &format!("{width}x{height}"),
            "-framerate",
            &options.fps.to_string(),
            "-i",
            "-",
            "-an",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "18",
            "-vf",
            "scale=trunc(iw/2)*2:trunc(ih/2)*2",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(&options.output)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not start FFmpeg: {error}"))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Could not open FFmpeg input.".to_owned())?;
    let device = DeviceState::new();
    let started_at = Instant::now();
    let mut frames_written = 0_u64;
    let mut smoothed_center = None;

    let capture_result = 'recording: loop {
        match stop.try_recv() {
            Ok(()) | Err(TryRecvError::Disconnected) => break Ok(()),
            Err(TryRecvError::Empty) => {}
        }

        let mut frame = match monitor.capture_image() {
            Ok(frame) => frame,
            Err(error) => break Err(format!("Screen capture failed: {error}")),
        };

        if options.auto_zoom {
            let cursor = device.get_mouse().coords;
            let point = (
                (cursor.0 - x).clamp(0, width.saturating_sub(1) as i32) as f32,
                (cursor.1 - y).clamp(0, height.saturating_sub(1) as i32) as f32,
            );
            frame = zoom_frame(frame, point, &mut smoothed_center);
        }

        let target_frames = frame_count_at(started_at.elapsed(), options.fps);
        let frames_to_write = target_frames.saturating_sub(frames_written);
        if frames_to_write == 0 {
            let next_frame =
                Duration::from_secs_f64(frames_written as f64 / f64::from(options.fps));
            if let Some(delay) = next_frame.checked_sub(started_at.elapsed()) {
                thread::sleep(delay);
            }
            continue;
        }

        for _ in 0..frames_to_write {
            if let Err(error) = stdin.write_all(frame.as_raw()) {
                break 'recording Err(format!("Could not write video frames to FFmpeg: {error}"));
            }
        }
        frames_written = target_frames;

        let next_frame = Duration::from_secs_f64(frames_written as f64 / f64::from(options.fps));
        if let Some(delay) = next_frame.checked_sub(started_at.elapsed()) {
            thread::sleep(delay);
        }
    };

    drop(stdin);
    let output = child
        .wait_with_output()
        .map_err(|error| format!("Could not finalize the video: {error}"))?;
    capture_result?;
    if !output.status.success() {
        let details = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if details.is_empty() {
            "FFmpeg failed to encode the recording.".to_owned()
        } else {
            format!("FFmpeg failed to encode the recording: {details}")
        });
    }

    Ok(options.output)
}

fn zoom_frame(
    frame: RgbaImage,
    cursor: (f32, f32),
    smoothed_center: &mut Option<(f32, f32)>,
) -> RgbaImage {
    let (width, height) = frame.dimensions();
    let center = smoothed_center.get_or_insert(cursor);
    center.0 += (cursor.0 - center.0) * 0.12;
    center.1 += (cursor.1 - center.1) * 0.12;

    let crop_width = (width as f32 / 1.6).round().max(1.0) as u32;
    let crop_height = (height as f32 / 1.6).round().max(1.0) as u32;
    let left = (center.0 - crop_width as f32 / 2.0)
        .round()
        .clamp(0.0, (width - crop_width) as f32) as u32;
    let top = (center.1 - crop_height as f32 / 2.0)
        .round()
        .clamp(0.0, (height - crop_height) as f32) as u32;

    let cropped = imageops::crop_imm(&frame, left, top, crop_width, crop_height).to_image();
    imageops::resize(&cropped, width, height, FilterType::Triangle)
}

fn frame_count_at(elapsed: Duration, fps: u32) -> u64 {
    (elapsed.as_secs_f64() * f64::from(fps)).ceil().max(1.0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_zoom_keeps_output_dimensions() {
        let frame = RgbaImage::new(1920, 1080);
        let mut center = None;
        let zoomed = zoom_frame(frame, (0.0, 0.0), &mut center);
        assert_eq!(zoomed.dimensions(), (1920, 1080));
    }

    #[test]
    fn cursor_zoom_clamps_near_monitor_edges() {
        let frame = RgbaImage::new(800, 600);
        let mut center = Some((799.0, 599.0));
        let zoomed = zoom_frame(frame, (799.0, 599.0), &mut center);
        assert_eq!(zoomed.dimensions(), (800, 600));
    }

    #[test]
    fn frame_count_tracks_elapsed_time_at_target_rate() {
        assert_eq!(frame_count_at(Duration::from_millis(100), 60), 6);
        assert_eq!(frame_count_at(Duration::from_millis(100), 30), 3);
        assert_eq!(frame_count_at(Duration::from_millis(1), 60), 1);
    }
}

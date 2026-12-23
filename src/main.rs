mod recorder;
mod sharing;

use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    time::{Duration, Instant},
};

use eframe::egui;
use recorder::{MonitorInfo, RecordingEvent, RecordingOptions};
use sharing::{ShareConfig, ShareProvider};

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([900.0, 680.0])
            .with_min_inner_size([720.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Framer",
        options,
        Box::new(|_creation_context| Ok(Box::<FramerApp>::default())),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppMode {
    Studio,
    Instant,
}

struct RecordingSession {
    stop: Sender<()>,
    events: Receiver<RecordingEvent>,
    started_at: Instant,
    stop_requested: bool,
}

#[derive(Default)]
enum ShareStatus {
    #[default]
    Idle,
    Uploading,
    Complete(String),
    Failed(String),
}

struct FramerApp {
    mode: AppMode,
    monitors: Vec<MonitorInfo>,
    selected_monitor: Option<u32>,
    fps: u32,
    auto_zoom: bool,
    session: Option<RecordingSession>,
    last_recording: Option<PathBuf>,
    message: Option<String>,
    provider: ShareProvider,
    self_hosted_endpoint: String,
    s3_presigned_url: String,
    s3_public_url: String,
    google_access_token: String,
    share_status: ShareStatus,
    share_events: Option<Receiver<Result<String, String>>>,
}

impl Default for FramerApp {
    fn default() -> Self {
        let (monitors, message) = match recorder::list_monitors() {
            Ok(monitors) => (monitors, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let selected_monitor = monitors
            .iter()
            .find(|monitor| monitor.is_primary)
            .or_else(|| monitors.first())
            .map(|monitor| monitor.id);

        Self {
            mode: AppMode::Studio,
            monitors,
            selected_monitor,
            fps: 60,
            auto_zoom: true,
            session: None,
            last_recording: None,
            message,
            provider: ShareProvider::SelfHosted,
            self_hosted_endpoint: String::new(),
            s3_presigned_url: String::new(),
            s3_public_url: String::new(),
            google_access_token: String::new(),
            share_status: ShareStatus::Idle,
            share_events: None,
        }
    }
}

impl FramerApp {
    fn refresh_monitors(&mut self) {
        match recorder::list_monitors() {
            Ok(monitors) => {
                if !monitors
                    .iter()
                    .any(|monitor| Some(monitor.id) == self.selected_monitor)
                {
                    self.selected_monitor = monitors
                        .iter()
                        .find(|monitor| monitor.is_primary)
                        .or_else(|| monitors.first())
                        .map(|monitor| monitor.id);
                }
                self.monitors = monitors;
                self.message = None;
            }
            Err(error) => self.message = Some(error),
        }
    }

    fn start_recording(&mut self) {
        let Some(monitor_id) = self.selected_monitor else {
            self.message = Some("Connect or enable a display before recording.".into());
            return;
        };

        let output = match recorder::new_recording_path() {
            Ok(path) => path,
            Err(error) => {
                self.message = Some(error);
                return;
            }
        };

        match recorder::start(RecordingOptions {
            monitor_id,
            fps: self.fps,
            auto_zoom: self.auto_zoom,
            output: output.clone(),
        }) {
            Ok((stop, events)) => {
                self.message = None;
                self.session = Some(RecordingSession {
                    stop,
                    events,
                    started_at: Instant::now(),
                    stop_requested: false,
                });
            }
            Err(error) => self.message = Some(error),
        }
    }

    fn stop_recording(&mut self) {
        if let Some(session) = self.session.as_mut()
            && !session.stop_requested
        {
            if let Err(error) = session.stop.send(()) {
                self.message = Some(format!("Could not stop recording: {error}"));
            } else {
                session.stop_requested = true;
            }
        }
    }

    fn poll_recording(&mut self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };

        match session.events.try_recv() {
            Ok(RecordingEvent::Finished(result)) => {
                self.session = None;
                match result {
                    Ok(path) => {
                        self.last_recording = Some(path.clone());
                        self.message = Some(format!("Recording saved to {}", path.display()));
                    }
                    Err(error) => self.message = Some(error),
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.session = None;
                self.message = Some("Recording worker stopped unexpectedly.".into());
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    fn start_upload(&mut self) {
        let Some(path) = self.last_recording.clone() else {
            self.share_status =
                ShareStatus::Failed("Record a video in Studio Mode before sharing.".to_owned());
            return;
        };

        let config = match self.provider {
            ShareProvider::SelfHosted => ShareConfig::SelfHosted {
                endpoint: self.self_hosted_endpoint.trim().to_owned(),
            },
            ShareProvider::S3 => ShareConfig::S3 {
                presigned_url: self.s3_presigned_url.trim().to_owned(),
                public_url: self.s3_public_url.trim().to_owned(),
            },
            ShareProvider::GoogleDrive => ShareConfig::GoogleDrive {
                access_token: self.google_access_token.trim().to_owned(),
            },
        };

        if let Err(error) = config.validate() {
            self.share_status = ShareStatus::Failed(error);
            return;
        }

        let (sender, receiver) = mpsc::channel();
        self.share_events = Some(receiver);
        self.share_status = ShareStatus::Uploading;
        std::thread::spawn(move || {
            let _ = sender.send(sharing::upload(&path, &config));
        });
    }

    fn poll_upload(&mut self) {
        let Some(events) = self.share_events.as_ref() else {
            return;
        };
        match events.try_recv() {
            Ok(Ok(url)) => {
                self.share_status = ShareStatus::Complete(url);
                self.share_events = None;
            }
            Ok(Err(error)) => {
                self.share_status = ShareStatus::Failed(error);
                self.share_events = None;
            }
            Err(TryRecvError::Disconnected) => {
                self.share_status =
                    ShareStatus::Failed("The upload worker stopped unexpectedly.".into());
                self.share_events = None;
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    fn studio_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("Studio Mode");
        ui.label("Record a monitor directly to an H.264 MP4 on this device.");
        ui.add_space(16.0);

        ui.horizontal(|ui| {
            ui.label("Display");
            let selected_label = self
                .monitors
                .iter()
                .find(|monitor| Some(monitor.id) == self.selected_monitor)
                .map(MonitorInfo::label)
                .unwrap_or_else(|| "No display found".to_owned());
            egui::ComboBox::from_id_salt("monitor")
                .selected_text(selected_label)
                .show_ui(ui, |ui| {
                    for monitor in &self.monitors {
                        ui.selectable_value(
                            &mut self.selected_monitor,
                            Some(monitor.id),
                            monitor.label(),
                        );
                    }
                });
            if ui.button("Refresh").clicked() {
                self.refresh_monitors();
            }
        });

        ui.horizontal(|ui| {
            ui.label("Target frame rate");
            egui::ComboBox::from_id_salt("fps")
                .selected_text(format!("{} fps", self.fps))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.fps, 30, "30 fps");
                    ui.selectable_value(&mut self.fps, 60, "60 fps");
                });
            ui.checkbox(&mut self.auto_zoom, "Follow cursor with auto-zoom");
        });

        ui.add_space(20.0);
        if let Some(session) = self.session.as_ref() {
            let elapsed = session.started_at.elapsed().as_secs();
            let time = format!(
                "{:02}:{:02}:{:02}",
                elapsed / 3600,
                (elapsed / 60) % 60,
                elapsed % 60
            );
            let stop_requested = session.stop_requested;
            let mut stop_clicked = false;
            ui.horizontal(|ui| {
                ui.colored_label(egui::Color32::from_rgb(220, 55, 75), "●");
                ui.strong(if stop_requested {
                    "Finalizing recording…"
                } else {
                    "Recording"
                });
                ui.label(time);
                if !stop_requested && ui.button("Stop recording").clicked() {
                    stop_clicked = true;
                }
            });
            if stop_clicked {
                self.stop_recording();
            }
        } else if ui.button("Start recording").clicked() {
            self.start_recording();
        }

        if let Some(path) = &self.last_recording {
            ui.add_space(16.0);
            ui.label("Latest recording");
            ui.monospace(path.display().to_string());
        }
    }

    fn instant_view(&mut self, ui: &mut egui::Ui) {
        ui.heading("Instant Mode");
        ui.label("Upload the latest recording to storage you control.");
        ui.add_space(16.0);

        ui.horizontal(|ui| {
            ui.label("Destination");
            egui::ComboBox::from_id_salt("share_provider")
                .selected_text(self.provider.label())
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.provider,
                        ShareProvider::SelfHosted,
                        "Self-hosted server",
                    );
                    ui.selectable_value(&mut self.provider, ShareProvider::S3, "S3-compatible");
                    ui.selectable_value(
                        &mut self.provider,
                        ShareProvider::GoogleDrive,
                        "Google Drive",
                    );
                });
        });

        ui.add_space(8.0);
        match self.provider {
            ShareProvider::SelfHosted => {
                ui.label("Upload endpoint (multipart field name: file)");
                ui.text_edit_singleline(&mut self.self_hosted_endpoint);
                ui.small("The server must return JSON with a public `url` field.");
            }
            ShareProvider::S3 => {
                ui.label("Presigned PUT URL");
                ui.add(
                    egui::TextEdit::singleline(&mut self.s3_presigned_url)
                        .password(true)
                        .desired_width(f32::INFINITY),
                );
                ui.label("Public URL to share after upload");
                ui.text_edit_singleline(&mut self.s3_public_url);
                ui.small("Generate a presigned URL for this video in your S3-compatible service.");
            }
            ShareProvider::GoogleDrive => {
                ui.label("Google OAuth access token");
                ui.add(
                    egui::TextEdit::singleline(&mut self.google_access_token)
                        .password(true)
                        .desired_width(f32::INFINITY),
                );
                ui.small(
                    "Needs Drive file creation permissions. The uploaded file is link-accessible.",
                );
            }
        }

        ui.add_space(16.0);
        let can_upload = self.session.is_none() && self.share_events.is_none();
        ui.add_enabled_ui(can_upload, |ui| {
            if ui.button("Upload latest recording").clicked() {
                self.start_upload();
            }
        });

        if let Some(path) = &self.last_recording {
            ui.add_space(12.0);
            ui.label(format!("File: {}", path.display()));
        } else {
            ui.add_space(12.0);
            ui.label("No recording yet. Create one in Studio Mode first.");
        }

        match &self.share_status {
            ShareStatus::Idle => {}
            ShareStatus::Uploading => {
                ui.add_space(12.0);
                ui.spinner();
                ui.label("Uploading…");
            }
            ShareStatus::Complete(url) => {
                ui.add_space(12.0);
                ui.label("Share link");
                ui.add(egui::TextEdit::singleline(&mut url.clone()).desired_width(f32::INFINITY));
                if ui.button("Copy link").clicked() {
                    ui.ctx().copy_text(url.clone());
                }
            }
            ShareStatus::Failed(error) => {
                ui.add_space(12.0);
                ui.colored_label(egui::Color32::LIGHT_RED, error);
            }
        }
    }
}

impl eframe::App for FramerApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_recording();
        self.poll_upload();

        ui.horizontal(|ui| {
            ui.heading("Framer");
            ui.add_space(12.0);
            ui.selectable_value(&mut self.mode, AppMode::Studio, "Studio");
            ui.selectable_value(&mut self.mode, AppMode::Instant, "Instant");
        });
        ui.separator();

        match self.mode {
            AppMode::Studio => self.studio_view(ui),
            AppMode::Instant => self.instant_view(ui),
        }

        if let Some(message) = &self.message {
            ui.add_space(16.0);
            ui.label(message);
        }

        if self.session.is_some() || self.share_events.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

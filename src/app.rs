use crate::capabilities::{
    Backend, Capabilities, CodecInfo, EncoderDetails, EncoderOption, PipelineDevice, codec_label,
};
use crate::codec_guidance;
use crate::config::{
    AUDIO_MODES, DEFAULT_OUTPUT_DIR, EDGE_OPTIONS, EncodeOptions, IMAGE_FORMATS, ImageConfig,
    ImageFormatKind, MAX_IMAGE_QUALITY, MIN_IMAGE_QUALITY, SavedCodecChoice, SavedDefaults,
    VideoConfig,
};
use crate::engine::{
    CANCELLED_MESSAGE, Engine, EngineEvent, JobOutcome, preflight_video_job, validate_avif_input,
    validate_output_configuration,
};
use crate::media::{MediaKind, format_bytes, is_avif, media_kind, probe};
use crate::plan::{Job, Plan, Skipped, plan_jobs_with_image_support};
use crate::presets;
use crate::scan::{self, ScanMessage, ScanOutcome};
use crate::stream_plan::plan_video_streams;
use crate::tools::Tools;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::ListState;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

const SAVE_PRESET_VALUE: &str = "\u{0}save";
const SCAN_MODAL_DELAY: Duration = Duration::from_millis(200);
const SCAN_MODAL_MIN_VISIBLE: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Files,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Browser,
    Running,
    Summary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Good,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SummaryStatus {
    Success,
    Failed,
    Skipped,
    Cancelled,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    VideoCodec,
    VideoEncoder,
    PipelineDevice,
    Decode,
    Scale,
    MaxEdge,
    PixelFormat,
    EncoderOptions,
    Preset,
    Container,
    Audio,
    ImageFormat,
    ImageQuality,
    ImageMaxEdge,
    OutputFolder,
    Overwrite,
    StripMetadata,
}

pub const SETTINGS: [Setting; 17] = [
    Setting::Preset,
    Setting::VideoCodec,
    Setting::VideoEncoder,
    Setting::PipelineDevice,
    Setting::Decode,
    Setting::Scale,
    Setting::MaxEdge,
    Setting::PixelFormat,
    Setting::EncoderOptions,
    Setting::Container,
    Setting::Audio,
    Setting::ImageFormat,
    Setting::ImageQuality,
    Setting::ImageMaxEdge,
    Setting::OutputFolder,
    Setting::Overwrite,
    Setting::StripMetadata,
];

impl Setting {
    pub fn label(self) -> &'static str {
        match self {
            Setting::VideoCodec => "Video codec",
            Setting::VideoEncoder => "Video encoder",
            Setting::PipelineDevice => "Pipeline device",
            Setting::Decode => "Decode",
            Setting::Scale => "Scale",
            Setting::MaxEdge => "Video max edge",
            Setting::PixelFormat => "Pixel format",
            Setting::EncoderOptions => "Encoder options",
            Setting::Preset => "Preset",
            Setting::Container => "Container",
            Setting::Audio => "Audio",
            Setting::ImageFormat => "Image format",
            Setting::ImageQuality => "Image quality",
            Setting::ImageMaxEdge => "Image max edge",
            Setting::OutputFolder => "Output folder",
            Setting::Overwrite => "Overwrite",
            Setting::StripMetadata => "Strip metadata",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PickerOption {
    pub label: String,
    pub note: Option<String>,
    pub detail: String,
    pub value: String,
    pub enabled: bool,
    pub section: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PickerState {
    pub title: String,
    pub setting: Setting,
    pub options: Vec<PickerOption>,
    pub cursor: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Overlay {
    None,
    Help,
    EditOutput,
    Picker(PickerState),
    EncoderOptions {
        cursor: usize,
    },
    SavePreset {
        input: String,
        error: Option<String>,
    },
    Scanning {
        root: PathBuf,
        directories: usize,
        media: usize,
        warnings: usize,
    },
    Preflight {
        lines: Vec<String>,
    },
    EditOption {
        cursor: usize,
        name: String,
        input: String,
        error: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub kind: Option<MediaKind>,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct SummaryItem {
    pub source: PathBuf,
    pub target: Option<PathBuf>,
    pub status: SummaryStatus,
    pub output_label: Option<String>,
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub elapsed: Option<Duration>,
    pub message: Option<String>,
}

pub struct App {
    pub cwd: PathBuf,
    pub entries: Vec<Entry>,
    pub cursor: usize,
    pub selected: HashSet<PathBuf>,
    pub show_hidden: bool,
    pub focus: Focus,
    pub setting_cursor: usize,
    pub capabilities: Capabilities,
    pub encoder_details: HashMap<String, EncoderDetails>,
    pub encoder_detail_errors: HashMap<String, String>,
    pub video: VideoConfig,
    pub image: ImageConfig,
    saved_video_choices: SavedDefaults,
    defaults_path: Option<PathBuf>,
    presets: BTreeMap<String, EncodeOptions>,
    presets_path: Option<PathBuf>,
    preset_store_error: Option<String>,
    active_preset: Option<String>,
    pub output_dir: String,
    pub overwrite: bool,
    pub strip_metadata: bool,
    pub overlay: Overlay,
    pub output_input: String,
    pub status: String,
    pub status_kind: StatusKind,
    pub tools: Tools,
    pub screen: Screen,
    pub should_quit: bool,
    pub file_list_state: ListState,
    pub settings_list_state: ListState,
    pub picker_list_state: ListState,
    pub options_list_state: ListState,
    pub run_list_state: ListState,
    pub summary_list_state: ListState,
    pub jobs: Vec<Job>,
    pub outcomes: Vec<Option<JobOutcome>>,
    pub skipped: Vec<Skipped>,
    pub current_job: Option<usize>,
    pub current_progress: Option<f64>,
    pub current_speed: Option<f64>,
    pub current_fps: Option<f64>,
    pub job_started: Option<Instant>,
    pub batch_started: Option<Instant>,
    pub batch_elapsed: Duration,
    pub batch_cancelled: bool,
    pub worker_lost: bool,
    pub cancel_requested: bool,
    pub summary_items: Vec<SummaryItem>,
    pub summary_cursor: usize,
    engine: Option<Engine>,
    batch_finished: bool,
    scan: Option<ActiveScan>,
    pending_batch: Option<Plan>,
}

struct ActiveScan {
    receiver: Receiver<ScanMessage>,
    cancel: Arc<AtomicBool>,
    root: PathBuf,
    started_at: Instant,
    modal_shown_at: Option<Instant>,
    directories: usize,
    media: usize,
    warnings: usize,
    pending_finish: Option<Result<ScanOutcome, String>>,
}

impl App {
    pub fn new(
        start_dir: PathBuf,
        preselected: Option<PathBuf>,
        output_dir: String,
        overwrite: bool,
        strip_metadata: bool,
    ) -> Result<Self, String> {
        let capabilities = Capabilities::load();
        let mut app = Self::new_with_capabilities(
            start_dir,
            preselected,
            output_dir,
            overwrite,
            strip_metadata,
            capabilities,
        )?;
        app.defaults_path = default_defaults_path();
        app.load_saved_video_choices();
        app.presets_path = default_presets_path();
        app.reload_presets();
        let codec = app.video.codec.clone();
        app.apply_saved_video_choice(&codec);
        app.status = app.ready_status();
        app.status_kind = if app.has_core_tool_gap()
            || app.capabilities.encoders.is_empty()
            || app.preset_store_error.is_some()
            || app.capabilities.image_support.magick_error.is_some()
            || !app
                .capabilities
                .image_support
                .output_supported(ImageFormatKind::Avif)
        {
            StatusKind::Warn
        } else {
            StatusKind::Info
        };
        Ok(app)
    }

    pub fn new_with_capabilities(
        start_dir: PathBuf,
        preselected: Option<PathBuf>,
        output_dir: String,
        overwrite: bool,
        strip_metadata: bool,
        capabilities: Capabilities,
    ) -> Result<Self, String> {
        let cwd = fs::canonicalize(&start_dir).unwrap_or(start_dir);
        let entries = read_entries(&cwd, false)
            .map_err(|err| format!("could not read {}: {err}", cwd.display()))?;
        let tools = Tools::detect();
        let video = VideoConfig::initial(&capabilities);
        let image = ImageConfig::default();

        let mut app = Self {
            cwd,
            entries,
            cursor: 0,
            selected: HashSet::new(),
            show_hidden: false,
            focus: Focus::Files,
            setting_cursor: 0,
            capabilities,
            encoder_details: HashMap::new(),
            encoder_detail_errors: HashMap::new(),
            video,
            image,
            saved_video_choices: SavedDefaults::default(),
            defaults_path: None,
            presets: BTreeMap::new(),
            presets_path: None,
            preset_store_error: None,
            active_preset: None,
            output_dir: if output_dir.trim().is_empty() {
                DEFAULT_OUTPUT_DIR.to_string()
            } else {
                output_dir.trim().to_string()
            },
            overwrite,
            strip_metadata,
            overlay: Overlay::None,
            output_input: String::new(),
            status: String::new(),
            status_kind: StatusKind::Info,
            tools,
            screen: Screen::Browser,
            should_quit: false,
            file_list_state: ListState::default(),
            settings_list_state: ListState::default(),
            picker_list_state: ListState::default(),
            options_list_state: ListState::default(),
            run_list_state: ListState::default(),
            summary_list_state: ListState::default(),
            jobs: Vec::new(),
            outcomes: Vec::new(),
            skipped: Vec::new(),
            current_job: None,
            current_progress: None,
            current_speed: None,
            current_fps: None,
            job_started: None,
            batch_started: None,
            batch_elapsed: Duration::ZERO,
            batch_cancelled: false,
            worker_lost: false,
            cancel_requested: false,
            summary_items: Vec::new(),
            summary_cursor: 0,
            engine: None,
            batch_finished: false,
            scan: None,
            pending_batch: None,
        };

        if let Some(file) = preselected {
            let file = fs::canonicalize(&file).unwrap_or(file);
            app.selected.insert(file.clone());
            if let Some(index) = app.entries.iter().position(|entry| entry.path == file) {
                app.cursor = index;
            }
        }

        app.status = app.ready_status();
        app.status_kind = if app.has_core_tool_gap()
            || app.capabilities.encoders.is_empty()
            || app.capabilities.image_support.magick_error.is_some()
            || !app
                .capabilities
                .image_support
                .output_supported(ImageFormatKind::Avif)
        {
            StatusKind::Warn
        } else {
            StatusKind::Info
        };
        Ok(app)
    }

    fn ready_status(&self) -> String {
        if self.has_core_tool_gap() {
            let mut missing = Vec::new();
            if !self.tools.ffmpeg {
                missing.push("ffmpeg");
            }
            if !self.tools.ffprobe {
                missing.push("ffprobe");
            }
            if !self.tools.magick {
                missing.push("ImageMagick");
            }
            format!(
                "Missing tools: {}. Press ? for details; jobs that need them will fail.",
                missing.join(", ")
            )
        } else if self.capabilities.encoders.is_empty() {
            "FFmpeg reported no video encoders. Press ? for details.".to_string()
        } else if self.preset_store_error.is_some() {
            "Ready. The preset file could not be read; open Preset for details.".to_string()
        } else if self.capabilities.image_support.magick_error.is_some() {
            "Ready. ImageMagick could not list its image formats; run `mediamill --check`."
                .to_string()
        } else if !self
            .capabilities
            .image_support
            .output_supported(ImageFormatKind::Avif)
        {
            "Ready. AVIF image output is unavailable; run `mediamill --check` for image dependency details."
                .to_string()
        } else if self.capabilities.image_support.avifenc_broken {
            "Ready. avifenc cannot run; AVIF images will use the FFmpeg fallback without transparency."
                .to_string()
        } else if !self.tools.avifenc {
            "Ready. avifenc was not found; AVIF images will use the FFmpeg fallback.".to_string()
        } else {
            "Ready. Select media, then press r to encode.".to_string()
        }
    }

    fn has_core_tool_gap(&self) -> bool {
        !self.tools.ffmpeg || !self.tools.ffprobe || !self.tools.magick
    }

    pub fn options(&self) -> EncodeOptions {
        EncodeOptions {
            video: self.video.clone(),
            image: self.image.clone(),
            output_dir: self.output_dir.clone(),
            overwrite: self.overwrite,
            strip_metadata: self.strip_metadata,
        }
    }

    fn load_saved_video_choices(&mut self) {
        let Some(path) = &self.defaults_path else {
            return;
        };
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        if let Ok(saved) = serde_json::from_str::<SavedDefaults>(&text) {
            self.saved_video_choices = saved;
        }
    }

    fn save_video_choices(&self) {
        let Some(path) = &self.defaults_path else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        if fs::create_dir_all(parent).is_err() {
            return;
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.saved_video_choices) {
            let _ = fs::write(path, json);
        }
    }

    fn remember_video_choice(&mut self) {
        let Some(choice) = valid_saved_choice(
            &self.capabilities,
            &self.video.codec,
            &self.video.encoder,
            self.video.device.as_ref(),
        ) else {
            return;
        };
        self.saved_video_choices
            .codecs
            .insert(self.video.codec.clone(), choice);
        self.save_video_choices();
    }

    fn apply_saved_video_choice(&mut self, codec: &str) -> bool {
        let Some(choice) = self.saved_video_choices.codecs.get(codec).cloned() else {
            return false;
        };
        if valid_saved_choice(
            &self.capabilities,
            codec,
            &choice.encoder,
            choice.device.as_ref(),
        )
        .is_none()
        {
            return false;
        }
        self.set_video_encoder(&choice.encoder);
        if let Some(device) = choice.device {
            if let Some(current) = self
                .capabilities
                .device(device.backend, &device.id)
                .cloned()
            {
                self.video.device = Some(current);
                self.remember_video_choice();
            }
        }
        true
    }

    fn reload_presets(&mut self) {
        let Some(path) = &self.presets_path else {
            return;
        };
        match presets::load(path) {
            Ok(store) => {
                self.presets = store.presets;
                self.preset_store_error = None;
            }
            Err(error) => self.preset_store_error = Some(error),
        }
    }

    fn validate_preset(&self, options: &EncodeOptions) -> Result<(), String> {
        options.video.validate_static(&self.capabilities)?;
        if !self
            .capabilities
            .image_support
            .output_supported(options.image.format)
        {
            let hint = self
                .capabilities
                .image_support
                .output_hint(options.image.format)
                .unwrap_or_else(|| "the required encoder is unavailable".to_string());
            return Err(format!(
                "image output {} is unavailable: {hint}",
                options.image.format.info().label
            ));
        }
        Ok(())
    }

    fn preset_summary(&self, options: &EncodeOptions) -> String {
        let container = self
            .capabilities
            .container(&options.video.container)
            .map(|container| container.label.as_str())
            .unwrap_or(&options.video.container);
        format!(
            "{} · {} · {} · {}",
            codec_label(&options.video.codec),
            options.video.encoder,
            container,
            options.image.format.info().label
        )
    }

    fn preset_detail(&self, options: &EncodeOptions) -> String {
        if let Err(error) = self.validate_preset(options) {
            return format!("Cannot load: {error}");
        }
        [
            self.preset_summary(options),
            format!("Output folder: {}", options.output_dir),
            format!(
                "Overwrite: {} · Strip metadata: {}",
                yes_no(options.overwrite),
                yes_no(options.strip_metadata)
            ),
            "Loading validates this preset against this FFmpeg build and machine.".to_string(),
        ]
        .join("\n")
    }

    fn load_preset(&mut self, name: &str) -> Result<(), String> {
        let Some(options) = self.presets.get(name).cloned() else {
            return Err(format!("preset {name} is not available"));
        };
        self.validate_preset(&options)?;
        let mut options = options;
        if let Some(container) = self.capabilities.container(&options.video.container) {
            options.video.container_extension = container.extension.clone();
        }
        options.image.quality = options
            .image
            .quality
            .clamp(MIN_IMAGE_QUALITY, MAX_IMAGE_QUALITY);
        if options.output_dir.trim().is_empty() {
            options.output_dir = DEFAULT_OUTPUT_DIR.to_string();
        }

        self.video = options.video;
        self.image = options.image;
        self.output_dir = options.output_dir;
        self.overwrite = options.overwrite;
        self.strip_metadata = options.strip_metadata;
        self.active_preset = Some(name.to_string());
        Ok(())
    }

    fn save_preset(&mut self, name: &str) -> Result<(), String> {
        let options = self.options();
        self.validate_preset(&options)?;
        let Some(path) = self.presets_path.clone() else {
            return Err("No config directory is available for presets.".to_string());
        };
        let mut store = presets::load(&path)?;
        store.presets.insert(name.to_string(), options);
        presets::save(&path, &store)?;
        self.presets = store.presets;
        self.preset_store_error = None;
        self.active_preset = Some(name.to_string());
        Ok(())
    }

    fn ensure_encoder_details(&mut self, name: &str) -> bool {
        if self.encoder_details.contains_key(name) {
            return true;
        }
        if self.encoder_detail_errors.contains_key(name) {
            return false;
        }
        match self.capabilities.load_encoder_details(name) {
            Ok(details) => {
                self.encoder_details.insert(name.to_string(), details);
                self.encoder_detail_errors.remove(name);
                true
            }
            Err(error) => {
                self.encoder_detail_errors.insert(name.to_string(), error);
                false
            }
        }
    }

    pub fn current_encoder_details(&self) -> Option<&EncoderDetails> {
        self.encoder_details.get(&self.video.encoder)
    }

    fn software_pixel_formats(&self) -> Vec<String> {
        let Some(details) = self.current_encoder_details() else {
            return Vec::new();
        };
        details
            .pixel_formats
            .iter()
            .filter(|format| !is_hardware_pixel_format(format))
            .cloned()
            .collect()
    }

    pub fn handle_event(&mut self, event: Event) {
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                self.handle_key(key);
            }
            Event::Paste(text) => {
                if matches!(&self.overlay, Overlay::EditOutput) {
                    self.output_input.push_str(&text);
                } else if let Overlay::EditOption { input, .. } = &mut self.overlay {
                    input.push_str(&text);
                } else if let Overlay::SavePreset { input, .. } = &mut self.overlay {
                    input.push_str(&text);
                }
            }
            _ => {}
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            self.interrupt();
            return;
        }

        if matches!(&self.overlay, Overlay::Preflight { .. }) {
            match key.code {
                KeyCode::Enter => {
                    if let Some(plan) = self.pending_batch.take() {
                        self.overlay = Overlay::None;
                        self.begin_batch(plan);
                    }
                }
                KeyCode::Esc => {
                    self.pending_batch = None;
                    self.overlay = Overlay::None;
                    self.set_status("Batch cancelled before encoding.", StatusKind::Info);
                }
                _ => {}
            }
            return;
        }

        if self.scan.is_some() || matches!(&self.overlay, Overlay::Scanning { .. }) {
            if matches!(key.code, KeyCode::Esc) {
                self.cancel_active_scan();
            }
            return;
        }

        if matches!(&self.overlay, Overlay::Help) {
            if matches!(
                key.code,
                KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q')
            ) {
                self.overlay = Overlay::None;
            }
            return;
        }
        if matches!(&self.overlay, Overlay::EditOutput) {
            self.handle_output_editor(key);
            return;
        }
        if matches!(&self.overlay, Overlay::Picker(_)) {
            self.handle_picker_key(key);
            return;
        }
        if matches!(&self.overlay, Overlay::EncoderOptions { .. }) {
            self.handle_encoder_options_key(key);
            return;
        }
        if matches!(&self.overlay, Overlay::SavePreset { .. }) {
            self.handle_save_preset_key(key);
            return;
        }
        if matches!(&self.overlay, Overlay::EditOption { .. }) {
            self.handle_option_edit_key(key);
            return;
        }

        match self.screen {
            Screen::Running => self.handle_running_key(key),
            Screen::Summary => self.handle_summary_key(key),
            Screen::Browser => self.handle_browser_key(key),
        }
    }

    fn handle_picker_key(&mut self, key: KeyEvent) {
        let mut state = match std::mem::replace(&mut self.overlay, Overlay::None) {
            Overlay::Picker(state) => state,
            other => {
                self.overlay = other;
                return;
            }
        };
        let last = state.options.len().saturating_sub(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                state.cursor = state.cursor.saturating_sub(1);
                self.overlay = Overlay::Picker(state);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.cursor = (state.cursor + 1).min(last);
                self.overlay = Overlay::Picker(state);
            }
            KeyCode::PageUp => {
                state.cursor = state.cursor.saturating_sub(10);
                self.overlay = Overlay::Picker(state);
            }
            KeyCode::PageDown => {
                state.cursor = (state.cursor + 10).min(last);
                self.overlay = Overlay::Picker(state);
            }
            KeyCode::Home | KeyCode::Char('g') => {
                state.cursor = 0;
                self.overlay = Overlay::Picker(state);
            }
            KeyCode::End | KeyCode::Char('G') => {
                state.cursor = last;
                self.overlay = Overlay::Picker(state);
            }
            KeyCode::Esc | KeyCode::Char('q') => {}
            KeyCode::Enter => {
                let setting = state.setting;
                let (value, enabled) = state
                    .options
                    .get(state.cursor)
                    .map(|option| (option.value.clone(), option.enabled))
                    .unwrap_or_default();
                if !enabled {
                    self.overlay = Overlay::Picker(state);
                    self.set_status("That option is unavailable.", StatusKind::Warn);
                    return;
                }
                self.apply_option_value(setting, &value);
            }
            _ => {
                self.overlay = Overlay::Picker(state);
            }
        }
    }

    fn handle_encoder_options_key(&mut self, key: KeyEvent) {
        let mut cursor = match std::mem::replace(&mut self.overlay, Overlay::None) {
            Overlay::EncoderOptions { cursor } => cursor,
            other => {
                self.overlay = other;
                return;
            }
        };
        let count = self
            .current_encoder_details()
            .map(|details| details.options.len())
            .unwrap_or(0);
        let last = count.saturating_sub(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                cursor = cursor.saturating_sub(1);
                self.overlay = Overlay::EncoderOptions { cursor };
            }
            KeyCode::Down | KeyCode::Char('j') => {
                cursor = (cursor + 1).min(last);
                self.overlay = Overlay::EncoderOptions { cursor };
            }
            KeyCode::PageUp => {
                cursor = cursor.saturating_sub(10);
                self.overlay = Overlay::EncoderOptions { cursor };
            }
            KeyCode::PageDown => {
                cursor = (cursor + 10).min(last);
                self.overlay = Overlay::EncoderOptions { cursor };
            }
            KeyCode::Home | KeyCode::Char('g') => {
                cursor = 0;
                self.overlay = Overlay::EncoderOptions { cursor };
            }
            KeyCode::End | KeyCode::Char('G') => {
                cursor = last;
                self.overlay = Overlay::EncoderOptions { cursor };
            }
            KeyCode::Esc | KeyCode::Char('q') => {}
            KeyCode::Enter => {
                let Some(option) = self
                    .current_encoder_details()
                    .and_then(|details| details.options.get(cursor))
                    .cloned()
                else {
                    return;
                };
                let current = self
                    .video
                    .options
                    .get(&option.name)
                    .cloned()
                    .or(option.default.clone())
                    .unwrap_or_default();
                self.overlay = Overlay::EditOption {
                    cursor,
                    name: option.name,
                    input: current,
                    error: None,
                };
            }
            _ => {
                self.overlay = Overlay::EncoderOptions { cursor };
            }
        }
    }

    fn handle_option_edit_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                let cursor = match &self.overlay {
                    Overlay::EditOption { cursor, .. } => *cursor,
                    _ => 0,
                };
                self.overlay = Overlay::EncoderOptions { cursor };
            }
            KeyCode::Enter => {
                let (cursor, name, input) = match &self.overlay {
                    Overlay::EditOption {
                        cursor,
                        name,
                        input,
                        ..
                    } => (*cursor, name.clone(), input.trim().to_string()),
                    _ => return,
                };
                if input.is_empty() {
                    self.video.options.remove(&name);
                    self.overlay = Overlay::EncoderOptions { cursor };
                    return;
                }
                match self.validate_encoder_option(&name, &input) {
                    Ok(()) => {
                        self.video.options.insert(name, input);
                        self.overlay = Overlay::EncoderOptions { cursor };
                    }
                    Err(error) => {
                        if let Overlay::EditOption {
                            error: error_slot, ..
                        } = &mut self.overlay
                        {
                            *error_slot = Some(error);
                        }
                    }
                }
            }
            KeyCode::Backspace => {
                if let Overlay::EditOption { input, .. } = &mut self.overlay {
                    input.pop();
                }
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Overlay::EditOption { input, .. } = &mut self.overlay {
                    input.clear();
                }
            }
            KeyCode::Char(character) if !character.is_control() => {
                if let Overlay::EditOption { input, .. } = &mut self.overlay {
                    input.push(character);
                }
            }
            _ => {}
        }
    }

    fn validate_encoder_option(&self, name: &str, value: &str) -> Result<(), String> {
        let Some(option) = self
            .current_encoder_details()
            .and_then(|details| details.options.iter().find(|option| option.name == name))
            .cloned()
        else {
            return Err(format!("option {name} is no longer available"));
        };
        validate_option_value(&option, value)
    }

    fn open_save_preset_editor(&mut self) {
        self.overlay = Overlay::SavePreset {
            input: self.active_preset.clone().unwrap_or_default(),
            error: None,
        };
    }

    fn handle_save_preset_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.overlay = Overlay::None;
            }
            KeyCode::Enter => {
                let input = match &self.overlay {
                    Overlay::SavePreset { input, .. } => input.clone(),
                    _ => return,
                };
                let name = input.trim().to_string();
                if name.is_empty() {
                    if let Overlay::SavePreset { error, .. } = &mut self.overlay {
                        *error = Some("Enter a preset name.".to_string());
                    }
                    return;
                }
                if name.chars().any(char::is_control) {
                    if let Overlay::SavePreset { error, .. } = &mut self.overlay {
                        *error =
                            Some("Preset names cannot contain control characters.".to_string());
                    }
                    return;
                }
                match self.save_preset(&name) {
                    Ok(()) => {
                        self.overlay = Overlay::None;
                        self.set_status(format!("Saved preset {name}."), StatusKind::Good);
                    }
                    Err(error) => {
                        if let Overlay::SavePreset { error: slot, .. } = &mut self.overlay {
                            *slot = Some(error);
                        }
                    }
                }
            }
            KeyCode::Backspace => {
                if let Overlay::SavePreset { input, .. } = &mut self.overlay {
                    input.pop();
                }
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Overlay::SavePreset { input, .. } = &mut self.overlay {
                    input.clear();
                }
            }
            KeyCode::Char(character) if !character.is_control() => {
                if let Overlay::SavePreset { input, .. } = &mut self.overlay {
                    input.push(character);
                }
            }
            _ => {}
        }
    }

    fn handle_output_editor(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.overlay = Overlay::None;
            }
            KeyCode::Enter => {
                let value = self.output_input.trim().to_string();
                self.output_dir = if value.is_empty() {
                    crate::plan::DEFAULT_OUTPUT_DIR.to_string()
                } else {
                    value
                };
                self.overlay = Overlay::None;
                self.set_status(
                    format!("Output folder set to {}.", self.output_dir),
                    StatusKind::Info,
                );
            }
            KeyCode::Backspace => {
                self.output_input.pop();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.output_input.clear();
            }
            KeyCode::Char(character) if !character.is_control() => {
                self.output_input.push(character);
            }
            _ => {}
        }
    }

    fn handle_running_key(&mut self, key: KeyEvent) {
        if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
            self.request_cancel();
        }
    }

    fn handle_summary_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_summary_cursor(-1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_summary_cursor(1);
            }
            KeyCode::PageUp => {
                self.move_summary_cursor(-10);
            }
            KeyCode::PageDown => {
                self.move_summary_cursor(10);
            }
            KeyCode::Home | KeyCode::Char('g') => {
                self.summary_cursor = 0;
            }
            KeyCode::End | KeyCode::Char('G') => {
                self.summary_cursor = self.summary_items.len().saturating_sub(1);
            }
            KeyCode::Enter | KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                self.screen = Screen::Browser;
                self.status = self.ready_status();
                self.status_kind = if self.has_core_tool_gap() {
                    StatusKind::Warn
                } else {
                    StatusKind::Info
                };
            }
            KeyCode::Char('q') => {
                self.should_quit = true;
            }
            _ => {}
        }
    }

    fn handle_browser_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
            }
            KeyCode::Char('?') => {
                self.overlay = Overlay::Help;
            }
            KeyCode::Tab => {
                self.focus = match self.focus {
                    Focus::Files => Focus::Settings,
                    Focus::Settings => Focus::Files,
                };
            }
            KeyCode::Char('r') => {
                self.start_batch();
            }
            _ => match self.focus {
                Focus::Files => self.handle_file_key(key),
                Focus::Settings => self.handle_settings_key(key),
            },
        }
    }

    fn handle_file_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(1),
            KeyCode::PageUp => self.move_cursor(-10),
            KeyCode::PageDown => self.move_cursor(10),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.entries.len().saturating_sub(1),
            KeyCode::Left | KeyCode::Backspace => self.go_parent(),
            KeyCode::Right => {
                if self
                    .entries
                    .get(self.cursor)
                    .is_some_and(|entry| entry.is_dir)
                {
                    self.activate_current();
                }
            }
            KeyCode::Enter => self.activate_current(),
            KeyCode::Char(' ') => self.toggle_current(),
            KeyCode::Char('a') => self.select_all_current(),
            KeyCode::Char('A') => self.start_recursive_selection(),
            KeyCode::Char('u') => {
                self.selected.clear();
                self.set_status("Selection cleared.", StatusKind::Info);
            }
            KeyCode::Char('U') => self.clear_recursive_selection(),
            KeyCode::Char('.') => self.toggle_hidden(),
            _ => {}
        }
    }

    fn handle_settings_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_setting_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_setting_cursor(1),
            KeyCode::Left | KeyCode::Char('h') => self.adjust_image_quality(-1, false),
            KeyCode::Right | KeyCode::Char('l') => self.adjust_image_quality(1, false),
            KeyCode::PageUp => self.adjust_image_quality(-1, true),
            KeyCode::PageDown => self.adjust_image_quality(1, true),
            KeyCode::Enter | KeyCode::Char(' ') => self.activate_setting(),
            _ => {}
        }
    }

    fn interrupt(&mut self) {
        if self.scan.is_some() {
            self.cancel_active_scan();
        } else if self.screen == Screen::Running && self.engine.is_some() {
            self.request_cancel();
        } else {
            self.should_quit = true;
        }
    }

    fn request_cancel(&mut self) {
        if self.cancel_requested {
            return;
        }
        if let Some(engine) = &self.engine {
            engine.request_cancel();
            self.cancel_requested = true;
            self.set_status("Cancelling after the current frame…", StatusKind::Warn);
        }
    }

    fn move_cursor(&mut self, delta: i32) {
        if self.entries.is_empty() {
            self.cursor = 0;
            return;
        }
        let last = self.entries.len().saturating_sub(1) as i32;
        self.cursor = (self.cursor as i32 + delta).clamp(0, last) as usize;
    }

    fn move_setting_cursor(&mut self, delta: i32) {
        let last = SETTINGS.len().saturating_sub(1) as i32;
        self.setting_cursor = (self.setting_cursor as i32 + delta).clamp(0, last) as usize;
    }

    fn move_summary_cursor(&mut self, delta: i32) {
        if self.summary_items.is_empty() {
            self.summary_cursor = 0;
            return;
        }
        let last = self.summary_items.len().saturating_sub(1) as i32;
        self.summary_cursor = (self.summary_cursor as i32 + delta).clamp(0, last) as usize;
    }

    fn activate_current(&mut self) {
        let Some(entry) = self.entries.get(self.cursor).cloned() else {
            return;
        };
        if entry.is_dir {
            let select = if entry.name == ".." {
                Some(self.cwd.clone())
            } else {
                None
            };
            self.enter_directory(&entry.path, select.as_deref());
        } else {
            self.toggle_current();
        }
    }

    fn toggle_current(&mut self) {
        let Some(entry) = self.entries.get(self.cursor).cloned() else {
            return;
        };
        if entry.is_dir || entry.kind.is_none() {
            return;
        }
        if !self.selected.remove(&entry.path) {
            self.selected.insert(entry.path);
        }
        self.set_status(
            format!("{} file(s) selected.", self.selected.len()),
            StatusKind::Info,
        );
    }

    fn select_all_current(&mut self) {
        let mut added = 0usize;
        for entry in &self.entries {
            if entry.is_dir || entry.kind.is_none() {
                continue;
            }
            if self.selected.insert(entry.path.clone()) {
                added += 1;
            }
        }
        if added == 0 {
            self.set_status("No new media files in this folder.", StatusKind::Info);
        } else {
            self.set_status(
                format!(
                    "Selected {added} file(s) from this folder; {} total.",
                    self.selected.len()
                ),
                StatusKind::Info,
            );
        }
    }

    fn recursive_selection_root(&self) -> PathBuf {
        match self.entries.get(self.cursor) {
            Some(entry) if entry.name != ".." && entry.is_dir => entry.path.clone(),
            _ => self.cwd.clone(),
        }
    }

    fn start_recursive_selection(&mut self) {
        if self.scan.is_some() {
            return;
        }
        let root = self.recursive_selection_root();
        let cancel = Arc::new(AtomicBool::new(false));
        let receiver = scan::spawn_scan(
            root.clone(),
            self.show_hidden,
            self.output_dir.clone(),
            Arc::clone(&cancel),
        );
        self.scan = Some(ActiveScan {
            receiver,
            cancel,
            root: root.clone(),
            started_at: Instant::now(),
            modal_shown_at: None,
            directories: 0,
            media: 0,
            warnings: 0,
            pending_finish: None,
        });
        self.set_status(
            format!("Scanning {} recursively...", root.display()),
            StatusKind::Info,
        );
    }

    fn clear_recursive_selection(&mut self) {
        let root = self.recursive_selection_root();
        let before = self.selected.len();
        self.selected.retain(|path| !path.starts_with(&root));
        let removed = before.saturating_sub(self.selected.len());
        if removed == 0 {
            self.set_status(
                format!("No selected files under {}.", root.display()),
                StatusKind::Info,
            );
        } else {
            self.set_status(
                format!(
                    "Removed {removed} selected file(s) under {}; {} total.",
                    root.display(),
                    self.selected.len()
                ),
                StatusKind::Info,
            );
        }
    }

    fn cancel_active_scan(&mut self) {
        let Some(scan) = self.scan.take() else {
            return;
        };
        scan.cancel.store(true, Ordering::Relaxed);
        self.overlay = Overlay::None;
        self.set_status("Scan cancelled; selection unchanged.", StatusKind::Info);
    }

    pub fn scan_active(&self) -> bool {
        self.scan.is_some()
    }

    fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        let current = self
            .entries
            .get(self.cursor)
            .map(|entry| entry.path.clone());
        match read_entries(&self.cwd, self.show_hidden) {
            Ok(entries) => {
                self.cursor = current
                    .and_then(|path| entries.iter().position(|entry| entry.path == path))
                    .unwrap_or(0);
                self.entries = entries;
                self.set_status(
                    if self.show_hidden {
                        "Hidden entries shown."
                    } else {
                        "Hidden entries hidden."
                    },
                    StatusKind::Info,
                );
            }
            Err(err) => {
                self.show_hidden = !self.show_hidden;
                self.set_status(format!("Could not reread folder: {err}"), StatusKind::Error);
            }
        }
    }

    fn go_parent(&mut self) {
        let Some(parent) = self.cwd.parent().map(Path::to_path_buf) else {
            return;
        };
        let old = self.cwd.clone();
        self.enter_directory(&parent, Some(&old));
    }

    fn enter_directory(&mut self, directory: &Path, select_child: Option<&Path>) {
        let directory = fs::canonicalize(directory).unwrap_or_else(|_| directory.to_path_buf());
        match read_entries(&directory, self.show_hidden) {
            Ok(entries) => {
                self.cursor = select_child
                    .and_then(|child| {
                        let child = fs::canonicalize(child).unwrap_or_else(|_| child.to_path_buf());
                        entries.iter().position(|entry| entry.path == child)
                    })
                    .unwrap_or(0);
                self.entries = entries;
                self.cwd = directory;
                self.status = self.ready_status();
                self.status_kind = if self.has_core_tool_gap() {
                    StatusKind::Warn
                } else {
                    StatusKind::Info
                };
            }
            Err(err) => {
                self.set_status(
                    format!("Could not open {}: {err}", directory.display()),
                    StatusKind::Error,
                );
            }
        }
    }

    fn adjust_image_quality(&mut self, direction: i32, coarse: bool) {
        if self.image.lossless() || direction == 0 {
            return;
        }
        let step = if coarse { 5 } else { 1 };
        self.image.quality = step_value(
            self.image.quality,
            direction,
            step,
            MIN_IMAGE_QUALITY,
            MAX_IMAGE_QUALITY,
        );
    }

    fn activate_setting(&mut self) {
        let setting = SETTINGS[self.setting_cursor];
        match setting {
            Setting::VideoCodec
            | Setting::VideoEncoder
            | Setting::PipelineDevice
            | Setting::Decode
            | Setting::Scale
            | Setting::MaxEdge
            | Setting::PixelFormat
            | Setting::Container
            | Setting::Audio
            | Setting::ImageFormat
            | Setting::ImageMaxEdge
            | Setting::Preset => self.open_value_picker(setting),
            Setting::EncoderOptions => self.open_encoder_options(),
            Setting::ImageQuality => self.set_status(
                "Change image quality with ←/→ (or PgUp/PgDn for ±5).",
                StatusKind::Info,
            ),
            Setting::OutputFolder => self.open_output_editor(),
            Setting::Overwrite => self.overwrite = !self.overwrite,
            Setting::StripMetadata => self.strip_metadata = !self.strip_metadata,
        }
    }

    fn open_value_picker(&mut self, setting: Setting) {
        if setting == Setting::Preset {
            self.reload_presets();
            if let Some(error) = &self.preset_store_error {
                self.set_status(format!("Preset file error: {error}"), StatusKind::Error);
                return;
            }
        }
        if setting == Setting::PipelineDevice && !self.video.is_hardware(&self.capabilities) {
            self.set_status(
                "Software encoders have no hardware pipeline device.",
                StatusKind::Info,
            );
            return;
        }
        if setting == Setting::PixelFormat && self.video.uses_hardware_frames(&self.capabilities) {
            self.set_status(
                "The hardware frames pipeline determines the pixel format.",
                StatusKind::Info,
            );
            return;
        }
        if setting == Setting::PixelFormat {
            let name = self.video.encoder.clone();
            if !self.ensure_encoder_details(&name) {
                let error = self
                    .encoder_detail_errors
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| "encoder options could not be loaded".to_string());
                self.set_status(error, StatusKind::Error);
                return;
            }
        }

        match self.picker_data(setting) {
            Ok((title, options)) => {
                if options.is_empty() {
                    self.set_status("No options are available for this field.", StatusKind::Warn);
                    return;
                }
                let current = self.current_picker_value(setting);
                let cursor = options
                    .iter()
                    .position(|option| option.value == current)
                    .unwrap_or(0);
                self.overlay = Overlay::Picker(PickerState {
                    title: title.to_string(),
                    setting,
                    options,
                    cursor,
                });
            }
            Err(error) => self.set_status(error, StatusKind::Error),
        }
    }

    fn codec_picker_options(&self) -> Vec<PickerOption> {
        let available = self.capabilities.codecs();
        let mut options = Vec::new();
        let mut added = HashSet::new();

        for guidance in codec_guidance::CODEC_GUIDANCE {
            if !available.iter().any(|codec| codec == guidance.id) {
                continue;
            }
            let section = options
                .is_empty()
                .then_some("Common codecs")
                .map(ToOwned::to_owned);
            options.push(self.codec_picker_option(guidance.id, section));
            added.insert(guidance.id.to_string());
        }

        let mut first_other = true;
        for codec in available {
            if added.contains(&codec) {
                continue;
            }
            let section = first_other
                .then_some("Other FFmpeg codecs")
                .map(ToOwned::to_owned);
            options.push(self.codec_picker_option(&codec, section));
            first_other = false;
        }

        options
    }

    fn codec_picker_option(&self, codec: &str, section: Option<String>) -> PickerOption {
        PickerOption {
            label: codec_label(codec),
            note: Some(self.codec_picker_note(codec)),
            detail: self.codec_picker_detail(codec),
            value: codec.to_string(),
            enabled: true,
            section,
        }
    }

    fn codec_picker_note(&self, codec: &str) -> String {
        if let Some(guidance) = codec_guidance::for_codec(codec) {
            return format!("Best for: {}", guidance.short_best_for);
        }
        if let Some(long_name) = self
            .capabilities
            .codec_info(codec)
            .and_then(|info| info.long_name.as_deref())
        {
            return format!("FFmpeg: {long_name}");
        }
        "No FFmpeg description reported".to_string()
    }

    fn codec_picker_detail(&self, codec: &str) -> String {
        let guidance = codec_guidance::for_codec(codec);
        let info = self.capabilities.codec_info(codec);
        let mut lines = Vec::new();

        if let Some(guidance) = guidance {
            lines.push(format!("Best for (guidance): {}", guidance.best_for));
        }
        match info.and_then(|info| info.long_name.as_deref()) {
            Some(long_name) => lines.push(format!("FFmpeg: {long_name}")),
            None => lines.push("FFmpeg: no description reported".to_string()),
        }
        if let Some(info) = info {
            let properties = codec_property_summary(info);
            if !properties.is_empty() {
                lines.push(format!("Codec: {properties}"));
            }
        }

        let encoders = self.capabilities.encoders_for_codec(codec);
        let mut backends: Vec<Backend> = Vec::new();
        for encoder in &encoders {
            if !backends.contains(&encoder.backend) {
                backends.push(encoder.backend);
            }
        }
        let backend_labels = backends
            .iter()
            .map(|backend| backend.label())
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(if encoders.is_empty() {
            "Encoders in this build: none".to_string()
        } else {
            format!(
                "Encoders in this build: {} ({backend_labels})",
                encoders.len()
            )
        });
        if guidance.is_some() {
            lines.push("Guidance, not a guarantee; device and player support varies.".to_string());
        }
        lines.join("\n")
    }

    fn preset_picker_options(&self) -> Vec<PickerOption> {
        let mut options = vec![PickerOption {
            label: "Save current settings…".to_string(),
            note: Some("Create a named preset".to_string()),
            detail:
                "Save all current encoding settings under a name. Existing names are overwritten."
                    .to_string(),
            value: SAVE_PRESET_VALUE.to_string(),
            enabled: true,
            section: Some("Actions".to_string()),
        }];

        for (index, (name, preset)) in self.presets.iter().enumerate() {
            let error = self.validate_preset(preset).err();
            let summary = self.preset_summary(preset);
            options.push(PickerOption {
                label: name.clone(),
                note: Some(if error.is_some() {
                    "unavailable on this machine".to_string()
                } else {
                    summary
                }),
                detail: self.preset_detail(preset),
                value: name.clone(),
                enabled: error.is_none(),
                section: (index == 0).then_some("Saved presets".to_string()),
            });
        }
        options
    }

    fn picker_data(&self, setting: Setting) -> Result<(&'static str, Vec<PickerOption>), String> {
        let mut options = Vec::new();
        match setting {
            Setting::Preset => Ok(("Preset", self.preset_picker_options())),
            Setting::VideoCodec => Ok(("Video codec", self.codec_picker_options())),
            Setting::VideoEncoder => {
                if self.video.codec.is_empty() {
                    return Err("No video codec is selected.".to_string());
                }
                for encoder in self.capabilities.encoders_for_codec(&self.video.codec) {
                    let enabled = !encoder.backend.is_hardware()
                        || !self
                            .capabilities
                            .devices_for_backend(encoder.backend)
                            .is_empty();
                    options.push(PickerOption {
                        label: encoder.name.clone(),
                        detail: format!("{} · {}", encoder.backend.label(), encoder.description),
                        value: encoder.name.clone(),
                        enabled,
                        note: None,
                        section: None,
                    });
                }
                Ok(("Video encoder", options))
            }
            Setting::PipelineDevice => {
                let Some(backend) = self.video.backend(&self.capabilities) else {
                    return Err("No video encoder is selected.".to_string());
                };
                for device in self.capabilities.devices_for_backend(backend) {
                    options.push(PickerOption {
                        label: device.label.clone(),
                        detail: device.detail.clone(),
                        value: encode_device(device),
                        enabled: true,
                        note: None,
                        section: None,
                    });
                }
                Ok(("Pipeline device", options))
            }
            Setting::Decode | Setting::Scale => {
                options.push(PickerOption {
                    label: "software".to_string(),
                    detail: "CPU decode/scale stage".to_string(),
                    value: "software".to_string(),
                    enabled: true,
                    note: None,
                    section: None,
                });
                let decode = setting == Setting::Decode;
                let supported = if decode {
                    self.video.supports_hardware_decode(&self.capabilities)
                } else {
                    self.video.supports_hardware_scale(&self.capabilities)
                };
                if let Some(backend) = self.video.backend(&self.capabilities) {
                    if backend.is_hardware() {
                        let detail = if supported {
                            format!("{} device stage", backend.label())
                        } else if !backend.supports_hardware_stages() {
                            format!(
                                "Hardware {} is not wired for {} in this build",
                                if decode { "decode" } else { "scaling" },
                                backend.label()
                            )
                        } else if decode {
                            format!(
                                "FFmpeg reports no usable {} hardware decoder for the selected device",
                                backend.label()
                            )
                        } else if backend.hardware_scale_filter().is_none() {
                            format!(
                                "{} exposes no FFmpeg hardware scaling filter",
                                backend.label()
                            )
                        } else {
                            format!(
                                "FFmpeg reports no usable {} hardware scaling filter for the selected device",
                                backend.label()
                            )
                        };
                        options.push(PickerOption {
                            label: "hardware".to_string(),
                            detail,
                            value: "hardware".to_string(),
                            enabled: supported,
                            note: None,
                            section: None,
                        });
                    }
                }
                Ok((if decode { "Decode" } else { "Scale" }, options))
            }
            Setting::MaxEdge | Setting::ImageMaxEdge => {
                for edge in EDGE_OPTIONS {
                    options.push(PickerOption {
                        label: compact_edge(edge),
                        detail: if edge.is_some() {
                            "Longest edge is capped; never upscaled".to_string()
                        } else {
                            "Keep the source dimensions".to_string()
                        },
                        value: edge.map(|value| value.to_string()).unwrap_or_default(),
                        enabled: true,
                        note: None,
                        section: None,
                    });
                }
                Ok((
                    if setting == Setting::MaxEdge {
                        "Video max edge"
                    } else {
                        "Image max edge"
                    },
                    options,
                ))
            }
            Setting::PixelFormat => {
                options.push(PickerOption {
                    label: "auto".to_string(),
                    detail: "Encoder default".to_string(),
                    value: String::new(),
                    enabled: true,
                    note: None,
                    section: None,
                });
                for format in self.software_pixel_formats() {
                    options.push(PickerOption {
                        label: format.clone(),
                        detail: "FFmpeg supported pixel format".to_string(),
                        value: format,
                        enabled: true,
                        note: None,
                        section: None,
                    });
                }
                Ok(("Pixel format", options))
            }
            Setting::Container => {
                for container in &self.capabilities.containers {
                    options.push(PickerOption {
                        label: container.label.clone(),
                        detail: format!(
                            "FFmpeg muxer {} · .{}",
                            container.muxer, container.extension
                        ),
                        value: container.muxer.clone(),
                        enabled: true,
                        note: None,
                        section: None,
                    });
                }
                Ok(("Container", options))
            }
            Setting::Audio => {
                for mode in AUDIO_MODES {
                    let container_ok = mode.supported_in_container(&self.video.container);
                    let encoder_ok = mode
                        .required_encoder()
                        .is_none_or(|name| self.capabilities.audio_encoder_available(name));
                    let enabled = container_ok && encoder_ok;
                    let detail = if !container_ok {
                        format!(
                            "Not supported in {}. {}",
                            self.video.container,
                            mode.description()
                        )
                    } else if !encoder_ok {
                        format!(
                            "Audio encoder {} is not available in this FFmpeg build.",
                            mode.required_encoder().unwrap_or("required")
                        )
                    } else {
                        mode.description().to_string()
                    };
                    options.push(PickerOption {
                        label: mode.label().to_string(),
                        detail,
                        value: mode.label().to_string(),
                        enabled,
                        note: None,
                        section: None,
                    });
                }
                Ok(("Audio", options))
            }
            Setting::ImageFormat => {
                for format in IMAGE_FORMATS {
                    let support = &self.capabilities.image_support;
                    let enabled = support.output_supported(format.kind);
                    let detail = if format.kind == ImageFormatKind::Avif
                        && !support.avif_output_avifenc
                        && support.avif_output_ffmpeg
                    {
                        "FFmpeg fallback; transparency is not preserved".to_string()
                    } else if enabled {
                        format!(".{}", format.extension)
                    } else {
                        support
                            .output_hint(format.kind)
                            .unwrap_or_else(|| "output is unavailable".to_string())
                    };
                    options.push(PickerOption {
                        label: format.label.to_string(),
                        detail,
                        value: format.extension.to_string(),
                        enabled,
                        note: (!enabled).then(|| "unavailable".to_string()),
                        section: None,
                    });
                }
                Ok(("Image format", options))
            }
            _ => Err("This setting has no picker.".to_string()),
        }
    }

    fn current_picker_value(&self, setting: Setting) -> String {
        match setting {
            Setting::Preset => self
                .active_preset
                .clone()
                .unwrap_or_else(|| SAVE_PRESET_VALUE.to_string()),
            Setting::VideoCodec => self.video.codec.clone(),
            Setting::VideoEncoder => self.video.encoder.clone(),
            Setting::PipelineDevice => self
                .video
                .device
                .as_ref()
                .map(encode_device)
                .unwrap_or_default(),
            Setting::Decode => {
                if self.video.decode_hw {
                    "hardware".to_string()
                } else {
                    "software".to_string()
                }
            }
            Setting::Scale => {
                if self.video.scale_hw {
                    "hardware".to_string()
                } else {
                    "software".to_string()
                }
            }
            Setting::MaxEdge => self
                .video
                .max_edge
                .map(|value| value.to_string())
                .unwrap_or_default(),
            Setting::PixelFormat => self.video.pixel_format.clone().unwrap_or_default(),
            Setting::Container => self.video.container.clone(),
            Setting::Audio => self.video.audio.label().to_string(),
            Setting::ImageFormat => self.image.format.info().extension.to_string(),
            Setting::ImageMaxEdge => self
                .image
                .max_edge
                .map(|value| value.to_string())
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    fn apply_option_value(&mut self, setting: Setting, value: &str) {
        match setting {
            Setting::Preset => {
                if value == SAVE_PRESET_VALUE {
                    self.open_save_preset_editor();
                } else {
                    match self.load_preset(value) {
                        Ok(()) => {
                            self.set_status(format!("Loaded preset {value}."), StatusKind::Info)
                        }
                        Err(error) => self.set_status(
                            format!("Cannot load preset {value}: {error}"),
                            StatusKind::Error,
                        ),
                    }
                }
            }
            Setting::VideoCodec => self.set_video_codec(value),
            Setting::VideoEncoder => self.set_video_encoder(value),
            Setting::PipelineDevice => self.set_video_device(value),
            Setting::Decode => {
                let hardware = value == "hardware";
                if hardware && !self.video.supports_hardware_decode(&self.capabilities) {
                    self.set_status(
                        "Hardware decoding is not available for the selected encoder/device.",
                        StatusKind::Warn,
                    );
                    return;
                }
                self.video.decode_hw = hardware;
            }
            Setting::Scale => {
                let hardware = value == "hardware";
                if hardware && self.video.max_edge.is_none() {
                    self.set_status(
                        "Set a video max edge before selecting hardware scaling.",
                        StatusKind::Warn,
                    );
                    return;
                }
                if hardware && !self.video.supports_hardware_scale(&self.capabilities) {
                    self.set_status(
                        "Hardware scaling is not available for the selected encoder/device.",
                        StatusKind::Warn,
                    );
                    return;
                }
                self.video.scale_hw = hardware;
            }
            Setting::MaxEdge => {
                self.video.max_edge = parse_edge(value);
                if self.video.max_edge.is_none() {
                    self.video.scale_hw = false;
                }
            }
            Setting::PixelFormat => {
                self.video.pixel_format = if value.is_empty() {
                    None
                } else {
                    Some(value.to_string())
                };
            }
            Setting::Container => {
                if let Some(container) = self.capabilities.container(value).cloned() {
                    self.video.container = container.muxer;
                    self.video.container_extension = container.extension;
                    if !self
                        .video
                        .audio
                        .supported_in_container(&self.video.container)
                    {
                        self.set_status(
                            format!(
                                "Audio {} is not supported in {}; choose a compatible audio mode.",
                                self.video.audio.label(),
                                self.video.container
                            ),
                            StatusKind::Warn,
                        );
                    }
                }
            }
            Setting::Audio => {
                if let Some(mode) = AUDIO_MODES
                    .iter()
                    .find(|mode| mode.label().eq_ignore_ascii_case(value))
                {
                    self.video.audio = *mode;
                }
            }
            Setting::ImageFormat => {
                if let Some(format) = IMAGE_FORMATS
                    .iter()
                    .find(|format| format.extension == value)
                {
                    if !self
                        .capabilities
                        .image_support
                        .output_supported(format.kind)
                    {
                        let hint = self
                            .capabilities
                            .image_support
                            .output_hint(format.kind)
                            .unwrap_or_else(|| "the required encoder is unavailable".to_string());
                        self.set_status(
                            format!("{} output is unavailable: {hint}", format.label),
                            StatusKind::Error,
                        );
                        return;
                    }
                    self.image.format = format.kind;
                    self.image.quality = format.default_quality;
                }
            }
            Setting::ImageMaxEdge => {
                self.image.max_edge = parse_edge(value);
            }
            _ => {}
        }
    }

    fn set_video_codec(&mut self, codec: &str) {
        if codec == self.video.codec {
            return;
        }
        if self.apply_saved_video_choice(codec) {
            return;
        }
        let encoders = self.capabilities.encoders_for_codec(codec);
        if encoders.is_empty() {
            self.set_status(
                format!("No encoders available for codec {codec}."),
                StatusKind::Warn,
            );
            return;
        }
        let previous_backend = self
            .capabilities
            .encoder(&self.video.encoder)
            .map(|encoder| encoder.backend);
        let choice = previous_backend
            .and_then(|backend| encoders.iter().find(|encoder| encoder.backend == backend))
            .or_else(|| {
                encoders
                    .iter()
                    .find(|encoder| encoder.backend == Backend::Software)
            })
            .or_else(|| encoders.first())
            .map(|encoder| encoder.name.clone());
        if let Some(choice) = choice {
            self.set_video_encoder(&choice);
        }
    }

    fn set_video_encoder(&mut self, name: &str) {
        if name == self.video.encoder {
            return;
        }
        let Some(encoder) = self.capabilities.encoder(name).cloned() else {
            self.set_status(
                format!("Encoder {name} is not available."),
                StatusKind::Warn,
            );
            return;
        };
        let keep_device = if encoder.backend.is_hardware() {
            self.video
                .device
                .as_ref()
                .filter(|device| {
                    device.backend == encoder.backend
                        && self
                            .capabilities
                            .device(device.backend, &device.id)
                            .is_some()
                })
                .cloned()
        } else {
            None
        };

        self.video.codec = encoder.codec.clone();
        self.video.encoder = encoder.name.clone();
        self.video.options.clear();
        self.video.pixel_format = None;
        self.video.decode_hw = false;
        self.video.scale_hw = false;

        if encoder.backend.is_hardware() {
            self.video.device = keep_device.or_else(|| {
                self.capabilities
                    .devices_for_backend(encoder.backend)
                    .into_iter()
                    .next()
                    .cloned()
            });
            if self.video.device.is_none() {
                self.set_status(
                    format!(
                        "No {} device is available for {name}.",
                        encoder.backend.label()
                    ),
                    StatusKind::Warn,
                );
            }
        } else {
            self.video.device = None;
        }
        self.remember_video_choice();
    }

    fn set_video_device(&mut self, value: &str) {
        let Some((backend_id, id)) = value.split_once('|') else {
            return;
        };
        let Some(backend) = backend_from_id(backend_id) else {
            return;
        };
        if self.video.backend(&self.capabilities) != Some(backend) {
            self.set_status(
                "The selected device does not match the encoder backend.",
                StatusKind::Warn,
            );
            return;
        }
        if let Some(device) = self.capabilities.device(backend, id).cloned() {
            self.video.device = Some(device);
            self.remember_video_choice();
        } else {
            self.set_status(
                "That pipeline device is no longer available.",
                StatusKind::Warn,
            );
        }
    }

    fn open_encoder_options(&mut self) {
        let name = self.video.encoder.clone();
        if name.is_empty() {
            self.set_status("No video encoder is selected.", StatusKind::Warn);
            return;
        }
        if !self.ensure_encoder_details(&name) {
            let error = self
                .encoder_detail_errors
                .get(&name)
                .cloned()
                .unwrap_or_else(|| "encoder options could not be loaded".to_string());
            self.set_status(error, StatusKind::Error);
            return;
        }
        if self
            .current_encoder_details()
            .map(|details| details.options.is_empty())
            .unwrap_or(true)
        {
            self.set_status(
                format!("FFmpeg reports no configurable options for {name}."),
                StatusKind::Warn,
            );
            return;
        }
        self.overlay = Overlay::EncoderOptions { cursor: 0 };
    }

    pub fn setting_value(&self, setting: Setting) -> String {
        match setting {
            Setting::Preset => match &self.active_preset {
                None => "none".to_string(),
                Some(name) => match self.presets.get(name) {
                    Some(saved) if *saved == self.options() => name.clone(),
                    Some(_) => format!("{name} (modified)"),
                    None => format!("{name} (missing)"),
                },
            },
            Setting::VideoCodec => codec_label(&self.video.codec),
            Setting::VideoEncoder => self.video.encoder.clone(),
            Setting::PipelineDevice => self.video.describe_device(),
            Setting::Decode => {
                if self.video.decode_hw {
                    "hardware".to_string()
                } else {
                    "software".to_string()
                }
            }
            Setting::Scale => {
                if self.video.scale_hw {
                    "hardware".to_string()
                } else {
                    "software".to_string()
                }
            }
            Setting::MaxEdge => compact_edge(self.video.max_edge),
            Setting::PixelFormat => {
                if self.video.uses_hardware_frames(&self.capabilities) {
                    "hardware frames".to_string()
                } else {
                    self.video
                        .pixel_format
                        .clone()
                        .unwrap_or_else(|| "auto".to_string())
                }
            }
            Setting::EncoderOptions => {
                let count = self.video.options.len();
                if count == 0 {
                    "defaults".to_string()
                } else {
                    format!("{count} set")
                }
            }
            Setting::Container => self
                .capabilities
                .container(&self.video.container)
                .map(|container| container.label.clone())
                .unwrap_or_else(|| self.video.container.clone()),
            Setting::Audio => self.video.audio.label().to_string(),
            Setting::ImageFormat => self.image.format.info().label.to_string(),
            Setting::ImageQuality => {
                if self.image.lossless() {
                    "lossless".to_string()
                } else {
                    self.image.quality.to_string()
                }
            }
            Setting::ImageMaxEdge => compact_edge(self.image.max_edge),
            Setting::OutputFolder => self.output_dir.clone(),
            Setting::Overwrite => yes_no(self.overwrite),
            Setting::StripMetadata => yes_no(self.strip_metadata),
        }
    }

    pub fn setting_detail(&self, setting: Setting) -> String {
        match setting {
            Setting::Preset => match &self.active_preset {
                None => "No preset loaded. Presets store every encoding setting; open this row to save or load one. Loading is validated against this FFmpeg build and machine."
                    .to_string(),
                Some(name) => {
                    let state = match self.presets.get(name) {
                        Some(saved) if *saved == self.options() => "current settings match",
                        Some(_) => "current settings have changed",
                        None => "the saved preset is missing",
                    };
                    format!(
                        "Preset {name}: {state}. Presets store every encoding setting and are validated when loaded."
                    )
                }
            },
            Setting::VideoCodec => {
                let guidance = codec_guidance::for_codec(&self.video.codec);
                let info = self.capabilities.codec_info(&self.video.codec);
                let mut parts = Vec::new();
                if let Some(guidance) = guidance {
                    parts.push(format!("Best for (guidance): {}", guidance.best_for));
                }
                if let Some(long_name) = info.and_then(|info| info.long_name.as_deref()) {
                    parts.push(format!("FFmpeg: {long_name}."));
                } else {
                    parts.push("FFmpeg: no description reported".to_string());
                }
                let count = self
                    .capabilities
                    .encoders_for_codec(&self.video.codec)
                    .len();
                parts.push(format!("{count} encoder(s) in this build."));
                parts.join(" ")
            }
            Setting::VideoEncoder => {
                let backend = self
                    .capabilities
                    .encoder(&self.video.encoder)
                    .map(|encoder| encoder.backend.label())
                    .unwrap_or("unknown");
                format!(
                    "FFmpeg encoder {}. Backend: {backend}. Encoder-specific parameters are under Encoder options.",
                    self.video.encoder
                )
            }
            Setting::PipelineDevice => {
                if let Some(device) = &self.video.device {
                    if device.detail.is_empty() {
                        device.label.clone()
                    } else {
                        format!("{} · {}", device.label, device.detail)
                    }
                } else {
                    "No hardware pipeline device. Software encoders use CPU stages only."
                        .to_string()
                }
            }
            Setting::Decode => {
                let Some(backend) = self.video.backend(&self.capabilities) else {
                    return "No encoder selected.".to_string();
                };
                if self.video.supports_hardware_decode(&self.capabilities) {
                    format!(
                        "Decode stage. Software decoding or {backend} hardware decoding with the selected device.",
                        backend = backend.label()
                    )
                } else {
                    "Decode stage. Hardware decoding is unavailable for this encoder/device."
                        .to_string()
                }
            }
            Setting::Scale => {
                if self.video.supports_hardware_scale(&self.capabilities) {
                    "Scale stage. Software scaling or the selected device's hardware scaler. Requires a video max edge."
                        .to_string()
                } else {
                    "Scale stage. Hardware scaling is unavailable for this encoder/device."
                        .to_string()
                }
            }
            Setting::MaxEdge => "Caps the longest edge. Frames are never upscaled; software scaling keeps even dimensions."
                .to_string(),
            Setting::PixelFormat => {
                if self.video.uses_hardware_frames(&self.capabilities) {
                    "Pixel format is determined by the hardware frames pipeline.".to_string()
                } else {
                    "FFmpeg encoder pixel format. Auto leaves the encoder default.".to_string()
                }
            }
            Setting::EncoderOptions => {
                if let Some(details) = self.current_encoder_details() {
                    format!(
                        "FFmpeg encoder options for {}: {} available, {} set. Managed device fields are not shown here.",
                        self.video.encoder,
                        details.options.len(),
                        self.video.options.len()
                    )
                } else {
                    format!(
                        "Open the encoder options editor to query FFmpeg for {} parameters.",
                        self.video.encoder
                    )
                }
            }
            Setting::Container => {
                if let Some(container) = self.capabilities.container(&self.video.container) {
                    format!(
                        "FFmpeg muxer {} · extension .{}",
                        container.muxer, container.extension
                    )
                } else {
                    "No container selected.".to_string()
                }
            }
            Setting::Audio => self.video.audio.description().to_string(),
            Setting::ImageFormat => {
                format!(
                    "Image format {}. Extension .{}.",
                    self.image.format.info().label,
                    self.image.format.info().extension
                )
            }
            Setting::ImageQuality => {
                if self.image.lossless() {
                    "PNG is lossless; quality is not used.".to_string()
                } else {
                    "1–100; numeric quality value passed to the selected image encoder.".to_string()
                }
            }
            Setting::ImageMaxEdge => "Caps the longest image edge. Images are never upscaled."
                .to_string(),
            Setting::OutputFolder => {
                "Relative folders are created inside each source file's folder; absolute paths are used as-is."
                    .to_string()
            }
            Setting::Overwrite => {
                "Replace existing output files. Source files are never overwritten; finished encodes are moved into place only after success."
                    .to_string()
            }
            Setting::StripMetadata => {
                "Remove EXIF, GPS, timestamps and other tags. Rotation is applied first so pictures stay upright."
                    .to_string()
            }
        }
    }

    fn open_output_editor(&mut self) {
        self.output_input = self.output_dir.clone();
        self.overlay = Overlay::EditOutput;
    }

    fn set_status(&mut self, message: impl Into<String>, kind: StatusKind) {
        self.status = message.into();
        self.status_kind = kind;
    }

    fn start_batch(&mut self) {
        if self.selected.is_empty() {
            self.set_status(
                "Nothing selected. Use Space to check files.",
                StatusKind::Warn,
            );
            return;
        }

        if let Err(error) = self.video.validate_static(&self.capabilities) {
            self.set_status(
                format!("Video settings invalid: {error}"),
                StatusKind::Error,
            );
            return;
        }

        let files: Vec<PathBuf> = self.selected.iter().cloned().collect();
        let mut plan =
            plan_jobs_with_image_support(&files, &self.options(), &self.capabilities.image_support);
        if plan.jobs.is_empty() {
            let reason = plan
                .skipped
                .first()
                .map(|skipped| skipped.reason.clone())
                .unwrap_or_else(|| "nothing could be queued".to_string());
            self.set_status(format!("Nothing to encode: {reason}"), StatusKind::Warn);
            return;
        }

        let has_video = plan.jobs.iter().any(|job| job.kind == MediaKind::Video);
        if has_video {
            if let Err(error) = validate_output_configuration(&self.options()) {
                self.set_status(
                    format!("Output configuration is not supported: {error}"),
                    StatusKind::Error,
                );
                return;
            }
        }

        let mut preflight_lines = Vec::new();
        let mut kept_jobs = Vec::with_capacity(plan.jobs.len());
        for job in std::mem::take(&mut plan.jobs) {
            let name = job
                .source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| job.source.display().to_string());
            match job.kind {
                MediaKind::Video => {
                    let video_plan = probe(&job.source).and_then(|info| {
                        plan_video_streams(&info, &job.options.video, &self.capabilities)
                    });
                    match video_plan {
                        Ok(video_plan) => {
                            for warning in &video_plan.warnings {
                                preflight_lines.push(format!("{name}: {warning}"));
                            }
                            let hardware_pipeline = job.options.video.decode_hw
                                || job.options.video.scale_hw
                                || Backend::from_encoder_name(&job.options.video.encoder)
                                    .is_hardware();
                            if hardware_pipeline {
                                match preflight_video_job(&job, &self.capabilities) {
                                    Ok(_) => kept_jobs.push(job),
                                    Err(error) => {
                                        preflight_lines.push(format!(
                                            "{name}: hardware preflight failed: {error}"
                                        ));
                                        plan.skipped.push(Skipped {
                                            source: job.source,
                                            target: Some(job.target),
                                            reason: format!("hardware preflight failed: {error}"),
                                        });
                                    }
                                }
                            } else {
                                kept_jobs.push(job);
                            }
                        }
                        Err(error) => {
                            preflight_lines.push(format!("{name}: {error}"));
                            plan.skipped.push(Skipped {
                                source: job.source,
                                target: Some(job.target),
                                reason: format!("input preflight failed: {error}"),
                            });
                        }
                    }
                }
                MediaKind::Image => {
                    if is_avif(&job.source) {
                        match validate_avif_input(&job.source) {
                            Ok(()) => kept_jobs.push(job),
                            Err(error) => {
                                preflight_lines
                                    .push(format!("{name}: AVIF decode failed: {error}"));
                                plan.skipped.push(Skipped {
                                    source: job.source,
                                    target: Some(job.target),
                                    reason: format!("AVIF decode failed: {error}"),
                                });
                            }
                        }
                    } else {
                        kept_jobs.push(job);
                    }
                }
            }
        }
        plan.jobs = kept_jobs;

        if plan.jobs.is_empty() {
            let reason = plan
                .skipped
                .first()
                .map(|skipped| skipped.reason.clone())
                .unwrap_or_else(|| "nothing could be queued".to_string());
            self.set_status(format!("Nothing to encode: {reason}"), StatusKind::Warn);
            return;
        }

        if preflight_lines.is_empty() {
            self.begin_batch(plan);
        } else {
            self.pending_batch = Some(plan);
            self.overlay = Overlay::Preflight {
                lines: preflight_lines,
            };
        }
    }

    fn begin_batch(&mut self, plan: Plan) {
        let job_count = plan.jobs.len();
        let skipped_count = plan.skipped.len();
        self.jobs = plan.jobs;
        self.skipped = plan.skipped;
        self.outcomes = vec![None; self.jobs.len()];
        self.current_job = None;
        self.current_progress = None;
        self.current_speed = None;
        self.current_fps = None;
        self.job_started = None;
        self.batch_started = Some(Instant::now());
        self.batch_elapsed = Duration::ZERO;
        self.batch_cancelled = false;
        self.worker_lost = false;
        self.cancel_requested = false;
        self.batch_finished = false;
        self.summary_cursor = 0;
        self.summary_items.clear();
        self.overlay = Overlay::None;
        self.screen = Screen::Running;
        self.status = if skipped_count > 0 {
            format!("Encoding {job_count} file(s); {skipped_count} skipped. See the final report.")
        } else {
            format!("Encoding {job_count} file(s).")
        };
        self.status_kind = StatusKind::Info;
        self.engine = Some(Engine::start(self.jobs.clone(), self.capabilities.clone()));
    }

    pub fn drain_scan(&mut self) {
        if self.scan.is_none() {
            return;
        }

        let mut messages = Vec::new();
        let mut disconnected = false;
        if let Some(scan) = &self.scan {
            loop {
                match scan.receiver.try_recv() {
                    Ok(message) => messages.push(message),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        for message in messages {
            self.apply_scan_message(message);
        }

        if disconnected
            && self
                .scan
                .as_ref()
                .is_some_and(|scan| scan.pending_finish.is_none())
        {
            let root = self.scan.take().map(|scan| scan.root);
            self.overlay = Overlay::None;
            self.set_status(
                match root {
                    Some(root) => {
                        format!("Scan worker stopped unexpectedly for {}.", root.display())
                    }
                    None => "Scan worker stopped unexpectedly.".to_string(),
                },
                StatusKind::Error,
            );
        }
    }

    fn apply_scan_message(&mut self, message: ScanMessage) {
        match message {
            ScanMessage::Progress(progress) => {
                if let Some(scan) = &mut self.scan {
                    scan.directories = progress.directories;
                    scan.media = progress.media;
                    scan.warnings = progress.warnings;
                }
                if let Overlay::Scanning {
                    directories,
                    media,
                    warnings,
                    ..
                } = &mut self.overlay
                {
                    *directories = progress.directories;
                    *media = progress.media;
                    *warnings = progress.warnings;
                }
            }
            ScanMessage::Finished(result) => {
                let defer = self
                    .scan
                    .as_ref()
                    .and_then(|scan| scan.modal_shown_at)
                    .is_some_and(|shown| shown.elapsed() < SCAN_MODAL_MIN_VISIBLE);
                if defer {
                    if let Some(scan) = &mut self.scan {
                        scan.pending_finish = Some(result);
                    }
                } else {
                    self.finish_scan(result);
                }
            }
        }
    }

    fn finish_scan(&mut self, result: Result<ScanOutcome, String>) {
        let Some(scan) = self.scan.take() else {
            return;
        };
        self.overlay = Overlay::None;
        match result {
            Ok(outcome) => self.apply_scan_outcome(scan.root, outcome),
            Err(error) => self.set_status(
                format!("Could not scan {}: {error}", scan.root.display()),
                StatusKind::Error,
            ),
        }
    }

    pub fn update_scan_ui(&mut self) {
        let finish = self.scan.as_ref().is_some_and(|scan| {
            scan.pending_finish.is_some()
                && scan
                    .modal_shown_at
                    .is_some_and(|shown| shown.elapsed() >= SCAN_MODAL_MIN_VISIBLE)
        });
        if finish {
            if let Some(result) = self
                .scan
                .as_mut()
                .and_then(|scan| scan.pending_finish.take())
            {
                self.finish_scan(result);
            }
            return;
        }

        let show = self.scan.as_ref().is_some_and(|scan| {
            scan.modal_shown_at.is_none()
                && scan.pending_finish.is_none()
                && scan.started_at.elapsed() >= SCAN_MODAL_DELAY
        });
        if show {
            let (root, directories, media, warnings) = match &self.scan {
                Some(scan) => (
                    scan.root.clone(),
                    scan.directories,
                    scan.media,
                    scan.warnings,
                ),
                None => return,
            };
            self.overlay = Overlay::Scanning {
                root,
                directories,
                media,
                warnings,
            };
            if let Some(scan) = &mut self.scan {
                scan.modal_shown_at = Some(Instant::now());
            }
        }
    }

    fn apply_scan_outcome(&mut self, root: PathBuf, outcome: ScanOutcome) {
        let before = self.selected.len();
        for path in outcome.media {
            self.selected.insert(path);
        }
        let added = self.selected.len().saturating_sub(before);
        let mut message = if added == 0 {
            format!(
                "No new media files found under {}; {} total selected.",
                root.display(),
                self.selected.len()
            )
        } else {
            format!(
                "Selected {added} new media file(s) under {}; {} total.",
                root.display(),
                self.selected.len()
            )
        };
        if outcome.warnings > 0 {
            message.push_str(&format!(" {} warning(s).", outcome.warnings));
        }
        if outcome.output_dirs_skipped > 0 {
            message.push_str(&format!(
                " Skipped {} active output folder(s).",
                outcome.output_dirs_skipped
            ));
        }
        if outcome.symlinks_skipped > 0 {
            message.push_str(&format!(
                " Skipped {} symlink(s).",
                outcome.symlinks_skipped
            ));
        }
        let kind = if outcome.warnings > 0 {
            StatusKind::Warn
        } else {
            StatusKind::Info
        };
        self.set_status(message, kind);
    }

    pub fn drain_engine(&mut self) {
        if self.engine.is_none() {
            return;
        }

        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(engine) = &self.engine {
            loop {
                match engine.events.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        for event in events {
            self.apply_engine_event(event);
        }

        if disconnected && !self.batch_finished {
            self.worker_lost = true;
            self.batch_finished = true;
        }

        if self.batch_finished {
            self.finish_batch();
        }
    }

    fn apply_engine_event(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::JobStarted { index } => {
                self.current_job = Some(index);
                self.current_progress = Some(0.0);
                self.current_speed = None;
                self.current_fps = None;
                self.job_started = Some(Instant::now());
            }
            EngineEvent::Progress {
                index,
                fraction,
                speed,
                fps,
            } => {
                self.current_job = Some(index);
                self.current_progress = fraction;
                self.current_speed = speed;
                self.current_fps = fps;
            }
            EngineEvent::JobFinished { index, outcome } => {
                if let Some(slot) = self.outcomes.get_mut(index) {
                    *slot = Some(outcome);
                }
                if self.current_job == Some(index) {
                    self.current_progress = Some(1.0);
                    self.current_speed = None;
                    self.current_fps = None;
                }
            }
            EngineEvent::BatchFinished { cancelled } => {
                self.batch_cancelled = cancelled;
                self.batch_finished = true;
            }
        }
    }

    fn finish_batch(&mut self) {
        if let Some(engine) = self.engine.take() {
            engine.join();
        }
        if let Some(started) = self.batch_started {
            self.batch_elapsed = started.elapsed();
        }
        self.current_job = None;
        self.job_started = None;
        self.cancel_requested = false;
        self.batch_finished = false;

        self.build_summary();
        self.screen = Screen::Summary;

        let failures = self
            .summary_items
            .iter()
            .filter(|item| item.status == SummaryStatus::Failed)
            .count();
        let successes = self
            .summary_items
            .iter()
            .filter(|item| item.status == SummaryStatus::Success)
            .count();
        let skipped = self
            .summary_items
            .iter()
            .filter(|item| item.status == SummaryStatus::Skipped)
            .count();
        let warned = self
            .outcomes
            .iter()
            .filter_map(|outcome| outcome.as_ref())
            .filter(|outcome| outcome.succeeded() && !outcome.warnings.is_empty())
            .count();

        if self.worker_lost {
            self.set_status(
                "The worker stopped unexpectedly. Partial results are shown.",
                StatusKind::Error,
            );
        } else if self.batch_cancelled {
            self.set_status(
                "Batch cancelled. Partial results are shown.",
                StatusKind::Warn,
            );
        } else if failures > 0 {
            self.set_status(
                format!("Finished with {failures} failure(s). Press Enter to go back."),
                StatusKind::Warn,
            );
        } else if successes > 0 {
            let warning_note = if warned > 0 {
                format!(", {warned} with warnings")
            } else {
                String::new()
            };
            self.set_status(
                format!(
                    "Finished: {successes} converted{warning_note}{}.",
                    if skipped > 0 {
                        format!(", {skipped} skipped")
                    } else {
                        String::new()
                    }
                ),
                StatusKind::Good,
            );
        } else {
            self.set_status("Batch finished without converted files.", StatusKind::Warn);
        }
    }

    fn build_summary(&mut self) {
        let mut items = Vec::new();
        for (index, job) in self.jobs.iter().enumerate() {
            let outcome = self
                .outcomes
                .get(index)
                .and_then(|outcome| outcome.as_ref());

            let (status, message, output_bytes) = match outcome {
                Some(outcome) if outcome.succeeded() => (
                    SummaryStatus::Success,
                    (!outcome.warnings.is_empty()).then(|| outcome.warnings.join(" ")),
                    outcome.output_bytes,
                ),
                Some(outcome) if outcome.error.as_deref() == Some(CANCELLED_MESSAGE) => (
                    SummaryStatus::Cancelled,
                    Some(CANCELLED_MESSAGE.to_string()),
                    0,
                ),
                Some(outcome) => (SummaryStatus::Failed, outcome.error.clone(), 0),
                None if self.batch_cancelled => {
                    (SummaryStatus::Cancelled, Some("Not started".to_string()), 0)
                }
                None if self.worker_lost => (
                    SummaryStatus::Failed,
                    Some("The worker stopped before this file finished".to_string()),
                    0,
                ),
                None => (
                    SummaryStatus::Failed,
                    Some("No result was reported".to_string()),
                    0,
                ),
            };

            items.push(SummaryItem {
                source: job.source.clone(),
                target: Some(job.target.clone()),
                status,
                output_label: Some(job.output_label().to_string()),
                input_bytes: outcome.map(|outcome| outcome.input_bytes).unwrap_or(0),
                output_bytes,
                elapsed: outcome.map(|outcome| outcome.elapsed),
                message,
            });
        }

        for skipped in &self.skipped {
            let input_bytes = fs::metadata(&skipped.source)
                .map(|meta| meta.len())
                .unwrap_or(0);
            items.push(SummaryItem {
                source: skipped.source.clone(),
                target: skipped.target.clone(),
                status: SummaryStatus::Skipped,
                output_label: skipped
                    .target
                    .as_ref()
                    .and_then(|target| target.extension())
                    .and_then(|extension| extension.to_str())
                    .map(|extension| extension.to_ascii_uppercase()),
                input_bytes,
                output_bytes: 0,
                elapsed: None,
                message: Some(skipped.reason.clone()),
            });
        }

        self.summary_items = items;
        self.summary_cursor = 0;
    }

    pub fn selected_count_by_kind(&self, kind: MediaKind) -> usize {
        self.selected
            .iter()
            .filter(|path| media_kind(path) == Some(kind))
            .count()
    }

    pub fn summary_totals(&self) -> (usize, usize, usize, usize, u64, u64) {
        let mut successes = 0usize;
        let mut failures = 0usize;
        let mut skipped = 0usize;
        let mut cancelled = 0usize;
        let mut input_bytes = 0u64;
        let mut output_bytes = 0u64;

        for item in &self.summary_items {
            match item.status {
                SummaryStatus::Success => {
                    successes += 1;
                    input_bytes += item.input_bytes;
                    output_bytes += item.output_bytes;
                }
                SummaryStatus::Failed => failures += 1,
                SummaryStatus::Skipped => skipped += 1,
                SummaryStatus::Cancelled => cancelled += 1,
                SummaryStatus::Pending => {}
            }
        }

        (
            successes,
            failures,
            skipped,
            cancelled,
            input_bytes,
            output_bytes,
        )
    }

    pub fn summary_line(&self) -> String {
        let (successes, failures, skipped, cancelled, input_bytes, output_bytes) =
            self.summary_totals();
        let change = if input_bytes > output_bytes {
            let saved = input_bytes - output_bytes;
            let percent = if input_bytes > 0 {
                (saved as f64 / input_bytes as f64) * 100.0
            } else {
                0.0
            };
            format!("saved {} ({percent:.0}% smaller)", format_bytes(saved))
        } else if output_bytes > input_bytes {
            let grew = output_bytes - input_bytes;
            let percent = if input_bytes > 0 {
                (grew as f64 / input_bytes as f64) * 100.0
            } else {
                0.0
            };
            format!("grew by {} ({percent:.0}% larger)", format_bytes(grew))
        } else {
            "same size".to_string()
        };
        let mut parts = vec![
            format!("{successes} converted"),
            format!("{failures} failed"),
            format!("{skipped} skipped"),
        ];
        if cancelled > 0 {
            parts.push(format!("{cancelled} cancelled"));
        }
        if successes > 0 {
            parts.push(change);
        }
        parts.push(format_duration(self.batch_elapsed));
        parts.join(" · ")
    }
}

fn default_defaults_path() -> Option<PathBuf> {
    config_file_path("defaults.json")
}

fn default_presets_path() -> Option<PathBuf> {
    config_file_path("presets.json")
}

fn config_file_path(file: &str) -> Option<PathBuf> {
    if let Some(directory) = env::var_os("MEDIAMILL_CONFIG_DIR") {
        return Some(PathBuf::from(directory).join(file));
    }
    if let Some(directory) = env::var_os("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(directory).join("mediamill").join(file));
    }
    env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/mediamill").join(file))
}

fn valid_saved_choice(
    capabilities: &Capabilities,
    codec: &str,
    encoder_name: &str,
    device: Option<&PipelineDevice>,
) -> Option<SavedCodecChoice> {
    let encoder = capabilities.encoder(encoder_name)?;
    if encoder.codec != codec {
        return None;
    }
    if encoder.backend.is_hardware() {
        let device = device?;
        if device.backend != encoder.backend
            || capabilities.device(device.backend, &device.id).is_none()
        {
            return None;
        }
    } else if device.is_some() {
        return None;
    }
    Some(SavedCodecChoice {
        encoder: encoder_name.to_string(),
        device: device.cloned(),
    })
}

fn compact_edge(edge: Option<u32>) -> String {
    match edge {
        None => "Original".to_string(),
        Some(value) => format!("{value} px"),
    }
}

fn codec_property_summary(info: &CodecInfo) -> String {
    let mut parts = Vec::new();
    match (info.lossy, info.lossless) {
        (true, true) => parts.push("lossy + lossless compression".to_string()),
        (true, false) => parts.push("lossy compression".to_string()),
        (false, true) => parts.push("lossless compression".to_string()),
        (false, false) => {}
    }
    if info.intra_only {
        parts.push("intra-only".to_string());
    }
    let support = match (info.encode, info.decode) {
        (true, true) => Some("encode + decode"),
        (true, false) => Some("encode only"),
        (false, true) => Some("decode only"),
        (false, false) => None,
    };
    if let Some(support) = support {
        parts.push(support.to_string());
    }
    if info.video {
        parts.push("video".to_string());
    }
    parts.join("; ")
}

fn yes_no(value: bool) -> String {
    if value { "On" } else { "Off" }.to_string()
}

fn encode_device(device: &PipelineDevice) -> String {
    format!("{}|{}", device.backend.id(), device.id)
}

fn backend_from_id(id: &str) -> Option<Backend> {
    Backend::HARDWARE
        .iter()
        .copied()
        .find(|backend| backend.id() == id)
}

fn parse_edge(value: &str) -> Option<u32> {
    if value.is_empty() {
        None
    } else {
        value.parse::<u32>().ok()
    }
}

fn is_hardware_pixel_format(format: &str) -> bool {
    matches!(
        format,
        "cuda"
            | "cuarray"
            | "vaapi"
            | "qsv"
            | "amf"
            | "vulkan"
            | "d3d11"
            | "d3d11va"
            | "dxva2"
            | "dxva2_vld"
            | "vdpau"
            | "videotoolbox"
            | "videotoolbox_vld"
    )
}

fn validate_option_value(option: &EncoderOption, value: &str) -> Result<(), String> {
    let type_name = option.type_name.to_ascii_lowercase();
    let choice_match = option.choices.iter().any(|choice| {
        choice.name.eq_ignore_ascii_case(value) || choice.value.eq_ignore_ascii_case(value)
    });

    if type_name.contains("bool") {
        let lowered = value.to_ascii_lowercase();
        if matches!(lowered.as_str(), "0" | "1" | "true" | "false" | "auto") {
            return Ok(());
        }
        return Err("expected a boolean value (0, 1, true, false, auto)".to_string());
    }

    if type_name.contains("int") || type_name.contains("float") {
        if let Ok(parsed) = value.parse::<f64>() {
            if let Some((min, max)) = option.range {
                if !(min..=max).contains(&parsed) {
                    return Err(format!("value must be between {min} and {max}"));
                }
            }
            return Ok(());
        }
        if choice_match || option.choices.is_empty() {
            return Ok(());
        }
        let choices = option
            .choices
            .iter()
            .take(6)
            .map(|choice| choice.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("expected a number or one of: {choices}"));
    }

    Ok(())
}

fn read_entries(directory: &Path, show_hidden: bool) -> std::io::Result<Vec<Entry>> {
    let mut entries = Vec::new();

    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }

        let path = entry.path();
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };

        if metadata.is_dir() {
            entries.push(Entry {
                path,
                name,
                is_dir: true,
                kind: None,
                size: 0,
            });
        } else if let Some(kind) = media_kind(&path) {
            entries.push(Entry {
                path,
                name,
                is_dir: false,
                kind: Some(kind),
                size: metadata.len(),
            });
        }
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });

    if let Some(parent) = directory.parent() {
        entries.insert(
            0,
            Entry {
                path: parent.to_path_buf(),
                name: "..".to_string(),
                is_dir: true,
                kind: None,
                size: 0,
            },
        );
    }

    Ok(entries)
}

fn step_value(value: u8, direction: i32, step: i32, min: u8, max: u8) -> u8 {
    (value as i32 + direction * step).clamp(min as i32, max as i32) as u8
}

pub fn format_duration(duration: Duration) -> String {
    let total = duration.as_secs();
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capabilities::{Backend, Capabilities};
    use crate::config::{AudioMode, ImageFormatKind};
    use tempfile::tempdir;

    fn test_app() -> (tempfile::TempDir, App) {
        let temp = tempdir().unwrap();
        fs::write(temp.path().join("clip.mp4"), b"video").unwrap();
        fs::write(temp.path().join("photo.png"), b"image").unwrap();
        let app = App::new_with_capabilities(
            temp.path().to_path_buf(),
            None,
            "out".to_string(),
            false,
            false,
            Capabilities::fixture(),
        )
        .unwrap();
        (temp, app)
    }

    fn wait_for_scan(app: &mut App) {
        for _ in 0..600 {
            app.drain_scan();
            app.update_scan_ui();
            if !app.scan_active() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("recursive scan did not finish");
    }

    fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        app.handle_event(Event::Key(KeyEvent::new(code, modifiers)));
    }

    #[test]
    fn recursive_tree_selects_mixed_media_from_the_current_folder() {
        let (temp, mut app) = test_app();
        fs::create_dir_all(temp.path().join("nested")).unwrap();
        fs::create_dir_all(temp.path().join("out")).unwrap();
        fs::create_dir_all(temp.path().join("nested").join("out")).unwrap();
        fs::write(temp.path().join("nested").join("movie.mov"), b"video").unwrap();
        fs::write(temp.path().join("nested").join("photo.webp"), b"image").unwrap();
        fs::write(temp.path().join("out").join("old.mp4"), b"old").unwrap();
        fs::write(
            temp.path().join("nested").join("out").join("old.png"),
            b"old",
        )
        .unwrap();
        app.selected.insert(temp.path().join("clip.mp4"));
        app.cursor = app
            .entries
            .iter()
            .position(|entry| entry.name == "..")
            .unwrap();

        press(&mut app, KeyCode::Char('A'), KeyModifiers::SHIFT);
        assert!(app.scan_active());
        assert!(matches!(app.overlay, Overlay::None));
        wait_for_scan(&mut app);

        assert!(!app.scan_active());
        assert!(matches!(app.overlay, Overlay::None));
        assert!(app.selected.contains(&temp.path().join("clip.mp4")));
        assert!(app.selected.contains(&temp.path().join("photo.png")));
        assert!(
            app.selected
                .contains(&temp.path().join("nested").join("movie.mov"))
        );
        assert!(
            app.selected
                .contains(&temp.path().join("nested").join("photo.webp"))
        );
        assert!(
            !app.selected
                .contains(&temp.path().join("out").join("old.mp4"))
        );
        assert!(
            !app.selected
                .contains(&temp.path().join("nested").join("out").join("old.png"))
        );
        assert_eq!(app.selected.len(), 4);
        assert!(
            app.status.contains("Selected 3 new media"),
            "{}",
            app.status
        );
    }

    #[test]
    fn recursive_tree_can_target_a_highlighted_folder() {
        let temp = tempdir().unwrap();
        fs::create_dir_all(temp.path().join("album").join("nested")).unwrap();
        fs::write(temp.path().join("outside.mp4"), b"video").unwrap();
        fs::write(temp.path().join("album").join("clip.mp4"), b"video").unwrap();
        fs::write(
            temp.path().join("album").join("nested").join("photo.jpg"),
            b"image",
        )
        .unwrap();
        let mut app = App::new_with_capabilities(
            temp.path().to_path_buf(),
            None,
            "out".to_string(),
            false,
            false,
            Capabilities::fixture(),
        )
        .unwrap();
        app.cursor = app
            .entries
            .iter()
            .position(|entry| entry.name == "album")
            .unwrap();

        press(&mut app, KeyCode::Char('A'), KeyModifiers::SHIFT);
        wait_for_scan(&mut app);

        assert!(
            app.selected
                .contains(&temp.path().join("album").join("clip.mp4"))
        );
        assert!(
            app.selected
                .contains(&temp.path().join("album").join("nested").join("photo.jpg"))
        );
        assert!(!app.selected.contains(&temp.path().join("outside.mp4")));
        assert_eq!(app.selected.len(), 2);
    }

    #[test]
    fn recursive_tree_from_a_file_row_targets_the_current_folder() {
        let (temp, mut app) = test_app();
        app.cursor = app
            .entries
            .iter()
            .position(|entry| entry.name == "clip.mp4")
            .unwrap();

        press(&mut app, KeyCode::Char('A'), KeyModifiers::SHIFT);
        wait_for_scan(&mut app);

        assert!(app.selected.contains(&temp.path().join("clip.mp4")));
        assert!(app.selected.contains(&temp.path().join("photo.png")));
        assert_eq!(app.selected.len(), 2);
    }

    #[test]
    fn recursive_tree_selection_can_be_cleared_under_its_root() {
        let temp = tempdir().unwrap();
        fs::create_dir_all(temp.path().join("album")).unwrap();
        fs::create_dir_all(temp.path().join("other")).unwrap();
        fs::write(temp.path().join("album").join("clip.mp4"), b"video").unwrap();
        fs::write(temp.path().join("other").join("photo.jpg"), b"image").unwrap();
        let mut app = App::new_with_capabilities(
            temp.path().to_path_buf(),
            None,
            "out".to_string(),
            false,
            false,
            Capabilities::fixture(),
        )
        .unwrap();
        app.selected
            .insert(temp.path().join("album").join("clip.mp4"));
        app.selected
            .insert(temp.path().join("other").join("photo.jpg"));
        app.cursor = app
            .entries
            .iter()
            .position(|entry| entry.name == "album")
            .unwrap();

        press(&mut app, KeyCode::Char('U'), KeyModifiers::SHIFT);

        assert!(!app.scan_active());
        assert!(
            !app.selected
                .contains(&temp.path().join("album").join("clip.mp4"))
        );
        assert!(
            app.selected
                .contains(&temp.path().join("other").join("photo.jpg"))
        );
        assert!(
            app.status.contains("Removed 1 selected file"),
            "{}",
            app.status
        );
    }

    #[test]
    fn escape_cancels_a_recursive_scan_without_changing_selection() {
        let (_temp, mut app) = test_app();
        app.selected.insert(app.cwd.join("clip.mp4"));
        app.cursor = app
            .entries
            .iter()
            .position(|entry| entry.name == "..")
            .unwrap();

        press(&mut app, KeyCode::Char('A'), KeyModifiers::SHIFT);
        assert!(app.scan_active());
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE);

        assert!(!app.scan_active());
        assert!(matches!(app.overlay, Overlay::None));
        assert_eq!(app.selected.len(), 1);
        assert!(app.status.contains("Scan cancelled"), "{}", app.status);
    }

    #[test]
    fn recursive_scan_modal_is_delayed_and_kept_visible() {
        let (_temp, mut app) = test_app();
        let (_sender, receiver) = std::sync::mpsc::channel();
        app.scan = Some(ActiveScan {
            receiver,
            cancel: Arc::new(AtomicBool::new(false)),
            root: app.cwd.clone(),
            started_at: Instant::now(),
            modal_shown_at: None,
            directories: 0,
            media: 0,
            warnings: 0,
            pending_finish: None,
        });

        app.update_scan_ui();
        assert!(matches!(app.overlay, Overlay::None));

        app.scan.as_mut().unwrap().started_at =
            Instant::now() - SCAN_MODAL_DELAY - Duration::from_millis(1);
        app.update_scan_ui();
        assert!(matches!(app.overlay, Overlay::Scanning { .. }));

        app.scan.as_mut().unwrap().pending_finish = Some(Ok(ScanOutcome::default()));
        app.scan.as_mut().unwrap().modal_shown_at =
            Some(Instant::now() - Duration::from_millis(10));
        app.update_scan_ui();
        assert!(matches!(app.overlay, Overlay::Scanning { .. }));
        assert!(app.scan.is_some());

        app.scan.as_mut().unwrap().modal_shown_at =
            Some(Instant::now() - SCAN_MODAL_MIN_VISIBLE - Duration::from_millis(1));
        app.update_scan_ui();
        assert!(matches!(app.overlay, Overlay::None));
        assert!(!app.scan_active());
    }

    #[test]
    fn hardware_encoder_selection_tracks_backend_device_and_stages() {
        let (_temp, mut app) = test_app();
        assert_eq!(app.video.encoder, "libsvtav1");
        assert_eq!(app.video.device, None);
        assert!(!app.video.supports_hardware_decode(&app.capabilities));

        app.apply_option_value(Setting::VideoEncoder, "av1_nvenc");
        assert_eq!(app.video.encoder, "av1_nvenc");
        assert_eq!(app.video.codec, "av1");
        let device = app.video.device.clone().expect("NVENC device");
        assert_eq!(device.backend, Backend::Nvenc);
        assert_eq!(device.id, "0");
        assert!(app.video.supports_hardware_decode(&app.capabilities));
        assert!(app.video.supports_hardware_scale(&app.capabilities));
        assert_eq!(app.setting_value(Setting::PixelFormat), "auto");

        app.apply_option_value(Setting::Scale, "hardware");
        assert!(!app.video.scale_hw, "scaling needs a max edge first");
        app.apply_option_value(Setting::MaxEdge, "1080");
        app.apply_option_value(Setting::Scale, "hardware");
        assert!(app.video.scale_hw);
        app.apply_option_value(Setting::Decode, "hardware");
        assert!(app.video.decode_hw);
        assert_eq!(app.setting_value(Setting::PixelFormat), "hardware frames");

        app.apply_option_value(Setting::MaxEdge, "");
        assert_eq!(app.video.max_edge, None);
        assert!(
            !app.video.scale_hw,
            "removing the max edge disables scaling"
        );

        app.apply_option_value(Setting::VideoCodec, "h264");
        assert_eq!(app.video.encoder, "h264_nvenc");
        let device = app.video.device.clone().expect("NVENC device retained");
        assert_eq!(device.backend, Backend::Nvenc);

        app.apply_option_value(Setting::VideoEncoder, "libx264");
        assert_eq!(app.video.encoder, "libx264");
        assert_eq!(app.video.device, None);
        assert!(!app.video.decode_hw);
        assert!(!app.video.scale_hw);
    }

    #[test]
    fn unwired_hardware_stages_are_listed_but_disabled() {
        let (_temp, mut app) = test_app();
        app.apply_option_value(Setting::VideoEncoder, "h264_qsv");
        assert!(!app.video.supports_hardware_decode(&app.capabilities));
        let (_, options) = app.picker_data(Setting::Decode).unwrap();
        let hardware = options
            .iter()
            .find(|option| option.value == "hardware")
            .expect("hardware option is listed");
        assert!(!hardware.enabled);
        assert!(hardware.detail.contains("not wired"), "{}", hardware.detail);
    }

    #[test]
    fn codec_selection_prefers_a_software_encoder_when_previous_was_software() {
        let (_temp, mut app) = test_app();
        app.apply_option_value(Setting::VideoCodec, "h264");
        assert_eq!(app.video.encoder, "libx264");
        assert_eq!(app.video.device, None);
    }

    #[test]
    fn image_quality_steps_and_lossless_formats() {
        let (_temp, mut app) = test_app();
        assert_eq!(app.image.format, ImageFormatKind::Avif);
        let before = app.image.quality;
        app.adjust_image_quality(1, true);
        assert_eq!(
            app.image.quality,
            before.saturating_add(5).min(MAX_IMAGE_QUALITY)
        );

        app.apply_option_value(Setting::ImageFormat, "png");
        assert!(app.image.lossless());
        assert_eq!(
            app.image.quality,
            ImageFormatKind::Png.info().default_quality
        );
        let before = app.image.quality;
        app.adjust_image_quality(1, true);
        assert_eq!(app.image.quality, before, "PNG quality is immutable");
        assert_eq!(app.setting_value(Setting::ImageQuality), "lossless");
    }

    #[test]
    fn reselecting_the_current_codec_or_encoder_is_a_noop() {
        let (_temp, mut app) = test_app();
        app.apply_option_value(Setting::VideoEncoder, "av1_nvenc");
        app.video.options.insert("cq".to_string(), "19".to_string());
        app.video.scale_hw = true;
        app.video.max_edge = Some(720);

        app.apply_option_value(Setting::VideoCodec, "av1");
        app.apply_option_value(Setting::VideoEncoder, "av1_nvenc");
        assert_eq!(app.video.options.get("cq").map(String::as_str), Some("19"));
        assert!(app.video.scale_hw);
        assert_eq!(app.video.max_edge, Some(720));
    }

    #[test]
    fn opening_a_picker_marks_the_current_value() {
        let (_temp, mut app) = test_app();
        app.setting_cursor = SETTINGS
            .iter()
            .position(|setting| *setting == Setting::VideoCodec)
            .unwrap();
        app.activate_setting();
        let Overlay::Picker(picker) = &app.overlay else {
            panic!("codec picker did not open");
        };
        assert_eq!(picker.setting, Setting::VideoCodec);
        let selected = &picker.options[picker.cursor];
        assert_eq!(selected.value, "av1");
    }

    #[test]
    fn codec_picker_groups_common_codecs_and_adds_notes() {
        let (_temp, app) = test_app();
        let (_, options) = app.picker_data(Setting::VideoCodec).unwrap();
        let values: Vec<&str> = options.iter().map(|option| option.value.as_str()).collect();
        assert_eq!(values, ["h264", "av1", "vp8"]);

        let h264 = &options[0];
        assert_eq!(h264.label, "H.264 / AVC");
        assert_eq!(h264.section.as_deref(), Some("Common codecs"));
        assert_eq!(
            h264.note.as_deref(),
            Some("Best for: broad playback compatibility")
        );
        assert!(
            h264.detail.contains("Best for (guidance):"),
            "{}",
            h264.detail
        );
        assert!(
            h264.detail.contains("FFmpeg: H.264 / AVC"),
            "{}",
            h264.detail
        );
        assert!(h264.detail.contains("lossy + lossless compression"));
        assert!(
            h264.detail
                .contains("Encoders in this build: 3 (software, NVENC/CUDA, QSV)"),
            "{}",
            h264.detail
        );
        assert!(h264.detail.contains("Guidance, not a guarantee"));

        let av1 = &options[1];
        assert_eq!(av1.section, None);
        assert!(av1.note.as_deref().unwrap().starts_with("Best for:"));

        let vp8 = &options[2];
        assert_eq!(vp8.section.as_deref(), Some("Other FFmpeg codecs"));
        assert_eq!(vp8.note.as_deref(), Some("FFmpeg: Google VP8"));
        assert!(
            vp8.detail.contains("Encoders in this build: 1 (software)"),
            "{}",
            vp8.detail
        );
        assert!(!vp8.detail.contains("Best for (guidance):"));
    }

    #[test]
    fn remembers_encoder_and_device_per_codec() {
        let (temp, mut app) = test_app();
        let settings = temp.path().join("config/defaults.json");
        app.defaults_path = Some(settings.clone());

        app.apply_option_value(Setting::VideoEncoder, "av1_nvenc");
        assert!(settings.exists());
        app.apply_option_value(Setting::VideoCodec, "h264");
        assert_eq!(app.video.encoder, "h264_nvenc");

        let mut restored = App::new_with_capabilities(
            temp.path().to_path_buf(),
            None,
            "out".to_string(),
            false,
            false,
            Capabilities::fixture(),
        )
        .unwrap();
        restored.defaults_path = Some(settings);
        restored.load_saved_video_choices();
        let codec = restored.video.codec.clone();
        assert!(restored.apply_saved_video_choice(&codec));
        assert_eq!(restored.video.encoder, "av1_nvenc");
        assert_eq!(
            restored
                .video
                .device
                .as_ref()
                .map(|device| device.id.as_str()),
            Some("0")
        );
        restored.apply_option_value(Setting::VideoCodec, "h264");
        assert_eq!(restored.video.encoder, "h264_nvenc");
    }

    #[test]
    fn saves_and_loads_complete_presets() {
        let (temp, mut app) = test_app();
        app.presets_path = Some(temp.path().join("presets.json"));
        app.apply_option_value(Setting::VideoEncoder, "av1_nvenc");
        app.apply_option_value(Setting::Container, "matroska");
        app.video.max_edge = Some(1080);
        app.image.format = ImageFormatKind::Webp;
        app.image.quality = ImageFormatKind::Webp.info().default_quality;
        app.output_dir = "archive".to_string();
        app.overwrite = true;
        app.strip_metadata = true;
        let snapshot = app.options();

        app.save_preset("My preset").unwrap();
        assert_eq!(app.active_preset.as_deref(), Some("My preset"));
        assert_eq!(app.setting_value(Setting::Preset), "My preset");
        let store = crate::presets::load(&temp.path().join("presets.json")).unwrap();
        assert_eq!(store.presets.get("My preset"), Some(&snapshot));

        app.video.max_edge = None;
        app.image.format = ImageFormatKind::Png;
        app.output_dir = "other".to_string();
        app.overwrite = false;
        assert_eq!(app.setting_value(Setting::Preset), "My preset (modified)");

        app.load_preset("My preset").unwrap();
        assert_eq!(app.options(), snapshot);
        assert_eq!(app.setting_value(Setting::Preset), "My preset");

        let (_, options) = app.picker_data(Setting::Preset).unwrap();
        assert_eq!(options[0].value, SAVE_PRESET_VALUE);
        assert_eq!(options[0].label, "Save current settings…");
        assert_eq!(options[1].label, "My preset");
        assert_eq!(options[1].section.as_deref(), Some("Saved presets"));
    }

    #[test]
    fn invalid_saved_presets_are_disabled_and_rejected() {
        let (_temp, mut app) = test_app();
        let mut bad = app.options();
        bad.video.container = "webm".to_string();
        bad.video.container_extension = "webm".to_string();
        bad.video.audio = AudioMode::Aac256;
        app.presets.insert("Bad preset".to_string(), bad);
        let before = app.options();

        let (_, options) = app.picker_data(Setting::Preset).unwrap();
        let bad_option = options
            .iter()
            .find(|option| option.value == "Bad preset")
            .unwrap();
        assert!(!bad_option.enabled);
        assert!(
            bad_option
                .detail
                .contains("Cannot load: audio mode AAC 256k"),
            "{}",
            bad_option.detail
        );
        assert!(app.load_preset("Bad preset").is_err());
        assert_eq!(app.options(), before);
        assert_eq!(app.active_preset, None);
    }

    #[test]
    fn unavailable_image_outputs_are_disabled_and_rejected() {
        let (_temp, mut app) = test_app();
        app.image.format = ImageFormatKind::Webp;
        app.capabilities.image_support.avif_output_avifenc = false;
        app.capabilities.image_support.avif_output_ffmpeg = false;

        let (_, formats) = app.picker_data(Setting::ImageFormat).unwrap();
        let avif = formats
            .iter()
            .find(|option| option.value == "avif")
            .unwrap();
        assert!(!avif.enabled);
        assert!(avif.detail.contains("libavif"), "{}", avif.detail);

        app.apply_option_value(Setting::ImageFormat, "avif");
        assert_eq!(app.image.format, ImageFormatKind::Webp);
        assert!(
            app.status.contains("AVIF output is unavailable"),
            "{}",
            app.status
        );

        app.image.format = ImageFormatKind::Avif;
        assert!(app.validate_preset(&app.options()).is_err());
    }

    #[test]
    fn unavailable_audio_encoders_disable_explicit_modes() {
        let (_temp, mut app) = test_app();
        app.capabilities.audio_encoders.remove("libopus");
        let (_, modes) = app.picker_data(Setting::Audio).unwrap();
        let opus = modes
            .iter()
            .find(|option| option.value == "Opus 160k")
            .unwrap();
        assert!(!opus.enabled);
        assert!(opus.detail.contains("libopus"), "{}", opus.detail);

        app.video.audio = AudioMode::Opus160;
        assert!(app.validate_preset(&app.options()).is_err());
    }

    #[test]
    fn save_preset_dialog_saves_from_the_keyboard() {
        let (temp, mut app) = test_app();
        app.presets_path = Some(temp.path().join("presets.json"));
        app.apply_option_value(Setting::Preset, SAVE_PRESET_VALUE);
        assert!(matches!(app.overlay, Overlay::SavePreset { .. }));

        app.overlay = Overlay::SavePreset {
            input: "   ".to_string(),
            error: None,
        };
        app.handle_save_preset_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(
            &app.overlay,
            Overlay::SavePreset { error: Some(_), .. }
        ));
        assert!(!temp.path().join("presets.json").exists());

        app.overlay = Overlay::SavePreset {
            input: "Archive".to_string(),
            error: None,
        };
        app.handle_save_preset_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.overlay, Overlay::None));
        assert_eq!(app.active_preset.as_deref(), Some("Archive"));
        assert!(temp.path().join("presets.json").exists());
    }

    #[test]
    fn option_values_are_checked_against_ffmpeg_metadata() {
        let option = EncoderOption {
            name: "preset".to_string(),
            type_name: "int".to_string(),
            flags: String::new(),
            description: "Encoding preset".to_string(),
            default: Some("6".to_string()),
            range: Some((0.0, 13.0)),
            choices: Vec::new(),
        };
        assert!(validate_option_value(&option, "6").is_ok());
        assert!(validate_option_value(&option, "20").is_err());
        assert!(
            validate_option_value(&option, "slow").is_ok(),
            "FFmpeg may accept named values"
        );
    }

    #[test]
    fn reads_entries_in_directory_order_and_hides_dotfiles() {
        let temp = tempdir().unwrap();
        fs::write(temp.path().join("clip.mp4"), b"video").unwrap();
        fs::write(temp.path().join(".secret.mp4"), b"video").unwrap();
        fs::create_dir(temp.path().join("subdir")).unwrap();
        fs::write(temp.path().join("notes.txt"), b"notes").unwrap();

        let entries = read_entries(temp.path(), false).unwrap();
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names.first(), Some(&".."));
        assert!(names.contains(&"subdir"));
        assert!(names.contains(&"clip.mp4"));
        assert!(!names.contains(&".secret.mp4"));
        assert!(!names.contains(&"notes.txt"));
        assert_eq!(entries[0].path, temp.path().parent().unwrap());

        let with_hidden = read_entries(temp.path(), true).unwrap();
        assert!(with_hidden.iter().any(|entry| entry.name == ".secret.mp4"));
    }

    #[test]
    fn quality_steps_clamp() {
        assert_eq!(step_value(30, 1, 1, 0, 51), 31);
        assert_eq!(step_value(51, 1, 5, 0, 51), 51);
        assert_eq!(step_value(0, -1, 1, 0, 51), 0);
    }

    #[test]
    fn formats_elapsed_times() {
        assert_eq!(format_duration(Duration::from_secs(0)), "0:00");
        assert_eq!(format_duration(Duration::from_secs(65)), "1:05");
        assert_eq!(format_duration(Duration::from_secs(3661)), "1:01:01");
    }

    #[test]
    fn successful_jobs_with_omitted_audio_show_a_warning() {
        let (_temp, mut app) = test_app();
        let source = app.cwd.join("clip.mp4");
        let target = app.cwd.join("out").join("clip.mp4");
        let warning =
            "Audio stream #2 (apple_apac) was omitted: this FFmpeg build has no decoder for it."
                .to_string();
        app.jobs = vec![Job {
            source: source.clone(),
            target: target.clone(),
            kind: MediaKind::Video,
            options: app.options(),
        }];
        app.outcomes = vec![Some(JobOutcome {
            index: 0,
            source,
            target,
            input_bytes: 100,
            output_bytes: 50,
            elapsed: Duration::from_secs(1),
            error: None,
            warnings: vec![warning.clone()],
        })];
        app.build_summary();
        assert_eq!(app.summary_items[0].status, SummaryStatus::Success);
        assert_eq!(
            app.summary_items[0].message.as_deref(),
            Some(warning.as_str())
        );
    }

    #[test]
    fn escape_cancels_a_prepared_batch_before_encoding() {
        let (_temp, mut app) = test_app();
        app.pending_batch = Some(Plan::default());
        app.overlay = Overlay::Preflight {
            lines: vec!["clip.mp4: audio track omitted".to_string()],
        };
        press(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.pending_batch.is_none());
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.status, "Batch cancelled before encoding.");
    }
}

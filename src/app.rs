use crate::engine::{CANCELLED_MESSAGE, Engine, EngineEvent, JobOutcome};
use crate::media::{MediaKind, format_bytes, media_kind};
use crate::plan::{
    AUDIO_MODES, AudioMode, EDGE_OPTIONS, EncodeOptions, Job, MAX_CRF, MAX_IMAGE_QUALITY,
    MIN_IMAGE_QUALITY, Skipped, plan_jobs,
};
use crate::profiles::{IMAGE_PROFILES, VIDEO_PROFILES};
use crate::tools::Tools;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::ListState;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Files,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
    None,
    Help,
    EditOutput,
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
    pub profile: Option<String>,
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
    pub video_profile_idx: usize,
    pub image_profile_idx: usize,
    pub video_crf: u8,
    pub image_quality: u8,
    pub video_edge_idx: usize,
    pub image_edge_idx: usize,
    pub audio: AudioMode,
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
}

impl App {
    pub fn new(
        start_dir: PathBuf,
        preselected: Option<PathBuf>,
        output_dir: String,
        overwrite: bool,
        strip_metadata: bool,
    ) -> Result<Self, String> {
        let cwd = fs::canonicalize(&start_dir).unwrap_or(start_dir);
        let entries = read_entries(&cwd, false)
            .map_err(|err| format!("could not read {}: {err}", cwd.display()))?;
        let tools = Tools::detect();

        let mut app = Self {
            cwd,
            entries,
            cursor: 0,
            selected: HashSet::new(),
            show_hidden: false,
            focus: Focus::Files,
            setting_cursor: 0,
            video_profile_idx: 0,
            image_profile_idx: 0,
            video_crf: VIDEO_PROFILES[0].default_crf,
            image_quality: IMAGE_PROFILES[0].default_quality,
            video_edge_idx: 0,
            image_edge_idx: 0,
            audio: AudioMode::Auto,
            output_dir: if output_dir.trim().is_empty() {
                crate::plan::DEFAULT_OUTPUT_DIR.to_string()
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
        };

        if let Some(file) = preselected {
            let file = fs::canonicalize(&file).unwrap_or(file);
            app.selected.insert(file.clone());
            if let Some(index) = app.entries.iter().position(|entry| entry.path == file) {
                app.cursor = index;
            }
        }

        app.status = app.ready_status();
        app.status_kind = if app.has_core_tool_gap() {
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
            video_profile: VIDEO_PROFILES[self.video_profile_idx],
            video_crf: self.video_crf,
            video_max_edge: EDGE_OPTIONS[self.video_edge_idx],
            image_profile: IMAGE_PROFILES[self.image_profile_idx],
            image_quality: self.image_quality,
            image_max_edge: EDGE_OPTIONS[self.image_edge_idx],
            audio: self.audio,
            strip_metadata: self.strip_metadata,
            overwrite: self.overwrite,
            output_dir: self.output_dir.clone(),
        }
    }

    pub fn handle_event(&mut self, event: Event) {
        match event {
            Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                self.handle_key(key);
            }
            Event::Paste(text) if self.overlay == Overlay::EditOutput => {
                self.output_input.push_str(&text);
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

        match self.overlay {
            Overlay::Help => {
                if matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q')
                ) {
                    self.overlay = Overlay::None;
                }
                return;
            }
            Overlay::EditOutput => {
                self.handle_output_editor(key);
                return;
            }
            Overlay::None => {}
        }

        match self.screen {
            Screen::Running => self.handle_running_key(key),
            Screen::Summary => self.handle_summary_key(key),
            Screen::Browser => self.handle_browser_key(key),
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
            KeyCode::Char('u') => {
                self.selected.clear();
                self.set_status("Selection cleared.", StatusKind::Info);
            }
            KeyCode::Char('.') => self.toggle_hidden(),
            _ => {}
        }
    }

    fn handle_settings_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_setting_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_setting_cursor(1),
            KeyCode::Left | KeyCode::Char('h') => self.adjust_setting(-1, false),
            KeyCode::Right | KeyCode::Char('l') => self.adjust_setting(1, false),
            KeyCode::PageUp => self.adjust_setting(-1, true),
            KeyCode::PageDown => self.adjust_setting(1, true),
            KeyCode::Enter => match self.setting_cursor {
                7 => self.open_output_editor(),
                8 => self.overwrite = !self.overwrite,
                9 => self.strip_metadata = !self.strip_metadata,
                _ => self.adjust_setting(1, false),
            },
            KeyCode::Char(' ') => match self.setting_cursor {
                7 => self.open_output_editor(),
                8 => self.overwrite = !self.overwrite,
                9 => self.strip_metadata = !self.strip_metadata,
                _ => self.adjust_setting(1, false),
            },
            _ => {}
        }
    }

    fn interrupt(&mut self) {
        if self.screen == Screen::Running && self.engine.is_some() {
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
        let last = 9i32;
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

    fn adjust_setting(&mut self, direction: i32, coarse: bool) {
        if direction == 0 {
            return;
        }
        let step = if coarse { 5 } else { 1 };

        match self.setting_cursor {
            0 => {
                self.video_profile_idx =
                    cycle(self.video_profile_idx, VIDEO_PROFILES.len(), direction);
                self.video_crf = VIDEO_PROFILES[self.video_profile_idx].default_crf;
            }
            1 => {
                self.video_crf = step_value(self.video_crf, direction, step, 0, MAX_CRF);
            }
            2 => {
                self.video_edge_idx = cycle(self.video_edge_idx, EDGE_OPTIONS.len(), direction);
            }
            3 => {
                self.image_profile_idx =
                    cycle(self.image_profile_idx, IMAGE_PROFILES.len(), direction);
                self.image_quality = IMAGE_PROFILES[self.image_profile_idx].default_quality;
            }
            4 => {
                if !IMAGE_PROFILES[self.image_profile_idx].lossless {
                    self.image_quality = step_value(
                        self.image_quality,
                        direction,
                        step,
                        MIN_IMAGE_QUALITY,
                        MAX_IMAGE_QUALITY,
                    );
                }
            }
            5 => {
                self.image_edge_idx = cycle(self.image_edge_idx, EDGE_OPTIONS.len(), direction);
            }
            6 => {
                let index = AUDIO_MODES
                    .iter()
                    .position(|mode| *mode == self.audio)
                    .unwrap_or(0);
                self.audio = AUDIO_MODES[cycle(index, AUDIO_MODES.len(), direction)];
            }
            _ => {}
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

        let files: Vec<PathBuf> = self.selected.iter().cloned().collect();
        let plan = plan_jobs(&files, &self.options());
        if plan.jobs.is_empty() {
            let reason = plan
                .skipped
                .first()
                .map(|skipped| skipped.reason.clone())
                .unwrap_or_else(|| "nothing could be queued".to_string());
            self.set_status(format!("Nothing to encode: {reason}"), StatusKind::Warn);
            return;
        }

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
        self.engine = Some(Engine::start(self.jobs.clone()));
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
            self.set_status(
                format!(
                    "Finished: {successes} converted{}.",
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
                Some(outcome) if outcome.succeeded() => {
                    (SummaryStatus::Success, None, outcome.output_bytes)
                }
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
                profile: Some(job.profile_label().to_string()),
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
                profile: skipped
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

fn cycle(index: usize, length: usize, direction: i32) -> usize {
    if length == 0 {
        return 0;
    }
    let length = length as i32;
    (index as i32 + direction).rem_euclid(length) as usize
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
    use tempfile::tempdir;

    #[test]
    fn cycles_profiles_and_clamps_quality_values() {
        let temp = tempdir().unwrap();
        fs::write(temp.path().join("clip.mp4"), b"video").unwrap();
        fs::write(temp.path().join("photo.png"), b"image").unwrap();
        let mut app = App::new(
            temp.path().to_path_buf(),
            None,
            "out".to_string(),
            false,
            false,
        )
        .unwrap();

        app.setting_cursor = 0;
        app.adjust_setting(1, false);
        assert_eq!(app.video_profile_idx, 1);
        assert_eq!(app.video_crf, VIDEO_PROFILES[1].default_crf);

        app.setting_cursor = 1;
        for _ in 0..21 {
            app.adjust_setting(1, false);
        }
        assert_eq!(app.video_crf, MAX_CRF);
        app.adjust_setting(-1, true);
        assert_eq!(app.video_crf, MAX_CRF.saturating_sub(5));

        app.setting_cursor = 3;
        app.adjust_setting(1, false);
        app.adjust_setting(1, false);
        app.adjust_setting(1, false);
        assert_eq!(app.image_profile_idx, 3);
        assert_eq!(app.image_quality, IMAGE_PROFILES[3].default_quality);
        assert!(IMAGE_PROFILES[3].lossless);

        app.setting_cursor = 4;
        let before = app.image_quality;
        app.adjust_setting(1, true);
        assert_eq!(
            app.image_quality, before,
            "lossless profiles ignore quality"
        );

        app.setting_cursor = 6;
        app.adjust_setting(-1, false);
        assert_eq!(app.audio, AudioMode::Mute);
        assert_eq!(app.audio.label(), "Mute");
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
    fn wrapping_and_clamping_helpers_are_stable() {
        assert_eq!(cycle(0, 4, -1), 3);
        assert_eq!(cycle(3, 4, 1), 0);
        assert_eq!(cycle(0, 0, 1), 0);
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
}

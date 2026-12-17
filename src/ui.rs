use crate::app::{
    App, Focus, Overlay, SETTINGS, Screen, Setting, StatusKind, SummaryItem, SummaryStatus,
    format_duration,
};
use crate::codec_guidance;
use crate::media::format_bytes;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Gauge, List, ListItem, Paragraph, Wrap};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const BG: Color = Color::Rgb(9, 12, 18);
const PANEL: Color = Color::Rgb(15, 21, 29);
const BORDER: Color = Color::Rgb(43, 55, 72);
const TEXT: Color = Color::Rgb(220, 227, 237);
const MUTED: Color = Color::Rgb(128, 142, 162);
const FAINT: Color = Color::Rgb(79, 92, 112);
const ACCENT: Color = Color::Rgb(126, 231, 135);
const BLUE: Color = Color::Rgb(121, 192, 255);
const PURPLE: Color = Color::Rgb(210, 168, 255);
const WARN: Color = Color::Rgb(255, 196, 107);
const ERROR: Color = Color::Rgb(255, 123, 114);
const HIGHLIGHT: Color = Color::Rgb(27, 40, 55);

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    frame.render_widget(Block::new().style(Style::new().bg(BG).fg(TEXT)), area);

    if area.width < 72 || area.height < 18 {
        let message = vec![
            Line::from(Span::styled(
                "MEDIA MILL",
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from("The terminal is too small."),
            Line::from("Resize to at least 72 x 18, then try again."),
        ];
        frame.render_widget(
            Paragraph::new(message)
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true })
                .style(Style::new().bg(BG).fg(TEXT)),
            area,
        );
        return;
    }

    let root = area.inner(Margin {
        horizontal: 1,
        vertical: 0,
    });
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(root);

    draw_header(frame, app, rows[0]);
    draw_rule(frame, rows[1]);

    match app.screen {
        Screen::Browser => draw_browser(frame, app, rows[2]),
        Screen::Running => draw_running(frame, app, rows[2]),
        Screen::Summary => draw_summary(frame, app, rows[2]),
    }

    draw_status(frame, app, rows[3]);
    draw_footer(frame, app, rows[4]);

    if app.overlay == Overlay::Help {
        draw_help(frame, app);
    } else if app.overlay == Overlay::EditOutput {
        draw_output_editor(frame, app);
    } else if let Overlay::Picker(_) = &app.overlay {
        draw_picker(frame, app);
    } else if let Overlay::EncoderOptions { .. } = &app.overlay {
        draw_encoder_options(frame, app);
    } else if let Overlay::SavePreset { .. } = &app.overlay {
        draw_save_preset(frame, app);
    } else if let Overlay::Preflight { .. } = &app.overlay {
        draw_preflight(frame, app);
    } else if let Overlay::Scanning { .. } = &app.overlay {
        draw_scanning(frame, app);
    } else if let Overlay::EditOption { .. } = &app.overlay {
        draw_option_editor(frame, app);
    }
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    let chunks = Layout::horizontal([Constraint::Min(0), Constraint::Length(22)]).split(area);

    let left = Line::from(vec![
        Span::styled(
            "◆ MEDIA MILL",
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled("  video + image compressor", Style::new().fg(MUTED)),
    ]);
    frame.render_widget(
        Paragraph::new(left).style(Style::new().bg(BG).fg(TEXT)),
        chunks[0],
    );

    let (label, color) = match app.screen {
        Screen::Running => ("encoding".to_string(), WARN),
        Screen::Summary => ("report".to_string(), ACCENT),
        Screen::Browser if app.selected.is_empty() => ("no files selected".to_string(), MUTED),
        Screen::Browser => {
            let videos = app.selected_count_by_kind(crate::media::MediaKind::Video);
            let images = app.selected_count_by_kind(crate::media::MediaKind::Image);
            let mut parts = Vec::new();
            if videos > 0 {
                parts.push(format!(
                    "{videos} video{}",
                    if videos == 1 { "" } else { "s" }
                ));
            }
            if images > 0 {
                parts.push(format!(
                    "{images} image{}",
                    if images == 1 { "" } else { "s" }
                ));
            }
            (parts.join(" · "), ACCENT)
        }
    };
    let right = Line::from(Span::styled(label, Style::new().fg(color))).alignment(Alignment::Right);
    frame.render_widget(Paragraph::new(right).style(Style::new().bg(BG)), chunks[1]);
}

fn draw_rule(frame: &mut Frame, area: Rect) {
    let line = Line::from(Span::styled(
        "─".repeat(area.width as usize),
        Style::new().fg(BORDER),
    ));
    frame.render_widget(Paragraph::new(line).style(Style::new().bg(BG)), area);
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    let (icon, color) = match app.status_kind {
        StatusKind::Info => ("•", MUTED),
        StatusKind::Good => ("✓", ACCENT),
        StatusKind::Warn => ("!", WARN),
        StatusKind::Error => ("✗", ERROR),
    };
    let line = Line::from(vec![
        Span::styled(
            format!("{icon} "),
            Style::new().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(app.status.clone(), Style::new().fg(color)),
    ]);
    frame.render_widget(Paragraph::new(line).style(Style::new().bg(BG)), area);
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let text = if let Overlay::Picker(_) = &app.overlay {
        "↑↓ move  ·  Enter select  ·  Esc cancel"
    } else if let Overlay::EncoderOptions { .. } = &app.overlay {
        "↑↓ move  ·  Enter edit  ·  Esc back"
    } else if let Overlay::EditOption { .. } = &app.overlay {
        "Enter save  ·  empty removes  ·  Esc cancel"
    } else if let Overlay::SavePreset { .. } = &app.overlay {
        "Enter save  ·  existing names are overwritten  ·  Esc cancel"
    } else if let Overlay::Scanning { .. } = &app.overlay {
        "Scanning folder tree  ·  Esc cancel"
    } else if let Overlay::Preflight { .. } = &app.overlay {
        "Enter continue  ·  Esc cancel"
    } else if app.overlay == Overlay::Help {
        "? / Esc close help"
    } else if app.overlay == Overlay::EditOutput {
        "Enter save  ·  Esc cancel"
    } else {
        match app.screen {
            Screen::Running => "Esc cancel  ·  Ctrl+C cancel",
            Screen::Summary => "↑↓ scroll  ·  Enter back  ·  q quit",
            Screen::Browser if app.focus == Focus::Files => {
                if area.width >= 100 {
                    "↑↓ move  Enter toggle  Space select  a all  A tree  u/U clear  Tab settings  ? help  r run  q quit"
                } else {
                    "↑↓ move  Space select  a all  A tree  u/U clear  Tab  ? help  r run  q quit"
                }
            }
            Screen::Browser => {
                "↑↓ choose  Enter select  ←→ quality  Tab files  ? help  r run  q quit"
            }
        }
    };

    let line = Line::from(Span::styled(text, Style::new().fg(FAINT)));
    frame.render_widget(Paragraph::new(line).style(Style::new().bg(BG)), area);
}

fn draw_browser(frame: &mut Frame, app: &mut App, area: Rect) {
    let columns = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)])
        .spacing(1)
        .split(area);
    draw_files(frame, app, columns[0]);
    draw_settings(frame, app, columns[1]);
}

fn draw_files(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Files;
    let border_color = if focused { ACCENT } else { BORDER };
    let path = app.cwd.display().to_string();
    let prefix = if focused {
        "▸ Files · "
    } else {
        " Files · "
    };
    let available = (area.width as usize).saturating_sub(prefix.width() + 3);
    let title_text = format!("{prefix}{} ", truncate_left(&path, available.max(8)));
    let title = Line::from(Span::styled(
        title_text,
        Style::new()
            .fg(if focused { ACCENT } else { MUTED })
            .add_modifier(Modifier::BOLD),
    ));

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border_color))
        .title(title)
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if app.entries.is_empty() {
        frame.render_widget(
            Paragraph::new("No media files here. Use ← to go up.")
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true })
                .style(Style::new().bg(PANEL).fg(MUTED)),
            inner,
        );
        return;
    }

    let items = build_file_items(app, inner.width);
    app.file_list_state.select(Some(app.cursor));
    let list = List::new(items)
        .style(Style::new().bg(PANEL).fg(TEXT))
        .highlight_style(Style::new().bg(HIGHLIGHT).add_modifier(Modifier::BOLD));
    frame.render_stateful_widget(list, inner, &mut app.file_list_state);
}

fn build_file_items(app: &App, width: u16) -> Vec<ListItem<'static>> {
    let width = width as usize;
    let gutter_width = 2usize;
    let marker_width = 2usize;
    let size_width = if width >= 32 { 10 } else { 0 };
    let name_width = width.saturating_sub(gutter_width + marker_width + 1 + size_width);

    app.entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let selected = app.selected.contains(&entry.path);
            let is_cursor = index == app.cursor;
            let (marker, marker_style) = if entry.is_dir {
                ("▸ ", Style::new().fg(BLUE))
            } else if selected {
                ("● ", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD))
            } else {
                ("○ ", Style::new().fg(FAINT))
            };
            let mut name = if entry.name == ".." {
                "..".to_string()
            } else if entry.is_dir {
                format!("{}/", entry.name)
            } else {
                entry.name.clone()
            };
            name = truncate_right(&name, name_width);
            let name_padded = pad_right(&name, name_width);
            let size = if entry.is_dir {
                String::new()
            } else {
                pad_left(
                    &truncate_right(&format_bytes(entry.size), size_width),
                    size_width,
                )
            };
            let name_style = if entry.is_dir {
                Style::new().fg(BLUE)
            } else if selected {
                Style::new().fg(TEXT).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(TEXT)
            };

            let spans = vec![
                Span::styled(
                    if is_cursor { "› " } else { "  " },
                    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(marker.to_string(), marker_style),
                Span::styled(name_padded, name_style),
                Span::raw(" "),
                Span::styled(size, Style::new().fg(MUTED)),
            ];
            ListItem::new(Line::from(spans))
        })
        .collect()
}

fn draw_settings(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Settings;
    let border_color = if focused { BLUE } else { BORDER };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border_color))
        .title(Line::from(Span::styled(
            if focused {
                "▸ Encoding "
            } else {
                " Encoding "
            },
            Style::new()
                .fg(if focused { BLUE } else { MUTED })
                .add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let show_detail = inner.height >= 10;
    let sections = if show_detail {
        Layout::vertical([Constraint::Min(0), Constraint::Length(5)]).split(inner)
    } else {
        Layout::vertical([Constraint::Min(0)]).split(inner)
    };

    let items = build_setting_items(app, sections[0].width);
    app.settings_list_state.select(Some(app.setting_cursor));
    let list = List::new(items)
        .style(Style::new().bg(PANEL).fg(TEXT))
        .highlight_style(Style::new().bg(HIGHLIGHT).add_modifier(Modifier::BOLD));
    frame.render_stateful_widget(list, sections[0], &mut app.settings_list_state);

    if show_detail {
        draw_setting_detail(frame, app, sections[1]);
    }
}

fn build_setting_items(app: &App, width: u16) -> Vec<ListItem<'static>> {
    let width = width as usize;
    let gutter_width = 2usize;
    let label_width = 15usize.min(width.saturating_sub(gutter_width + 1 + 5));
    let gap = 1usize;
    let value_width = width.saturating_sub(gutter_width + label_width + gap);

    SETTINGS
        .iter()
        .enumerate()
        .map(|(index, setting)| {
            let label_color = match *setting {
                Setting::Preset
                | Setting::OutputFolder
                | Setting::Overwrite
                | Setting::StripMetadata => MUTED,
                Setting::ImageFormat | Setting::ImageQuality | Setting::ImageMaxEdge => PURPLE,
                _ => BLUE,
            };
            let value = app.setting_value(*setting);
            let label_padded =
                pad_right(&truncate_right(setting.label(), label_width), label_width);
            let value_text = pad_right(&truncate_right(&value, value_width), value_width);
            let spans = vec![
                Span::styled(
                    if index == app.setting_cursor {
                        "› "
                    } else {
                        "  "
                    },
                    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    label_padded,
                    Style::new().fg(label_color).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" ".repeat(gap)),
                Span::styled(value_text, Style::new().fg(TEXT)),
            ];
            ListItem::new(Line::from(spans))
        })
        .collect()
}

fn draw_setting_detail(frame: &mut Frame, app: &App, area: Rect) {
    let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(chunks[0].width as usize),
            Style::new().fg(BORDER),
        )))
        .style(Style::new().bg(PANEL)),
        chunks[0],
    );

    let setting = SETTINGS[app.setting_cursor];
    let line = Line::from(vec![
        Span::styled(
            format!("{}  ", setting.label()),
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(app.setting_detail(setting), Style::new().fg(MUTED)),
    ]);
    frame.render_widget(
        Paragraph::new(line)
            .wrap(Wrap { trim: true })
            .style(Style::new().bg(PANEL).fg(TEXT)),
        chunks[1],
    );
}

fn draw_running(frame: &mut Frame, app: &mut App, area: Rect) {
    let title = if app.cancel_requested {
        " Encoding · cancelling "
    } else {
        " Encoding "
    };
    let border_color = if app.cancel_requested { WARN } else { ACCENT };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border_color))
        .title(Line::from(Span::styled(
            title,
            Style::new().fg(border_color).add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let jobs_len = app.jobs.len();
    let Some(current) = app.current_job else {
        frame.render_widget(
            Paragraph::new("Starting the encoder…").style(Style::new().bg(PANEL).fg(MUTED)),
            inner,
        );
        return;
    };
    let Some(job) = app.jobs.get(current).cloned() else {
        frame.render_widget(
            Paragraph::new("The current job disappeared.").style(Style::new().bg(PANEL).fg(ERROR)),
            inner,
        );
        return;
    };

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(inner);

    let heading = Line::from(vec![
        Span::styled(
            format!("Job {} of {jobs_len}", current + 1),
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  ·  {}  ·  {}", job.kind.label(), job.output_label()),
            Style::new().fg(BLUE),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(heading).style(Style::new().bg(PANEL)),
        rows[0],
    );

    let source = truncate_left(&job.source.display().to_string(), rows[1].width as usize);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(source, Style::new().fg(MUTED))))
            .style(Style::new().bg(PANEL)),
        rows[1],
    );

    let fraction = app.current_progress.unwrap_or(0.0).clamp(0.0, 1.0);
    let label = match app.current_progress {
        Some(progress) => format!("{:>3.0}%", progress.clamp(0.0, 1.0) * 100.0),
        None => "working".to_string(),
    };
    let gauge = Gauge::default()
        .ratio(fraction)
        .label(label)
        .use_unicode(true)
        .gauge_style(
            Style::new()
                .fg(if app.cancel_requested { WARN } else { ACCENT })
                .bg(HIGHLIGHT),
        );
    frame.render_widget(gauge, rows[2]);

    let elapsed = app
        .job_started
        .map(|started| started.elapsed())
        .unwrap_or_default();
    let mut stats = vec![format!("elapsed {}", format_duration(elapsed))];
    if let Some(speed) = app.current_speed {
        stats.push(format!("{speed:.2}x"));
    }
    if let Some(fps) = app.current_fps {
        stats.push(format!("{fps:.1} fps"));
    }
    if let Some(progress) = app.current_progress.filter(|progress| *progress > 0.01) {
        let remaining = elapsed.as_secs_f64() * (1.0 - progress) / progress;
        stats.push(format!(
            "ETA {}",
            format_duration(std::time::Duration::from_secs_f64(remaining.max(0.0)))
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            stats.join("  ·  "),
            Style::new().fg(MUTED),
        )))
        .style(Style::new().bg(PANEL)),
        rows[3],
    );

    let finished = app
        .outcomes
        .iter()
        .filter(|outcome| outcome.is_some())
        .count();
    let overall = Line::from(vec![
        Span::styled("Queue  ", Style::new().fg(FAINT)),
        Span::styled(
            format!("{finished} / {jobs_len} finished"),
            Style::new().fg(TEXT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "  ·  outputs stay in the output folder named in the settings",
            Style::new().fg(FAINT),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(overall).style(Style::new().bg(PANEL)),
        rows[4],
    );

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(rows[5].width as usize),
            Style::new().fg(BORDER),
        )))
        .style(Style::new().bg(PANEL)),
        rows[5],
    );

    let items = build_run_items(app, rows[6].width);
    app.run_list_state.select(Some(current));
    let list = List::new(items)
        .style(Style::new().bg(PANEL).fg(TEXT))
        .highlight_style(Style::new().bg(HIGHLIGHT).add_modifier(Modifier::BOLD));
    frame.render_stateful_widget(list, rows[6], &mut app.run_list_state);
}

fn build_run_items(app: &App, width: u16) -> Vec<ListItem<'static>> {
    let width = width as usize;
    app.jobs
        .iter()
        .enumerate()
        .map(|(index, job)| {
            let outcome = app.outcomes.get(index).and_then(|outcome| outcome.as_ref());
            let (marker, color) = if let Some(outcome) = outcome {
                if outcome.succeeded() {
                    ("✓ ", ACCENT)
                } else {
                    ("✗ ", ERROR)
                }
            } else if app.current_job == Some(index) {
                ("▶ ", WARN)
            } else {
                ("· ", FAINT)
            };

            let name = job
                .source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| job.source.display().to_string());
            let name = truncate_right(&name, width.saturating_sub(2));
            let line = Line::from(vec![
                Span::styled(
                    marker.to_string(),
                    Style::new().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    name,
                    Style::new().fg(if outcome.is_some() { MUTED } else { TEXT }),
                ),
            ]);
            ListItem::new(line)
        })
        .collect()
}

fn draw_summary(frame: &mut Frame, app: &mut App, area: Rect) {
    let title = if app.batch_cancelled {
        " Report · cancelled "
    } else if app.worker_lost {
        " Report · interrupted "
    } else {
        " Report "
    };
    let (successes, failures, _, _, input_bytes, output_bytes) = app.summary_totals();
    let border_color = if failures > 0 || app.batch_cancelled || app.worker_lost {
        WARN
    } else {
        ACCENT
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border_color))
        .title(Line::from(Span::styled(
            title,
            Style::new().fg(border_color).add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(2),
        Constraint::Length(1),
        Constraint::Length(4),
    ])
    .split(inner);

    let top = if successes > 0 {
        let diff = input_bytes as i128 - output_bytes as i128;
        let percent = if input_bytes > 0 {
            (diff as f64 / input_bytes as f64) * 100.0
        } else {
            0.0
        };
        let (headline, color) = if diff > 0 {
            (
                format!(
                    "Saved {}  ({percent:.0}% smaller)",
                    format_bytes(diff as u64)
                ),
                ACCENT,
            )
        } else if diff < 0 {
            (
                format!(
                    "Grew by {}  ({:.0}% larger)",
                    format_bytes((-diff) as u64),
                    -percent
                ),
                WARN,
            )
        } else {
            ("Same size".to_string(), MUTED)
        };
        Line::from(vec![
            Span::styled(
                headline,
                Style::new().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "  {} → {}",
                    format_bytes(input_bytes),
                    format_bytes(output_bytes)
                ),
                Style::new().fg(MUTED),
            ),
        ])
    } else {
        Line::from(Span::styled(
            "No files were converted.",
            Style::new().fg(WARN).add_modifier(Modifier::BOLD),
        ))
    };
    frame.render_widget(Paragraph::new(top).style(Style::new().bg(PANEL)), rows[0]);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            app.summary_line(),
            Style::new().fg(MUTED),
        )))
        .style(Style::new().bg(PANEL)),
        rows[1],
    );

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(rows[2].width as usize),
            Style::new().fg(BORDER),
        )))
        .style(Style::new().bg(PANEL)),
        rows[2],
    );

    let items = build_summary_items(app, rows[3].width);
    if app.summary_items.is_empty() {
        frame.render_widget(
            Paragraph::new("No results to show.")
                .alignment(Alignment::Center)
                .style(Style::new().bg(PANEL).fg(MUTED)),
            rows[3],
        );
    } else {
        app.summary_list_state.select(Some(app.summary_cursor));
        let list = List::new(items)
            .style(Style::new().bg(PANEL).fg(TEXT))
            .highlight_style(Style::new().bg(HIGHLIGHT).add_modifier(Modifier::BOLD));
        frame.render_stateful_widget(list, rows[3], &mut app.summary_list_state);
    }

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(rows[4].width as usize),
            Style::new().fg(BORDER),
        )))
        .style(Style::new().bg(PANEL)),
        rows[4],
    );

    if let Some(item) = app.summary_items.get(app.summary_cursor) {
        draw_summary_detail(frame, item, rows[5]);
    }
}

fn build_summary_items(app: &App, width: u16) -> Vec<ListItem<'static>> {
    let width = width as usize;
    app.summary_items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let is_cursor = index == app.summary_cursor;
            let (marker, color) = match item.status {
                SummaryStatus::Success => ("✓ ", ACCENT),
                SummaryStatus::Failed => ("✗ ", ERROR),
                SummaryStatus::Skipped => ("– ", WARN),
                SummaryStatus::Cancelled => ("■ ", WARN),
                SummaryStatus::Pending => ("· ", FAINT),
            };
            let name = item
                .source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| item.source.display().to_string());
            let suffix = match item.status {
                SummaryStatus::Success => format!("  →  {}", format_bytes(item.output_bytes)),
                SummaryStatus::Failed => "  failed".to_string(),
                SummaryStatus::Skipped => "  skipped".to_string(),
                SummaryStatus::Cancelled => "  cancelled".to_string(),
                SummaryStatus::Pending => "  pending".to_string(),
            };
            let space = width.saturating_sub(4 + suffix.width());
            let name = truncate_right(&name, space);
            let line = Line::from(vec![
                Span::styled(
                    if is_cursor { "› " } else { "  " },
                    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    marker.to_string(),
                    Style::new().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(name, Style::new().fg(TEXT)),
                Span::styled(suffix, Style::new().fg(MUTED)),
            ]);
            ListItem::new(line)
        })
        .collect()
}

fn draw_summary_detail(frame: &mut Frame, item: &SummaryItem, area: Rect) {
    let source = truncate_left(&item.source.display().to_string(), area.width as usize);
    let target = item
        .target
        .as_ref()
        .map(|target| truncate_left(&target.display().to_string(), area.width as usize))
        .unwrap_or_else(|| "—".to_string());

    let (status, color) = match item.status {
        SummaryStatus::Success => ("converted", ACCENT),
        SummaryStatus::Failed => ("failed", ERROR),
        SummaryStatus::Skipped => ("skipped", WARN),
        SummaryStatus::Cancelled => ("cancelled", WARN),
        SummaryStatus::Pending => ("pending", MUTED),
    };

    let result = if item.status == SummaryStatus::Success && item.input_bytes > 0 {
        let diff = item.input_bytes as i128 - item.output_bytes as i128;
        let percent = (diff as f64 / item.input_bytes as f64) * 100.0;
        let change = if diff > 0 {
            format!("{percent:.0}% smaller")
        } else if diff < 0 {
            format!("{:.0}% larger", -percent)
        } else {
            "same size".to_string()
        };
        format!(
            "{status} · {} → {} ({change}){}",
            format_bytes(item.input_bytes),
            format_bytes(item.output_bytes),
            item.elapsed
                .map(|elapsed| format!(" · {}", format_duration(elapsed)))
                .unwrap_or_default()
        )
    } else {
        status.to_string()
    };

    let message_style = match item.status {
        SummaryStatus::Failed => Style::new().fg(ERROR),
        SummaryStatus::Skipped | SummaryStatus::Cancelled => Style::new().fg(WARN),
        _ => Style::new().fg(MUTED),
    };
    let message = item.message.clone().unwrap_or_default();

    let lines = vec![
        Line::from(vec![
            Span::styled("source  ", Style::new().fg(FAINT)),
            Span::styled(source, Style::new().fg(TEXT)),
        ]),
        Line::from(vec![
            Span::styled("output  ", Style::new().fg(FAINT)),
            Span::styled(target, Style::new().fg(MUTED)),
        ]),
        Line::from(vec![
            Span::styled("result  ", Style::new().fg(FAINT)),
            Span::styled(
                item.output_label.clone().unwrap_or_else(|| "—".to_string()) + " · ",
                Style::new().fg(MUTED),
            ),
            Span::styled(result, Style::new().fg(color)),
        ]),
        Line::from(Span::styled(message, message_style)),
    ];
    frame.render_widget(
        Paragraph::new(lines).style(Style::new().bg(PANEL).fg(TEXT)),
        area,
    );
}

fn draw_help(frame: &mut Frame, app: &App) {
    let area = centered_rect(frame.area(), 82, 22);
    frame.render_widget(Clear, area);

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::from(Span::styled(
            " Help ",
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let lines = vec![
        Line::from(vec![
            Span::styled(
                "MEDIA MILL",
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled("  quick reference", Style::new().fg(MUTED)),
        ]),
        Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::new().fg(BORDER),
        )),
        Line::from(Span::styled(
            "BROWSE",
            Style::new().fg(BLUE).add_modifier(Modifier::BOLD),
        )),
        help_row("↑↓ / j k", "move", "Enter", "open folder / toggle file"),
        help_row("Space", "select", "a / u", "all here / clear"),
        help_row("A / U", "select / clear tree", "Esc", "cancel scan"),
        help_row("← / Backspace", "parent folder", "→", "enter folder"),
        help_row(".", "show hidden", "Tab", "switch to settings"),
        Line::from(Span::styled(
            "SETTINGS",
            Style::new().fg(PURPLE).add_modifier(Modifier::BOLD),
        )),
        help_row(
            "↑↓ / j k",
            "choose a setting",
            "Enter / Space",
            "open picker / toggle",
        ),
        help_row(
            "←→ / h l",
            "image quality",
            "PgUp / PgDn",
            "image quality ±5",
        ),
        Line::from(Span::styled(
            "  Presets save/load; encoder options edit FFmpeg values.",
            Style::new().fg(MUTED),
        )),
        Line::from(Span::styled(
            "QUEUE",
            Style::new().fg(WARN).add_modifier(Modifier::BOLD),
        )),
        help_row("r", "encode selected", "q", "quit"),
        help_row("Esc", "cancel running", "Ctrl+C", "cancel / quit"),
        Line::from(Span::styled(
            "TOOLS",
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        )),
        tools_line(app),
        Line::from(Span::styled(
            "Video: ffmpeg + ffprobe · Images: ImageMagick · AVIF: avifenc or FFmpeg.",
            Style::new().fg(MUTED),
        )),
        Line::from(Span::styled(
            "Run `mediamill --check` for per-format image delegate support.",
            Style::new().fg(MUTED),
        )),
        Line::from(Span::styled(
            "AVIF fallback via FFmpeg drops alpha; avifenc keeps it.",
            Style::new().fg(MUTED),
        )),
        Line::from(Span::styled(
            "─".repeat(inner.width as usize),
            Style::new().fg(BORDER),
        )),
    ];

    frame.render_widget(
        Paragraph::new(lines).style(Style::new().bg(PANEL).fg(TEXT)),
        inner,
    );
}

fn help_row(key1: &str, desc1: &str, key2: &str, desc2: &str) -> Line<'static> {
    Line::from(format!(
        "  {:<14} {:<20} {:<10} {}",
        key1, desc1, key2, desc2
    ))
}

fn tools_line(app: &App) -> Line<'static> {
    let mut spans = vec![Span::styled("  ", Style::new())];
    let tools = [
        ("ffmpeg", app.tools.ffmpeg, false),
        ("ffprobe", app.tools.ffprobe, false),
        ("magick", app.tools.magick, false),
        ("avifenc", app.tools.avifenc, true),
    ];
    for (index, (name, available, optional)) in tools.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(
            format!("{name} "),
            Style::new().fg(if *available { TEXT } else { ERROR }),
        ));
        spans.push(Span::styled(
            if *available { "✓" } else { "✗" },
            Style::new().fg(if *available { ACCENT } else { ERROR }),
        ));
        if *optional && !*available {
            spans.push(Span::styled(" optional", Style::new().fg(FAINT)));
        }
    }
    Line::from(spans)
}

fn draw_output_editor(frame: &mut Frame, app: &App) {
    let area = centered_rect(frame.area(), 72, 6);
    frame.render_widget(Clear, area);

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::from(Span::styled(
            " Output folder ",
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let available = inner.width.saturating_sub(4) as usize;
    let shown = truncate_left(&app.output_input, available);
    let input = Line::from(vec![
        Span::styled("> ", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::styled(shown, Style::new().fg(TEXT)),
        Span::styled("▌", Style::new().fg(ACCENT)),
    ]);
    let lines = vec![
        Line::from(Span::styled(
            "Relative folders are created inside each source file's folder.",
            Style::new().fg(MUTED),
        )),
        Line::from(""),
        input,
        Line::from(Span::styled(
            "Enter saves · Esc cancels",
            Style::new().fg(FAINT),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::new().bg(PANEL).fg(TEXT))
            .wrap(Wrap { trim: true }),
        inner,
    );
}

fn draw_picker(frame: &mut Frame, app: &mut App) {
    let state = match &app.overlay {
        Overlay::Picker(state) => state.clone(),
        _ => return,
    };
    let area = centered_rect(
        frame.area(),
        88,
        frame.area().height.saturating_sub(6).clamp(12, 30),
    );
    frame.render_widget(Clear, area);

    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BLUE))
        .title(Line::from(Span::styled(
            format!(" {} ", state.title),
            Style::new().fg(BLUE).add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let sections = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(6),
    ])
    .split(inner);
    let width = sections[0].width as usize;
    let marker_width = 2usize;
    let mut items: Vec<ListItem<'static>> = Vec::new();
    let mut selected_row = None;
    for (index, option) in state.options.iter().enumerate() {
        if let Some(section) = &option.section {
            if !items.is_empty() {
                items.push(ListItem::new(Line::from("")));
            }
            items.push(ListItem::new(Line::from(Span::styled(
                pad_right(&truncate_right(&format!("  {section}"), width), width),
                Style::new().fg(MUTED).add_modifier(Modifier::BOLD),
            ))));
        }

        let label = if option.enabled {
            option.label.clone()
        } else {
            format!("{} (unavailable)", option.label)
        };
        let available = width.saturating_sub(marker_width);
        let has_note =
            option.note.as_deref().is_some_and(|note| !note.is_empty()) && available >= 28;
        let label_width = if has_note {
            available.saturating_sub(16).min(24)
        } else {
            available
        };
        let note_width = if has_note {
            available.saturating_sub(label_width + 2)
        } else {
            0
        };
        let label = pad_right(&truncate_right(&label, label_width), label_width);
        let label_style = if option.enabled {
            Style::new().fg(TEXT)
        } else {
            Style::new().fg(FAINT)
        };
        let mut spans = vec![
            Span::styled(
                if index == state.cursor { "› " } else { "  " },
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(label, label_style),
        ];
        if note_width > 0 {
            let note = option.note.as_deref().unwrap_or_default();
            let note = pad_right(&truncate_right(note, note_width), note_width);
            spans.push(Span::styled("  ", Style::new().fg(FAINT)));
            spans.push(Span::styled(
                note,
                Style::new().fg(if option.enabled { MUTED } else { FAINT }),
            ));
        }
        if index == state.cursor {
            selected_row = Some(items.len());
        }
        items.push(ListItem::new(Line::from(spans)));
    }
    app.picker_list_state.select(selected_row);
    let list = List::new(items)
        .style(Style::new().bg(PANEL).fg(TEXT))
        .highlight_style(Style::new().bg(HIGHLIGHT).add_modifier(Modifier::BOLD));
    frame.render_stateful_widget(list, sections[0], &mut app.picker_list_state);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(sections[1].width as usize),
            Style::new().fg(BORDER),
        )))
        .style(Style::new().bg(PANEL)),
        sections[1],
    );

    let detail = state
        .options
        .get(state.cursor)
        .map(|option| {
            if option.enabled {
                option.detail.clone()
            } else {
                format!("Unavailable. {}", option.detail)
            }
        })
        .unwrap_or_default();
    let detail_color = state
        .options
        .get(state.cursor)
        .filter(|option| !option.enabled)
        .map(|_| ERROR)
        .unwrap_or(MUTED);
    let detail_lines = detail
        .lines()
        .map(|line| {
            let color = if line.starts_with("Best for") {
                ACCENT
            } else if line.starts_with("Guidance") {
                MUTED
            } else {
                detail_color
            };
            Line::from(Span::styled(line.to_string(), Style::new().fg(color)))
        })
        .collect::<Vec<_>>();
    frame.render_widget(
        Paragraph::new(detail_lines)
            .wrap(Wrap { trim: true })
            .style(Style::new().bg(PANEL).fg(TEXT)),
        sections[2],
    );
}

fn draw_encoder_options(frame: &mut Frame, app: &mut App) {
    let cursor = match &app.overlay {
        Overlay::EncoderOptions { cursor } => *cursor,
        _ => return,
    };
    let details = app.current_encoder_details().cloned();
    let encoder_name = app.video.encoder.clone();
    let changed = app.video.options.clone();

    let area = centered_rect(
        frame.area(),
        92,
        frame.area().height.saturating_sub(4).clamp(12, 40),
    );
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(BLUE))
        .title(Line::from(Span::styled(
            format!(" Encoder options · {encoder_name} "),
            Style::new().fg(BLUE).add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(details) = details else {
        frame.render_widget(
            Paragraph::new("FFmpeg encoder options are not loaded.")
                .style(Style::new().bg(PANEL).fg(MUTED)),
            inner,
        );
        return;
    };

    let sections = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(6),
    ])
    .split(inner);
    let width = sections[0].width as usize;
    let gutter_width = 2usize;
    let name_width = 24usize.min(width.saturating_sub(gutter_width + 20));
    let separator_width = 3usize;
    let marker_width = 2usize;
    let value_width =
        width.saturating_sub(gutter_width + name_width + separator_width + marker_width);
    let selected = details.options.get(cursor).cloned();

    let items: Vec<ListItem<'static>> = details
        .options
        .iter()
        .enumerate()
        .map(|(index, option)| {
            let current = changed.get(&option.name);
            let value = current
                .cloned()
                .or_else(|| option.default.clone())
                .unwrap_or_default();
            let marker = if current.is_some() { " ●" } else { "  " };
            let label = pad_right(
                &truncate_right(&format!("-{}", option.name), name_width),
                name_width,
            );
            let value = pad_right(&truncate_right(&value, value_width), value_width);
            ListItem::new(Line::from(vec![
                Span::styled(
                    if index == cursor { "› " } else { "  " },
                    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    label,
                    Style::new().fg(if current.is_some() { ACCENT } else { TEXT }),
                ),
                Span::styled(" = ", Style::new().fg(FAINT)),
                Span::styled(
                    format!("{value}{marker}"),
                    Style::new().fg(if current.is_some() { TEXT } else { MUTED }),
                ),
            ]))
        })
        .collect();
    app.options_list_state.select(Some(cursor));
    let list = List::new(items)
        .style(Style::new().bg(PANEL).fg(TEXT))
        .highlight_style(Style::new().bg(HIGHLIGHT).add_modifier(Modifier::BOLD));
    frame.render_stateful_widget(list, sections[0], &mut app.options_list_state);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(sections[1].width as usize),
            Style::new().fg(BORDER),
        )))
        .style(Style::new().bg(PANEL)),
        sections[1],
    );

    let Some(option) = selected else {
        return;
    };
    let mut meta = format!(
        "type {} · default {}",
        option.type_name,
        option.default.as_deref().unwrap_or("unset")
    );
    if let Some((min, max)) = option.range {
        meta.push_str(&format!(" · range {min}..{max}"));
    }
    if !option.choices.is_empty() {
        let choices = option
            .choices
            .iter()
            .take(10)
            .map(|choice| format!("{}={}", choice.name, choice.value))
            .collect::<Vec<_>>()
            .join(", ");
        meta.push_str(&format!(" · choices [{choices}]"));
    }
    let mut info = vec![Line::from(Span::styled(
        option.description,
        Style::new().fg(TEXT),
    ))];
    if let Some(hint) = codec_guidance::option_hint(&option.name) {
        info.push(Line::from(Span::styled(
            format!("Guidance: {hint}"),
            Style::new().fg(MUTED),
        )));
    }
    info.push(Line::from(Span::styled(meta, Style::new().fg(MUTED))));
    frame.render_widget(
        Paragraph::new(info)
            .wrap(Wrap { trim: true })
            .style(Style::new().bg(PANEL).fg(TEXT)),
        sections[2],
    );
}

fn draw_option_editor(frame: &mut Frame, app: &App) {
    let (name, input, error) = match &app.overlay {
        Overlay::EditOption {
            name, input, error, ..
        } => (name.clone(), input.clone(), error.clone()),
        _ => return,
    };
    let area = centered_rect(frame.area(), 72, 7);
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::from(Span::styled(
            format!(" Option -{name} "),
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let available = inner.width.saturating_sub(4) as usize;
    let shown = truncate_left(&input, available);
    let input_line = Line::from(vec![
        Span::styled("> ", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::styled(shown, Style::new().fg(TEXT)),
        Span::styled("▌", Style::new().fg(ACCENT)),
    ]);
    let lines = vec![
        Line::from(Span::styled(
            "Empty value removes the override and restores FFmpeg's default.",
            Style::new().fg(MUTED),
        )),
        Line::from(""),
        input_line,
        Line::from(Span::styled(
            error.unwrap_or_default(),
            Style::new().fg(ERROR),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::new().bg(PANEL).fg(TEXT))
            .wrap(Wrap { trim: true }),
        inner,
    );
}

fn draw_save_preset(frame: &mut Frame, app: &App) {
    let (input, error) = match &app.overlay {
        Overlay::SavePreset { input, error } => (input.clone(), error.clone()),
        _ => return,
    };
    let area = centered_rect(frame.area(), 72, 9);
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::from(Span::styled(
            " Save preset ",
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let available = inner.width.saturating_sub(4) as usize;
    let shown = truncate_left(&input, available);
    let input_line = Line::from(vec![
        Span::styled("> ", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::styled(shown, Style::new().fg(TEXT)),
        Span::styled("▌", Style::new().fg(ACCENT)),
    ]);
    let lines = vec![
        Line::from(Span::styled(
            "Save all current encoding settings under a name.",
            Style::new().fg(MUTED),
        )),
        Line::from(""),
        input_line,
        Line::from(Span::styled(
            error.unwrap_or_default(),
            Style::new().fg(ERROR),
        )),
        Line::from(Span::styled(
            "Existing presets with the same name are overwritten.",
            Style::new().fg(FAINT),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::new().bg(PANEL).fg(TEXT))
            .wrap(Wrap { trim: true }),
        inner,
    );
}

fn draw_scanning(frame: &mut Frame, app: &App) {
    let (root, directories, media, warnings) = match &app.overlay {
        Overlay::Scanning {
            root,
            directories,
            media,
            warnings,
        } => (root.clone(), *directories, *media, *warnings),
        _ => return,
    };
    let area = centered_rect(frame.area(), 80, 9);
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::from(Span::styled(
            " Select folder tree ",
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let root_text = truncate_left(
        &root.display().to_string(),
        inner.width.saturating_sub(8) as usize,
    );
    let lines = vec![
        Line::from(Span::styled(
            "Scanning recursively for videos and images.",
            Style::new().fg(MUTED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("Root ", Style::new().fg(MUTED)),
            Span::styled(root_text, Style::new().fg(TEXT)),
        ]),
        Line::from(format!(
            "Folders scanned: {directories}   Media found: {media}"
        )),
        Line::from(format!("Warnings: {warnings}")),
        Line::from(Span::styled(
            "Esc cancels. No files are selected until the scan completes.",
            Style::new().fg(FAINT),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines).style(Style::new().bg(PANEL).fg(TEXT)),
        inner,
    );
}

fn draw_preflight(frame: &mut Frame, app: &App) {
    let lines = match &app.overlay {
        Overlay::Preflight { lines } => lines,
        _ => return,
    };
    let height = (lines.len().min(12) as u16 + 6).min(20);
    let area = centered_rect(frame.area(), 120, height);
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(WARN))
        .title(Line::from(Span::styled(
            " Preflight ",
            Style::new().fg(WARN).add_modifier(Modifier::BOLD),
        )))
        .style(Style::new().bg(PANEL).fg(TEXT));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let width = inner.width.saturating_sub(2) as usize;
    let mut text = vec![Line::from(Span::styled(
        "The following issues were found before encoding:",
        Style::new().fg(TEXT),
    ))];
    for line in lines.iter().take(12) {
        text.push(Line::from(Span::styled(
            format!("  {}", truncate_right(line, width.saturating_sub(2))),
            Style::new().fg(WARN),
        )));
    }
    if lines.len() > 12 {
        text.push(Line::from(Span::styled(
            format!("  … and {} more", lines.len() - 12),
            Style::new().fg(MUTED),
        )));
    }
    text.push(Line::from(""));
    text.push(Line::from(Span::styled(
        "Enter continues with the available files. Esc returns to the browser.",
        Style::new().fg(MUTED),
    )));
    frame.render_widget(
        Paragraph::new(text).style(Style::new().bg(PANEL).fg(TEXT)),
        inner,
    );
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(2));
    let height = height.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    }
}

fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

fn truncate_right(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if display_width(text) <= max {
        return text.to_string();
    }

    let mut output = String::new();
    let mut used = 0usize;
    for character in text.chars() {
        let width = UnicodeWidthChar::width(character).unwrap_or(0);
        if used + width + 1 > max {
            break;
        }
        output.push(character);
        used += width;
    }
    output.push('…');
    output
}

fn truncate_left(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if display_width(text) <= max {
        return text.to_string();
    }

    let mut reversed = Vec::new();
    let mut used = 0usize;
    for character in text.chars().rev() {
        let width = UnicodeWidthChar::width(character).unwrap_or(0);
        if used + width + 1 > max {
            break;
        }
        reversed.push(character);
        used += width;
    }
    let mut output = String::from("…");
    output.extend(reversed.into_iter().rev());
    output
}

fn pad_right(text: &str, width: usize) -> String {
    let used = display_width(text);
    format!("{text}{}", " ".repeat(width.saturating_sub(used)))
}

fn pad_left(text: &str, width: usize) -> String {
    let used = display_width(text);
    format!("{}{text}", " ".repeat(width.saturating_sub(used)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Overlay, PickerOption, PickerState, Screen, Setting};
    use crate::capabilities::{Capabilities, EncoderDetails, EncoderOption};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::fs;
    use tempfile::tempdir;

    fn test_app() -> (tempfile::TempDir, App) {
        let temp = tempdir().unwrap();
        fs::write(temp.path().join("clip.mp4"), b"x").unwrap();
        fs::write(temp.path().join("photo.png"), b"x").unwrap();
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

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        buffer
            .content
            .chunks(width as usize)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_browser_at_common_terminal_sizes() {
        for (width, height) in [(72, 18), (80, 24), (100, 30), (140, 42)] {
            let (_temp, mut app) = test_app();
            let screen = render(&mut app, width, height);
            assert!(screen.contains("MEDIA MILL"), "{screen}");
            assert!(screen.contains("Video codec"), "{screen}");
            assert!(screen.contains("clip.mp4"), "{screen}");
        }
    }

    #[test]
    fn renders_overlays_and_batch_screens() {
        let (_temp, mut app) = test_app();

        app.overlay = Overlay::Help;
        let help = render(&mut app, 100, 30);
        assert!(help.contains("quick reference"), "{help}");
        assert!(help.contains("ffmpeg"), "{help}");
        assert!(help.contains("select / clear tree"), "{help}");
        app.overlay = Overlay::None;

        app.overlay = Overlay::Scanning {
            root: std::path::PathBuf::from("/media/tree"),
            directories: 4,
            media: 9,
            warnings: 1,
        };
        let scanning = render(&mut app, 100, 30);
        assert!(scanning.contains("Select folder tree"), "{scanning}");
        assert!(scanning.contains("Folders scanned: 4"), "{scanning}");
        assert!(scanning.contains("Media found: 9"), "{scanning}");
        assert!(scanning.contains("Warnings: 1"), "{scanning}");
        app.overlay = Overlay::None;

        app.overlay = Overlay::EditOutput;
        app.output_input = "archive".to_string();
        let editor = render(&mut app, 100, 30);
        assert!(editor.contains("Output folder"), "{editor}");
        assert!(editor.contains("archive"), "{editor}");
        app.overlay = Overlay::None;

        app.screen = Screen::Running;
        let running = render(&mut app, 100, 30);
        assert!(running.contains("Encoding"), "{running}");
        app.screen = Screen::Summary;
        let summary = render(&mut app, 100, 30);
        assert!(summary.contains("Report"), "{summary}");
        app.screen = Screen::Browser;
    }

    #[test]
    fn picker_and_encoder_option_overlays_render() {
        let (_temp, mut app) = test_app();

        app.overlay = Overlay::Picker(PickerState {
            title: "Video encoder".to_string(),
            setting: Setting::VideoEncoder,
            options: vec![
                PickerOption {
                    label: "libsvtav1".to_string(),
                    detail: "software · AV1 (SVT)".to_string(),
                    value: "libsvtav1".to_string(),
                    enabled: true,
                    note: None,
                    section: None,
                },
                PickerOption {
                    label: "av1_nvenc".to_string(),
                    detail: "NVENC/CUDA · AV1 (NVENC)".to_string(),
                    value: "av1_nvenc".to_string(),
                    enabled: true,
                    note: None,
                    section: None,
                },
            ],
            cursor: 1,
        });
        let picker = render(&mut app, 100, 30);
        assert!(picker.contains("Video encoder"), "{picker}");
        assert!(picker.contains("av1_nvenc"), "{picker}");
        assert!(picker.contains("NVENC/CUDA"), "{picker}");
        app.overlay = Overlay::None;

        app.video.encoder = "libsvtav1".to_string();
        app.encoder_details.insert(
            "libsvtav1".to_string(),
            EncoderDetails {
                pixel_formats: vec!["yuv420p".to_string()],
                hardware_device_types: Vec::new(),
                options: vec![EncoderOption {
                    name: "preset".to_string(),
                    type_name: "int".to_string(),
                    flags: String::new(),
                    description: "Encoding preset".to_string(),
                    default: Some("8".to_string()),
                    range: Some((0.0, 13.0)),
                    choices: Vec::new(),
                }],
            },
        );
        app.overlay = Overlay::EncoderOptions { cursor: 0 };
        let options = render(&mut app, 100, 30);
        assert!(options.contains("Encoder options"), "{options}");
        assert!(options.contains("-preset"), "{options}");
        assert!(options.contains("Encoding preset"), "{options}");
        assert!(
            options.contains("values are not comparable between"),
            "{options}"
        );

        app.overlay = Overlay::EditOption {
            cursor: 0,
            name: "preset".to_string(),
            input: "10".to_string(),
            error: None,
        };
        let editor = render(&mut app, 100, 30);
        assert!(editor.contains("Option -preset"), "{editor}");
        assert!(editor.contains("10"), "{editor}");
        assert!(editor.contains("removes the override"), "{editor}");
    }

    #[test]
    fn recursive_selection_shortcuts_are_visible() {
        let (_temp, mut app) = test_app();
        let wide = render(&mut app, 120, 30);
        assert!(wide.contains("a all"), "{wide}");
        assert!(wide.contains("A tree"), "{wide}");
        assert!(wide.contains("u/U clear"), "{wide}");

        let narrow = render(&mut app, 80, 24);
        assert!(narrow.contains("A tree"), "{narrow}");

        app.overlay = Overlay::Help;
        let help = render(&mut app, 100, 30);
        assert!(help.contains("select / clear tree"), "{help}");
    }

    #[test]
    fn codec_picker_shows_groups_notes_and_guidance() {
        let (_temp, mut app) = test_app();
        app.overlay = Overlay::Picker(PickerState {
            title: "Video codec".to_string(),
            setting: Setting::VideoCodec,
            options: vec![
                PickerOption {
                    label: "H.264 / AVC".to_string(),
                    note: Some("Best for: broad playback compatibility".to_string()),
                    detail: "Best for (guidance): Broad playback compatibility.\nFFmpeg: H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10\nEncoders in this build: 3 (software, NVENC/CUDA, QSV)\nGuidance, not a guarantee; device and player support varies."
                        .to_string(),
                    value: "h264".to_string(),
                    enabled: true,
                    section: Some("Common codecs".to_string()),
                },
                PickerOption {
                    label: "a64_multi".to_string(),
                    note: Some("FFmpeg: Multicolor charset for Commodore 64".to_string()),
                    detail: "FFmpeg: Multicolor charset for Commodore 64\nEncoders in this build: 1 (software)"
                        .to_string(),
                    value: "a64_multi".to_string(),
                    enabled: true,
                    section: Some("Other FFmpeg codecs".to_string()),
                },
            ],
            cursor: 0,
        });
        let screen = render(&mut app, 120, 40);
        assert!(screen.contains("Common codecs"), "{screen}");
        assert!(screen.contains("Other FFmpeg codecs"), "{screen}");
        assert!(
            screen.contains("Best for: broad playback compatibility"),
            "{screen}"
        );
        assert!(
            screen.contains("FFmpeg: Multicolor charset for Commodore 64"),
            "{screen}"
        );
        assert!(screen.contains("Guidance, not a guarantee"), "{screen}");
    }

    #[test]
    fn preset_picker_and_save_dialog_render() {
        let (_temp, mut app) = test_app();
        app.overlay = Overlay::Picker(PickerState {
            title: "Preset".to_string(),
            setting: Setting::Preset,
            options: vec![
                PickerOption {
                    label: "Save current settings…".to_string(),
                    note: Some("Create a named preset".to_string()),
                    detail: "Save all current encoding settings under a name.".to_string(),
                    value: "save".to_string(),
                    enabled: true,
                    section: Some("Actions".to_string()),
                },
                PickerOption {
                    label: "Archive".to_string(),
                    note: Some("AV1 · libsvtav1 · matroska · WebP".to_string()),
                    detail: "AV1 · libsvtav1 · matroska · WebP\nOutput folder: archive".to_string(),
                    value: "Archive".to_string(),
                    enabled: true,
                    section: Some("Saved presets".to_string()),
                },
            ],
            cursor: 1,
        });
        let picker = render(&mut app, 120, 40);
        assert!(picker.contains("Actions"), "{picker}");
        assert!(picker.contains("Saved presets"), "{picker}");
        assert!(picker.contains("Save current settings"), "{picker}");
        assert!(picker.contains("Archive"), "{picker}");
        app.overlay = Overlay::None;

        app.overlay = Overlay::SavePreset {
            input: "Archive".to_string(),
            error: Some("Enter a preset name.".to_string()),
        };
        let dialog = render(&mut app, 120, 40);
        assert!(dialog.contains("Save preset"), "{dialog}");
        assert!(dialog.contains("Archive"), "{dialog}");
        assert!(
            dialog.contains("Existing presets with the same name"),
            "{dialog}"
        );
        assert!(dialog.contains("Enter a preset name."), "{dialog}");
    }

    #[test]
    fn preset_row_and_detail_render() {
        let (_temp, mut app) = test_app();
        app.setting_cursor = SETTINGS
            .iter()
            .position(|setting| *setting == Setting::Preset)
            .unwrap();
        let screen = render(&mut app, 120, 40);
        assert!(screen.contains("Preset"), "{screen}");
        assert!(screen.contains("No preset loaded"), "{screen}");
    }

    #[test]
    fn selected_codec_detail_shows_guidance_and_ffmpeg_description() {
        let (_temp, mut app) = test_app();
        app.setting_cursor = SETTINGS
            .iter()
            .position(|setting| *setting == Setting::VideoCodec)
            .unwrap();
        let screen = render(&mut app, 160, 50);
        assert!(screen.contains("Best for (guidance):"), "{screen}");
        assert!(
            screen.contains("FFmpeg: Alliance for Open Media"),
            "{screen}"
        );
    }

    #[test]
    fn shows_a_resize_message_on_tiny_terminals() {
        let (_temp, mut app) = test_app();
        let screen = render(&mut app, 50, 10);
        assert!(screen.contains("too small"), "{screen}");
    }

    #[test]
    fn truncation_and_padding_respect_display_width() {
        assert_eq!(truncate_right("abcdef", 4), "abc…");
        assert_eq!(truncate_left("abcdef", 4), "…def");
        assert_eq!(truncate_right("abc", 3), "abc");
        assert_eq!(truncate_left("abc", 3), "abc");
        assert_eq!(pad_right("abc", 5), "abc  ");
        assert_eq!(pad_left("abc", 5), "  abc");
        assert_eq!(pad_right("too-long", 3), "too-long");
    }
}

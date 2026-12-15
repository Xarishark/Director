//! Native options, separate from device controls.
use crate::{DirectorApp, Message, work};
use director::{
    activity::{self, Action, Level, Session},
    backup,
    diagnostics::LastRun,
};
use std::{collections::HashSet, path::PathBuf, sync::Arc};
use windows_reactor::*;

#[derive(Clone)]
pub(crate) enum OptionsMessage {
    /// Open or refresh the Logs page, optionally for the run a notification named.
    Logs(Option<String>),
    LogsLoaded(Arc<LogsData>),
    LogsProblemsOnly(bool),
    LogsQuery(String),
    LogsMore,
    LogsToggle(String),
    LogsCopy,
    LogsBack,
    Backup(bool),
    Preview(Arc<backup::Import>),
    Done(Result<Option<String>, String>),
    Closed(ContentDialogResult),
}

pub(crate) enum OptionsDialog {
    Restore(Arc<backup::Import>),
}

/// What the Logs page read from disk.
pub(crate) struct LogsData {
    run_id: Option<String>,
    run: Result<Option<LastRun>, String>,
    sessions: Result<Vec<Session>, String>,
}

/// Runs shown at first, and added by each "Show older".
const RUNS_PER_PAGE: usize = 15;

/// The Logs page, a sub-page of Options.
pub(crate) struct LogsPage {
    data: Option<Arc<LogsData>>,
    /// Local wall-clock time when the data was read, for "Today" and "Yesterday".
    now_local: u64,
    problems_only: bool,
    query: String,
    shown: usize,
    /// Actions whose expanded state differs from the default (failures start open).
    toggled: HashSet<String>,
}

impl Default for LogsPage {
    fn default() -> Self {
        Self {
            data: None,
            now_local: 0,
            problems_only: false,
            query: String::new(),
            shown: RUNS_PER_PAGE,
            toggled: HashSet::new(),
        }
    }
}

impl LogsPage {
    fn matches(&self, action: &Action) -> bool {
        if self.problems_only && action.level < Level::Warning {
            return false;
        }
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let mut text = format!(
            "{} {} {}",
            action.title,
            action.subtitle,
            action.problem.as_deref().unwrap_or_default()
        );
        for step in &action.steps {
            text.push_str(&format!(" {} {} {}", step.name, step.step, step.detail));
        }
        text.to_lowercase().contains(&query)
    }
    /// Sessions with the actions the filters let through, newest first, and whether older
    /// sessions are hidden.
    fn visible(&self) -> (Vec<(&Session, Vec<&Action>)>, bool) {
        let Some(Ok(sessions)) = self.data.as_ref().map(|data| &data.sessions) else {
            return (vec![], false);
        };
        let mut visible = sessions
            .iter()
            .map(|session| {
                let actions = session.actions.iter().filter(|a| self.matches(a)).collect();
                (session, actions)
            })
            .filter(|(_, actions): &(_, Vec<&Action>)| !actions.is_empty())
            .collect::<Vec<_>>();
        let more = visible.len() > self.shown;
        visible.truncate(self.shown);
        (visible, more)
    }
    fn expanded(&self, key: &str, action: &Action) -> bool {
        (action.level == Level::Error) != self.toggled.contains(key)
    }
}

fn action_key(session: &Session, index: usize) -> String {
    format!("{}-{}-{index}", session.pid, session.start_ms)
}

fn now_local() -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    activity::local_ms(now)
}

fn msg(message: OptionsMessage) -> Message {
    Message::Options(message)
}

impl DirectorApp {
    pub(crate) fn update_options(&mut self, message: OptionsMessage, cx: &ComponentContext<Self>) {
        match message {
            OptionsMessage::Logs(id) if !self.busy => {
                self.begin("Reading logs…");
                self.logs.get_or_insert_with(LogsPage::default);
                work(cx, move || {
                    let last = LastRun::read();
                    let run = match &id {
                        Some(id) => director::notifications::read_run(id),
                        None => last.clone(),
                    };
                    let sessions = activity::recent(last.ok().flatten().as_ref());
                    msg(OptionsMessage::LogsLoaded(Arc::new(LogsData {
                        run_id: id,
                        run,
                        sessions,
                    })))
                });
            }
            OptionsMessage::LogsLoaded(data) => {
                self.end();
                self.status = "Ready.".into();
                // Ignored when the page was closed while reading.
                if let Some(page) = &mut self.logs {
                    page.data = Some(data);
                    page.now_local = now_local();
                }
            }
            OptionsMessage::LogsProblemsOnly(on) => {
                if let Some(page) = &mut self.logs {
                    page.problems_only = on;
                }
            }
            OptionsMessage::LogsQuery(query) => {
                if let Some(page) = &mut self.logs {
                    page.query = query;
                }
            }
            OptionsMessage::LogsMore => {
                if let Some(page) = &mut self.logs {
                    page.shown += RUNS_PER_PAGE;
                }
            }
            OptionsMessage::LogsToggle(key) => {
                if let Some(page) = &mut self.logs
                    && !page.toggled.remove(&key)
                {
                    page.toggled.insert(key);
                }
            }
            OptionsMessage::LogsCopy => {
                let Some(page) = &self.logs else { return };
                match crate::gui::clipboard::copy_text(&logs_text(page)) {
                    Ok(()) => {
                        self.error = false;
                        self.status = "Copied the log entries shown.".into();
                        self.details.clear();
                        self.announce(cx);
                    }
                    Err(error) => self.failure(error),
                }
            }
            OptionsMessage::LogsBack => {
                self.logs = None;
                self.status = "Ready.".into();
            }
            OptionsMessage::Backup(save) if self.ready() => {
                if !save && (self.display.draft.is_some() || self.scene.draft.is_some()) {
                    self.failure(
                        "Save or cancel open preset and scene drafts before restoring a backup."
                            .into(),
                    );
                    return;
                }
                let hwnd =
                    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
                let mut pid = 0;
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                        hwnd,
                        Some(&mut pid),
                    )
                };
                let owner = if pid == std::process::id() {
                    hwnd.0 as isize
                } else {
                    0
                };
                self.begin(if save {
                    "Choose where to save the backup…"
                } else {
                    "Choose a Director backup…"
                });
                work(cx, move || match choose_backup(save, owner) {
                    Ok(Some(path)) if save => {
                        msg(OptionsMessage::Done(backup::export(&path).map(|()| {
                            Some(format!("Backup saved to {}", path.display()))
                        })))
                    }
                    Ok(Some(path)) => match backup::preview(&path) {
                        Ok(import) => msg(OptionsMessage::Preview(Arc::new(import))),
                        Err(error) => msg(OptionsMessage::Done(Err(error))),
                    },
                    Ok(None) => msg(OptionsMessage::Done(Ok(None))),
                    Err(error) => msg(OptionsMessage::Done(Err(error))),
                });
            }
            OptionsMessage::Preview(import) => {
                self.end();
                self.status = "Review the backup before restoring.".into();
                self.options_dialog = Some(OptionsDialog::Restore(import));
            }
            OptionsMessage::Closed(result) => {
                if let Some(OptionsDialog::Restore(import)) = self.options_dialog.take()
                    && result == ContentDialogResult::Primary
                {
                    self.begin("Restoring backup…");
                    work(cx, move || {
                        let result = backup::restore(&import).map(|()| Some(
                            "Backup restored. Review device links before applying presets or scenes.".into()
                        ));
                        msg(OptionsMessage::Done(result))
                    });
                }
            }
            OptionsMessage::Done(result) => {
                self.end();
                match result {
                    Ok(Some(status)) => {
                        self.status = status;
                        self.announce(cx);
                    }
                    Ok(None) => self.status = "Ready.".into(),
                    Err(error) => self.failure(error),
                }
            }
            _ => {}
        }
    }

    pub(crate) fn options_dialog(&self, cx: &ViewContext<Self>) -> View {
        let dialog = ContentDialog::new()
            .is_open(true)
            .on_closed(cx.callback(|result| msg(OptionsMessage::Closed(result))));
        match &self.options_dialog {
            Some(OptionsDialog::Restore(import)) => dialog
                .title("Restore Director backup?")
                .primary_button_text("Replace scenes and presets")
                .close_button_text("Cancel")
                .content(
                    ScrollViewer::new()
                        .max_height(440.0)
                        .content(diagnostic_text(&import.preview)),
                ),
            None => View::empty(),
        }
    }
}

fn diagnostic_text(text: &str) -> TextBlock {
    TextBlock::new()
        .text(text)
        .is_text_selection_enabled(true)
        .text_wrapping(TextWrapping::Wrap)
}

fn choose_backup(save: bool, owner: isize) -> Result<Option<PathBuf>, String> {
    use windows::{
        Win32::{
            Foundation::{ERROR_CANCELLED, HWND},
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            UI::Shell::{
                Common::COMDLG_FILTERSPEC, FOS_FORCEFILESYSTEM, FileOpenDialog, FileSaveDialog,
                IFileDialog, SIGDN_FILESYSPATH,
            },
        },
        core::{HRESULT, w},
    };
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| e.to_string())?;
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { CoUninitialize() };
            }
        }
        let _apartment = Apartment;
        let select = || -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileDialog = CoCreateInstance(
                if save {
                    &FileSaveDialog
                } else {
                    &FileOpenDialog
                },
                None,
                CLSCTX_INPROC_SERVER,
            )?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM)?;
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: w!("Director backup (*.director-backup)"),
                pszSpec: w!("*.director-backup"),
            }])?;
            dialog.SetDefaultExtension(w!("director-backup"))?;
            if save {
                dialog.SetTitle(w!("Save Director backup"))?;
                dialog.SetFileName(w!("Director"))?;
            } else {
                dialog.SetTitle(w!("Open Director backup"))?;
            }
            if let Err(error) = dialog.Show(Some(HWND(owner as *mut _))) {
                if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                    return Ok(None);
                }
                return Err(error);
            }
            let value = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            use std::os::windows::ffi::OsStringExt;
            let path = PathBuf::from(std::ffi::OsString::from_wide(value.as_wide()));
            CoTaskMemFree(Some(value.0.cast()));
            Ok(Some(path))
        };
        select().map_err(|e| format!("Could not select a backup file: {e}"))
    }
}
impl DirectorApp {
    pub(crate) fn open_logs(&mut self, cx: &ComponentContext<Self>) {
        work(cx, || {
            Message::LogsOpened((|| {
                let folder = director::diagnostics::folder()?;
                std::fs::create_dir_all(&folder)
                    .map_err(|e| format!("Could not create the logs folder: {e}"))?;
                director::diagnostics::measure("app.logs.shell", "", || open_folder(&folder))?;
                director::diagnostics::flush();
                Ok(format!(
                    "Log location: {}\nLogger initialized: {} · Records written: {}",
                    folder.display(),
                    director::diagnostics::initialized(),
                    director::diagnostics::written()
                ))
            })())
        });
    }
    pub(crate) fn options_view(&self, cx: &ViewContext<Self>) -> View {
        use crate::gui::ui;
        if let Some(page) = &self.logs {
            return self.logs_view(page, cx);
        }
        let prefs = self.tip.pending.as_ref().or(self.tip.preferences.as_ref());
        let editable = !self.busy && self.tip.preferences.is_some() && self.tip.pending.is_none();
        let seconds =
            |value: Option<u16>, min: f64, max: f64, name: &str, on: fn(Option<f64>) -> Message| {
                NumberBox::new()
                    .automation_name(name)
                    .minimum(min)
                    .maximum(max)
                    .width(140.0)
                    .value(value.map(f64::from))
                    .is_enabled(editable)
                    .on_value_changed(cx.callback(on))
            };
        let applying = ui::section(
            "Applying scenes",
            "How scenes behave when something goes wrong or a device is slow.",
            None,
            StackPanel::new()
                .spacing(4.0)
                .children((
                    ui::setting(
                        "Keep changes that finished if a later step fails",
                        "Off: Director restores your previous displays, sound and FPS limit. TV power, inputs and opened apps can’t be undone either way.",
                        ToggleSwitch::new()
                            .automation_name("Keep changes that finished if a later step fails")
                            .is_on(prefs.is_some_and(|p| p.keep_completed_changes))
                            .is_enabled(editable)
                            .on_toggled(cx.callback(|keep| {
                                Message::Tip(crate::gui::tv_tip_ui::TipMessage::KeepCompleted(keep))
                            })),
                    ),
                    ui::setting(
                        "Skip the FPS limit if it can’t be set",
                        "When RTSS isn’t running or the NVIDIA driver refuses, apply the rest of the scene and say the limit was left out. Off: the scene stops and undoes its changes.",
                        ToggleSwitch::new()
                            .automation_name("Skip the FPS limit if it can’t be set")
                            .is_on(prefs.is_some_and(|p| p.skip_failed_fps_limit))
                            .is_enabled(editable)
                            .on_toggled(cx.callback(|skip| {
                                Message::Tip(crate::gui::tv_tip_ui::TipMessage::SkipFailedFpsLimit(
                                    skip,
                                ))
                            })),
                    ),
                    ui::setting(
                        "Device wait (seconds)",
                        "How long to wait for TVs, audio devices and setup apps to appear.",
                        seconds(
                            prefs.map(|p| p.device_wait_seconds),
                            1.0,
                            120.0,
                            "Device wait seconds",
                            |v| Message::Tip(crate::gui::tv_tip_ui::TipMessage::DeviceWait(v)),
                        ),
                    ),
                    ui::setting(
                        "TV input protection (seconds)",
                        "Switches the TV back to the scene’s input if a box or console takes it over. LG only; 0 turns it off.",
                        seconds(
                            prefs.map(|p| p.tv_input_guard_seconds),
                            0.0,
                            f64::from(director::tv::tv_input_guard::MAX_SECONDS),
                            "TV input protection seconds",
                            |v| Message::Tip(crate::gui::tv_tip_ui::TipMessage::InputGuard(v)),
                        ),
                    ),
                    ui::setting(
                        "Notify when CLI scenes fail",
                        "Needs the installed version. Select the notification to see that run’s details.",
                        ToggleSwitch::new()
                            .automation_name("Notify when CLI scenes fail")
                            .is_on(prefs.is_some_and(|p| p.notify_scene_failures))
                            .is_enabled(editable)
                            .on_toggled(cx.callback(|enabled| {
                                Message::Tip(crate::gui::tv_tip_ui::TipMessage::NotifySceneFailures(
                                    enabled,
                                ))
                            })),
                    ),
                    ui::setting(
                        "Show TV setup tips",
                        "Suggests adding a TV when you make a display preset.",
                        ToggleSwitch::new()
                            .automation_name("Show TV setup tips")
                            .is_on(self.tip.show_tips())
                            .is_enabled(
                                !self.busy
                                    && self.tip.preferences.is_some()
                                    && self.tip.pending.is_none(),
                            )
                            .on_toggled(cx.callback(|show| {
                                Message::Tip(crate::gui::tv_tip_ui::TipMessage::Show(show))
                            })),
                    ),
                    match &self.tip.error {
                        Some(error) => TextBlock::new()
                            .text(format!("Could not update this setting: {error}"))
                            .foreground(ui::critical())
                            .text_wrapping(TextWrapping::Wrap)
                            .into(),
                        None => View::empty(),
                    },
                )),
        );
        let backup = ui::section(
            "Backup",
            "Save your scenes and presets to one local file. TV pairing stays on this PC.",
            None,
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(ui::GAP_S)
                .children((
                    Button::new()
                        .is_enabled(self.ready())
                        .on_click(cx.message(msg(OptionsMessage::Backup(true))))
                        .content("Export backup"),
                    Button::new()
                        .is_enabled(self.ready())
                        .on_click(cx.message(msg(OptionsMessage::Backup(false))))
                        .content("Restore backup"),
                )),
        );
        let diagnostics = ui::section(
            "Diagnostics",
            "Local logs explain what happened during an operation. Pairing keys and raw TV messages are never logged.",
            None,
            StackPanel::new()
                .spacing(ui::GAP_S)
                .children((
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(ui::GAP_S)
                        .children((
                            Button::new()
                                .is_enabled(!self.busy)
                                .on_click(cx.message(msg(OptionsMessage::Logs(None))))
                                .content("View logs"),
                            Button::new()
                                .automation_name("Open logs folder")
                                .is_enabled(!self.busy)
                                .on_click(cx.message(Message::OpenLogs))
                                .content("Open logs folder"),
                            Button::new()
                                .automation_name("Report a problem")
                                .on_click(cx.message(Message::Crash(
                                    crate::gui::crash_ui::CrashMessage::ReportProblem,
                                )))
                                .content("Report a problem"),
                        )),
                    ui::caption(
                        "Report a problem opens a new GitHub issue in your browser; nothing is sent unless you submit it. After a crash, Director saves a report in the logs folder and offers to report it next time.",
                    ),
                    match director::diagnostics::failure() {
                        Some(error) => TextBlock::new()
                            .text(format!("Logging is unavailable: {error}"))
                            .foreground(ui::critical())
                            .text_wrapping(TextWrapping::Wrap)
                            .into(),
                        None => View::empty(),
                    },
                )),
        );
        let about = ui::section(
            "About",
            "",
            None,
            StackPanel::new().spacing(ui::GAP_L).children((
                StackPanel::new().spacing(2.0).children((
                    ui::label(concat!("Director ", env!("CARGO_PKG_VERSION"))),
                    ui::note(env!("CARGO_PKG_DESCRIPTION")),
                    ui::caption(concat!(
                        env!("CARGO_PKG_AUTHORS"),
                        " · Requires Windows 11, version 24H2 or newer."
                    )),
                )),
                self.update_settings(cx, editable),
            )),
        );
        ui::page(
            ui::header(
                "Options",
                "How Director behaves. Device controls live on their own pages.",
                vec![],
            ),
            ui::column(
                ui::FORM_WIDTH + 150.0,
                ui::GAP_XXL,
                (applying, backup, diagnostics, about),
            ),
            None,
        )
    }
}
fn level_brush(level: Level) -> Brush {
    use crate::gui::ui;
    match level {
        Level::Error => ui::critical(),
        Level::Warning => ui::CAUTION.into(),
        Level::Ok => ui::SUCCESS.into(),
        Level::Info => ui::OUTLINE.into(),
    }
}

fn level_word(level: Level) -> &'static str {
    match level {
        Level::Error => "failed",
        Level::Warning => "warning",
        Level::Ok => "succeeded",
        Level::Info => "in progress",
    }
}

/// An outlined status circle with a check, cross or exclamation mark in the status colour.
fn status_badge(level: Level, muted: bool) -> View {
    let mark = match level {
        Level::Error => "✕",
        Level::Warning => "!",
        Level::Ok => "✓",
        Level::Info => "•",
    };
    Grid::new()
        .width(20.0)
        .height(20.0)
        .opacity(if muted { 0.6 } else { 1.0 })
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            Ellipse::new()
                .stroke(level_brush(level))
                .stroke_thickness(1.5),
            TextBlock::new()
                .text(mark)
                .font_size(11.0)
                .font_weight(FontWeight::BOLD)
                .foreground(level_brush(level))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
        ))
}

fn step_row(step: &activity::Step) -> View {
    use crate::gui::ui;
    Grid::new()
        .columns([
            GridLength::Pixel(64.0),
            GridLength::Pixel(12.0),
            GridLength::Star(2.0),
            GridLength::Star(3.0),
            GridLength::Auto,
        ])
        .column_spacing(ui::GAP_S)
        .children((
            TextBlock::new()
                .text(activity::clock(activity::local_ms(step.at_ms)))
                .font_size(ui::CAPTION)
                .opacity(ui::SECONDARY),
            Ellipse::new()
                .grid_column(1)
                .width(8.0)
                .height(8.0)
                .margin(Thickness::new(0.0, 5.0, 0.0, 0.0))
                .vertical_alignment(VerticalAlignment::Top)
                .fill(level_brush(step.level)),
            StackPanel::new().grid_column(2).spacing(1.0).children((
                TextBlock::new()
                    .text(step.name.clone())
                    .text_wrapping(TextWrapping::Wrap),
                TextBlock::new()
                    .text(format!("{} · {}", step.step, step.outcome))
                    .font_size(11.0)
                    .opacity(0.6)
                    .is_text_selection_enabled(true)
                    .text_wrapping(TextWrapping::Wrap),
            )),
            {
                let detail = TextBlock::new()
                    .grid_column(3)
                    .text(step.detail.clone())
                    .font_size(13.0)
                    .is_text_selection_enabled(true)
                    .text_wrapping(TextWrapping::Wrap);
                if step.level == Level::Error {
                    detail.foreground(ui::critical())
                } else {
                    detail.opacity(ui::SECONDARY)
                }
            },
            TextBlock::new()
                .grid_column(4)
                .text(step.elapsed_ms.map(activity::duration).unwrap_or_default())
                .font_size(ui::CAPTION)
                .opacity(ui::SECONDARY),
        ))
}

/// The visible log entries as plain text, for pasting into an issue.
fn logs_text(page: &LogsPage) -> String {
    let mut out = String::new();
    if let Some(Ok(Some(run))) = page.data.as_ref().map(|d| &d.run) {
        out.push_str(&format!(
            "Scene {} · {} · {}\n",
            run.name, run.completed_at, run.message
        ));
        if let Some(stage) = &run.failed_stage {
            out.push_str(&format!("  Failed at: {stage}\n"));
        }
        for detail in &run.details {
            out.push_str(&format!("  {detail}\n"));
        }
        out.push('\n');
    }
    let (sessions, _) = page.visible();
    for (session, actions) in sessions {
        out.push_str(&format!(
            "{} {} · {} {} – {}\n",
            activity::day(activity::local_ms(session.start_ms), page.now_local),
            activity::clock(activity::local_ms(session.start_ms)),
            if session.command_line {
                "Command line"
            } else {
                "Director app"
            },
            session.version,
            activity::clock(activity::local_ms(session.end_ms)),
        ));
        for action in actions {
            out.push_str(&format!(
                "  [{}] {} {} {} ({})\n",
                level_word(action.level),
                activity::clock(activity::local_ms(action.start_ms)),
                action.title,
                action.subtitle,
                activity::duration(action.end_ms - action.start_ms),
            ));
            if let Some(problem) = &action.problem {
                out.push_str(&format!("      {problem}\n"));
            }
            for step in &action.steps {
                out.push_str(&format!(
                    "      {} {} · {} {}\n",
                    activity::clock(activity::local_ms(step.at_ms)),
                    step.step,
                    step.outcome,
                    step.detail
                ));
            }
        }
        out.push('\n');
    }
    out
}

impl DirectorApp {
    fn logs_view(&self, page: &LogsPage, cx: &ViewContext<Self>) -> View {
        use crate::gui::ui;
        let header = Grid::new()
            .columns([GridLength::Auto, GridLength::Star(1.0)])
            .column_spacing(ui::GAP_S)
            .margin(Thickness::new(0.0, 0.0, 0.0, ui::GAP_L))
            .children((
                Button::new()
                    .automation_name("Back to Options")
                    .style(ButtonStyle::Subtle)
                    .vertical_alignment(VerticalAlignment::Top)
                    .margin(Thickness::new(-8.0, 2.0, 0.0, 0.0))
                    .on_click(cx.message(msg(OptionsMessage::LogsBack)))
                    .content(FontIcon::new().glyph("\u{e72b}"))
                    .tooltip("Back to Options"),
                StackPanel::new().grid_column(1).spacing(2.0).children((
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(10.0)
                        .children((
                            TextBlock::new()
                                .text("Options")
                                .font_size(ui::TITLE)
                                .font_weight(FontWeight::SEMI_BOLD)
                                .opacity(ui::SECONDARY),
                            TextBlock::new()
                                .text("›")
                                .font_size(ui::TITLE)
                                .opacity(ui::SECONDARY),
                            TextBlock::new()
                                .text("Logs")
                                .font_size(ui::TITLE)
                                .font_weight(FontWeight::SEMI_BOLD),
                        )),
                    ui::note(
                        "What Director did recently, newest first. Pairing keys and raw TV messages are never logged.",
                    ),
                )),
            ));
        let run_id = page.data.as_ref().and_then(|d| d.run_id.clone());
        let toolbar = Grid::new()
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(ui::GAP_M)
            .children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(ui::GAP_S)
                    .children((
                        Button::new()
                            .is_enabled(!self.busy)
                            .on_click(cx.message(msg(OptionsMessage::Logs(run_id))))
                            .content("Refresh"),
                        SelectorBar::new()
                            .on_selected_text_changed(cx.callback(|text: Option<String>| {
                                msg(OptionsMessage::LogsProblemsOnly(
                                    text.as_deref() == Some("Problems only"),
                                ))
                            }))
                            .slots([SlotView::collection(
                                SelectorBarSlot::Items,
                                [
                                    KeyedView::new(
                                        "all",
                                        SelectorBarItem::new()
                                            .text("All")
                                            .is_selected(!page.problems_only),
                                    ),
                                    KeyedView::new(
                                        "problems",
                                        SelectorBarItem::new()
                                            .text("Problems only")
                                            .is_selected(page.problems_only),
                                    ),
                                ],
                            )]),
                        Button::new()
                            .is_enabled(page.data.is_some())
                            .on_click(cx.message(msg(OptionsMessage::LogsCopy)))
                            .content("Copy"),
                        Button::new()
                            .automation_name("Open logs folder")
                            .is_enabled(!self.busy)
                            .on_click(cx.message(Message::OpenLogs))
                            .content("Open logs folder"),
                    )),
                TextBox::new()
                    .grid_column(1)
                    .automation_name("Filter log entries")
                    .placeholder_text("Filter, for example tv or RTSS")
                    .width(240.0)
                    .text(page.query.clone())
                    .on_text_changed(cx.callback(|text| msg(OptionsMessage::LogsQuery(text)))),
            ));
        let Some(data) = &page.data else {
            return ui::page(
                StackPanel::new().children((header, toolbar)),
                Border::new()
                    .margin(Thickness::new(0.0, ui::GAP_L, 0.0, 0.0))
                    .content(ui::loading("Reading logs…")),
                None,
            );
        };
        let banner: View = match &data.run {
            Ok(Some(run)) => {
                let failed = run.failed_stage.is_some();
                let at = activity::parse_utc_ms(&run.completed_at).map(activity::local_ms);
                let when = at.map_or(String::new(), |at| {
                    format!(
                        "{} {}",
                        activity::day(at, page.now_local),
                        activity::clock(at)
                    )
                });
                let mut message = Vec::new();
                if let Some(stage) = &run.failed_stage {
                    message.push(format!("Failed at: {stage}."));
                }
                message.extend(run.details.iter().cloned());
                message.push(when);
                InfoBar::new()
                    .is_open(true)
                    .is_closable(false)
                    .severity(if failed {
                        InfoBarSeverity::Error
                    } else if run.partial() {
                        InfoBarSeverity::Warning
                    } else {
                        InfoBarSeverity::Success
                    })
                    .title(format!(
                        "{}: {} — {}",
                        if data.run_id.is_some() {
                            "Scene result"
                        } else {
                            "Last scene"
                        },
                        run.name,
                        run.message
                    ))
                    .message(message.join("  ·  "))
                    .into()
            }
            Ok(None) if data.run_id.is_some() => InfoBar::new()
                .is_open(true)
                .is_closable(false)
                .severity(InfoBarSeverity::Warning)
                .title("This run has expired.")
                .message("Its details are no longer kept. The latest runs are listed below.")
                .into(),
            Ok(None) => View::empty(),
            Err(error) => InfoBar::new()
                .is_open(true)
                .is_closable(false)
                .severity(InfoBarSeverity::Warning)
                .title("Could not read the last scene run.")
                .message(error.clone())
                .into(),
        };
        let list: View = match &data.sessions {
            Err(error) => TextBlock::new()
                .text(format!("Could not read the logs: {error}"))
                .foreground(ui::critical())
                .text_wrapping(TextWrapping::Wrap)
                .into(),
            Ok(sessions) if sessions.is_empty() => ui::empty_state(
                "No log entries yet",
                "Director writes here when it applies a scene, talks to a TV or changes a setting.",
                None,
            ),
            Ok(sessions) => {
                let (visible, more) = page.visible();
                let mut children = Vec::new();
                let mut day = String::new();
                for (session, actions) in visible {
                    let start = activity::local_ms(session.start_ms);
                    let this_day = activity::day(start, page.now_local);
                    if this_day != day {
                        children.push(KeyedView::new(
                            format!("day-{this_day}"),
                            ui::label(this_day.clone())
                                .opacity(ui::SECONDARY)
                                .margin(Thickness::new(0.0, ui::GAP_M, 0.0, 0.0)),
                        ));
                        day = this_day;
                    }
                    children.push(KeyedView::new(
                        format!("session-{}-{}", session.pid, session.start_ms),
                        self.session_view(page, session, &actions, cx),
                    ));
                }
                if children.is_empty() {
                    children.push(KeyedView::new(
                        "none",
                        ui::note(if sessions.iter().any(|s| !s.actions.is_empty()) {
                            "Nothing matches the filter."
                        } else {
                            "No log entries yet."
                        }),
                    ));
                }
                if more {
                    children.push(KeyedView::new(
                        "more",
                        Button::new()
                            .horizontal_alignment(HorizontalAlignment::Center)
                            .on_click(cx.message(msg(OptionsMessage::LogsMore)))
                            .content("Show older"),
                    ));
                }
                StackPanel::new()
                    .spacing(ui::GAP_M)
                    .keyed_children(children)
            }
        };
        ui::page(
            StackPanel::new()
                .spacing(ui::GAP_M)
                .margin(Thickness::new(0.0, 0.0, 0.0, ui::GAP_M))
                .children((header, toolbar)),
            StackPanel::new()
                .spacing(ui::GAP_L)
                .children((banner, list)),
            None,
        )
    }

    fn session_view(
        &self,
        page: &LogsPage,
        session: &Session,
        actions: &[&Action],
        cx: &ViewContext<Self>,
    ) -> View {
        use crate::gui::ui;
        let count = actions.len();
        let heading = StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(ui::GAP_S)
            .children((
                ui::label(if session.command_line {
                    "Command line"
                } else {
                    "Director app"
                })
                .vertical_alignment(VerticalAlignment::Center),
                Border::new()
                    .corner_radius(10.0)
                    .padding(Thickness::new(8.0, 1.0, 8.0, 2.0))
                    .background(ui::CODE_FILL)
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(
                        TextBlock::new()
                            .text(format!(
                                "{}{}",
                                if session.command_line { "CLI" } else { "App" },
                                if session.version.is_empty() {
                                    String::new()
                                } else {
                                    format!(" · {}", session.version)
                                }
                            ))
                            .font_size(11.0),
                    ),
                TextBlock::new()
                    .text(format!(
                        "{} – {} · {count} action{}",
                        activity::clock(activity::local_ms(session.start_ms)),
                        activity::clock(activity::local_ms(session.end_ms)),
                        if count == 1 { "" } else { "s" }
                    ))
                    .font_size(ui::CAPTION)
                    .opacity(ui::SECONDARY)
                    .vertical_alignment(VerticalAlignment::Center),
            ));
        let cards = actions
            .iter()
            .map(|action| {
                let index = session
                    .actions
                    .iter()
                    .position(|a| std::ptr::eq(a, *action))
                    .unwrap_or_default();
                let key = action_key(session, index);
                KeyedView::new(key.clone(), self.action_card(page, key, action, cx))
            })
            .collect::<Vec<_>>();
        StackPanel::new().spacing(4.0).children((
            heading,
            Border::new()
                .height(1.0)
                .margin(Thickness::new(0.0, 2.0, 0.0, 4.0))
                .background(ui::OUTLINE),
            StackPanel::new().spacing(4.0).keyed_children(cards),
        ))
    }

    fn action_card(
        &self,
        page: &LogsPage,
        key: String,
        action: &Action,
        cx: &ViewContext<Self>,
    ) -> View {
        use crate::gui::ui;
        let expanded = page.expanded(&key, action);
        let duration = action.end_ms - action.start_ms;
        let problem = action
            .problem
            .as_ref()
            .filter(|_| action.level >= Level::Warning);
        let title = TextBlock::new()
            .text(action.title.clone())
            .text_trimming(TextTrimming::CharacterEllipsis);
        let title = if action.routine {
            title.opacity(ui::SECONDARY)
        } else {
            title.font_weight(FontWeight::SEMI_BOLD)
        };
        let summary = Grid::new()
            .columns([
                GridLength::Auto,
                GridLength::Star(1.0),
                GridLength::Auto,
                GridLength::Auto,
                GridLength::Auto,
            ])
            .rows([GridLength::Auto, GridLength::Auto])
            .column_spacing(ui::GAP_M)
            .row_spacing(2.0)
            .children((
                status_badge(action.level, action.routine),
                StackPanel::new()
                    .grid_column(1)
                    .orientation(Orientation::Horizontal)
                    .spacing(ui::GAP_S)
                    .vertical_alignment(VerticalAlignment::Center)
                    .children((
                        title,
                        TextBlock::new()
                            .text(action.subtitle.clone())
                            .opacity(ui::SECONDARY),
                    )),
                TextBlock::new()
                    .grid_column(2)
                    .text(activity::clock(activity::local_ms(action.start_ms)))
                    .font_size(ui::CAPTION)
                    .opacity(ui::SECONDARY)
                    .vertical_alignment(VerticalAlignment::Center),
                TextBlock::new()
                    .grid_column(3)
                    .text(if duration > 0 {
                        activity::duration(duration)
                    } else {
                        String::new()
                    })
                    .font_size(ui::CAPTION)
                    .opacity(ui::SECONDARY)
                    .vertical_alignment(VerticalAlignment::Center),
                Border::new()
                    .grid_column(4)
                    .width(16.0)
                    .opacity(ui::SECONDARY)
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(FontIcon::new().glyph(if expanded { "\u{e70e}" } else { "\u{e70d}" })),
                match problem {
                    Some(problem) => TextBlock::new()
                        .grid_row(1)
                        .grid_column(1)
                        .grid_column_span(4)
                        .text(problem.clone())
                        .font_size(13.0)
                        .foreground(if action.level == Level::Error {
                            ui::critical()
                        } else {
                            ui::CAUTION.into()
                        })
                        .text_wrapping(TextWrapping::Wrap)
                        .into(),
                    None => View::empty(),
                },
            ));
        let header = Button::new()
            .automation_name(format!(
                "{} {}, {}, {}",
                action.title,
                action.subtitle,
                level_word(action.level),
                if expanded { "collapse" } else { "expand" }
            ))
            .style(ButtonStyle::Subtle)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .on_click(cx.message(msg(OptionsMessage::LogsToggle(key))))
            .content(
                Border::new()
                    .padding(Thickness::new(4.0, 6.0, 4.0, 6.0))
                    .content(summary),
            );
        let steps: View = if expanded {
            Border::new()
                .margin(Thickness::new(ui::GAP_S, 0.0, ui::GAP_S, ui::GAP_S))
                .padding(Thickness::new(ui::GAP_M, ui::GAP_S, ui::GAP_M, ui::GAP_S))
                .corner_radius(ui::RADIUS_S)
                .background(ui::SUBTLE_FILL)
                .content(if action.steps.is_empty() {
                    ui::caption("No detailed steps were recorded.")
                } else {
                    StackPanel::new().spacing(6.0).keyed_children(
                        action
                            .steps
                            .iter()
                            .enumerate()
                            .map(|(i, step)| KeyedView::new(format!("step-{i}"), step_row(step)))
                            .collect::<Vec<_>>(),
                    )
                })
        } else {
            View::empty()
        };
        let stripe: Brush = match action.level {
            Level::Error => ui::critical(),
            Level::Warning => ui::CAUTION.into(),
            _ => Color::transparent().into(),
        };
        Border::new()
            .corner_radius(ui::RADIUS_L)
            .background(ui::card_fill())
            .border_brush(ui::card_stroke())
            .border_thickness(1.0)
            .content(
                Grid::new()
                    .columns([GridLength::Pixel(3.0), GridLength::Star(1.0)])
                    .children((
                        Border::new()
                            .corner_radius(1.5)
                            .margin(Thickness::new(1.0, 10.0, 0.0, 10.0))
                            .background(stripe),
                        StackPanel::new().grid_column(1).children((header, steps)),
                    )),
            )
    }
}

pub(crate) fn open_folder(folder: &std::path::Path) -> Result<(), String> {
    use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
    let mut buffer = [0u16; 32768];
    let length = unsafe { GetWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err("Windows could not locate File Explorer.".into());
    }
    use std::os::windows::ffi::OsStringExt;
    let explorer = std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length]))
        .join("explorer.exe");
    // Invoke Windows' own file manager directly, avoiding a folder association handoff.
    std::process::Command::new(explorer)
        .arg(folder)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start File Explorer: {e}"))?;
    Ok(())
}

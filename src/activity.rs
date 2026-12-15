//! The Logs page's view of the local log: one session per Director run (window or command
//! line), one action per thing it did, and the steps inside each action, newest first.
use crate::diagnostics::{self, LastRun};
use std::collections::HashMap;

/// How a step or action went. Ordered so the worst wins when combining.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Started, waiting or otherwise neutral.
    Info,
    Ok,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub at_ms: u64,
    /// The raw step name from the log, such as `tv.request`.
    pub step: String,
    /// The last outcome seen for this step, such as `finished` or `error`.
    pub outcome: String,
    /// A readable name, such as "TV request".
    pub name: String,
    pub detail: String,
    pub elapsed_ms: Option<u64>,
    pub level: Level,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub title: String,
    /// A short qualifier after the title: the scene name, or how many routine actions.
    pub subtitle: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub level: Level,
    /// The first error, shown under the title when the action failed.
    pub problem: Option<String>,
    pub steps: Vec<Step>,
    /// Quiet actions that went fine, folded into one entry.
    pub routine: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub pid: u32,
    pub command_line: bool,
    pub version: String,
    pub start_ms: u64,
    pub end_ms: u64,
    /// Newest first.
    pub actions: Vec<Action>,
}

#[derive(serde::Deserialize, Clone, Debug, Default)]
pub struct Record {
    #[serde(default)]
    pub timestamp_unix_ms: u64,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub operation: u64,
    #[serde(default)]
    pub step: String,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub detail: String,
}

/// Each log file contributes at most this much of its end.
const TAIL: u64 = 256 * 1024;

/// Recent sessions from the log files, newest first, using the last scene run to name the
/// command-line run that produced it.
pub fn recent(last_run: Option<&LastRun>) -> Result<Vec<Session>, String> {
    use std::io::{Read, Seek, SeekFrom};
    let dir = diagnostics::folder()?;
    let mut records = Vec::new();
    for name in ["director.1.log", "director.log"] {
        let mut file = match std::fs::File::open(dir.join(name)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.to_string()),
        };
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        let start = size.saturating_sub(TAIL);
        file.seek(SeekFrom::Start(start))
            .map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(TAIL)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&bytes);
        // A tail that starts mid-file starts mid-line too.
        records.extend(parse(&text).into_iter().skip(usize::from(start != 0)));
    }
    Ok(group(&records, last_run))
}

/// The JSON lines of a log file; lines that don't parse are skipped.
pub fn parse(text: &str) -> Vec<Record> {
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn is_error(outcome: &str) -> bool {
    matches!(outcome, "error" | "panicked" | "failed")
}

fn level(record: &Record) -> Level {
    match record.outcome.as_str() {
        outcome if is_error(outcome) => Level::Error,
        "exit" if record.detail != "0" => Level::Error,
        "unavailable" | "unreachable" | "dropped" | "stopped" | "skipped" => Level::Warning,
        "ok" | "finished" | "closed" | "exit" | "reported" | "read" | "selected" => Level::Ok,
        _ => Level::Info,
    }
}

/// The elapsed time that `measure` and `Operation` put at the start of a detail.
fn elapsed(detail: &str) -> (Option<u64>, &str) {
    let Some(rest) = detail.strip_prefix("elapsed_ms=") else {
        return (None, detail);
    };
    let end = rest.find(' ').unwrap_or(rest.len());
    match rest[..end].parse() {
        Ok(ms) => (Some(ms), rest[end..].trim_start()),
        Err(_) => (None, detail),
    }
}

/// A readable name for a log step.
pub fn step_name(step: &str) -> String {
    let known = match step {
        "app.cli" => "Command line",
        "app.operation" => "Action",
        "app.window" => "Window",
        "scene.apply" => "Apply scene",
        "scene.stage" => "Scene step",
        "scene.leave" => "Leave scene",
        "scene.last-run" => "Save run result",
        "scene.notification" => "Show notification",
        "scene.result" => "Scene result",
        "scene.fps" => "FPS limit",
        "update.check" => "Check for updates",
        "tv.request" => "TV request",
        "tv.request.sent" => "TV request sent",
        "tv.connection" => "Connect to TV",
        "tv.authentication" => "Authenticate with TV",
        "tv.registration" => "Register with TV",
        "tv.compatibility" => "Check TV compatibility",
        "tv.power.reported" => "TV power state",
        "tv.wake.paths" => "Find wake routes",
        "tv.wake.dispatch" => "Send wake packet",
        "tv.off.command" => "Turn TV off",
        "tv.input.guard" => "Protect TV input",
        "display.apply" => "Apply display layout",
        "display.apply.temporary" => "Try display layout",
        "display.verify" => "Verify displays",
        "display.validate" => "Check display layout",
        "display.snapshot" => "Save current layout",
        "display.prepare" => "Prepare displays",
        "display.commit" => "Keep display layout",
        "display.confirmation" => "Confirm display layout",
        "display.result" => "Display result",
        "audio.apply" => "Switch sound",
        "audio.progress" => "Sound progress",
        "audio.result" => "Sound result",
        "logging.queue" => "Logging",
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    let words = step
        .split(['.', '-', '_'])
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => step.into(),
    }
}

/// Groups records (oldest first, as written) into sessions, newest first.
pub fn group(records: &[Record], last_run: Option<&LastRun>) -> Vec<Session> {
    let mut sessions: Vec<Vec<&Record>> = Vec::new();
    let mut by_pid: HashMap<u32, usize> = HashMap::new();
    for record in records {
        let restarted = record.step == "app.session" && record.outcome == "started";
        let index = match by_pid.get(&record.pid) {
            Some(&index) if !restarted => index,
            _ => {
                sessions.push(Vec::new());
                by_pid.insert(record.pid, sessions.len() - 1);
                sessions.len() - 1
            }
        };
        sessions[index].push(record);
    }
    let last_run_ms = last_run.and_then(|run| parse_utc_ms(&run.completed_at));
    let mut sessions = sessions
        .iter()
        .filter_map(|records| session(records, last_run.zip(last_run_ms)))
        .collect::<Vec<_>>();
    sessions.reverse();
    sessions
}

struct Draft<'a> {
    title: String,
    start_ms: u64,
    end_ms: u64,
    records: Vec<&'a Record>,
}

fn session(records: &[&Record], last_run: Option<(&LastRun, u64)>) -> Option<Session> {
    let first = records.first()?;
    let command_line = records.iter().any(|r| r.step == "app.cli");
    let version = records
        .iter()
        .find(|r| r.step == "app.session" && r.outcome == "started")
        .map(|r| r.detail.clone())
        .unwrap_or_default();
    let mut drafts: Vec<Draft> = Vec::new();
    for &record in records {
        let at = record.timestamp_unix_ms;
        if record.step == "app.session" {
            continue;
        }
        if record.step == "app.operation" && record.outcome == "started" {
            drafts.push(Draft {
                title: record.detail.trim_end_matches(['…', '.']).to_owned(),
                start_ms: at,
                end_ms: at,
                records: vec![],
            });
            continue;
        }
        if drafts.is_empty() {
            drafts.push(Draft {
                title: if command_line {
                    "Command line run"
                } else {
                    "Starting Director"
                }
                .into(),
                start_ms: at,
                end_ms: at,
                records: vec![],
            });
        }
        let draft = drafts.last_mut()?;
        draft.end_ms = draft.end_ms.max(at);
        // Worker and command-line bookkeeping only adds timing, unless it failed.
        let bookkeeping =
            record.step == "app.worker" || (record.step == "app.cli" && record.outcome != "exit");
        if bookkeeping && level(record) != Level::Error {
            continue;
        }
        draft.records.push(record);
    }
    let mut actions = Vec::new();
    let mut quiet: Option<Action> = None;
    for draft in drafts {
        let action = action(draft, command_line, last_run);
        if action.steps.is_empty() && action.title == "Starting Director" {
            continue;
        }
        if action.level == Level::Ok && action.steps.is_empty() {
            let routine = quiet.get_or_insert_with(|| Action {
                title: "Routine activity".into(),
                subtitle: String::new(),
                start_ms: action.start_ms,
                end_ms: action.end_ms,
                level: Level::Ok,
                problem: None,
                steps: vec![],
                routine: true,
            });
            routine.end_ms = action.end_ms;
            routine.steps.push(Step {
                at_ms: action.start_ms,
                step: "app.operation".into(),
                outcome: "finished".into(),
                name: action.title,
                detail: String::new(),
                elapsed_ms: Some(action.end_ms - action.start_ms),
                level: Level::Ok,
            });
            let count = routine.steps.len();
            routine.subtitle = format!(
                "{count} action{} · all OK",
                if count == 1 { "" } else { "s" }
            );
            continue;
        }
        actions.extend(quiet.take());
        actions.push(action);
    }
    actions.extend(quiet);
    actions.reverse();
    Some(Session {
        pid: first.pid,
        command_line,
        version,
        start_ms: first.timestamp_unix_ms,
        end_ms: records.last()?.timestamp_unix_ms,
        actions,
    })
}

fn action(draft: Draft, command_line: bool, last_run: Option<(&LastRun, u64)>) -> Action {
    let mut steps: Vec<Step> = Vec::new();
    let mut open: HashMap<(&str, u64), usize> = HashMap::new();
    for record in &draft.records {
        let key = (record.step.as_str(), record.operation);
        let record_level = level(record);
        let (elapsed_ms, rest) = elapsed(&record.detail);
        if record.outcome == "started" {
            open.insert(key, steps.len());
            steps.push(Step {
                at_ms: record.timestamp_unix_ms,
                step: record.step.clone(),
                outcome: record.outcome.clone(),
                name: step_name(&record.step),
                detail: rest.to_owned(),
                elapsed_ms,
                level: Level::Info,
            });
            continue;
        }
        let closes =
            matches!(record.outcome.as_str(), "finished" | "ok") || is_error(&record.outcome);
        if closes && let Some(&index) = open.get(&key) {
            let step = &mut steps[index];
            step.level = step.level.max(Level::Ok).max(record_level);
            step.outcome = record.outcome.clone();
            if elapsed_ms.is_some() {
                step.elapsed_ms = elapsed_ms;
            }
            if !rest.is_empty() && !step.detail.ends_with(rest) {
                step.detail = if step.detail.is_empty() {
                    rest.to_owned()
                } else {
                    format!("{} → {rest}", step.detail)
                };
            }
            if record.outcome != "ok" {
                open.remove(&key);
            }
            continue;
        }
        let exit = record.step == "app.cli" && record.outcome == "exit";
        steps.push(Step {
            at_ms: record.timestamp_unix_ms,
            step: record.step.clone(),
            outcome: record.outcome.clone(),
            name: if exit {
                "Exit".into()
            } else {
                step_name(&record.step)
            },
            detail: if exit {
                format!("Exit code {}", record.detail)
            } else {
                rest.to_owned()
            },
            elapsed_ms,
            level: record_level,
        });
    }
    let mut level = steps
        .iter()
        .map(|step| step.level)
        .max()
        .unwrap_or(Level::Ok)
        .max(Level::Ok);
    // The first error, or else the first warning, explains the card.
    let mut problem = [Level::Error, Level::Warning]
        .iter()
        .find_map(|&wanted| {
            steps
                .iter()
                .find(|step| step.level == wanted && !step.detail.is_empty())
        })
        .map(|step| step.detail.clone());
    let mut title = draft.title;
    let mut subtitle = String::new();
    // Runs log their scene name and reason as `scene.result` (see `scene_result`).
    let result = steps
        .iter()
        .find(|s| s.step == "scene.result")
        .and_then(|s| Some((s.detail.split_once(" — ")?, s.level)));
    if let Some(((name, reason), result_level)) = result {
        subtitle = name.to_owned();
        if result_level == Level::Error {
            problem = Some(reason.to_owned());
        }
    }
    if command_line {
        if steps.iter().any(|s| s.step == "scene.apply") {
            title = "Apply scene".into();
            // Older logs have no `scene.result` from the command line; the last run fills in.
            if result.is_none()
                && let Some((run, at)) = last_run
                && at.abs_diff(draft.start_ms) < 10_000
            {
                subtitle = run.name.clone();
                if let Some(stage) = &run.failed_stage {
                    level = Level::Error;
                    let reason = if run.details.is_empty() {
                        run.message.clone()
                    } else {
                        run.details.join(" ")
                    };
                    problem = Some(format!("{stage}: {reason}"));
                }
            }
        } else if steps.iter().any(|s| s.step.starts_with("tv.")) {
            title = "TV command".into();
        }
    }
    Action {
        title,
        subtitle,
        start_ms: draft.start_ms,
        end_ms: draft.end_ms,
        level,
        problem,
        steps,
        routine: false,
    }
}

/// The `scene.result` log detail for a run: "NAME — message", then where and why it failed.
pub fn scene_result(run: &LastRun) -> String {
    let mut text = format!("{} — {}", run.name, run.message);
    if let Some(stage) = &run.failed_stage {
        text.push_str(&format!(" {stage}:"));
    }
    for detail in &run.details {
        text.push(' ');
        text.push_str(detail);
    }
    text
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date for a day count since 1970-01-01: (year, month, day).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (
        if month <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        month,
        day,
    )
}

/// Milliseconds since the Unix epoch for the log's `YYYY-MM-DDTHH:MM:SS.mmmZ` timestamps.
pub fn parse_utc_ms(text: &str) -> Option<u64> {
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    if text.len() < 19 || text.as_bytes()[10] != b'T' {
        return None;
    }
    let days = days_from_civil(number(0..4)?, number(5..7)?, number(8..10)?);
    let seconds = days * 86_400 + number(11..13)? * 3600 + number(14..16)? * 60 + number(17..19)?;
    let millis = number(20..23).unwrap_or(0);
    u64::try_from(seconds * 1000 + millis).ok()
}

/// A Unix time in local wall-clock milliseconds (still counted from 1970), using Windows'
/// time zone rules for that date.
pub fn local_ms(unix_ms: u64) -> u64 {
    #[cfg(windows)]
    {
        use windows::Win32::{Foundation::FILETIME, Storage::FileSystem::FileTimeToLocalFileTime};
        const EPOCH_100NS: u64 = 116_444_736_000_000_000;
        let ticks = unix_ms * 10_000 + EPOCH_100NS;
        let utc = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut local = FILETIME::default();
        if unsafe { FileTimeToLocalFileTime(&utc, &mut local) }.is_ok() {
            let ticks = (u64::from(local.dwHighDateTime) << 32) | u64::from(local.dwLowDateTime);
            return ticks.saturating_sub(EPOCH_100NS) / 10_000;
        }
    }
    unix_ms
}

/// `HH:MM:SS` for a local time from `local_ms`.
pub fn clock(local_ms: u64) -> String {
    let seconds = local_ms / 1000 % 86_400;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// "Today", "Yesterday" or a date such as "Monday 14 December" for a local time, relative to
/// the local time `now`.
pub fn day(local_ms: u64, now_local_ms: u64) -> String {
    const DAYS: [&str; 7] = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let days = (local_ms / 86_400_000) as i64;
    let today = (now_local_ms / 86_400_000) as i64;
    match today - days {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => {
            let (year, month, day) = civil_from_days(days);
            // 1970-01-01 was a Thursday.
            let weekday = DAYS[(days + 3).rem_euclid(7) as usize];
            let this_year = civil_from_days(today).0;
            let month = MONTHS[month as usize - 1];
            if year == this_year {
                format!("{weekday} {day} {month}")
            } else {
                format!("{weekday} {day} {month} {year}")
            }
        }
    }
}

/// A short duration: "18 ms", "1.2 s" or "2 min 3 s".
pub fn duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else {
        format!("{} min {} s", ms / 60_000, ms % 60_000 / 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(ms: u64, pid: u32, op: u64, step: &str, outcome: &str, detail: &str) -> Record {
        Record {
            timestamp_unix_ms: ms,
            pid,
            operation: op,
            step: step.into(),
            outcome: outcome.into(),
            detail: detail.into(),
        }
    }

    fn failed_run() -> LastRun {
        LastRun {
            name: "GAME".into(),
            completed_at: "2026-12-15T20:37:38.058Z".into(),
            failed_stage: Some("Checking current settings".into()),
            message: "Scene was not applied.".into(),
            details: vec!["RTSS is not running. Open RTSS to use its limiter.".into()],
            warnings: vec![],
        }
    }

    #[test]
    fn command_line_scene_run_takes_its_name_and_failure_from_the_last_run() {
        let t = parse_utc_ms("2026-12-15T20:37:38.054Z").unwrap();
        let records = [
            rec(t, 9, 0, "app.session", "started", "0.14.0"),
            rec(t, 9, 1, "app.cli", "started", ""),
            rec(t + 3, 9, 2, "scene.apply", "started", "scene-1"),
            rec(t + 4, 9, 2, "scene.apply", "finished", "elapsed_ms=0"),
            rec(t + 6, 9, 1, "scene.last-run", "ok", ""),
            rec(t + 18, 9, 1, "app.cli", "finished", "elapsed_ms=17"),
            rec(t + 18, 9, 0, "app.cli", "exit", "1"),
        ];
        let sessions = group(&records, Some(&failed_run()));
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert!(session.command_line);
        assert_eq!(session.version, "0.14.0");
        let [action] = session.actions.as_slice() else {
            panic!("one action expected: {:?}", session.actions);
        };
        assert_eq!(
            (action.title.as_str(), action.subtitle.as_str()),
            ("Apply scene", "GAME")
        );
        assert_eq!(action.level, Level::Error);
        assert_eq!(
            action.problem.as_deref(),
            Some("Checking current settings: RTSS is not running. Open RTSS to use its limiter.")
        );
        let names = action
            .steps
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["Apply scene", "Save run result", "Exit"]);
        assert_eq!(action.steps[0].outcome, "finished");
        assert_eq!(action.steps[0].level, Level::Ok);
        assert_eq!(action.steps[0].detail, "scene-1");
        assert_eq!(action.steps[2].detail, "Exit code 1");
    }

    #[test]
    fn scene_result_lines_name_older_runs_without_the_last_run() {
        let detail = scene_result(&failed_run());
        assert_eq!(
            detail,
            "GAME — Scene was not applied. Checking current settings: RTSS is not running. Open RTSS to use its limiter."
        );
        let records = [
            rec(10, 3, 1, "app.cli", "started", ""),
            rec(11, 3, 2, "scene.apply", "started", "scene-1"),
            rec(12, 3, 2, "scene.apply", "finished", "elapsed_ms=1"),
            rec(13, 3, 1, "scene.result", "error", &detail),
            rec(
                14,
                3,
                1,
                "scene.notification",
                "error",
                "Element not found.",
            ),
            rec(15, 3, 0, "app.cli", "exit", "1"),
        ];
        let sessions = group(&records, None);
        let action = &sessions[0].actions[0];
        assert_eq!(
            (action.title.as_str(), action.subtitle.as_str()),
            ("Apply scene", "GAME")
        );
        assert_eq!(
            action.problem.as_deref(),
            Some(
                "Scene was not applied. Checking current settings: RTSS is not running. Open RTSS to use its limiter."
            )
        );
        let ok = LastRun {
            failed_stage: None,
            details: vec![],
            message: "Scene applied.".into(),
            ..failed_run()
        };
        assert_eq!(scene_result(&ok), "GAME — Scene applied.");
    }

    #[test]
    fn window_actions_split_on_operations_and_fold_quiet_ones() {
        let records = [
            rec(1_000, 5, 0, "app.session", "started", "0.14.0"),
            rec(1_001, 5, 1, "app.worker", "started", ""),
            rec(1_002, 5, 2, "update.check", "started", ""),
            rec(1_100, 5, 2, "update.check", "ok", "0.14.0"),
            rec(1_100, 5, 2, "update.check", "finished", "elapsed_ms=98"),
            rec(1_101, 5, 1, "app.worker", "finished", "elapsed_ms=100"),
            rec(
                2_000,
                5,
                0,
                "app.operation",
                "started",
                "Reading saved TVs…",
            ),
            rec(2_000, 5, 3, "app.worker", "started", ""),
            rec(2_016, 5, 3, "app.worker", "finished", "elapsed_ms=16"),
            rec(3_000, 5, 0, "app.operation", "started", "Reading logs…"),
            rec(3_012, 5, 4, "app.worker", "finished", "elapsed_ms=12"),
            rec(4_000, 5, 0, "app.operation", "started", "Waking TV…"),
            rec(4_001, 5, 5, "tv.request", "started", "192.168.1.20"),
            rec(
                7_800,
                5,
                5,
                "tv.request",
                "error",
                "elapsed_ms=3799 Windows could not communicate with the TV.",
            ),
            rec(9_000, 5, 0, "app.session", "closed", ""),
        ];
        let sessions = group(&records, None);
        let actions = &sessions[0].actions;
        let titles = actions.iter().map(|a| a.title.as_str()).collect::<Vec<_>>();
        assert_eq!(
            titles,
            ["Waking TV", "Routine activity", "Starting Director"]
        );
        let routine = &actions[1];
        assert!(routine.routine);
        assert_eq!(routine.subtitle, "2 actions · all OK");
        assert_eq!(routine.steps[0].name, "Reading saved TVs");
        assert_eq!(routine.steps[0].elapsed_ms, Some(16));
        let tv = &actions[0];
        assert_eq!(tv.level, Level::Error);
        assert_eq!(
            tv.problem.as_deref(),
            Some("192.168.1.20 → Windows could not communicate with the TV.")
        );
        assert_eq!(tv.steps[0].elapsed_ms, Some(3799));
        let startup = &actions[2];
        assert_eq!(startup.steps.len(), 1);
        assert_eq!(startup.steps[0].detail, "0.14.0");
        assert_eq!(startup.steps[0].elapsed_ms, Some(98));
        assert_eq!(startup.steps[0].level, Level::Ok);
    }

    #[test]
    fn sessions_are_newest_first_and_a_reused_pid_starts_a_new_one() {
        let records = [
            rec(1, 7, 0, "app.session", "started", "0.13.0"),
            rec(2, 7, 0, "app.operation", "started", "Reading scenes…"),
            rec(3, 8, 0, "app.session", "started", "0.14.0"),
            rec(4, 7, 0, "app.session", "started", "0.14.0"),
        ];
        let sessions = group(&records, None);
        let order = sessions
            .iter()
            .map(|s| (s.pid, s.start_ms))
            .collect::<Vec<_>>();
        assert_eq!(order, [(7, 4), (8, 3), (7, 1)]);
    }

    #[test]
    fn parses_lines_and_skips_broken_ones() {
        let text = "{\"timestamp_unix_ms\":5,\"pid\":1,\"operation\":0,\"step\":\"app.cli\",\"outcome\":\"exit\",\"detail\":\"0\"}\nnot json\n";
        let records = parse(text);
        assert_eq!(records.len(), 1);
        assert_eq!(level(&records[0]), Level::Ok);
        assert_eq!(level(&rec(0, 0, 0, "app.cli", "exit", "2")), Level::Error);
        assert_eq!(
            level(&rec(0, 0, 0, "tv.wake", "unreachable", "")),
            Level::Warning
        );
        // A skipped FPS limit makes the scene's card amber and explains it.
        let skipped = [
            rec(1, 4, 0, "app.operation", "started", "Applying scene…"),
            rec(2, 4, 0, "scene.fps", "skipped", "RTSS isn’t running."),
            rec(
                3,
                4,
                0,
                "scene.result",
                "ok",
                "GAME — “GAME” applied without its FPS limit.",
            ),
        ];
        let action = &group(&skipped, None)[0].actions[0];
        assert_eq!(action.level, Level::Warning);
        assert_eq!(action.problem.as_deref(), Some("RTSS isn’t running."));
        assert_eq!(action.subtitle, "GAME");
    }

    #[test]
    fn names_times_and_durations_read_naturally() {
        assert_eq!(step_name("tv.request"), "TV request");
        assert_eq!(
            step_name("tv.off.preflight-state"),
            "Tv off preflight state"
        );
        assert_eq!(elapsed("elapsed_ms=12 boom"), (Some(12), "boom"));
        assert_eq!(elapsed("elapsed_ms=x"), (None, "elapsed_ms=x"));
        let t = parse_utc_ms("2026-12-15T20:37:38.058Z").unwrap();
        assert_eq!(t, 1_797_367_058_058);
        assert_eq!(clock(t), "20:37:38");
        assert_eq!(day(t, t), "Today");
        assert_eq!(day(t, t + 86_400_000), "Yesterday");
        assert_eq!(day(t, t + 3 * 86_400_000), "Tuesday 15 December");
        assert_eq!(day(t, t + 400 * 86_400_000), "Tuesday 15 December 2026");
        assert_eq!(duration(18), "18 ms");
        assert_eq!(duration(1_240), "1.2 s");
        assert_eq!(duration(123_000), "2 min 3 s");
    }
}

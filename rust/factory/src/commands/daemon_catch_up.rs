//! The daemon's own catch-up: after a pass, start `daemon catch-up` outside the daemon's service once per origin commit when the installed bundle has lacked a merge on origin's base for BEHIND_FOR and no factory agent runs.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use crate::commands::{catch_up, daemon, pickup};
use crate::shared::exit::Res;
use crate::shared::fs::{is_link, write_atomic};
use crate::shared::py::os_error;
use crate::shared::time::{now, parse_stamp, unix_now};

/// How long the bundle must lack a merge on origin's base before the daemon starts catch-up.
pub(crate) const BEHIND_FOR: i64 = 1800;
/// The schedulers whose daemon restart the started catch-up survives.
const SCHEDULERS: [&str; 4] = ["launchd", "cron", "systemd", "schtasks"];
/// The systemd transient unit and the scheduled task that run catch-up outside the daemon's service.
const CATCH_UP_UNIT: &str = "factory-catch-up";
/// Beside the daemon lock: {"origin": "<40 hex>", "started": "<UTC stamp>"}.
const STATE_FILE: &str = "catch-up.json";

fn state_path(home: &Path) -> std::path::PathBuf {
    home.join("logs").join("daemon").join(STATE_FILE)
}

pub(crate) fn due(since: &str, origin: &str, tried: Option<&str>, now: i64) -> bool {
    tried != Some(origin) && parse_stamp(since).is_some_and(|t| now - t >= BEHIND_FOR)
}

fn tried(home: &Path) -> Option<String> {
    pickup::read_json(&state_path(home))?["origin"]
        .as_str()
        .map(String::from)
}

fn record(home: &Path, origin: &str) -> io::Result<()> {
    let body = json!({"origin": origin, "started": now()});
    write_atomic(&state_path(home), body.to_string().as_bytes())
}

fn last_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).rfind(|l| !l.is_empty())
}

pub(crate) fn maybe_start(
    exe: &Path,
    home: &Path,
    agents: &dyn Fn() -> Option<Vec<String>>,
    log: &dyn Fn(&str),
) {
    let Some(commit) = pickup::bundle_stamp()
        .as_ref()
        .and_then(|b| b.get("commit"))
        .and_then(Value::as_str)
        .map(String::from)
    else {
        return;
    };
    let Some((since, origin)) = pickup::bundle_behind(home, &commit) else {
        return;
    };
    if !due(&since, &origin, tried(home).as_deref(), unix_now()) {
        return;
    }
    if !SCHEDULERS.contains(&pickup::daemon_scheduler()) {
        return;
    }
    if !agents().is_some_and(|v| v.is_empty()) {
        return;
    }
    if let Err(e) = record(home, &origin) {
        log(&format!(
            "catch-up: could not record {}: {}",
            state_path(home).display(),
            os_error(&e, None)
        ));
        return;
    }
    let short = |s: &str| s.chars().take(7).collect::<String>();
    log(&match start(pickup::daemon_scheduler(), exe, home) {
        Ok(detail) => format!(
            "catch-up: bundle {} is behind origin {} since {since}; started {detail}",
            short(&commit),
            short(&origin)
        ),
        Err(e) => format!("catch-up: could not start: {e}"),
    });
}

/// systemd-run's argv: a transient user unit with the daemon's PATH and output in the day log.
fn systemd_run_argv(exe: &Path, home: &Path, log: &Path, path: &str) -> Vec<String> {
    vec![
        "systemd-run".into(),
        "--user".into(),
        "--collect".into(),
        "--quiet".into(),
        format!("--unit={CATCH_UP_UNIT}"),
        format!("--setenv=PATH={path}"),
        format!("--property=StandardOutput=append:{}", log.display()),
        format!("--property=StandardError=append:{}", log.display()),
        exe.display().to_string(),
        "--home".into(),
        home.display().to_string(),
        "daemon".into(),
        "catch-up".into(),
    ]
}

fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("no output")
}

/// Starts `daemon catch-up` outside the daemon's service; Ok is the log line's tail.
fn start(scheduler: &str, exe: &Path, home: &Path) -> Result<String, String> {
    let path = std::env::var("PATH").unwrap_or_default();
    match scheduler {
        "systemd" => {
            let (_, log) = daemon::day_log(home).map_err(|e| os_error(&e, None))?;
            let argv = systemd_run_argv(exe, home, &log, &path);
            let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
            match pickup::setup_run(&argv, None) {
                (0, _) => Ok(format!("unit {CATCH_UP_UNIT}")),
                (code, out) => Err(format!("systemd-run exited {code}: {}", first_line(&out))),
            }
        }
        "schtasks" => {
            let dir = home.join("logs").join("daemon");
            std::fs::create_dir_all(&dir).map_err(|e| os_error(&e, Some(&dir)))?;
            let cmd = dir.join("catch-up.cmd");
            let argv = [
                exe.display().to_string(),
                "--home".into(),
                home.display().to_string(),
                "daemon".into(),
                "catch-up".into(),
            ];
            let script = pickup::catch_up_script(&argv, &path, &dir.join("catch-up.log"));
            write_atomic(&cmd, script.as_bytes()).map_err(|e| os_error(&e, Some(&cmd)))?;
            pickup::create_task(
                CATCH_UP_UNIT,
                "catch-up task",
                &pickup::catch_up_task_xml(&cmd),
                &dir.join("catch-up.xml"),
            )
            .map_err(|e| e.stderr.trim().to_string())?;
            match pickup::setup_run(&["schtasks", "/Run", "/TN", CATCH_UP_UNIT], None) {
                (0, _) => Ok(format!("task {CATCH_UP_UNIT}")),
                (code, out) => Err(format!("schtasks /Run exited {code}: {}", first_line(&out))),
            }
        }
        _ => daemon::day_log(home)
            .and_then(|(file, _)| {
                let mut cmd = Command::new(exe);
                cmd.arg("--home")
                    .arg(home)
                    .args(["daemon", "catch-up"])
                    .stdin(Stdio::null())
                    .stdout(file.try_clone()?)
                    .stderr(file);
                pickup::detach(&mut cmd);
                cmd.spawn()
            })
            .map(|child| format!("pid {}", child.id()))
            .map_err(|e| os_error(&e, None)),
    }
}

pub(crate) fn run_child(home: &Path) -> Res<()> {
    let mut out = Vec::new();
    let result = catch_up::catch_up_to(&mut out);
    let _ = io::stdout().write_all(&out);
    let code = result.as_ref().err().map_or(0, |e| e.code);
    let out = String::from_utf8_lossy(&out);
    let last = result
        .as_ref()
        .err()
        .and_then(|e| last_line(&e.stderr))
        .or_else(|| last_line(&out))
        .unwrap_or("no output");
    let line = format!("{} catch-up exited {code}: {last}", now());
    println!("{line}");
    append_service_log(home, &line);
    result
}

fn append_service_log(home: &Path, line: &str) {
    let path = home.join("logs").join("daemon.log");
    if is_link(&path).unwrap_or(true) {
        return;
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, crate::shared::fs::O_NOFOLLOW);
    if let Ok(mut file) = options.open(&path) {
        let _ = writeln!(file, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;
    use std::cell::RefCell;
    use std::rc::Rc;

    const SINCE: &str = "2026-11-27T09:00:00Z";
    const ORIGIN: &str = "9f8e7d6c5b4a39281706f5e4d3c2b1a098765432";

    fn at(stamp: &str) -> i64 {
        parse_stamp(stamp).unwrap()
    }

    #[test]
    fn due_waits_thirty_minutes() {
        assert!(!due(SINCE, ORIGIN, None, at("2026-11-27T09:29:59Z")));
        assert!(due(SINCE, ORIGIN, None, at("2026-11-27T09:30:00Z")));
    }

    #[test]
    fn due_skips_a_tried_origin() {
        let later = at("2026-11-27T09:31:00Z");
        assert!(!due(SINCE, ORIGIN, Some(ORIGIN), later));
        assert!(due(SINCE, ORIGIN, Some("a1b2c3d"), later));
        assert!(due(SINCE, ORIGIN, None, later));
    }

    #[test]
    fn due_rejects_a_bad_stamp() {
        assert!(!due("junk", ORIGIN, None, at("2026-11-27T09:31:00Z")));
    }

    #[test]
    fn state_round_trips() {
        let home = temp_dir("daemon-catch-up-state");
        std::fs::create_dir_all(home.join("logs").join("daemon")).unwrap();
        assert_eq!(tried(&home), None);
        record(&home, ORIGIN).unwrap();
        assert_eq!(tried(&home).as_deref(), Some(ORIGIN));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn last_line_takes_last_non_blank() {
        assert_eq!(last_line("a\nb\n\n"), Some("b"));
        assert_eq!(last_line("  \n"), None);
    }

    #[test]
    fn first_line_says_no_output_when_empty() {
        assert_eq!(first_line(""), "no output");
        assert_eq!(first_line("\n  \n"), "no output");
        assert_eq!(first_line("  Failed to start\nmore"), "Failed to start");
    }

    #[test]
    fn first_line_drops_windows_line_endings() {
        assert_eq!(
            first_line("ERROR: Access is denied.\r\nmore\r\n"),
            "ERROR: Access is denied."
        );
        assert_eq!(
            first_line("\r\n  ERROR: Access is denied.\r"),
            "ERROR: Access is denied."
        );
        assert_eq!(first_line("\r\n\r\n"), "no output");
    }

    #[test]
    fn schedulers_cover_every_daemon_host() {
        assert_eq!(SCHEDULERS, ["launchd", "cron", "systemd", "schtasks"]);
    }

    #[test]
    fn systemd_run_argv_names_the_unit() {
        let argv = systemd_run_argv(
            Path::new("/x/factory"),
            Path::new("/h"),
            Path::new("/h/logs/daemon/2026-11-27.log"),
            "/usr/bin",
        );
        assert_eq!(
            argv,
            [
                "systemd-run",
                "--user",
                "--collect",
                "--quiet",
                "--unit=factory-catch-up",
                "--setenv=PATH=/usr/bin",
                "--property=StandardOutput=append:/h/logs/daemon/2026-11-27.log",
                "--property=StandardError=append:/h/logs/daemon/2026-11-27.log",
                "/x/factory",
                "--home",
                "/h",
                "daemon",
                "catch-up",
            ]
        );
    }

    fn record_calls(answer: fn(&[&str]) -> (i32, String)) -> Rc<RefCell<Vec<Vec<String>>>> {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let seen = calls.clone();
        pickup::fake_setup_run(move |argv, _| {
            seen.borrow_mut()
                .push(argv.iter().map(|a| a.to_string()).collect());
            answer(argv)
        });
        calls
    }

    #[test]
    fn start_systemd_runs_the_unit() {
        let calls = record_calls(|_| (0, String::new()));
        let exe = Path::new("/x/factory");
        let home = temp_dir("daemon-catch-up-start_systemd_runs_the_unit");
        let path = std::env::var("PATH").unwrap_or_default();
        assert_eq!(
            start("systemd", exe, &home).as_deref(),
            Ok("unit factory-catch-up")
        );
        let calls = calls.borrow();
        assert_eq!(calls.len(), 1);
        let log = calls[0]
            .iter()
            .find_map(|a| a.strip_prefix("--property=StandardOutput=append:"))
            .map(std::path::PathBuf::from)
            .unwrap();
        assert_eq!(
            log.parent(),
            Some(home.join("logs").join("daemon").as_path())
        );
        assert!(log.is_file());
        assert_eq!(calls[0], systemd_run_argv(exe, &home, &log, &path));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn start_systemd_reports_the_first_line() {
        record_calls(|_| {
            (
                1,
                "Failed to connect to bus: No medium found\nsee journal".into(),
            )
        });
        let home = temp_dir("daemon-catch-up-start_systemd_reports_the_first_line");
        assert_eq!(
            start("systemd", Path::new("/x/factory"), &home),
            Err("systemd-run exited 1: Failed to connect to bus: No medium found".into())
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn start_schtasks_creates_and_runs_the_task() {
        let calls = record_calls(|_| (0, String::new()));
        let exe = Path::new("/x/factory");
        let home = temp_dir("daemon-catch-up-start_schtasks_creates_and_runs_the_task");
        let path = std::env::var("PATH").unwrap_or_default();
        let dir = home.join("logs").join("daemon");
        assert_eq!(
            start("schtasks", exe, &home).as_deref(),
            Ok("task factory-catch-up")
        );
        let xml = dir.join("catch-up.xml").display().to_string();
        assert_eq!(
            *calls.borrow(),
            [
                vec![
                    "schtasks",
                    "/Create",
                    "/TN",
                    "factory-catch-up",
                    "/XML",
                    &xml,
                    "/F"
                ],
                vec!["schtasks", "/Run", "/TN", "factory-catch-up"],
            ]
        );
        let argv = [
            exe.display().to_string(),
            "--home".into(),
            home.display().to_string(),
            "daemon".into(),
            "catch-up".into(),
        ];
        assert_eq!(
            std::fs::read_to_string(dir.join("catch-up.cmd")).unwrap(),
            pickup::catch_up_script(&argv, &path, &dir.join("catch-up.log"))
        );
        assert!(!dir.join("catch-up.xml").exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn start_schtasks_reports_a_failed_create() {
        let calls = record_calls(|argv| match argv[1] {
            "/Create" => (1, "ERROR: Access is denied.\r\n".into()),
            _ => (0, String::new()),
        });
        let home = temp_dir("daemon-catch-up-start_schtasks_reports_a_failed_create");
        assert_eq!(
            start("schtasks", Path::new("/x/factory"), &home),
            Err("could not install the schtasks catch-up task: ERROR: Access is denied.".into())
        );
        assert_eq!(calls.borrow().len(), 1);
        assert!(home
            .join("logs")
            .join("daemon")
            .join("catch-up.cmd")
            .is_file());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn start_schtasks_reports_a_failed_run() {
        let calls = record_calls(|argv| match argv[1] {
            "/Run" => (
                1,
                "ERROR: The system cannot find the file specified.\r\n".into(),
            ),
            _ => (0, String::new()),
        });
        let home = temp_dir("daemon-catch-up-start_schtasks_reports_a_failed_run");
        assert_eq!(
            start("schtasks", Path::new("/x/factory"), &home),
            Err("schtasks /Run exited 1: ERROR: The system cannot find the file specified.".into())
        );
        assert_eq!(calls.borrow().len(), 2);
        assert!(home
            .join("logs")
            .join("daemon")
            .join("catch-up.cmd")
            .is_file());
        std::fs::remove_dir_all(home).unwrap();
    }
}

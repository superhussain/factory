pub mod board;
pub mod board_client;
pub mod build;
pub mod conf;
pub mod consts;
pub mod exit;
pub mod fs;
pub mod guide;
pub mod home;
pub mod http;
mod nfkc_table;
pub mod paseo;
pub mod proc;
pub mod project;
pub mod py;
pub mod pyjson;
pub mod pyre;
pub mod pyval;
pub mod redact;
pub mod time;
pub mod unicode;
mod unicode_printable;

/// Held by every test that sets PATH, PASEO_HOME, PASEO_AGENT_ID, FACTORY_HOME or FACTORY_SESSION, and by
/// fixtures that spawn git, since tests share one process environment. Tests that hide a tool use
/// path_without, never an empty PATH.
#[cfg(test)]
static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// When the last test to take TEST_ENV_LOCK took it, and that test's libtest thread name.
#[cfg(test)]
static TEST_ENV_HOLDER: std::sync::Mutex<Option<(std::time::Instant, String)>> =
    std::sync::Mutex::new(None);

/// Runs the test `module::name` again alone in a child test process. Returns true in that child,
/// where the test body runs, and false in the parent once the child passed. A test whose effects
/// leak to every thread uses it: one that empties PATH, which parallel tests need to find git, or
/// one that takes a lock whose descriptor a parallel test's fork would copy.
#[cfg(test)]
pub(crate) fn in_own_process(module: &str, name: &str) -> bool {
    const ALONE: &str = "FACTORY_TEST_ALONE";
    if std::env::var_os(ALONE).is_some() {
        return true;
    }
    let test = format!("{}::{name}", module.split_once("::").unwrap().1);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &test, "--test-threads=1"])
        .env(ALONE, "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("1 passed"),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    false
}

/// git with a fixed identity and no hooks, panicking on failure.
#[cfg(test)]
pub(crate) fn sh_git(cwd: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(["-c", "core.hooksPath=/dev/null", "-C"])
        .arg(cwd)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// Asserts check runs in linear time on prefix + count units + suffix, by comparing one run on
/// it with eight runs on an eighth of the units, not with a wall-clock bound. Linear time makes
/// the two about equal, quadratic makes the one run 8 times longer. Both samples last about as
/// long, so machine load slows them alike, and each keeps its fastest of three interleaved tries.
#[cfg(test)]
pub(crate) fn assert_linear(
    prefix: &str,
    unit: &str,
    suffix: &str,
    count: usize,
    check: impl Fn(&str),
) {
    let small = format!("{prefix}{}{suffix}", unit.repeat(count / 8));
    let large = format!("{prefix}{}{suffix}", unit.repeat(count));
    let time = |text: &str, runs: usize| {
        let start = std::time::Instant::now();
        for _ in 0..runs {
            check(text);
        }
        start.elapsed()
    };
    let (mut eight_small, mut one_large) = (std::time::Duration::MAX, std::time::Duration::MAX);
    for _ in 0..3 {
        eight_small = eight_small.min(time(&small, 8));
        one_large = one_large.min(time(&large, 1));
    }
    assert!(
        one_large < eight_small * 4,
        "{prefix}{unit}: {eight_small:?} for 8 runs on {} units, {one_large:?} for one on {count}",
        count / 8
    );
}

/// Takes TEST_ENV_LOCK, or panics naming the test that has held it for 300 s.
#[cfg(test)]
pub(crate) fn test_env_lock() -> std::sync::MutexGuard<'static, ()> {
    test_env_lock_within(std::time::Duration::from_secs(300))
}

/// Takes lock and stamps holder, or returns the holder's name once it has held lock longer than
/// wait at `now`, or None before that. Keeps holder locked throughout, so a stamp always belongs
/// to the current holder.
#[cfg(test)]
fn try_env_lock<'a>(
    lock: &'a std::sync::Mutex<()>,
    holder: &std::sync::Mutex<Option<(std::time::Instant, String)>>,
    now: std::time::Instant,
    wait: std::time::Duration,
) -> Result<std::sync::MutexGuard<'a, ()>, Option<String>> {
    use std::sync::TryLockError;
    let mut holder = holder.lock().unwrap_or_else(|e| e.into_inner());
    let guard = match lock.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => {
            return Err(holder
                .as_ref()
                .filter(|(taken, _)| now.duration_since(*taken) > wait)
                .map(|(_, name)| name.clone()));
        }
    };
    let name = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_string();
    *holder = Some((now, name));
    Ok(guard)
}

/// The wait counts one holder's time, so a long queue of short holders never fails.
#[cfg(test)]
pub(crate) fn test_env_lock_within(
    wait: std::time::Duration,
) -> std::sync::MutexGuard<'static, ()> {
    loop {
        let now = std::time::Instant::now();
        match try_env_lock(&TEST_ENV_LOCK, &TEST_ENV_HOLDER, now, wait) {
            Ok(guard) => return guard,
            Err(Some(holder)) => panic!("TEST_ENV_LOCK still held after {wait:?} by {holder}"),
            Err(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
}

/// A folder of links to every tool on `from` except `tool`, so a test can hide one tool without
/// emptying PATH for parallel tests.
#[cfg(all(test, unix))]
pub(crate) fn path_without(
    tool: &str,
    from: &std::ffi::OsStr,
    dir: &std::path::Path,
) -> std::ffi::OsString {
    std::fs::create_dir_all(dir).unwrap();
    for bin in std::env::split_paths(from) {
        let Ok(entries) = std::fs::read_dir(&bin) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let link = dir.join(&name);
            if name != tool && link.symlink_metadata().is_err() {
                std::os::unix::fs::symlink(entry.path(), link).unwrap();
            }
        }
    }
    dir.as_os_str().to_os_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn env_lock_wait_names_the_holder() {
        let (taken_tx, taken_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let holder = std::thread::Builder::new()
            .name("holder-test".to_string())
            .spawn(move || {
                let _guard = test_env_lock();
                taken_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
            .unwrap();
        taken_rx.recv().unwrap();
        let waited = std::panic::catch_unwind(|| test_env_lock_within(Duration::from_millis(200)));
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        let message = *waited.unwrap_err().downcast::<String>().unwrap();
        assert_eq!(
            message,
            "TEST_ENV_LOCK still held after 200ms by holder-test"
        );
    }

    #[test]
    fn env_lock_wait_restarts_with_each_holder() {
        let (lock, holder) = (std::sync::Mutex::new(()), std::sync::Mutex::new(None));
        let wait = Duration::from_secs(300);
        let start = std::time::Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let me = std::thread::current().name().map(str::to_string);
        let first = try_env_lock(&lock, &holder, at(0), wait).unwrap();
        assert_eq!(
            try_env_lock(&lock, &holder, at(300), wait).unwrap_err(),
            None
        );
        assert_eq!(try_env_lock(&lock, &holder, at(301), wait).unwrap_err(), me);
        drop(first);
        let _second = try_env_lock(&lock, &holder, at(301), wait).unwrap();
        assert_eq!(
            try_env_lock(&lock, &holder, at(601), wait).unwrap_err(),
            None
        );
        assert_eq!(try_env_lock(&lock, &holder, at(602), wait).unwrap_err(), me);
    }

    #[cfg(unix)]
    #[test]
    fn path_without_hides_one_tool() {
        let root = crate::shared::fs::temp_dir("path-without");
        let (a, b) = (root.join("a"), root.join("b"));
        for (dir, names) in [(&a, ["gh", "git"]), (&b, ["git", "sh"])] {
            std::fs::create_dir(dir).unwrap();
            for name in names {
                std::fs::write(dir.join(name), "").unwrap();
            }
        }
        let from = std::env::join_paths([&a, &b]).unwrap();
        let farm = root.join("farm");
        assert_eq!(path_without("gh", &from, &farm), farm.as_os_str());
        assert_eq!(std::fs::read_link(farm.join("git")).unwrap(), a.join("git"));
        assert_eq!(std::fs::read_link(farm.join("sh")).unwrap(), b.join("sh"));
        assert!(farm.join("gh").symlink_metadata().is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }
}

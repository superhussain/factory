pub mod board;
pub mod board_client;
pub mod board_rows;
pub mod build;
pub mod conf;
pub mod consts;
pub mod exit;
pub mod fs;
pub mod guide;
#[cfg(test)]
pub mod heap;
pub mod home;
pub mod http;
pub mod needs_host;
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

/// The libtest thread name of the last test to take TEST_ENV_LOCK, and when it took it.
#[cfg(test)]
static TEST_ENV_HOLDER: std::sync::Mutex<Option<(String, std::time::Instant)>> =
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
/// long, so steady machine load slows them alike, and each keeps its fastest interleaved try. A ratio
/// still over the limit after three tries gets up to seven more, since a burst of load can slow
/// three tries in a row, and more tries only bring both times closer to their unloaded values.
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
    for tried in 1..=10 {
        eight_small = eight_small.min(time(&small, 8));
        one_large = one_large.min(time(&large, 1));
        if tried >= 3 && one_large < eight_small * 4 {
            return;
        }
    }
    panic!(
        "{prefix}{unit}: {eight_small:?} for 8 runs on {} units, {one_large:?} for one on {count}, each the fastest of 10",
        count / 8
    );
}

/// Takes TEST_ENV_LOCK, or panics naming its holder once one test has held it for 300 s of this
/// wait. Each new holder restarts the 300 s, so a slow queue that still moves never times out.
#[cfg(test)]
pub(crate) fn test_env_lock() -> std::sync::MutexGuard<'static, ()> {
    test_env_lock_from(
        std::time::Instant::now(),
        std::time::Duration::from_secs(300),
    )
}

#[cfg(test)]
fn test_env_lock_from(
    start: std::time::Instant,
    wait: std::time::Duration,
) -> std::sync::MutexGuard<'static, ()> {
    use std::sync::TryLockError;
    loop {
        // Held across try_lock and the stamp, so a waiter never reads the previous holder's stamp.
        let mut holder = TEST_ENV_HOLDER.lock().unwrap_or_else(|e| e.into_inner());
        let guard = match TEST_ENV_LOCK.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let (name, taken) = holder.clone().unwrap_or(("unknown".to_string(), start));
                drop(holder);
                if start.max(taken).elapsed() > wait {
                    panic!("TEST_ENV_LOCK still held after {wait:?} by {name}");
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
                continue;
            }
        };
        let name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        *holder = Some((name, std::time::Instant::now()));
        return guard;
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
    use std::time::{Duration, Instant};

    /// A named thread that holds TEST_ENV_LOCK until the sender fires.
    fn hold_env_lock(name: &str) -> (std::thread::JoinHandle<()>, mpsc::Sender<()>) {
        let (taken_tx, taken_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let holder = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || {
                let _guard = test_env_lock();
                taken_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
            .unwrap();
        taken_rx.recv().unwrap();
        (holder, release_tx)
    }

    #[test]
    fn env_lock_wait_names_the_holder() {
        let (holder, release) = hold_env_lock("holder-test");
        let waited = std::panic::catch_unwind(|| {
            test_env_lock_from(Instant::now(), Duration::from_millis(200))
        });
        release.send(()).unwrap();
        holder.join().unwrap();
        let message = *waited.unwrap_err().downcast::<String>().unwrap();
        assert_eq!(
            message,
            "TEST_ENV_LOCK still held after 200ms by holder-test"
        );
    }

    /// The wait began long before this holder took the lock, so only the holder's own time counts.
    /// The bound is a minimum, so a slow host cannot fail it.
    #[test]
    fn env_lock_wait_restarts_at_a_new_holder() {
        let wait = Duration::from_millis(200);
        let start = Instant::now();
        std::thread::sleep(wait * 2);
        let (holder, release) = hold_env_lock("second-holder");
        let taken = TEST_ENV_HOLDER
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .unwrap()
            .1;
        let waited = std::panic::catch_unwind(|| test_env_lock_from(start, wait));
        let held = taken.elapsed();
        release.send(()).unwrap();
        holder.join().unwrap();
        assert!(waited.is_err());
        assert!(held >= wait, "gave up {held:?} after the holder changed");
    }

    /// Holding TEST_ENV_HOLDER stops a taker right where it would write its stamp. If the lock is
    /// taken while the stamp cannot change, a waiter can blame the previous holder.
    #[test]
    fn env_lock_wait_never_sees_a_stale_stamp() {
        let guard = test_env_lock();
        let stamp = TEST_ENV_HOLDER.lock().unwrap_or_else(|e| e.into_inner());
        let next = std::thread::spawn(|| drop(test_env_lock()));
        drop(guard);
        let start = Instant::now();
        let mut stale = false;
        while !stale && start.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_millis(10));
            stale = matches!(
                TEST_ENV_LOCK.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            );
        }
        drop(stamp);
        next.join().unwrap();
        assert!(
            !stale,
            "TEST_ENV_LOCK was taken before its stamp was written"
        );
    }

    /// A burst of load that slows the first five tries of the large input, as a busy host can.
    #[test]
    fn assert_linear_outlasts_a_burst_of_load() {
        let large_runs = std::cell::Cell::new(0);
        assert_linear("", "a", "", 80, |text| {
            let mut ms = text.len() as u64 / 2;
            if text.len() == 80 {
                large_runs.set(large_runs.get() + 1);
                if large_runs.get() <= 5 {
                    ms *= 8;
                }
            }
            std::thread::sleep(Duration::from_millis(ms));
        });
        assert!(large_runs.get() > 5);
    }

    /// Sleeps for the square of the text length. Load only lengthens a sleep, and it would have to double every short one to hide the growth.
    #[test]
    #[should_panic(expected = "each the fastest of 10")]
    fn assert_linear_fails_a_quadratic_pattern() {
        assert_linear("", "a", "", 80, |text| {
            let len = text.len() as u64;
            std::thread::sleep(Duration::from_millis(len * len / 10));
        });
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

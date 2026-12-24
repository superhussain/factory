//! The free-space check that runs before a command starts work that builds.

use std::path::Path;
#[cfg(unix)]
use std::time::Duration;

use serde_json::Value;

use crate::commands::worktree::board_jobs;
use crate::shared::exit::{fail, Res, NO_SPACE};
#[cfg(unix)]
use crate::shared::proc::capture;
use crate::shared::project::valid_job_target;

const MIN_FREE_KIB: u64 = 5 * 1024 * 1024;

/// Stop with exit 10 when the disk that holds home has less than MIN_FREE_KIB free.
pub fn require_space(home: &Path) -> Res<()> {
    match free_kib(home) {
        Ok(free) if free < MIN_FREE_KIB => {
            Err(fail(low_message(home, free, &board_jobs(home)), NO_SPACE))
        }
        Ok(_) => Ok(()),
        Err(why) => {
            eprintln!("disk check skipped: {why}");
            Ok(())
        }
    }
}

#[cfg(unix)]
fn free_kib(home: &Path) -> Result<u64, String> {
    let home = home.to_string_lossy();
    let limit = Some(Duration::from_secs(10));
    let out = capture(&["df", "-Pk", &home], None, &[], limit).map_err(|e| format!("df: {e}"))?;
    if out.code != 0 {
        return Err(format!("df exited {}", out.code));
    }
    parse_df(&out.stdout).ok_or_else(|| "df printed no free space".to_string())
}

#[cfg(windows)]
fn free_kib(home: &Path) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
        ) -> i32;
    }
    let path: Vec<u16> = home.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    let none = std::ptr::null_mut();
    // SAFETY: path is NUL-terminated, free is writable, and the call accepts null for the other two.
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, none, none) };
    if ok == 0 {
        return Err("GetDiskFreeSpaceExW failed".to_string());
    }
    Ok(free / 1024)
}

/// Available KiB from `df -Pk`: the number before the use percentage, which a filesystem name with spaces cannot move.
#[cfg(unix)]
fn parse_df(text: &str) -> Option<u64> {
    let line = text.lines().rfind(|l| !l.trim().is_empty())?;
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let percent = tokens.iter().position(|t| t.ends_with('%'))?;
    tokens.get(percent.checked_sub(1)?)?.parse().ok()
}

fn low_message(home: &Path, free_kib: u64, jobs: &Result<Vec<Value>, String>) -> String {
    let tenths = free_kib * 10 / 1_048_576;
    let list = match jobs {
        Err(reason) => format!(
            "The board could not be read ({reason}), so merged job worktrees are not listed."
        ),
        Ok(jobs) => match merged_worktrees(home, jobs) {
            targets if targets.is_empty() => {
                "No merged job worktree is left on this host.".to_string()
            }
            targets => targets.iter().fold(
                "Merged job worktrees still on this host. Cleanup keeps one that has uncommitted changes:"
                    .to_string(),
                |list, target| format!("{list}\n  factory cleanup {target}"),
            ),
        },
    };
    format!(
        "low disk: {}.{} GiB free on the disk that holds {}, below the 5 GiB floor\n\
         {list}\n\
         factory cleanup --all removes every merged or closed job's worktree on this host and saves uncommitted work as a patch first.\n\
         Nothing was removed.",
        tenths / 10,
        tenths % 10,
        home.display()
    )
}

/// `<project>/<id>` for each merged board job whose worktree is still on this host, in board order.
fn merged_worktrees(home: &Path, jobs: &[Value]) -> Vec<String> {
    jobs.iter()
        .filter(|j| j.get("stage").and_then(Value::as_str) == Some("merged"))
        .filter_map(|j| {
            let slug = j.get("project")?.as_str()?;
            let id = j.get("id")?.as_str()?;
            let folder = home.join("worktrees").join(slug).join(id);
            (valid_job_target(slug, id) && folder.is_dir()).then(|| format!("{slug}/{id}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;
    use serde_json::json;

    fn job(id: &str, stage: &str) -> Value {
        json!({"project": "sample", "id": id, "stage": stage})
    }

    #[cfg(unix)]
    #[test]
    fn parse_df_reads_available() {
        let header = "Filesystem 1024-blocks Used Available Capacity Mounted on\n";
        let linux = format!("{header}/dev/sdc 209715200 104857600 104857600 50% /\n");
        assert_eq!(parse_df(&linux), Some(104_857_600));
        let mac = format!(
            "{header}/dev/disk3s5   482797652 421803380  26712156    95%    /System/Volumes/Data\n"
        );
        assert_eq!(parse_df(&mac), Some(26_712_156));
        let spaces = format!("{header}map auto home 100 60 40 60% /home dir\n");
        assert_eq!(parse_df(&spaces), Some(40));
        assert_eq!(parse_df(header), None);
    }

    #[test]
    fn size_rounds_down() {
        let text = low_message(Path::new("/srv/factory"), 5_242_879, &Ok(Vec::new()));
        assert!(text.starts_with(
            "low disk: 4.9 GiB free on the disk that holds /srv/factory, below the 5 GiB floor\n"
        ));
    }

    #[test]
    fn merged_worktrees_lists_only_merged_folders() {
        let home = temp_dir("disk-merged");
        for id in ["101-a", "103-c", "104-d", "bad..id"] {
            std::fs::create_dir_all(home.join("worktrees/sample").join(id)).unwrap();
        }
        let jobs = [
            job("101-a", "merged"),
            job("102-b", "merged"),
            job("103-c", "closed"),
            job("104-d", "build"),
            job("bad..id", "merged"),
        ];
        assert_eq!(merged_worktrees(&home, &jobs), ["sample/101-a"]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn message_has_three_forms() {
        let home = temp_dir("disk-message");
        std::fs::create_dir_all(home.join("worktrees/sample/101-a")).unwrap();
        let tail = "\nfactory cleanup --all removes every merged or closed job's worktree on this host and saves uncommitted work as a patch first.\nNothing was removed.";
        let block = |jobs: Result<Vec<Value>, String>| {
            let text = low_message(&home, 157_696, &jobs);
            let (first, rest) = text.split_once('\n').unwrap();
            assert!(first.starts_with("low disk: 0.1 GiB free"));
            rest.strip_suffix(tail).unwrap().to_string()
        };
        assert_eq!(
            block(Ok(vec![job("101-a", "merged")])),
            "Merged job worktrees still on this host. Cleanup keeps one that has uncommitted changes:\n  factory cleanup sample/101-a"
        );
        assert_eq!(
            block(Ok(Vec::new())),
            "No merged job worktree is left on this host."
        );
        assert_eq!(
            block(Err("HTTP 500".to_string())),
            "The board could not be read (HTTP 500), so merged job worktrees are not listed."
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}

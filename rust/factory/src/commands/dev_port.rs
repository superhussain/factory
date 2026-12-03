//! Dev-server ports from a project's `dev_ports` range, claimed on the board per job and host.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{json, Value};

use crate::shared::board::{dump_board, load_board, patch_job};
use crate::shared::board_client::{cas, cas_reading, open_row};
use crate::shared::conf::fm_get;
use crate::shared::exit::{fail, Res};
use crate::shared::home::device_name;
use crate::shared::pyval::{py_str, truthy};

/// The project file's `dev_ports` as (low, high), or None when the key is absent.
pub fn port_range(meta: &[(String, String)], file: &Path) -> Res<Option<(u16, u16)>> {
    let Some(value) = fm_get(meta, "dev_ports") else {
        return Ok(None);
    };
    let port = |s: &str| {
        (s.len() <= 5 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u16>().ok())
            .flatten()
    };
    match value.split_once('-').map(|(a, b)| (port(a), port(b))) {
        Some((Some(low), Some(high))) if low <= high => Ok(Some((low, high))),
        _ => Err(fail(
            format!("{}: dev_ports must look like 8220-8249", file.display()),
            2,
        )),
    }
}

#[derive(Debug, PartialEq)]
pub enum Pick {
    Keep(u16),
    Take(u16),
    Full,
}

/// The ports a row's `port` holds: an int, a numeric string, or a `low-high` string range.
fn row_ports(port: &Value) -> Vec<u16> {
    let num = |s: &str| s.trim().parse::<u16>().ok();
    match port {
        Value::Number(n) => n
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .into_iter()
            .collect(),
        Value::String(s) => match s.split_once('-') {
            Some((a, b)) => match (num(a), num(b)) {
                (Some(a), Some(b)) => (a..=b).collect(),
                _ => Vec::new(),
            },
            None => num(s).into_iter().collect(),
        },
        _ => Vec::new(),
    }
}

/// Ports held by open rows other than job_id that this host claims or no host claims.
fn held_ports(jobs: &[Value], device: &str, job_id: &str) -> BTreeSet<u16> {
    jobs.iter()
        .filter(|j| j.get("id").and_then(Value::as_str) != Some(job_id) && open_row(j))
        .filter(|j| {
            let claim = j.get("claim").filter(|c| truthy(Some(*c)));
            claim.is_none_or(|c| c.get("device").and_then(Value::as_str) == Some(device))
        })
        .flat_map(|j| row_ports(j.get("port").unwrap_or(&Value::Null)))
        .collect()
}

/// The job's own port when it is an int in range that no other row holds, else the lowest free one.
fn pick_port(jobs: &[Value], device: &str, job_id: &str, range: (u16, u16)) -> Pick {
    let held = held_ports(jobs, device, job_id);
    let own = jobs
        .iter()
        .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id))
        .and_then(|j| j.get("port"))
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .filter(|p| (range.0..=range.1).contains(p) && !held.contains(p));
    if let Some(port) = own {
        return Pick::Keep(port);
    }
    (range.0..=range.1)
        .find(|p| !held.contains(p))
        .map_or(Pick::Full, Pick::Take)
}

/// Claim a dev port for job_id on this host, writing it to the board unless the job keeps its own.
pub fn claim_port(home: &Path, job_id: &str, range: (u16, u16)) -> Res<u16> {
    let device = device_name(home);
    cas_reading(home, Some(&open_row), |text| {
        let mut data = load_board(text)?;
        let jobs = data["jobs"].as_array().cloned().unwrap_or_default();
        match pick_port(&jobs, &device, job_id, range) {
            Pick::Keep(port) => Ok((None, port)),
            Pick::Take(port) => {
                patch_job(&mut data, job_id, &json!({"port": port}));
                Ok((Some(dump_board(&data)), port))
            }
            Pick::Full => Err(fail(
                format!(
                    "no free dev port in {}-{} on {device}: open jobs on this host hold all {}. Run factory cleanup on a finished job. Nothing was written.",
                    range.0,
                    range.1,
                    u32::from(range.1) - u32::from(range.0) + 1
                ),
                4,
            )),
        }
    })
}

/// Clear job_id's board port, returning the value it held, or None when it held none. A failure
/// names the port when the board read showed one.
pub fn release_port(home: &Path, job_id: &str) -> Res<Option<Value>> {
    let mut seen: Option<Value> = None;
    let result = cas(home, |text| {
        let mut data = load_board(text)?;
        let port = data["jobs"]
            .as_array()
            .and_then(|jobs| {
                jobs.iter()
                    .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id))
            })
            .and_then(|j| j.get("port"))
            .filter(|p| !p.is_null())
            .cloned();
        let Some(port) = port else {
            return Ok((None, None));
        };
        seen = Some(port.clone());
        patch_job(&mut data, job_id, &json!({"port": null}));
        Ok((Some(dump_board(&data)), Some(port)))
    });
    result.map_err(|e| {
        let reason = e.stderr.split_whitespace().collect::<Vec<_>>().join(" ");
        let port = seen.map(|p| format!(" {}", py_str(&p))).unwrap_or_default();
        fail(format!("port{port}: not released ({reason})"), e.code)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::http::tests::{home_for, serve};
    use crate::shared::pyjson::{dumps, loads, COMPACT};

    fn row(id: &str, port: Value, claim: Option<&str>) -> Value {
        let mut j = json!({"id": id, "stage": "build", "port": port});
        if let Some(device) = claim {
            j["claim"] = json!({"device": device, "session": "s"});
        }
        j
    }

    const RANGE: (u16, u16) = (8220, 8249);

    #[test]
    fn dev_port_takes_lowest_free() {
        let jobs = [
            row("2535-a", json!(8220), Some("pc-a")),
            row("2537-b", Value::Null, None),
        ];
        assert_eq!(pick_port(&jobs, "pc-a", "2537-b", RANGE), Pick::Take(8221));
    }

    #[test]
    fn dev_port_keeps_owned() {
        let jobs = [
            row("2535-a", json!(8220), Some("pc-a")),
            row("2537-b", json!(8221), None),
        ];
        assert_eq!(pick_port(&jobs, "pc-a", "2537-b", RANGE), Pick::Keep(8221));
        // An owned port another row holds, or one outside the range, is not kept.
        let jobs = [
            row("2535-a", json!(8221), Some("pc-a")),
            row("2537-b", json!(8221), None),
        ];
        assert_eq!(pick_port(&jobs, "pc-a", "2537-b", RANGE), Pick::Take(8220));
        let jobs = [row("2537-b", json!(9000), None)];
        assert_eq!(pick_port(&jobs, "pc-a", "2537-b", RANGE), Pick::Take(8220));
        let jobs = [row("2537-b", json!("8225"), None)];
        assert_eq!(pick_port(&jobs, "pc-a", "2537-b", RANGE), Pick::Take(8220));
    }

    #[test]
    fn dev_port_ignores_other_host() {
        let mut merged = row("2500-m", json!(8221), None);
        merged["stage"] = json!("merged");
        let jobs = [row("2535-a", json!(8220), Some("mac-b")), merged];
        assert_eq!(pick_port(&jobs, "pc-a", "2537-b", RANGE), Pick::Take(8220));
    }

    #[test]
    fn dev_port_counts_unclaimed_row() {
        let jobs = [
            row("2535-a", json!("8220"), None),
            row("2536-c", json!(8221), Some("pc-a")),
        ];
        assert_eq!(pick_port(&jobs, "pc-a", "2537-b", RANGE), Pick::Take(8222));
    }

    #[test]
    fn dev_port_counts_string_range() {
        let jobs = [
            row("2535-a", json!("8220-8229"), None),
            row("2536-c", json!("pool slot 2"), None),
        ];
        assert_eq!(pick_port(&jobs, "pc-a", "2537-b", RANGE), Pick::Take(8230));
    }

    #[test]
    fn dev_port_full_range() {
        let jobs: Vec<Value> = (8220..=8249)
            .map(|p| row(&format!("{p}-x"), json!(p), Some("pc-a")))
            .collect();
        assert_eq!(pick_port(&jobs, "pc-a", "2537-b", RANGE), Pick::Full);
    }

    #[test]
    fn dev_port_bad_range_exits_2() {
        let file = Path::new("/h/projects/sample.md");
        let meta = |v: &str| vec![("dev_ports".to_string(), v.to_string())];
        assert_eq!(port_range(&[], file).unwrap(), None);
        assert_eq!(port_range(&meta("8220-8249"), file).unwrap(), Some(RANGE));
        for bad in [
            "9000-80",
            "8220",
            "08220-8249",
            "0-10",
            "8220-70000",
            "a-b",
            "",
        ] {
            let e = port_range(&meta(bad), file).unwrap_err();
            assert_eq!(e.code, 2, "{bad}");
            assert_eq!(
                e.stderr,
                "/h/projects/sample.md: dev_ports must look like 8220-8249\n"
            );
        }
    }

    fn board(jobs: Value) -> &'static str {
        Box::leak(
            dumps(
                &json!({"updated": "2026-12-03T00:00:00Z", "jobs": jobs}),
                COMPACT,
            )
            .into_boxed_str(),
        )
    }

    fn device_home(name: &str, origin: &str) -> std::path::PathBuf {
        let home = home_for(name, origin);
        std::fs::write(
            home.join("config.md"),
            format!("---\napi_url: {origin}\ndevice: pc-a\n---\n"),
        )
        .unwrap();
        home
    }

    #[test]
    fn dev_port_release_clears_the_port() {
        let start = board(json!([row("2535-a", json!(8220), Some("pc-a"))]));
        let patchable = vec![("ETag", "\"e1\""), ("Accept-Patch", "application/json")];
        let (origin, seen) = serve(vec![(200, start, patchable), (200, "ok", vec![])]);
        let home = device_home("dev-port-release", &origin);
        assert_eq!(release_port(&home, "2535-a").unwrap(), Some(json!(8220)));
        let seen = seen.lock().unwrap();
        let body = loads(std::str::from_utf8(&seen[1].body).unwrap()).unwrap();
        assert_eq!(seen[1].method, "PATCH");
        assert!(body["rows"][0]["row"].get("port").is_none());
    }
}

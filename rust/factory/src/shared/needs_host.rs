//! The board's needs_host field: a job waits while the host it names is offline.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use crate::shared::exit::{fail, Res};
use crate::shared::http::{self, Response};
use crate::shared::py::rstrip;
use crate::shared::pyjson::{dumps, loads, DEFAULT};
use crate::shared::pyre::{Flags, Pattern};

static NEEDS_HOST: Pattern = Pattern::new(r"^Needs host: (\S.*)$", Flags::M);

static ROLLOUT_ITEM: Pattern = Pattern::new(
    r"Finish the rollout of (\w[\w.-]*) on (\S.*?) \(follow-up-of (\w[\w.-]*)\)",
    Flags::ASCII,
);

/// `shared::http::api`'s signature, so pickup can pass its own wrapper.
pub type Api = fn(&Path, &str, &str, Option<&[u8]>, &[u16], &[(&str, &str)]) -> Res<Response>;

/// The host id the job names, else None.
pub fn needs_host(j: &Value) -> Option<&str> {
    j.get("needs_host")?.as_str().filter(|h| !h.is_empty())
}

/// The host id in a backlog context's first Needs host: line, else None.
pub fn context_host(context: &str) -> Option<String> {
    NEEDS_HOST
        .search(context)
        .map(|m| rstrip(&m[1]).to_string())
}

/// The merged job's id and the host words in a feature that finishes a rollout.
pub fn rollout_item(feature: &str) -> Option<(String, String)> {
    let m = ROLLOUT_ITEM.fullmatch(rstrip(feature))?;
    (m[1] == m[3]).then(|| (m[1].to_string(), m[2].to_string()))
}

/// The host words in the backlog line of a job that finishes a rollout.
pub fn rollout_host(j: &Value) -> Option<String> {
    let item = j["backlog"]["line"].as_str()?.strip_prefix("- [ ] ")?;
    Some(rollout_item(item.split_once(": ")?.1)?.1)
}

/// True for an idea that finishes a rollout and has no needs_host, so no session may start it.
pub fn rollout_without_host(j: &Value) -> bool {
    j["stage"] == "idea" && needs_host(j).is_none() && rollout_host(j).is_some()
}

/// True for an active host whose pickup reports in, so its offline flag means something.
fn watched(h: &Value) -> bool {
    h.get("state").and_then(Value::as_str) == Some("active")
        && h.get("status").is_some_and(|s| {
            s.is_object() && s.get("scheduler").and_then(Value::as_str) != Some("none")
        })
}

/// The watched hosts in the registry. A 404, when ok allows it, reads as no hosts.
fn watched_hosts(home: &Path, api: Api, ok: &[u16]) -> Res<Vec<Value>> {
    let r = api(home, "GET", "/api/hosts", None, ok, &[])?;
    if r.status == 404 {
        return Ok(Vec::new());
    }
    let Ok(Value::Array(hosts)) = loads(&r.text()?) else {
        return Err(fail("malformed host registry", 5));
    };
    Ok(hosts.into_iter().filter(watched).collect())
}

fn id_of(h: &Value) -> Option<String> {
    h.get("id")?.as_str().map(String::from)
}

/// Refuse a needs_host value that is not the id of a watched host.
pub fn check_needs_host(home: &Path, value: Option<&Value>) -> Res<()> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let ids: BTreeSet<String> = watched_hosts(home, http::api, &[200])?
        .iter()
        .filter_map(id_of)
        .collect();
    if value.as_str().is_some_and(|id| ids.contains(id)) {
        return Ok(());
    }
    let known = if ids.is_empty() {
        "none".into()
    } else {
        ids.into_iter().collect::<Vec<_>>().join(", ")
    };
    Err(fail(
        format!(
            "needs_host {} is not a host pickup can watch. Use one of: {known}. Nothing was written.",
            dumps(value, DEFAULT)
        ),
        2,
    ))
}

/// Which named hosts are offline, read from the registry at most once and only when a job names one.
pub struct HostWatch<'a> {
    home: &'a Path,
    device: &'a str,
    api: Api,
    offline: RefCell<Option<BTreeSet<String>>>,
}

impl<'a> HostWatch<'a> {
    pub fn new(home: &'a Path, device: &'a str, api: Api) -> Self {
        HostWatch {
            home,
            device,
            api,
            offline: RefCell::new(None),
        }
    }

    /// True while host is watched and offline. This device is never offline to itself.
    pub fn waits(&self, host: &str) -> Res<bool> {
        if host == self.device {
            return Ok(false);
        }
        let mut offline = self.offline.borrow_mut();
        if offline.is_none() {
            *offline = Some(
                watched_hosts(self.home, self.api, &[200, 404])?
                    .iter()
                    .filter(|h| h.get("offline") == Some(&Value::Bool(true)))
                    .filter_map(id_of)
                    .collect(),
            );
        }
        Ok(offline.as_ref().unwrap().contains(host))
    }

    /// The host the job must wait for, else None.
    pub fn holds(&self, j: &Value) -> Res<Option<String>> {
        match needs_host(j) {
            Some(host) if self.waits(host)? => Ok(Some(host.to_string())),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod needs_host_test {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;

    thread_local! {
        static READS: Cell<usize> = const { Cell::new(0) };
        static REPLY: RefCell<(u16, String)> = const { RefCell::new((404, String::new())) };
    }

    fn fake(
        _: &Path,
        method: &str,
        _: &str,
        _: Option<&[u8]>,
        ok: &[u16],
        _: &[(&str, &str)],
    ) -> Res<Response> {
        assert_eq!(method, "GET");
        assert_eq!(ok, [200, 404]);
        READS.set(READS.get() + 1);
        let (status, body) = REPLY.with(|r| r.borrow().clone());
        Ok(Response {
            status,
            headers: Vec::new(),
            body: body.into_bytes(),
        })
    }

    fn reply(status: u16, body: &str) {
        READS.set(0);
        REPLY.with(|r| *r.borrow_mut() = (status, body.to_string()));
    }

    fn registry() -> String {
        let row = |id: &str, state: &str, status: Value, offline: bool| json!({"id": id, "state": state, "status": status, "offline": offline});
        json!([
            row("host-a", "active", json!({"scheduler": "cron"}), true),
            row("host-b", "active", json!({"scheduler": "launchd"}), true),
            row("host-c", "active", json!({"scheduler": "none"}), true),
            row("host-d", "retired", json!({"scheduler": "cron"}), true),
            row("host-e", "active", json!({"scheduler": "cron"}), false),
            row("host-f", "active", Value::Null, true),
        ])
        .to_string()
    }

    #[test]
    fn only_a_watched_offline_host_waits_and_one_read_serves_all() {
        reply(200, &registry());
        let watch = HostWatch::new(Path::new("/x"), "host-a", fake);
        assert_eq!(watch.holds(&json!({"id": "205-sample"})).unwrap(), None);
        assert!(!watch.waits("host-a").unwrap());
        assert_eq!(READS.get(), 0);
        let b = watch.holds(&json!({"needs_host": "host-b"})).unwrap();
        assert_eq!(b.as_deref(), Some("host-b"));
        for host in ["host-c", "host-d", "host-e", "host-f", "host-x"] {
            assert!(!watch.waits(host).unwrap(), "{host}");
        }
        assert_eq!(READS.get(), 1);
    }

    #[test]
    fn only_an_idea_with_a_rollout_line_and_no_host_is_refused() {
        let line = "- [ ] sample: Finish the rollout of 198-sample-export on Host B (follow-up-of 198-sample-export)";
        let job = |stage: &str, line: &str, host: Value| json!({"stage": stage, "backlog": {"line": line}, "needs_host": host});
        assert!(rollout_without_host(&job("idea", line, Value::Null)));
        assert!(rollout_without_host(&job("idea", line, json!(""))));
        for other in [
            job("idea", line, json!("host-b")),
            job("build", line, Value::Null),
            job("idea", "- [ ] sample: Finish the rollout of the export page (follow-up-of 198-sample-export)", Value::Null),
            json!({"stage": "idea"}),
        ] {
            assert!(!rollout_without_host(&other), "{other}");
        }
    }

    #[test]
    fn a_missing_registry_holds_nothing_and_a_malformed_one_fails() {
        reply(404, "");
        let watch = HostWatch::new(Path::new("/x"), "host-a", fake);
        assert!(!watch.waits("host-b").unwrap());
        reply(200, "<html>");
        let watch = HostWatch::new(Path::new("/x"), "host-a", fake);
        assert_eq!(watch.waits("host-b").unwrap_err().code, 5);
    }

    #[test]
    fn needs_host_reads_only_a_nonempty_string() {
        assert_eq!(needs_host(&json!({"needs_host": "host-b"})), Some("host-b"));
        for v in [json!(""), Value::Null, json!(3)] {
            assert_eq!(needs_host(&json!({ "needs_host": v })), None);
        }
    }

    #[test]
    fn context_host_takes_the_first_whole_line() {
        let context = "Recommend: approve\nNeeds host: host-b \t\nNeeds host: host-c";
        assert_eq!(context_host(context).as_deref(), Some("host-b"));
        assert_eq!(context_host("It Needs host: host-b\nNeeds host: "), None);
    }
}

//! The board read one row at a time, so a caller never holds a parsed tree of all of it.

use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::Arc;

use serde_json::{Deserializer, Map, Value};

use super::board_client::{keeps, open_row, slim_row, view};
use super::pyjson::{dumps, loads, strip_lone_surrogates, COMPACT};

/// The JSON value at `at`, which moves past it.
fn value_at(text: &str, at: &mut usize) -> Option<Value> {
    let mut stream = Deserializer::from_str(&text[*at..]).into_iter::<Value>();
    let value = stream.next()?.ok()?;
    *at += stream.byte_offset();
    Some(value)
}

/// The next byte that is not JSON whitespace. `at` moves past it.
fn byte_at(text: &str, at: &mut usize) -> Option<u8> {
    let bytes = text.as_bytes();
    while matches!(bytes.get(*at)?, b' ' | b'\n' | b'\t' | b'\r') {
        *at += 1;
    }
    *at += 1;
    Some(bytes[*at - 1])
}

/// Hands each job row to `row` and returns the board's other members, with `jobs` as Null in its
/// place. None when the text is not one object whose `jobs`, if any, is one array: `row` may have
/// seen some rows by then, so the caller drops them.
fn walk(text: &str, row: &mut dyn FnMut(Value)) -> Option<Map<String, Value>> {
    let text = &*strip_lone_surrogates(text);
    let (mut top, mut at) = (Map::new(), 0);
    if byte_at(text, &mut at)? != b'{' {
        return None;
    }
    loop {
        let Value::String(key) = value_at(text, &mut at)? else {
            return None;
        };
        if byte_at(text, &mut at)? != b':' {
            return None;
        }
        let value = if key != "jobs" {
            value_at(text, &mut at)?
        } else {
            if top.contains_key("jobs") || byte_at(text, &mut at)? != b'[' {
                return None;
            }
            let first = at;
            if byte_at(text, &mut at)? != b']' {
                at = first;
                loop {
                    row(value_at(text, &mut at)?);
                    match byte_at(text, &mut at)? {
                        b',' => {}
                        b']' => break,
                        _ => return None,
                    }
                }
            }
            Value::Null
        };
        top.insert(key, value);
        match byte_at(text, &mut at)? {
            b',' => {}
            b'}' => break,
            _ => return None,
        }
    }
    byte_at(text, &mut at).is_none().then_some(top)
}

/// `dumps(&view(&loads(text)?, filter), COMPACT)`, with one row parsed at a time.
pub fn view_text(text: &str, filter: &Map<String, Value>) -> Result<String, String> {
    let mut jobs = String::new();
    let top = walk(text, &mut |row| {
        if keeps(row.get("id"), row.get("project"), open_row(&row), filter) {
            if !jobs.is_empty() {
                jobs.push(',');
            }
            jobs += &dumps(&row, COMPACT);
        }
    });
    let Some(top) = top else {
        let board = loads(text).map_err(|e| e.to_string())?;
        return Ok(dumps(&view(&board, filter), COMPACT));
    };
    let updated = dumps(top.get("updated").unwrap_or(&Value::Null), COMPACT);
    Ok(format!("{{\"updated\":{updated},\"jobs\":[{jobs}]}}"))
}

/// The board with each finished row cut to what `slim_row` keeps, one row parsed at a time.
/// None when the text is not one plain board object, so the caller keeps the whole text.
pub fn slim_text(text: &str) -> Option<String> {
    let mut jobs = String::new();
    let top = walk(text, &mut |row| {
        if !jobs.is_empty() {
            jobs.push(',');
        }
        jobs += &dumps(&slim_row(row), COMPACT);
    })?;
    let members: Vec<String> = top
        .iter()
        .map(|(key, value)| {
            let key_text = dumps(&Value::from(key.as_str()), COMPACT);
            if key == "jobs" {
                format!("{key_text}:[{jobs}]")
            } else {
                format!("{key_text}:{}", dumps(value, COMPACT))
            }
        })
        .collect();
    Some(format!("{{{}}}", members.join(",")))
}

/// One job row as compact JSON text, beside the fields a filter reads.
pub struct Row {
    id: Option<Value>,
    project: Option<Value>,
    open: bool,
    text: String,
}

impl Row {
    fn new(row: &Value) -> Arc<Row> {
        let mut text = dumps(row, COMPACT);
        text.shrink_to_fit();
        Arc::new(Row {
            id: row.get("id").cloned(),
            project: row.get("project").cloned(),
            open: open_row(row),
            text,
        })
    }
}

/// A whole board, its rows held as text. A clone shares the rows.
#[derive(Clone)]
pub struct BoardRows {
    /// The board's members, with `jobs` as Null when `rows` holds it.
    top: Map<String, Value>,
    /// None when the board has no `jobs` array.
    pub rows: Option<Vec<Arc<Row>>>,
}

impl BoardRows {
    pub fn parse(text: &str) -> Result<BoardRows, String> {
        let mut rows = Vec::new();
        if let Some(top) = walk(text, &mut |row| rows.push(Row::new(&row))) {
            let rows = top.contains_key("jobs").then_some(rows);
            return Ok(BoardRows { top, rows });
        }
        let Value::Object(mut top) = loads(text).map_err(|e| e.to_string())? else {
            return Err("not an object".to_string());
        };
        let rows = top.get_mut("jobs").and_then(|jobs| {
            let rows = jobs.as_array()?.iter().map(Row::new).collect();
            *jobs = Value::Null;
            Some(rows)
        });
        Ok(BoardRows { top, rows })
    }

    /// Writes the whole board, or the `view` a filter asks for, as `dumps` with COMPACT would.
    pub fn write_to(&self, out: &mut dyn Write, filter: &Map<String, Value>) -> io::Result<()> {
        let write_rows = |out: &mut dyn Write| {
            out.write_all(b"[")?;
            let rows = self.rows.iter().flatten();
            let kept = rows.filter(|r| keeps(r.id.as_ref(), r.project.as_ref(), r.open, filter));
            for (i, row) in kept.enumerate() {
                if i > 0 {
                    out.write_all(b",")?;
                }
                out.write_all(row.text.as_bytes())?;
            }
            out.write_all(b"]")
        };
        if !filter.is_empty() {
            write!(
                out,
                "{{\"updated\":{},\"jobs\":",
                dumps(self.updated(), COMPACT)
            )?;
            write_rows(out)?;
            return out.write_all(b"}");
        }
        out.write_all(b"{")?;
        for (i, (key, value)) in self.top.iter().enumerate() {
            if i > 0 {
                out.write_all(b",")?;
            }
            write!(out, "{}:", dumps(&Value::from(key.as_str()), COMPACT))?;
            if key == "jobs" && self.rows.is_some() {
                write_rows(out)?;
            } else {
                out.write_all(dumps(value, COMPACT).as_bytes())?;
            }
        }
        out.write_all(b"}")
    }

    /// Replaces each row whose id the board has, adds the others at the end, drops the rows whose
    /// ids are in `removed`, and sets `updated` when given.
    pub fn apply(&mut self, rows: Vec<Value>, removed: &[Value], updated: Option<Value>) {
        let held = self.rows.get_or_insert_default();
        let mut at: HashMap<String, usize> = held
            .iter()
            .enumerate()
            .filter_map(|(i, r)| Some((r.id.as_ref()?.as_str()?.to_string(), i)))
            .collect();
        for row in rows {
            let Some(id) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            match at.get(id) {
                Some(&i) => held[i] = Row::new(&row),
                None => {
                    at.insert(id.to_string(), held.len());
                    held.push(Row::new(&row));
                }
            }
        }
        held.retain(|r| !removed.contains(r.id.as_ref().unwrap_or(&Value::Null)));
        if let Some(updated) = updated {
            self.top.insert("updated".into(), updated);
        }
    }

    /// The board's `updated`, Null when it has none.
    pub fn updated(&self) -> &Value {
        self.top.get("updated").unwrap_or(&Value::Null)
    }

    /// The rows that are neither merged nor closed.
    pub fn open_rows(&self) -> Vec<Value> {
        let rows = self.rows.iter().flatten().filter(|r| r.open);
        rows.filter_map(|r| loads(&r.text).ok()).collect()
    }

    pub fn len(&self) -> usize {
        self.rows.as_ref().map_or(0, Vec::len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn filters() -> Vec<Map<String, Value>> {
        [
            json!({}),
            json!({"job": "2-b"}),
            json!({"project": "sample"}),
            json!({"open": true}),
        ]
        .into_iter()
        .map(|f| f.as_object().unwrap().clone())
        .collect()
    }

    fn written(board: &BoardRows, filter: &Map<String, Value>) -> String {
        let mut out = Vec::new();
        board.write_to(&mut out, filter).unwrap();
        String::from_utf8(out).unwrap()
    }

    const ROWS: &str = r#"[{"id":"1-a","project":"sample","stage":"merged"},{"id":"2-b","project":"other","stage":"build"},{"project":"sample"},7]"#;

    #[test]
    fn views_and_boards_match_the_parsed_board() {
        for text in [
            format!(r#"{{"updated":"u","jobs":{ROWS}}}"#),
            format!(" {{ \"updated\" : \"u\" ,\n\t\"jobs\" : {ROWS} }} \r\n"),
            format!(r#"{{"jobs":{ROWS},"updated":"u","autonomy":{{"jobs":[1,2]}}}}"#),
            format!(r#"{{"jobs":[],"jobs":{ROWS},"updated":1,"updated":2}}"#),
            r#"{"updated":"u"}"#.into(),
            r#"{"updated":"u","jobs":[]}"#.into(),
            r#"{"updated":"u","jobs":null}"#.into(),
            r#"{"jobs":{"id":"2-b"},"x":1}"#.into(),
            "{}".into(),
            r#"{"jobs":[{"id":"2-b","note":"a \"],}\" \\"}],"k\"ey":"é😀"}"#.into(),
            r#"{"jo\ud800bs":[{"id":"2-b\udc00","note":"x\ud800y\ud83d\ude00"}]}"#.into(),
            r#"{"jobs":[{"id":"2-b","n":123456789012345678901234567890,"f":1e400,"g":-0,"h":1.50}]}"#.into(),
        ] {
            let whole = loads(&text).unwrap();
            let board = BoardRows::parse(&text).unwrap();
            assert_eq!(written(&board, &Map::new()), dumps(&whole, COMPACT), "{text}");
            assert_eq!(board.len(), whole["jobs"].as_array().map_or(0, Vec::len));
            assert_eq!(board.rows.is_some(), whole["jobs"].is_array(), "{text}");
            for filter in filters() {
                let want = dumps(&view(&whole, &filter), COMPACT);
                assert_eq!(view_text(&text, &filter).unwrap(), want, "{filter:?} {text}");
                if !filter.is_empty() {
                    assert_eq!(written(&board, &filter), want, "{filter:?} {text}");
                }
            }
        }
    }

    #[test]
    fn a_bad_board_fails_as_loads_does() {
        for text in [
            "",
            "not json",
            r#"{"jobs":[]} x"#,
            r#"{"jobs":[{"id":"1-a"},]}"#,
            r#"{"jobs":[{"id":"1-a"}"#,
            r#"{"jobs":[],}"#,
            r#"{"jobs" []}"#,
            r#"{jobs:[]}"#,
            r#"{"jobs":[{"id":"1-a"} {"id":"2-b"}]}"#,
            "{\"jobs\":[]\u{c}}",
            "{\"jobs\":[]}\u{a0}",
        ] {
            let want = loads(text).unwrap_err().to_string();
            assert_eq!(view_text(text, &Map::new()), Err(want.clone()), "{text}");
            assert_eq!(BoardRows::parse(text).err(), Some(want), "{text}");
        }
        assert_eq!(
            view_text("[]", &Map::new()).unwrap(),
            r#"{"updated":null,"jobs":[]}"#
        );
        assert!(BoardRows::parse("[]").is_err());
    }

    #[test]
    fn apply_replaces_appends_and_removes() {
        let mut board = BoardRows::parse(&format!(r#"{{"updated":"u","jobs":{ROWS}}}"#)).unwrap();
        let rows = vec![
            json!({"id": "3-c", "stage": "closed"}),
            json!({"id": "2-b", "stage": "review"}),
            json!({"id": "3-c", "stage": "spec"}),
            json!({"stage": "idea"}),
        ];
        board.apply(rows, &[json!("1-a"), Value::Null], Some(json!("v")));
        assert_eq!(
            written(&board, &Map::new()),
            r#"{"updated":"v","jobs":[{"id":"2-b","stage":"review"},{"id":"3-c","stage":"spec"}]}"#
        );
        assert_eq!(board.open_rows().len(), 2);
        board.apply(vec![json!({"id": "2-b", "stage": "merged"})], &[], None);
        assert_eq!(board.open_rows(), [json!({"id": "3-c", "stage": "spec"})]);
        assert_eq!(board.updated(), "v");
    }
}

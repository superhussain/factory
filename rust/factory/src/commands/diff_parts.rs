//! A review round's diff as private files that each fit one tool result.

use std::fs;
use std::path::{Path, PathBuf};

use crate::commands::pipeline::{base_read, base_read_bytes};
use crate::shared::fs::{is_link, mkdir_private, write_atomic};
use crate::shared::py::strip;

/// The most bytes one part holds, its note line included.
pub const DIFF_PART_MAX: usize = 24_000;
/// The most bytes a note line holds, its newline included.
const NOTE_MAX: usize = 500;

struct RoundDiff {
    /// The full merge base and HEAD, as commits.txt holds them.
    commits: String,
    head: String,
    parts: Vec<String>,
}

/// The worktree's diff from where it left origin/<base> to HEAD, or None on any git failure. Also None
/// when the diff is not UTF-8 or holds a lone carriage return, which can make an added line look like
/// unchanged code.
fn round_diff(wt: &Path, base: &str) -> Option<RoundDiff> {
    let read = |args: &[&str]| {
        base_read(wt, args)
            .filter(|o| o.code == 0)
            .map(|o| o.stdout)
    };
    let mb = read(&["merge-base", &format!("refs/remotes/origin/{base}"), "HEAD"])?;
    let mb = strip(&mb);
    let head = read(&["rev-parse", "HEAD"])?;
    let full_head = strip(&head);
    let head = full_head.get(..12)?;
    let diff = base_read_bytes(
        wt,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            mb,
            "HEAD",
        ],
    )?;
    let diff = String::from_utf8(diff).ok()?;
    if diff.replace("\r\n", "").contains('\r') {
        return None;
    }
    Some(RoundDiff {
        commits: format!("{mb} {full_head}\n"),
        head: head.to_string(),
        parts: split_diff(&diff),
    })
}

/// The diff cut before each file header and each hunk header.
fn blocks(diff: &str) -> Vec<&str> {
    let mut starts = vec![0];
    let mut at = 0;
    for line in diff.split_inclusive('\n') {
        if at > 0 && (line.starts_with("diff --git ") || line.starts_with("@@ ")) {
            starts.push(at);
        }
        at += line.len();
    }
    starts.push(at);
    starts.windows(2).map(|w| &diff[w[0]..w[1]]).collect()
}

/// The line that opens a part starting inside a file, and inside a hunk when one is given. A part
/// starting inside a line names that line's first character, since the rest has no marker of its own.
fn note(cut: Option<char>, file: &str, hunk: Option<&str>) -> String {
    let mut text = match cut {
        Some(c) => format!("# continues a cut \"{c}\" line of {file}"),
        None => format!("# continues {file}"),
    };
    if let Some(hunk) = hunk {
        text += &format!(" in {hunk}");
    }
    text.truncate(text.floor_char_boundary(NOTE_MAX - 1));
    text + "\n"
}

/// The diff in parts of at most DIFF_PART_MAX bytes. A part breaks before a file or a hunk when it
/// can, then between lines, then between characters. Without the note lines, the parts join to diff.
pub fn split_diff(diff: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut file = "";
    for block in blocks(diff).into_iter().filter(|b| !b.is_empty()) {
        let first = block.lines().next().unwrap_or_default();
        let hunk = first.starts_with("@@ ").then_some(first);
        if hunk.is_none() {
            file = first;
        }
        if !part.is_empty() && part.len() + block.len() > DIFF_PART_MAX {
            parts.push(std::mem::take(&mut part));
        }
        if part.is_empty() && hunk.is_some() {
            part = note(None, file, None);
        }
        if part.len() + block.len() <= DIFF_PART_MAX {
            part += block;
            continue;
        }
        let inside = note(None, file, hunk);
        let mut opened = part.len();
        for mut line in block.split_inclusive('\n') {
            if part.len() > opened && part.len() + line.len() > DIFF_PART_MAX {
                parts.push(std::mem::replace(&mut part, inside.clone()));
                opened = inside.len();
            }
            let marker = line.chars().next();
            while part.len() + line.len() > DIFF_PART_MAX {
                let (cut, rest) =
                    line.split_at(line.floor_char_boundary(DIFF_PART_MAX - part.len()));
                part += cut;
                parts.push(std::mem::replace(&mut part, note(marker, file, hunk)));
                opened = part.len();
                line = rest;
            }
            part += line;
        }
    }
    if !part.is_empty() {
        parts.push(part);
    }
    parts
}

fn part_name(n: usize, count: usize) -> String {
    format!("part-{n:02}-of-{count:02}.diff")
}

/// Write the round's diff parts under the job's prompts folder, and the commits they come from last.
/// A diff that cannot be read, or an empty one, writes nothing.
pub fn write_diff_parts(
    home: &Path,
    slug: &str,
    job_id: &str,
    wt: &Path,
    base: &str,
    round: usize,
) -> Result<(), String> {
    let Some(diff) = round_diff(wt, base).filter(|d| !d.parts.is_empty()) else {
        return Ok(());
    };
    let mut folder = home.to_path_buf();
    for name in ["prompts", slug, job_id, &format!("round-{round}-parts")] {
        folder.push(name);
        let failed = |e| format!("{}: {e}", folder.display());
        if is_link(&folder).map_err(failed)? {
            return Err(format!("{} is a symlink or junction", folder.display()));
        }
        mkdir_private(&folder).map_err(failed)?;
    }
    let count = diff.parts.len();
    let names: Vec<String> = (1..=count).map(|n| part_name(n, count)).collect();
    let failed = |path: &Path, e| format!("{}: {e}", path.display());
    for entry in fs::read_dir(&folder).map_err(|e| failed(&folder, e))? {
        let entry = entry.map_err(|e| failed(&folder, e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("part-") && name.ends_with(".diff") && !names.contains(&name) {
            fs::remove_file(entry.path()).map_err(|e| failed(&entry.path(), e))?;
        }
    }
    let commits = ("commits.txt".to_string(), diff.commits);
    for (name, text) in names.into_iter().zip(diff.parts).chain([commits]) {
        let path = folder.join(name);
        write_atomic(&path, text.as_bytes()).map_err(|e| failed(&path, e))?;
    }
    Ok(())
}

/// The round-<n>-parts folders, highest round first.
fn round_folders(prompts: &Path) -> Vec<PathBuf> {
    let mut rounds: Vec<(usize, PathBuf)> = fs::read_dir(prompts)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let n = name
                .to_str()?
                .strip_prefix("round-")?
                .strip_suffix("-parts")?;
            Some((n.parse().ok()?, e.path()))
        })
        .collect();
    rounds.sort();
    rounds.into_iter().rev().map(|(_, path)| path).collect()
}

/// The prompt lines that list the spec, the build notes and the round's diff parts with their
/// sizes. The parts are listed only when every file matches the worktree's diff now.
pub fn reading_lines(home: &Path, slug: &str, job_id: &str, wt: &Path, base: &str) -> Vec<String> {
    let folder = home.join("jobs").join(slug).join(job_id);
    let mut lines = Vec::new();
    for (label, name) in [("Spec", "spec.md"), ("Build notes", "build.md")] {
        let path = folder.join(name);
        if let Ok(meta) = fs::metadata(&path) {
            if meta.is_file() {
                lines.push(format!(
                    "{label}: {} ({} bytes)",
                    path.display(),
                    meta.len()
                ));
            }
        }
    }
    let prompts = home.join("prompts").join(slug).join(job_id);
    let folders = round_folders(&prompts);
    let parts = (!folders.is_empty())
        .then(|| part_lines(&folders, wt, base))
        .flatten()
        .unwrap_or_default();
    let listed = !parts.is_empty();
    lines.extend(parts);
    if !lines.is_empty() {
        lines.push(format!(
            "Read each file above with its own command, and a file over {DIFF_PART_MAX} bytes in slices. A longer tool result can come back as a 2 KB preview."
        ));
    }
    if listed {
        lines.push(
            "The diff parts replace the full git diff your role file names. Filtered git commands still work."
                .into(),
        );
    }
    lines
}

/// The heading and one line per diff part, or None unless every part on disk is current.
fn part_lines(folders: &[PathBuf], wt: &Path, base: &str) -> Option<Vec<String>> {
    let diff = round_diff(wt, base).filter(|d| !d.parts.is_empty())?;
    let folder = folders.iter().find(|folder| {
        fs::read(folder.join("commits.txt")).is_ok_and(|text| text == diff.commits.as_bytes())
    })?;
    let count = diff.parts.len();
    let files = if count == 1 {
        "1 file:".to_string()
    } else {
        format!("{count} files in order:")
    };
    let mut lines = vec![format!(
        "Diff parts: the whole diff from origin/{base} to {}, {files}",
        diff.head
    )];
    for (i, part) in diff.parts.iter().enumerate() {
        let path = folder.join(part_name(i + 1, count));
        if fs::read(&path).ok()? != part.as_bytes() {
            return None;
        }
        lines.push(format!("- {} ({} bytes)", path.display(), part.len()));
    }
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, body: &str) -> String {
        format!("diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n{body}")
    }

    /// The parts without their note lines.
    fn joined(parts: &[String]) -> String {
        parts
            .iter()
            .map(|p| match p.strip_prefix("# continues ") {
                Some(rest) => rest.split_once('\n').unwrap().1,
                None => p,
            })
            .collect()
    }

    fn long_hunk() -> String {
        let lines: String = (0..4000)
            .map(|n| format!("+let sample_{n} = {n};\n"))
            .collect();
        file("src/export.rs", &format!("@@ -1 +1,4000 @@\n{lines}"))
    }

    #[test]
    fn diff_parts_join_to_the_diff() {
        let small: String = (0..400)
            .map(|n| {
                file(
                    &format!("docs/{n}.md"),
                    "@@ -1 +1 @@\n-old\n+new\n@@ -9 +9 @@\n-old\n+new\n",
                )
            })
            .collect();
        let wide = file(
            "data/wide.txt",
            &format!("@@ -0,0 +1,2 @@\n+{}\n+tail\n", "é€😀".repeat(9000)),
        );
        let no_newline = file(
            "a.txt",
            "@@ -1 +1 @@\n-a\n+b\n\\ No newline at end of file\n",
        );
        let mixed = format!("{no_newline}{}{wide}{small}", long_hunk());
        for diff in [&small, &long_hunk(), &wide, &mixed] {
            let parts = split_diff(diff);
            assert!(parts.len() > 1);
            assert!(parts.iter().all(|p| p.len() <= DIFF_PART_MAX));
            assert!(joined(&parts) == *diff, "the parts do not join to the diff");
        }
        assert_eq!(split_diff(&no_newline), [no_newline.as_str()]);
        assert!(split_diff("").is_empty());
    }

    #[test]
    fn diff_parts_name_what_they_continue() {
        let header = "diff --git a/src/export.rs b/src/export.rs";
        let parts = split_diff(&long_hunk());
        assert!(parts[0].starts_with(header));
        assert!(parts[1].starts_with(&format!("# continues {header}\n@@ -1 +1,4000 @@\n")));
        for part in &parts[2..] {
            assert!(part.starts_with(&format!("# continues {header} in @@ -1 +1,4000 @@\n+let ")));
        }

        let half = "+x\n".repeat(5000);
        let two = file(
            "src/export.rs",
            &format!("@@ -1 +1,5000 @@\n{half}@@ -9 +5009,5000 @@\n{half}"),
        );
        let parts = split_diff(&(two + &file("b.txt", &format!("@@ -1 +1,5000 @@\n{half}"))));
        assert_eq!(parts.len(), 3);
        assert!(parts[1].starts_with(&format!("# continues {header}\n@@ -9 +5009,5000 @@\n")));
        assert!(parts[2].starts_with("# continues diff --git a/b.txt b/b.txt\n@@ -1 +1,5000 @@\n"));

        let long = file(
            &"é".repeat(400),
            &format!("@@ -1 +1,10000 @@\n{half}{half}"),
        );
        let parts = split_diff(&long);
        let first = parts[1].split_inclusive('\n').next().unwrap();
        assert!(first.len() <= 500);
        assert!(first.starts_with("# continues diff --git a/é"));
    }

    #[test]
    fn diff_parts_mark_a_cut_line() {
        let hunk = "@@ -1,2 +1,3 @@";
        for name in ["a.js".to_string(), "n".repeat(600)] {
            let whole = format!("# continues diff --git a/{name} b/{name} in {hunk}\n");
            let room = DIFF_PART_MAX - whole.len().min(500);
            for marker in ["+", "-", " "] {
                for tail in [
                    " planted();",
                    "-removed();",
                    "@@ -9 +9 @@",
                    "diff --git a/b b/b",
                ] {
                    let start = format!("{marker}/*{}*/", "x".repeat(room - 5));
                    let more = "y".repeat(DIFF_PART_MAX);
                    let diff = file(&name, &format!("{hunk}\n one\n{start}{tail}{more}\n two\n"));
                    let parts = split_diff(&diff);
                    assert!(joined(&parts) == diff);
                    assert!(parts.iter().all(|p| p.len() <= DIFF_PART_MAX));
                    assert_eq!(parts.len(), 5);
                    let cut = format!("# continues a cut \"{marker}\" line of diff --git a/");
                    for (part, rest) in [(&parts[3], tail), (&parts[4], "yyy")] {
                        let (note, body) = part.split_once('\n').unwrap();
                        assert!(note.len() < 500 && note.starts_with(&cut), "{note}");
                        assert!(body.starts_with(rest));
                    }
                    assert!(!parts[2].contains(" cut "));
                }
            }
        }
    }

    /// A part opens with a cut note exactly when the part before it stopped inside a line.
    #[test]
    fn diff_parts_note_every_cut() {
        for width in (DIFF_PART_MAX - 600..DIFF_PART_MAX + 100).chain([60_000]) {
            let long = "é".repeat(width / 2);
            let diff = file(
                "a.js",
                &format!("@@ -1,2 +1,2 @@\n-{long}\n+{long}x\n end\n@@ -9 +9 @@\n-a\n+b\n"),
            );
            let parts = split_diff(&diff);
            assert!(joined(&parts) == diff);
            for pair in parts.windows(2) {
                let cut = pair[1].starts_with("# continues a cut \"");
                assert_eq!(cut, !pair[0].ends_with('\n'), "width {width}");
            }
        }
    }
}

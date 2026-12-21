//! The empty `## Run N` section `prompt build` writes into build.md for the builder to fill.

use std::path::Path;

use crate::shared::exit::{fail, Res};
use crate::shared::fs::{io_fail, is_link, read_text, write_atomic};

/// The first line of a run section no builder has filled yet.
pub const SCAFFOLD_ROUTING: &str = "Routing: (builder: replace this line with your routing record)";

const SCAFFOLD_HEADINGS: &str = "### Tasks and commits

### Verification

### Assertion ledger

| # | Criterion | Expected | Check | Result | Evidence |
| --- | --- | --- | --- | --- | --- |

### Absorbed

### Left open

### Tests changed
";

/// The last `## Run N` heading's number and whether its section's first line is the placeholder.
fn last_run(text: &str) -> Option<(u32, bool)> {
    let lines: Vec<&str> = text.lines().collect();
    let (at, n) = lines.iter().enumerate().rev().find_map(|(i, line)| {
        let n = line.strip_prefix("## Run ")?.trim_end();
        (n.bytes().all(|b| b.is_ascii_digit())).then(|| n.parse::<u32>().ok().map(|n| (i, n)))?
    })?;
    let first = lines[at + 1..]
        .iter()
        .take_while(|l| !l.starts_with("## "))
        .map(|l| l.trim())
        .find(|l| !l.is_empty());
    Some((n, first == Some(SCAFFOLD_ROUTING)))
}

/// Write the next empty run section into dir's build.md, or reuse a last one still unfilled.
/// Returns the run number, or `None` when build.md does not exist yet (run 1 is the builder's to write).
pub fn scaffold(dir: &Path) -> Res<Option<u32>> {
    let path = dir.join("build.md");
    if is_link(&path).map_err(|e| io_fail(e, &path))? {
        return Err(fail(
            format!(
                "{} is a symlink or junction; nothing was written",
                path.display()
            ),
            6,
        ));
    }
    if !path.exists() {
        return Ok(None);
    }
    let text = read_text(&path).map_err(|e| io_fail(e, &path))?;
    let n = match last_run(&text) {
        Some((n, true)) => return Ok(Some(n)),
        Some((n, false)) => n + 1,
        None => 1,
    };
    let change = if n >= 2 {
        "Change size: (builder: fill in)\n"
    } else {
        ""
    };
    let section = format!("## Run {n}\n\n{SCAFFOLD_ROUTING}\n{change}\n{SCAFFOLD_HEADINGS}");
    let joined = match text.as_str() {
        "" => section,
        t if t.ends_with('\n') => format!("{t}\n{section}"),
        t => format!("{t}\n\n{section}"),
    };
    write_atomic(&path, joined.as_bytes()).map_err(|e| io_fail(e, &path))?;
    Ok(Some(n))
}

/// The prompt's `Run section:` line: a new file to Write on run 1, a scaffold to Read and fill later.
pub fn run_section_line(path: &Path, run: Option<u32>) -> String {
    match run {
        None => {
            let headings: Vec<&str> = SCAFFOLD_HEADINGS
                .lines()
                .filter(|l| l.starts_with("### "))
                .collect();
            format!(
                "Run section: ## Run 1 in {}, not created yet; Write the file with ## Run 1, your routing line, then {}",
                path.display(),
                headings.join(", ")
            )
        }
        Some(n) => format!(
            "Run section: ## Run {n} in {}, scaffolded; Read build.md, then fill in each heading",
            path.display()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;
    use std::fs;

    #[test]
    fn build_scaffold_leaves_missing_build_md() {
        let dir = temp_dir("scaffold-new");
        assert_eq!(scaffold(&dir).unwrap(), None);
        assert!(!dir.join("build.md").exists());
    }

    #[test]
    fn build_scaffold_appends_after_filled_run() {
        let dir = temp_dir("scaffold-append");
        let filled =
            "## Run 1\n\nRouting: Claude Code, Opus 5.5, tier high.\n\n### Tasks and commits\n";
        fs::write(dir.join("build.md"), filled).unwrap();
        assert_eq!(scaffold(&dir).unwrap(), Some(2));
        let text = fs::read_to_string(dir.join("build.md")).unwrap();
        assert_eq!(
            text,
            format!("{filled}\n## Run 2\n\n{SCAFFOLD_ROUTING}\nChange size: (builder: fill in)\n\n{SCAFFOLD_HEADINGS}")
        );
    }

    #[test]
    fn build_scaffold_reuses_placeholder_run() {
        let dir = temp_dir("scaffold-reuse");
        fs::write(dir.join("build.md"), "## Run 1\n\nRouting: Claude Code.\n").unwrap();
        assert_eq!(scaffold(&dir).unwrap(), Some(2));
        let first = fs::read_to_string(dir.join("build.md")).unwrap();
        assert_eq!(scaffold(&dir).unwrap(), Some(2));
        assert_eq!(fs::read_to_string(dir.join("build.md")).unwrap(), first);
    }

    #[test]
    fn run_section_line_names_the_case() {
        let path = Path::new("/j/build.md");
        assert_eq!(
            run_section_line(path, None),
            "Run section: ## Run 1 in /j/build.md, not created yet; Write the file with ## Run 1, your routing line, then ### Tasks and commits, ### Verification, ### Assertion ledger, ### Absorbed, ### Left open, ### Tests changed"
        );
        assert_eq!(
            run_section_line(path, Some(2)),
            "Run section: ## Run 2 in /j/build.md, scaffolded; Read build.md, then fill in each heading"
        );
    }

    #[cfg(unix)]
    #[test]
    fn build_scaffold_refuses_a_linked_build_md() {
        let dir = temp_dir("scaffold-link");
        fs::write(dir.join("real.md"), "x").unwrap();
        std::os::unix::fs::symlink(dir.join("real.md"), dir.join("build.md")).unwrap();
        assert_eq!(scaffold(&dir).unwrap_err().code, 6);
        assert_eq!(fs::read_to_string(dir.join("real.md")).unwrap(), "x");
    }
}

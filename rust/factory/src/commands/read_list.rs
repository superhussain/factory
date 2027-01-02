//! The read commands the spec and build prompts list, each printing at most one tool result.

use std::fs;
use std::path::{Path, PathBuf};

use crate::commands::diff_parts::DIFF_PART_MAX;
use crate::commands::pickup::shlex_quote;

/// The largest file listed in parts.
const LISTED_MAX: usize = 8 * DIFF_PART_MAX;

/// The byte length of each part. A part ends after the last line break that fits, or between
/// characters when one line is longer than a part.
fn part_sizes(bytes: &[u8]) -> Vec<usize> {
    let mut sizes = Vec::new();
    let mut rest = bytes;
    while rest.len() > DIFF_PART_MAX {
        let at = match rest[..DIFF_PART_MAX].iter().rposition(|b| *b == b'\n') {
            Some(n) => n + 1,
            None => (DIFF_PART_MAX - 3..=DIFF_PART_MAX)
                .rev()
                .find(|&i| rest[i] & 0xC0 != 0x80)
                .unwrap_or(DIFF_PART_MAX),
        };
        sizes.push(at);
        rest = &rest[at..];
    }
    sizes.push(rest.len());
    sizes
}

/// The files that share one command.
#[derive(Default)]
struct Group {
    bytes: usize,
    names: Vec<String>,
    paths: Vec<String>,
}

impl Group {
    fn line(self) -> Option<String> {
        (!self.names.is_empty())
            .then(|| format!("- {}: cat {}", self.names.join(", "), self.paths.join(" ")))
    }
}

/// A regular file's name and bytes, or None when it is missing, empty or unreadable.
fn read_file(path: &Path) -> Option<(String, Vec<u8>)> {
    if !path.is_file() {
        return None;
    }
    let bytes = fs::read(path).ok().filter(|b| !b.is_empty())?;
    Some((path.file_name()?.to_string_lossy().into_owned(), bytes))
}

/// The read commands for the paths in order. Small files share a command while they fit together.
fn commands(paths: &[PathBuf]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut group = Group::default();
    for path in paths {
        let Some((name, bytes)) = read_file(path) else {
            continue;
        };
        let n = bytes.len();
        let quoted = shlex_quote(&path.to_string_lossy());
        if group.bytes + n > DIFF_PART_MAX {
            lines.extend(std::mem::take(&mut group).line());
        }
        if n <= DIFF_PART_MAX {
            group.bytes += n;
            group.names.push(format!("{name} ({n} bytes)"));
            group.paths.push(quoted);
        } else if n > LISTED_MAX {
            lines.push(format!(
                "- {name} ({n} bytes) is too long to list. Read only the ranges you need: {quoted}"
            ));
        } else {
            let sizes = part_sizes(&bytes);
            let mut start = 1;
            for (i, len) in sizes.iter().enumerate() {
                lines.push(format!(
                    "- {name} part {} of {} ({len} of {n} bytes): tail -c +{start} {quoted} | head -c {len}",
                    i + 1,
                    sizes.len()
                ));
                start += len;
            }
        }
    }
    lines.extend(group.line());
    lines
}

/// The whole block: files to read now, files only a walkthrough needs, and files to Read before a Write.
fn read_list(shell: Vec<String>, walkthrough: &[PathBuf], rewritten: &[PathBuf]) -> Vec<String> {
    let mut lines = vec![format!(
        "Reading list: run each command below on its own. Each prints at most {DIFF_PART_MAX} bytes. A longer tool result can come back as a 2 KB preview, so keep your own source reads under {DIFF_PART_MAX} bytes too."
    )];
    lines.extend(shell);
    let pages = commands(walkthrough);
    if !pages.is_empty() {
        lines.push("Only when you write a walkthrough:".into());
        lines.extend(pages);
    }
    let rewrites: Vec<String> = rewritten
        .iter()
        .filter_map(|path| {
            let (name, bytes) = read_file(path)?;
            Some(format!(
                "- {name} ({} bytes): {}",
                bytes.len(),
                path.display()
            ))
        })
        .collect();
    if !rewrites.is_empty() {
        lines.push("Use the Read tool on these before you write them:".into());
        lines.extend(rewrites);
    }
    lines
}

fn files_in(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder)
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// The most names one folder's line lists.
const NAMES_MAX: usize = 100;

/// The names already in each labelled folder, so an agent Reads a file or picks a free name before
/// it writes. Names that could carry prompt text are only counted.
pub fn existing_names(folders: &[(&str, &Path)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (label, folder) in folders {
        let (mut total, mut plain) = (0, Vec::new());
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || (name.starts_with("watch-") && name.ends_with(".lock")) {
                continue;
            }
            total += 1;
            if name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            {
                plain.push((name, entry.file_type().is_ok_and(|t| t.is_dir())));
            }
        }
        plain.sort();
        plain.truncate(NAMES_MAX);
        let hidden = total - plain.len();
        let mut items: Vec<String> = plain
            .into_iter()
            .map(|(name, is_dir)| if is_dir { name + "/" } else { name })
            .collect();
        if hidden > 0 {
            items.push(format!("{hidden} not shown (run ls to see them)"));
        }
        if !items.is_empty() {
            lines.push(format!("- {label}: {}", items.join(", ")));
        }
    }
    if !lines.is_empty() {
        lines.insert(0, "Existing files: before you Write to one of these names, use the Read tool on it. Reading it with cat does not count. For a scratch file, you can pick a new name instead.".into());
    }
    lines
}

/// The N of a rework-N.md path.
fn rework_number(path: &Path) -> Option<u32> {
    let name = path.file_name()?.to_str()?;
    name.strip_prefix("rework-")?
        .strip_suffix(".md")?
        .parse()
        .ok()
}

/// The spec writer's list. `project` is the project file and its documents. Attachments never share
/// a command with them, because `cat` prints no file boundary.
pub fn spec_reading_list(
    folder: &Path,
    project: &[PathBuf],
    references: &Path,
    ideas: &[PathBuf],
) -> Vec<String> {
    let mut shell = project.to_vec();
    shell.push(folder.join("idea-images.md"));
    read_list(
        [commands(&shell), commands(ideas)].concat(),
        &["visuals.md", "walkthrough.html"].map(|n| references.join(n)),
        &["spec.md", "spec-evidence.md", "walkthrough.html"].map(|n| folder.join(n)),
    )
}

/// The builder's list, with the round's reviews, or the newest rework file when no round is given.
pub fn build_reading_list(
    folder: &Path,
    project: &[PathBuf],
    references: &Path,
    round: Option<&Path>,
) -> Vec<String> {
    let mut shell = project.to_vec();
    shell.extend(["spec.md", "spec-evidence.md"].map(|n| folder.join(n)));
    match round {
        Some(round) => {
            let mut reviews = files_in(round);
            reviews.retain(|p| p.extension().is_some_and(|e| e == "md"));
            reviews.sort();
            shell.extend(reviews);
        }
        None => shell.extend(
            files_in(folder)
                .into_iter()
                .filter_map(|p| Some((rework_number(&p)?, p)))
                .max()
                .map(|(_, p)| p),
        ),
    }
    let page = folder.join("walkthrough.html");
    let walkthrough = if page.is_file() {
        vec![references.join("visuals.md"), page]
    } else {
        Vec::new()
    };
    read_list(
        commands(&shell),
        &walkthrough,
        &["build.md", "build-evidence.md", "build.walkthrough.html"].map(|n| folder.join(n)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;

    fn write(dir: &Path, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    /// The file names a list's lines open with, headings kept whole.
    fn names(lines: &[String]) -> Vec<&str> {
        lines
            .iter()
            .map(|l| {
                l.strip_prefix("- ")
                    .map_or(l.as_str(), |l| l.split(" (").next().unwrap())
            })
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn read_list_commands_print_every_byte() {
        let dir = temp_dir("read-list-bytes").join("a folder");
        let lines: String = (0..3000).map(|n| format!("- Row {n}: sample\n")).collect();
        let wide = "é€😀x".repeat(6000);
        assert_eq!(wide.len(), 60_000);
        let files = [
            write(&dir, "small.md", "one\n"),
            write(&dir, "lines.md", &lines),
            write(&dir, "wide.md", &wide),
            write(&dir, "invalid.csv", [0xBF; 50_000]),
        ];
        let mut printed = Vec::new();
        for line in commands(&files) {
            let command = line.split_once("): ").unwrap().1;
            let out = std::process::Command::new("sh")
                .args(["-c", command])
                .output()
                .unwrap();
            assert!(out.status.success(), "{line}");
            assert!(!out.stdout.is_empty() && out.stdout.len() <= DIFF_PART_MAX);
            if line.contains("lines.md") {
                assert!(out.stdout.ends_with(b"\n"), "{line}");
            }
            if line.contains("wide.md") {
                assert!(String::from_utf8(out.stdout.clone()).is_ok(), "{line}");
            }
            printed.extend(out.stdout);
        }
        let whole: Vec<u8> = files.iter().flat_map(|f| fs::read(f).unwrap()).collect();
        assert!(printed == whole, "the commands do not print the files");
    }

    #[test]
    fn read_list_groups_small_files() {
        let dir = temp_dir("read-list-groups");
        let a = write(&dir, "a.md", "a".repeat(10_000));
        let b = write(&dir, "b.md", "b".repeat(14_000));
        let c = write(&dir, "c.md", "c");
        let full = write(&dir, "full.md", "f".repeat(DIFF_PART_MAX));
        let quoted = |p: &PathBuf| shlex_quote(&p.to_string_lossy());
        assert_eq!(
            commands(&[a.clone(), b.clone(), c.clone(), full.clone()]),
            [
                format!(
                    "- a.md (10000 bytes), b.md (14000 bytes): cat {} {}",
                    quoted(&a),
                    quoted(&b)
                ),
                format!("- c.md (1 bytes): cat {}", quoted(&c)),
                format!("- full.md (24000 bytes): cat {}", quoted(&full)),
            ]
        );
    }

    #[test]
    fn read_list_skips_and_caps() {
        let dir = temp_dir("read-list-caps");
        let empty = write(&dir, "empty.md", "");
        let listed = write(&dir, "listed.txt", "x".repeat(192_000));
        let long = write(&dir, "long.txt", "x".repeat(192_001));
        let lines = commands(&[dir.join("missing.md"), dir.clone(), empty, long.clone()]);
        assert_eq!(
            lines,
            [format!(
                "- long.txt (192001 bytes) is too long to list. Read only the ranges you need: {}",
                shlex_quote(&long.to_string_lossy())
            )]
        );
        let lines = commands(&[listed]);
        assert_eq!(lines.len(), 8);
        assert!(lines[7]
            .starts_with("- listed.txt part 8 of 8 (24000 of 192000 bytes): tail -c +168001 "));
    }

    #[test]
    fn read_list_for_spec() {
        let dir = temp_dir("read-list-spec");
        let project = [
            write(&dir, "sample.md", "x"),
            write(&dir, "sample.documents.md", "x"),
        ];
        let references = dir.join("references");
        write(&references, "visuals.md", "x");
        write(&references, "walkthrough.html", "x");
        let folder = dir.join("job");
        write(&folder, "idea-images.md", "x");
        let idea = write(&folder, "idea-file-rows.csv", "x");
        let lines = spec_reading_list(&folder, &project, &references, std::slice::from_ref(&idea));
        assert_eq!(lines.len(), 5);
        assert!(lines[0].starts_with("Reading list: "));
        assert!(lines[1].starts_with(
            "- sample.md (1 bytes), sample.documents.md (1 bytes), idea-images.md (1 bytes): cat "
        ));
        assert!(lines[2].starts_with("- idea-file-rows.csv (1 bytes): cat "));
        assert_eq!(lines[3], "Only when you write a walkthrough:");
        assert!(lines[4].starts_with("- visuals.md (1 bytes), walkthrough.html (1 bytes): cat "));

        for name in ["spec.md", "spec-evidence.md", "walkthrough.html"] {
            write(&folder, name, "x");
        }
        let lines = spec_reading_list(&folder, &project, &references, &[idea]);
        assert_eq!(
            lines[5..],
            [
                "Use the Read tool on these before you write them:".to_string(),
                format!("- spec.md (1 bytes): {}", folder.join("spec.md").display()),
                format!(
                    "- spec-evidence.md (1 bytes): {}",
                    folder.join("spec-evidence.md").display()
                ),
                format!(
                    "- walkthrough.html (1 bytes): {}",
                    folder.join("walkthrough.html").display()
                ),
            ]
        );
    }

    #[test]
    fn read_list_for_build() {
        let dir = temp_dir("read-list-build");
        // Each file fills a command, so every line names one file.
        let full = "x".repeat(DIFF_PART_MAX);
        let project = [
            write(&dir, "sample.md", &full),
            write(&dir, "sample.documents.md", &full),
        ];
        let references = dir.join("references");
        write(&references, "visuals.md", &full);
        let folder = dir.join("job");
        write(&folder, "spec.md", &full);
        write(&folder, "spec-evidence.md", &full);
        let list = |round: Option<&Path>| build_reading_list(&folder, &project, &references, round);
        let base = [
            "sample.md",
            "sample.documents.md",
            "spec.md",
            "spec-evidence.md",
        ];
        assert_eq!(names(&list(None)[1..]), base);

        for name in ["rework-2.md", "rework-10.md", "rework-notes.md"] {
            write(&folder, name, &full);
        }
        let round = folder.join("round-1");
        for name in ["review-ux.md", "review-code.md", "grounding.md", "shot.png"] {
            write(&round, name, &full);
        }
        assert_eq!(
            names(&list(None)[1..]),
            [&base[..], &["rework-10.md"]].concat()
        );
        let reviews = ["grounding.md", "review-code.md", "review-ux.md"];
        assert_eq!(
            names(&list(Some(&round))[1..]),
            [&base[..], &reviews].concat()
        );

        for name in [
            "walkthrough.html",
            "build.md",
            "build-evidence.md",
            "build.walkthrough.html",
        ] {
            write(&folder, name, &full);
        }
        let last = [
            "Only when you write a walkthrough:",
            "visuals.md",
            "walkthrough.html",
            "Use the Read tool on these before you write them:",
            "build.md",
            "build-evidence.md",
            "build.walkthrough.html",
        ];
        assert_eq!(
            names(&list(Some(&round))[1..]),
            [&base[..], &reviews, &last].concat()
        );
    }

    #[test]
    fn existing_names_sorts_and_marks_folders() {
        let dir = temp_dir("existing-names-sorts");
        let job = dir.join("job");
        for name in [
            "spec.md",
            "round-2/review-ui.md",
            "round-1/review-ui.md",
            "Build_1.md",
            ".sync.json",
            "watch-spec.md-0123456789ab.lock",
        ] {
            write(&job, name, "x");
        }
        let temp = dir.join("a-temp");
        write(&temp, "probe.py", "x");
        assert_eq!(
            existing_names(&[("Job folder", &job), ("Temp folder", &temp)]),
            [
                "Existing files: before you Write to one of these names, use the Read tool on it. Reading it with cat does not count. For a scratch file, you can pick a new name instead.",
                "- Job folder: Build_1.md, round-1/, round-2/, spec.md",
                "- Temp folder: probe.py",
            ]
        );
    }

    #[test]
    fn existing_names_counts_what_it_hides() {
        let dir = temp_dir("existing-names-hides");
        let many = dir.join("many");
        for n in 0..101 {
            write(&many, &format!("f{n:03}.md"), "x");
        }
        let listed: Vec<String> = (0..100).map(|n| format!("f{n:03}.md")).collect();
        assert_eq!(
            existing_names(&[("Job folder", &many)])[1..],
            [format!(
                "- Job folder: {}, 1 not shown (run ls to see them)",
                listed.join(", ")
            )]
        );

        let only_count = ["- Job folder: 1 not shown (run ls to see them)"];
        let space = dir.join("space");
        write(&space, "a b.md", "x");
        assert_eq!(existing_names(&[("Job folder", &space)])[1..], only_count);
        #[cfg(unix)]
        {
            let line_break = dir.join("line-break");
            write(&line_break, "a\nb.md", "x");
            assert_eq!(
                existing_names(&[("Job folder", &line_break)])[1..],
                only_count
            );
        }
    }

    #[test]
    fn existing_names_skips_empty_folders() {
        let dir = temp_dir("existing-names-empty");
        let empty = dir.join("empty");
        fs::create_dir_all(&empty).unwrap();
        let none = existing_names(&[
            ("Job folder", &dir.join("missing")),
            ("Temp folder", &empty),
        ]);
        assert!(none.is_empty(), "{none:?}");
    }
}

//! Sections of the skill's `execution.md`, printed at the step that needs them.

const EXECUTION: &str = include_str!("../../../../skills/factory/references/execution.md");

pub const BUILDER_SELECTION: &str = "### Builder selection";
pub const MERGING: &str = "## Merging an APPROVE PR";

/// The section from the line equal to `heading` up to the next heading of the same or a higher
/// level, without trailing blank lines and with one final newline. An unknown heading gives "".
pub fn execution_section(heading: &str) -> String {
    let level = heading.len() - heading.trim_start_matches('#').len();
    let mut lines = EXECUTION.lines().skip_while(|line| *line != heading);
    let Some(first) = lines.next() else {
        return String::new();
    };
    let mut section = vec![first];
    section.extend(lines.take_while(|line| {
        let hashes = line.len() - line.trim_start_matches('#').len();
        !(hashes >= 1 && hashes <= level && line[hashes..].starts_with(' '))
    }));
    while section.last().is_some_and(|line| line.trim().is_empty()) {
        section.pop();
    }
    section.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_selection_is_its_table() {
        let section = execution_section(BUILDER_SELECTION);
        assert!(section.starts_with("### Builder selection\n"));
        assert!(section.contains("| Situation | Dispatch |"));
        assert!(!section.contains("## Handoff"));
    }

    #[test]
    fn merging_runs_to_the_end() {
        let section = execution_section(MERGING);
        assert!(section.starts_with("## Merging an APPROVE PR\n"));
        assert!(section.ends_with("moves the job to\n`needs-human`.\n"));
        assert_eq!(execution_section("## No such heading"), "");
    }
}

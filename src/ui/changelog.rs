//! Parse the project's Keep a Changelog file for the in-app Changelog page.

use slint::{ModelRc, VecModel};

use super::{ChangelogKind, ChangelogLine};

const CHANGELOG: &str = include_str!("../../CHANGELOG.md");

#[derive(Debug, PartialEq)]
struct RawLine {
    kind: ChangelogKind,
    text: String,
}

/// Replace Markdown links with their visible label, keeping parentheses in
/// URLs balanced. Images are not expected in the changelog.
fn strip_links(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '['
            && let Some(close) = chars[i + 1..].iter().position(|&c| c == ']')
            && chars.get(i + 1 + close + 1) == Some(&'(')
        {
            let close = i + 1 + close;
            let mut depth = 0usize;
            let mut end = None;
            for (offset, &c) in chars.iter().enumerate().skip(close + 2) {
                match c {
                    '(' => depth += 1,
                    ')' if depth == 0 => {
                        end = Some(offset);
                        break;
                    }
                    ')' => depth -= 1,
                    _ => {}
                }
            }
            if let Some(end) = end {
                out.extend(&chars[i + 1..close]);
                i = end + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Remove a single `*` or `_` emphasis pair, leaving literal wildcards and
/// underscores inside identifiers such as `HAULNIX_DATA_DIR` untouched.
fn strip_emphasis(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let marker = chars[i];
        let boundary = i == 0 || !chars[i - 1].is_alphanumeric();
        if (marker == '*' || marker == '_')
            && boundary
            && chars.get(i + 1).is_some_and(|c| !c.is_whitespace())
            && let Some(close) = (i + 2..chars.len()).find(|&j| {
                chars[j] == marker
                    && !chars[j - 1].is_whitespace()
                    && chars.get(j + 1).is_none_or(|c| !c.is_alphanumeric())
            })
        {
            out.extend(&chars[i + 1..close]);
            i = close + 1;
            continue;
        }
        out.push(marker);
        i += 1;
    }
    out
}

fn clean_inline(text: &str) -> String {
    let text = strip_links(text);
    let bold = text.replace("**", "").replace("__", "");
    strip_emphasis(&bold).replace('`', "")
}

fn is_iso_date(date: &str) -> bool {
    let bytes = date.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, byte)| i == 4 || i == 7 || byte.is_ascii_digit())
    {
        return false;
    }
    let month = date[5..7].parse::<u8>().unwrap_or(0);
    let day = date[8..10].parse::<u8>().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

fn version_heading(heading: &str) -> Option<String> {
    let rest = heading.trim().strip_prefix('[')?;
    let (version, after) = rest.split_once(']')?;
    let version = version.trim();
    let version = version.strip_prefix(['v', 'V']).unwrap_or(version);
    if version.is_empty() {
        return None;
    }
    let date = after
        .trim()
        .strip_prefix('-')
        .map(str::trim)
        .filter(|date| is_iso_date(date));
    Some(match (version.eq_ignore_ascii_case("unreleased"), date) {
        (true, Some(date)) => format!("Unreleased — {date}"),
        (true, None) => "Unreleased".to_string(),
        (false, Some(date)) => format!("v{version} — {date}"),
        (false, None) => format!("v{version}"),
    })
}

fn append_continuation(lines: &mut [RawLine], index: usize, text: &str) {
    let cleaned = clean_inline(text);
    if cleaned.is_empty() {
        return;
    }
    if !lines[index].text.is_empty() {
        lines[index].text.push(' ');
    }
    lines[index].text.push_str(&cleaned);
}

fn parse(markdown: &str) -> Vec<RawLine> {
    let mut lines: Vec<RawLine> = Vec::new();
    let mut in_releases = false;
    let mut last: Option<usize> = None;

    for raw in markdown.lines() {
        let line = raw.trim_end();
        if let Some(heading) = line.strip_prefix("## ") {
            if let Some(version) = version_heading(heading) {
                in_releases = true;
                last = None;
                lines.push(RawLine {
                    kind: ChangelogKind::Version,
                    text: version,
                });
            } else if in_releases {
                break;
            }
            continue;
        }
        if !in_releases {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            last = None;
            continue;
        }
        if let Some(heading) = line.strip_prefix("### ") {
            let text = clean_inline(heading.trim());
            if !text.is_empty() {
                last = None;
                lines.push(RawLine {
                    kind: ChangelogKind::Section,
                    text,
                });
            }
            continue;
        }
        if let Some(entry) = trimmed.strip_prefix("- ") {
            let text = clean_inline(entry.trim());
            if !text.is_empty() {
                lines.push(RawLine {
                    kind: ChangelogKind::Entry,
                    text: format!("•  {text}"),
                });
                last = Some(lines.len() - 1);
                continue;
            }
        }
        if let Some(index) = last
            && matches!(
                lines[index].kind,
                ChangelogKind::Entry | ChangelogKind::Paragraph
            )
        {
            append_continuation(&mut lines, index, trimmed);
            continue;
        }
        let text = clean_inline(trimmed);
        if !text.is_empty() {
            lines.push(RawLine {
                kind: ChangelogKind::Paragraph,
                text,
            });
            last = Some(lines.len() - 1);
        }
    }
    lines
}

pub(super) fn lines() -> ModelRc<ChangelogLine> {
    let rows: Vec<ChangelogLine> = parse(CHANGELOG)
        .into_iter()
        .map(|line| ChangelogLine {
            kind: line.kind,
            text: line.text.into(),
        })
        .collect();
    ModelRc::from(std::rc::Rc::new(VecModel::from(rows)))
}

#[cfg(test)]
mod tests {
    use super::{clean_inline, parse};
    use crate::ui::ChangelogKind;

    #[test]
    fn renders_releases_sections_entries_and_paragraphs() {
        let lines = parse(
            "# Changelog\n\nIntro to skip.\n\n## [Unreleased]\n\n### Added\n\n- First item with **bold** and `code`\n  continues here.\n\n## [1.2.0] - 2026-01-02\n\nRelease summary\nwraps onto a second line.\n\n### Fixed\n- Bug fixed.\n\n## Known limitations\n- Not part of the changelog.\n",
        );
        assert_eq!(
            lines.iter().map(|line| line.kind).collect::<Vec<_>>(),
            vec![
                ChangelogKind::Version,
                ChangelogKind::Section,
                ChangelogKind::Entry,
                ChangelogKind::Version,
                ChangelogKind::Paragraph,
                ChangelogKind::Section,
                ChangelogKind::Entry,
            ]
        );
        assert_eq!(lines[0].text, "Unreleased");
        assert_eq!(
            lines[2].text,
            "•  First item with bold and code continues here."
        );
        assert_eq!(lines[3].text, "v1.2.0 — 2026-01-02");
        assert_eq!(lines[4].text, "Release summary wraps onto a second line.");
        assert!(lines.iter().all(|line| !line.text.contains("Not part")));
    }

    #[test]
    fn strips_inline_markdown() {
        assert_eq!(
            clean_inline(
                "**bold**, *italic*, _also italic_, `code`, [a link](https://example.com/a_(b)), and `*.scs`"
            ),
            "bold, italic, also italic, code, a link, and *.scs"
        );
        assert_eq!(
            clean_inline("Set `HAULNIX_DATA_DIR` in config"),
            "Set HAULNIX_DATA_DIR in config"
        );
    }

    #[test]
    fn formats_unreleased_and_validates_dates() {
        let lines = parse(
            "## [unreleased] - 2026-03-04\n\n## [v1.3.0]\n\n## [1.2.0] - not-a-date\n\n## [1.1.0] - 2026-99-01\n\n## []\n\n## [9.9.9] - 2026-01-01\n",
        );
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Unreleased — 2026-03-04", "v1.3.0", "v1.2.0", "v1.1.0"]
        );
    }

    #[test]
    fn handles_empty_input_and_malformed_headings() {
        assert!(parse("").is_empty());
        assert!(parse("# Changelog\n\n## Not a release\n").is_empty());
        let lines = parse("## [1.0.0\n\n- ignored\n\n## [1.0.0] - 2026-01-01\n\n- kept\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "v1.0.0 — 2026-01-01");
        assert_eq!(lines[1].text, "•  kept");
    }

    #[test]
    fn parsing_the_real_changelog_produces_release_entries() {
        let lines = parse(super::CHANGELOG);
        assert!(lines.len() > 20);
        assert_eq!(lines[0].kind, ChangelogKind::Version);
        assert_eq!(lines[0].text, "Unreleased");
        assert!(lines.iter().any(|line| line.text == "v0.3.0 — 2026-12-22"));
        assert!(lines.iter().any(|line| line.text == "v0.2.0 — 2026-12-13"));
        assert!(lines.iter().any(|line| line.text == "v0.1.0 — 2026-12-12"));
        assert!(
            lines
                .iter()
                .any(|line| line.text.contains("Built-in Changelog page"))
        );
        assert!(
            lines
                .iter()
                .all(|line| !line.text.contains("Known limitations")
                    && !line.text.contains("Only Linux x86-64"))
        );
    }
}

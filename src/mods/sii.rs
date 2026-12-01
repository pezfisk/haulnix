//! `manifest.sii` metadata parsing and game-version matching.
//!
//! A `.scs` package normally contains a `manifest.sii` file written in SCS
//! Software's own text format. SCS manifests are line-oriented `key: value`
//! documents wrapped in blocks, so the parser below scans lines rather than
//! tokenising the whole file. It never fails: malformed lines are ignored.

/// The subset of a `manifest.sii` the launcher uses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ManifestSii {
    /// Human readable package name (`display_name`).
    pub title: Option<String>,
    /// Package version string (`package_version`).
    pub version: Option<String>,
    /// Package author (`author`).
    pub author: Option<String>,
    /// Declared compatible game versions (`compatible_versions[]`).
    pub compatible_versions: Vec<String>,
}

/// Parse an SCS text manifest, returning whatever fields could be read.
pub fn parse(text: &str) -> ManifestSii {
    let mut manifest = ManifestSii::default();

    for raw in text.trim_start_matches('\u{feff}').lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.split('[').next().unwrap_or_default().trim();
        let Some(value) = parse_value(value) else {
            continue;
        };

        match key {
            "display_name" => manifest.title = Some(value),
            "package_version" => manifest.version = Some(value),
            "author" => manifest.author = Some(value),
            "compatible_versions" => manifest.compatible_versions.push(value),
            _ => {}
        }
    }

    manifest
}

/// Strip a `#` comment while respecting quoted values.
fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..index],
            _ => {}
        }
    }
    line
}

/// Read a quoted or unquoted value and return `None` when it is empty.
fn parse_value(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }

    if let Some(rest) = raw.strip_prefix('"') {
        let mut value = String::new();
        let mut escaped = false;
        for character in rest.chars() {
            if escaped {
                value.push(match character {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    other => other,
                });
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                break;
            } else {
                value.push(character);
            }
        }
        return Some(value);
    }

    let value = raw
        .split([' ', '\t', '{', '}', ','])
        .next()
        .unwrap_or_default()
        .trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// Whether `game_version` matches `pattern`.
///
/// Patterns are dot-separated numeric components where a trailing `*` matches
/// any remaining components. A pattern without a wildcard is a prefix match,
/// so `1.53` matches `1.53.3.5`. Components may carry non-numeric suffixes
/// (for example `1.53.3.5s`); only the leading digits are compared.
pub fn version_matches(game_version: &str, pattern: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return false;
    }
    if pattern == "*" {
        return true;
    }

    let game_version = game_version.trim();
    let Some(game) = numeric_components(game_version) else {
        return textual_match(game_version, pattern);
    };

    let components: Vec<&str> = pattern.split('.').map(str::trim).collect();
    for (index, component) in components.iter().enumerate() {
        if *component == "*" {
            return index + 1 == components.len();
        }
        let Some(expected) = numeric_component(component) else {
            return textual_match(game_version, pattern);
        };
        if game.get(index) != Some(&expected) {
            return false;
        }
    }
    true
}

/// Match a game version against a list of compatibility patterns.
///
/// Returns `None` when there are no usable (non-blank) patterns, otherwise
/// `Some(true)` if any pattern matches and `Some(false)` if none do.
pub fn compatible(game_version: &str, patterns: &[String]) -> Option<bool> {
    let usable: Vec<&str> = patterns
        .iter()
        .map(|pattern| pattern.trim())
        .filter(|pattern| !pattern.is_empty())
        .collect();

    if usable.is_empty() {
        return None;
    }

    Some(
        usable
            .iter()
            .any(|pattern| version_matches(game_version, pattern)),
    )
}

fn numeric_components(version: &str) -> Option<Vec<u64>> {
    let version = version.trim();
    if version.is_empty() {
        return None;
    }

    let mut components = Vec::new();
    for component in version.split('.') {
        let digits: String = component
            .trim()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if digits.is_empty() {
            break;
        }
        components.push(digits.parse::<u64>().ok()?);
    }
    (!components.is_empty()).then_some(components)
}

fn numeric_component(component: &str) -> Option<u64> {
    if component.is_empty()
        || !component
            .chars()
            .all(|character| character.is_ascii_digit())
    {
        return None;
    }
    component.parse().ok()
}

fn textual_match(game_version: &str, pattern: &str) -> bool {
    if game_version.is_empty() {
        return false;
    }
    if game_version.eq_ignore_ascii_case(pattern) {
        return true;
    }
    match game_version.strip_prefix(pattern) {
        Some(rest) => rest.is_empty() || rest.starts_with('.'),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(patterns: &[&str]) -> Vec<String> {
        patterns
            .iter()
            .map(|pattern| (*pattern).to_string())
            .collect()
    }

    #[test]
    fn parses_quoted_values_comments_and_nesting() {
        let text = r#"
SiiNunit
{
    mod_package : .example.package {
        display_name: "My \"Great\" Mod" # trailing comment
        package_version: "1.2.3"
        author: "Some # Author" // not a valid comment style, stays in string
        compatible_versions[]: "1.53.*"
        compatible_versions[] : "1.54"
        unknown_key: "ignored"
    }
}
"#;

        let manifest = parse(text);
        assert_eq!(manifest.title.as_deref(), Some("My \"Great\" Mod"));
        assert_eq!(manifest.version.as_deref(), Some("1.2.3"));
        assert_eq!(manifest.author.as_deref(), Some("Some # Author"));
        assert_eq!(manifest.compatible_versions, owned(&["1.53.*", "1.54"]));
    }

    #[test]
    fn parses_indexed_arrays_and_unquoted_values() {
        let text = "
SiiNunit
{
  compatible_versions [0]: 1.53.3.5
  compatible_versions[1]: \"1.54.*\"
  package_version: 2.0
}
";
        let manifest = parse(text);
        assert_eq!(manifest.compatible_versions, owned(&["1.53.3.5", "1.54.*"]));
        assert_eq!(manifest.version.as_deref(), Some("2.0"));
        assert!(manifest.title.is_none());
    }

    #[test]
    fn handles_bom_and_crlf() {
        let text =
            "\u{feff}SiiNunit\r\n{\r\n display_name: \"Mod\"\r\n package_version: \"2.0\"\r\n}\r\n";
        let manifest = parse(text);
        assert_eq!(manifest.title.as_deref(), Some("Mod"));
        assert_eq!(manifest.version.as_deref(), Some("2.0"));
    }

    #[test]
    fn tolerates_malformed_fragments() {
        let text = r#"
SiiNunit
{
    compatible_versions[]: "1.53.*"
    author:
    package_version: 1.0
    { stray block without a key
}
display_name: "Unclosed
"#;
        let manifest = parse(text);
        assert_eq!(manifest.compatible_versions, owned(&["1.53.*"]));
        assert_eq!(manifest.version.as_deref(), Some("1.0"));
        assert!(manifest.author.is_none());
    }

    #[test]
    fn parses_empty_input() {
        assert_eq!(parse(""), ManifestSii::default());
    }

    #[test]
    fn matches_wildcard_and_prefix_versions() {
        assert!(version_matches("1.53.3.5", "1.53.*"));
        assert!(version_matches("1.53.3.5", "1.53"));
        assert!(version_matches("1.53", "1.53.*"));
        assert!(version_matches("1.53.3.5", "*"));
        assert!(version_matches("1.53.3.5", "1.*"));
        assert!(!version_matches("1.53.3.5", "1.*.3"));

        assert!(!version_matches("1.54.1", "1.53.*"));
        assert!(!version_matches("1.54.1", "1.53"));
        assert!(!version_matches("2.0", "1.53"));
    }

    #[test]
    fn matches_non_numeric_suffixes() {
        assert!(version_matches("1.53.3.5s", "1.53.*"));
        assert!(version_matches("1.53.3.5s", "1.53"));
        assert!(version_matches("1.53.3.5-beta", "1.53.3"));
        assert!(!version_matches("1.53.3.5s", "1.53.4"));
    }

    #[test]
    fn compatible_returns_none_for_empty_patterns() {
        assert_eq!(compatible("1.53", &[]), None);
        assert_eq!(compatible("1.53", &owned(&["", "   "])), None);
        assert_eq!(compatible("1.53", &owned(&["1.54.*"])), Some(false));
        assert_eq!(
            compatible("1.53", &owned(&["1.54.*", "1.53.*"])),
            Some(true)
        );
    }

    #[test]
    fn textual_fallback_handles_non_numeric_patterns() {
        assert!(version_matches("1.53.3.5", "1.53.3.5"));
        assert!(!version_matches("1.53.3.5", "1.53.3.6"));
    }
}

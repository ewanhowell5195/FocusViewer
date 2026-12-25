use crate::update::newer;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use ui::changes::Version;

const SECTIONS: [(&str, &str); 3] = [("new", "New"), ("changed", "Changed"), ("fixed", "Fixed")];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn date(text: &str) -> Option<String> {
    let mut parts = text.split('-').map(|part| part.parse::<usize>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    Some(format!("{day} {} {year}", MONTHS.get(month.checked_sub(1)?)?))
}

fn version(entry: &Value) -> Result<Version> {
    let version = entry["version"].as_str().context("a version in the changelog has no number")?;
    let date = entry["date"].as_str().and_then(date).with_context(|| format!("version {version} in the changelog has no date"))?;
    let mut sections = Vec::new();
    for (key, heading) in SECTIONS {
        let Some(items) = entry.get(key) else { continue };
        let items = items.as_array().into_iter().flatten().map(|item| item.as_str().map(String::from)).collect::<Option<Vec<_>>>().with_context(|| format!("version {version} in the changelog has a change that is not text"))?;
        sections.push((heading.to_string(), items));
    }
    Ok(Version { version: version.into(), date, intro: entry["intro"].as_str().map(String::from), sections })
}

pub fn since(json: &[u8], current: &str, latest: &str) -> Result<Vec<Version>> {
    let entries: Vec<Value> = serde_json::from_slice(json).context("the changelog could not be read")?;
    let mut versions = entries.iter().map(version).collect::<Result<Vec<_>>>()?;
    versions.retain(|entry| newer(&entry.version, current) && !newer(&entry.version, latest));
    ensure!(!versions.is_empty(), "the changelog does not mention version {latest}");
    Ok(versions)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANGELOG: &[u8] = include_bytes!("../../../changelog.json");

    fn numbers(versions: &[Version]) -> Vec<&str> {
        versions.iter().map(|version| version.version.as_str()).collect()
    }

    #[test]
    fn only_versions_after_the_current_one_are_listed() {
        let listed = since(CHANGELOG, "0.3.0", "0.5.0").unwrap();
        assert_eq!(numbers(&listed), ["0.5.0", "0.4.0", "0.3.1"]);
        assert_eq!(listed[0].date, "24 December 2026");
        assert_eq!(listed[0].sections.iter().map(|(heading, _)| heading.as_str()).collect::<Vec<_>>(), ["New", "Changed", "Fixed"]);
        assert_eq!(listed[1].sections[0].1.len(), 2);
    }

    #[test]
    fn the_changelog_covers_this_version_newest_first() {
        let listed = since(CHANGELOG, "0.0.0", "99.0.0").unwrap();
        assert!(numbers(&listed).contains(&env!("CARGO_PKG_VERSION")));
        assert!(listed.windows(2).all(|pair| newer(&pair[0].version, &pair[1].version)), "{:?}", numbers(&listed));
        assert!(listed.iter().all(|version| version.intro.is_some() || !version.sections.is_empty()));
    }

    #[test]
    fn a_changelog_that_cannot_be_used_says_why() {
        let why = |json: &str| format!("{:#}", since(json.as_bytes(), "0.1.0", "0.2.0").unwrap_err());
        assert!(why("<html>").starts_with("the changelog could not be read"));
        assert_eq!(why("[]"), "the changelog does not mention version 0.2.0");
        assert_eq!(why(r#"[{ "date": "2026-12-24" }]"#), "a version in the changelog has no number");
        assert_eq!(why(r#"[{ "version": "0.2.0", "date": "2026-13-24" }]"#), "version 0.2.0 in the changelog has no date");
        assert_eq!(why(r#"[{ "version": "0.2.0", "date": "2026-12-24", "new": [1] }]"#), "version 0.2.0 in the changelog has a change that is not text");
    }
}

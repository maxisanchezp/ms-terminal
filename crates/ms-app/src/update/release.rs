//! Releases as GitHub lists them, and which one is newer than this build.

use std::cmp::Ordering;

use serde_json::Value;

/// Downloads and pages are only taken from here.
pub const REPOSITORY: &str = "https://github.com/maxisanchezp/ms-terminal/";

/// A semantic version, as in the release tags (`v0.1.2`, `v0.2.0-rc.1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    /// Empty for a final release.
    pre: Vec<Identifier>,
}

/// Ordered as semantic versioning does: numbers before words.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Identifier {
    Number(u64),
    Word(String),
}

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let text = text.split('+').next()?;
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let mut numbers = core.split('.').map(|part| part.parse().ok());
        let core = [numbers.next()??, numbers.next()??, numbers.next()??];
        if numbers.next().is_some() {
            return None;
        }
        let pre = pre.map_or_else(Vec::new, |pre| {
            pre.split('.')
                .map(|part| match part.parse() {
                    Ok(number) => Identifier::Number(number),
                    Err(_) => Identifier::Word(part.to_owned()),
                })
                .collect()
        });
        Some(Self { core, pre })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug)]
pub struct Release {
    pub version: Version,
    /// The version as people read it, without the `v`.
    pub label: String,
    pub page: String,
    pub assets: Vec<Asset>,
}

#[derive(Debug)]
pub struct Asset {
    pub name: String,
    pub url: String,
    /// Lowercase hexadecimal, as GitHub computed it on upload.
    pub sha256: Option<String>,
}

impl Release {
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

/// The newest release after `current` in GitHub's list of releases. Test
/// versions (`-rc.1`) are only offered to a test version.
pub fn newest_after(listing: &str, current: &Version) -> Result<Option<Release>, String> {
    let listing: Value = serde_json::from_str(listing)
        .map_err(|_| "GitHub sent something that is not a release list")?;
    let releases = listing
        .as_array()
        .ok_or("GitHub sent something that is not a release list")?;
    Ok(releases
        .iter()
        .filter(|release| release["draft"] != true)
        .filter_map(release)
        .filter(|release| release.version.pre.is_empty() || !current.pre.is_empty())
        .filter(|release| release.version > *current)
        .max_by(|a, b| a.version.cmp(&b.version)))
}

fn release(value: &Value) -> Option<Release> {
    let tag = value["tag_name"].as_str()?;
    let version = Version::parse(tag)?;
    let page = value["html_url"].as_str()?;
    if !page.starts_with(REPOSITORY) {
        return None;
    }
    let assets = value["assets"]
        .as_array()?
        .iter()
        .filter_map(|asset| {
            let url = asset["browser_download_url"].as_str()?;
            url.starts_with(REPOSITORY).then(|| Asset {
                name: asset["name"].as_str().unwrap_or_default().to_owned(),
                url: url.to_owned(),
                sha256: asset["digest"]
                    .as_str()
                    .and_then(|digest| digest.strip_prefix("sha256:"))
                    .map(str::to_ascii_lowercase),
            })
        })
        .collect();
    Some(Release {
        version,
        label: tag.strip_prefix('v').unwrap_or(tag).to_owned(),
        page: page.to_owned(),
        assets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn versions_order_like_semantic_versions() {
        let ordered = [
            "0.1.2",
            "0.1.10-alpha",
            "0.1.10-rc.2",
            "0.1.10-rc.11",
            "0.1.10",
            "0.2.0",
            "1.0.0",
        ];
        for pair in ordered.windows(2) {
            assert!(version(pair[0]) < version(pair[1]), "{pair:?}");
        }
        assert_eq!(version("v1.2.3+build.5"), version("1.2.3"));
        for bad in ["1.2", "1.2.3.4", "latest", ""] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    fn entry(tag: &str, draft: bool) -> Value {
        json!({
            "tag_name": tag,
            "draft": draft,
            // Every release so far is marked as a pre-release on GitHub.
            "prerelease": true,
            "html_url": format!("{REPOSITORY}releases/tag/{tag}"),
            "assets": [
                {
                    "name": "ms-terminal-linux-amd64.deb",
                    "browser_download_url":
                        format!("{REPOSITORY}releases/download/{tag}/ms-terminal-linux-amd64.deb"),
                    "digest": "sha256:ABCD"
                },
                { "name": "elsewhere", "browser_download_url": "https://example.com/x" }
            ]
        })
    }

    #[test]
    fn picks_the_newest_published_release_after_this_one() {
        let listing = json!([
            entry("v0.1.3", false),
            entry("v0.3.0", true),
            entry("v0.2.0-rc.1", false),
            entry("v0.1.4", false),
            entry("v0.1.2", false),
        ])
        .to_string();
        let found = newest_after(&listing, &version("0.1.2")).unwrap().unwrap();
        assert_eq!(found.label, "0.1.4");
        assert_eq!(found.assets.len(), 1);
        let deb = found.asset("ms-terminal-linux-amd64.deb").unwrap();
        assert_eq!(deb.sha256.as_deref(), Some("abcd"));
        let test_build = newest_after(&listing, &version("0.2.0-beta")).unwrap();
        assert_eq!(test_build.unwrap().label, "0.2.0-rc.1");
        assert!(newest_after(&listing, &version("0.1.4")).unwrap().is_none());
        assert!(newest_after("{\"message\": \"rate limit\"}", &version("0.1.2")).is_err());
    }
}

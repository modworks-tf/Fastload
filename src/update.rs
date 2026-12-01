//! Checking GitHub for a newer Fastload release.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The newest published (non-draft, non-prerelease) release.
const LATEST_RELEASE: &str = "https://api.github.com/repos/modworks-tf/Fastload/releases/latest";

/// This build's version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// A release newer than this build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The version without a leading "v", like "0.2.0".
    pub version: String,
    /// The release's page on GitHub, where the download is.
    pub page: String,
    /// The release notes, as written on GitHub (Markdown).
    pub notes: String,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
}

/// Asks GitHub for the latest release. Returns it if it's newer than this
/// build, `None` if this build is up to date.
pub fn check() -> Result<Option<Release>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let mut response = match agent
        .get(LATEST_RELEASE)
        .header(
            "User-Agent",
            concat!("Fastload/", env!("CARGO_PKG_VERSION")),
        )
        .header("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(404)) => bail!("no releases have been published yet"),
        Err(ureq::Error::StatusCode(403 | 429)) => {
            bail!("GitHub is limiting requests right now, try again later")
        }
        Err(e) => return Err(e).context("couldn't reach GitHub"),
    };
    let body = response
        .body_mut()
        .read_to_string()
        .context("couldn't read GitHub's reply")?;
    let release: GithubRelease =
        serde_json::from_str(&body).context("GitHub's reply wasn't a release")?;
    Ok(newer(CURRENT, release))
}

fn newer(current: &str, release: GithubRelease) -> Option<Release> {
    let version = release
        .tag_name
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_owned();
    (parse(&version)? > parse(current)?).then(|| Release {
        version,
        page: release.html_url,
        notes: release.body.unwrap_or_default().trim().to_owned(),
    })
}

/// Parses "1.2.3" (or "1.2", or "1.2.3-beta") into comparable numbers.
/// Anything after a "-" or "+" is ignored.
fn parse(version: &str) -> Option<[u64; 3]> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let major = parts.next()??;
    let minor = parts.next().unwrap_or(Some(0))?;
    let patch = parts.next().unwrap_or(Some(0))?;
    if parts.next().is_some() {
        return None;
    }
    Some([major, minor, patch])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> GithubRelease {
        GithubRelease {
            tag_name: tag.to_owned(),
            html_url: "https://example.invalid/release".to_owned(),
            body: Some("  Notes  ".to_owned()),
        }
    }

    #[test]
    fn parses_versions() {
        assert_eq!(parse("1.2.3"), Some([1, 2, 3]));
        assert_eq!(parse("0.10"), Some([0, 10, 0]));
        assert_eq!(parse("2"), Some([2, 0, 0]));
        assert_eq!(parse("1.2.3-beta.1"), Some([1, 2, 3]));
        assert_eq!(parse("1.2.3.4"), None);
        assert_eq!(parse("one"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn finds_newer_releases() {
        let found = newer("0.1.0", release("v0.2.0")).unwrap();
        assert_eq!(found.version, "0.2.0");
        assert_eq!(found.notes, "Notes");
        assert!(newer("0.1.0", release("0.1.1")).is_some());
        assert!(newer("0.9.0", release("v0.10.0")).is_some());
    }

    #[test]
    fn ignores_same_older_and_odd_releases() {
        assert!(newer("0.2.0", release("v0.2.0")).is_none());
        assert!(newer("0.2.0", release("v0.1.9")).is_none());
        assert!(newer("0.2.0", release("nightly")).is_none());
    }

    #[test]
    fn current_version_parses() {
        assert!(parse(CURRENT).is_some());
    }

    /// Run with `cargo test -- --ignored` to ask GitHub for real.
    #[test]
    #[ignore]
    fn checks_github() {
        println!("{:?}", check());
    }
}

//! Looks for newer releases of Lith, only when the user asks. Lith never installs them itself.
use semver::Version;
use serde::Deserialize;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;

const RELEASES: &str = "https://api.github.com/repos/ariisadev/lith/releases?per_page=100";
/// Far more than a hundred releases need.
const LIMIT: u64 = 8_000_000;
/// Everything that is opened in the browser lies below this.
const PROJECT: &str = "https://github.com/ariisadev/lith/";
const PACKAGE: &str = if cfg!(windows) {
    "lith-windows-x64.zip"
} else {
    "lith-linux-x86_64.tar.gz"
};

/// The file that updates this copy: the installer for a copy that it installed.
fn package() -> &'static str {
    let installed = cfg!(windows)
        && std::env::current_exe()
            .is_ok_and(|program| program.with_file_name("uninstall.exe").exists());
    if installed {
        "lith-windows-x64-setup.exe"
    } else {
        PACKAGE
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Alpha,
}

impl Channel {
    /// The channel that the running version came from.
    pub fn installed() -> Self {
        if installed().pre.is_empty() {
            Self::Stable
        } else {
            Self::Alpha
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub notes: String,
    pub page: String,
    pub download: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Latest,
    Newer(Release),
    /// There is a newer version, but not for this system.
    Elsewhere(Version),
}

#[derive(Deserialize)]
struct Listed {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

pub fn installed() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo checks its version")
}

/// Whether an address lies below the project's page. Browsers follow `..` out of it again, also
/// in disguise, so only plain characters are taken.
pub fn ours(address: &str) -> bool {
    address.strip_prefix(PROJECT).is_some_and(|rest| {
        rest.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._+-".contains(c))
            && !rest.split('/').any(|part| part == "." || part == "..")
    })
}

/// The newest release in GitHub's list that is newer than `installed` and runs here.
fn choose(
    list: &str,
    installed: &Version,
    channel: Channel,
    package: &str,
) -> Result<Found, String> {
    let list: Vec<Listed> = serde_json::from_str(list)
        .map_err(|_| "GitHub's list of releases could not be read. Try again later.")?;
    let mut newer: Vec<_> = list
        .into_iter()
        .filter(|release| !release.draft && ours(&release.html_url))
        // Other releases in the repository, such as FFmpeg's source, have other tags.
        .filter_map(|release| {
            let version = Version::parse(release.tag_name.strip_prefix('v')?).ok()?;
            Some((version, release))
        })
        .filter(|(version, release)| {
            channel == Channel::Alpha || (!release.prerelease && version.pre.is_empty())
        })
        .filter(|(version, _)| version.cmp_precedence(installed).is_gt())
        .collect();
    newer.sort_by(|(left, _), (right, _)| right.cmp(left));
    let Some((newest, _)) = newer.first() else {
        return Ok(Found::Latest);
    };
    let newest = newest.clone();
    let fits = newer.into_iter().find_map(|(version, release)| {
        let asset = release
            .assets
            .into_iter()
            .find(|asset| asset.name == package && ours(&asset.browser_download_url))?;
        Some(Release {
            version,
            notes: release.body.unwrap_or_default(),
            page: release.html_url,
            download: asset.browser_download_url,
        })
    });
    Ok(fits.map_or(Found::Elsewhere(newest), Found::Newer))
}

/// What GitHub's answer means, with the status code that curl writes on a last line.
fn read(answer: &str) -> Result<&str, String> {
    let (body, code) = answer.rsplit_once('\n').unwrap_or(("", answer));
    match code {
        "200" => Ok(body),
        "403" | "429" => {
            Err("GitHub allows only a few checks per hour. Try again in an hour.".into())
        }
        code => Err(format!(
            "GitHub could not list the releases ({code}). Try again later."
        )),
    }
}

/// Ask GitHub for its public list. The request says nothing about the user or the version.
async fn fetch(address: &str) -> Result<String, String> {
    // Windows has its own curl since version 1803. Do not run another one from Lith's folder.
    let program = std::env::var_os("SystemRoot")
        .filter(|_| cfg!(windows))
        .map_or_else(
            || "curl".into(),
            |root| std::path::PathBuf::from(root).join("System32\\curl.exe"),
        );
    let mut command = tokio::process::Command::new(program);
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    command
        // No settings from the user's curl configuration. This has to be the first argument.
        .arg("-q")
        .args(["--silent", "--show-error", "--proto", "=https"])
        .args(["--connect-timeout", "10", "--max-time", "20"])
        .args(["--user-agent", "Lith"])
        .args(["--header", "Accept: application/vnd.github+json"])
        .args(["--write-out", "\n%{http_code}", address])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let run = async {
        let mut child = command.spawn()?;
        let mut answer = Vec::new();
        // Older versions of curl cannot limit an answer of unknown length themselves.
        if let Some(output) = child.stdout.take() {
            output.take(LIMIT).read_to_end(&mut answer).await?;
        }
        if answer.len() as u64 == LIMIT {
            return Err(std::io::Error::other("the answer is too long"));
        }
        let mut output = child.wait_with_output().await?;
        output.stdout = answer;
        Ok(output)
    };
    let output = tokio::time::timeout(Duration::from_secs(25), run)
        .await
        .map_err(|_| "GitHub did not answer in time.".to_owned())?
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                "Lith needs the program curl to look for updates.".into()
            } else {
                format!("Could not look for updates: {error}")
            }
        })?;
    if !output.status.success() {
        let problem = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "GitHub could not be reached. Are you online? ({})",
            problem.trim()
        ));
    }
    read(&String::from_utf8_lossy(&output.stdout)).map(str::to_owned)
}

pub async fn check(channel: Channel) -> Result<Found, String> {
    choose(&fetch(RELEASES).await?, &installed(), channel, package())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool, draft: bool, assets: &[&str]) -> String {
        let assets: Vec<_> = assets
            .iter()
            .map(|name| {
                format!(r#"{{"name":"{name}","browser_download_url":"{PROJECT}download/{name}"}}"#)
            })
            .collect();
        format!(
            r#"{{"tag_name":"{tag}","prerelease":{prerelease},"draft":{draft},"body":null,"html_url":"{PROJECT}releases/tag/{tag}","assets":[{}]}}"#,
            assets.join(",")
        )
    }

    fn found(list: &[String], installed: &str, channel: Channel) -> Option<String> {
        let list = format!("[{}]", list.join(","));
        let installed = Version::parse(installed).unwrap();
        match choose(&list, &installed, channel, "here.zip").unwrap() {
            Found::Latest => None,
            Found::Newer(release) => {
                assert_eq!(release.download, format!("{PROJECT}download/here.zip"));
                Some(release.version.to_string())
            }
            Found::Elsewhere(version) => Some(format!("not here: {version}")),
        }
    }

    #[test]
    fn a_channel_offers_only_newer_releases_that_run_here() {
        use Channel::{Alpha, Stable};
        let here = &["here.zip", "SHA256SUMS"][..];
        let list = [
            release("ffmpeg-n9.1-7", false, false, here),
            release("v0.3.0", false, true, here),
            release("v0.2.0-alpha.10", true, false, here),
            release("v0.2.0-alpha.9", true, false, here),
            release("v0.1.0", false, false, here),
            release("v0.1", false, false, here),
        ];
        assert_eq!(
            found(&list, "0.1.0-alpha.1", Stable).as_deref(),
            Some("0.1.0")
        );
        // Ten comes after nine, and a draft does not count.
        assert_eq!(
            found(&list, "0.1.0-alpha.1", Alpha).as_deref(),
            Some("0.2.0-alpha.10")
        );
        assert_eq!(found(&list, "0.1.0", Stable), None);
        assert_eq!(found(&list, "0.2.0-alpha.10", Alpha), None);
        assert_eq!(
            found(&list, "0.2.0", Alpha),
            None,
            "0.2.0 follows its alphas"
        );
        assert_eq!(found(&[], "0.1.0", Alpha), None);
        // Somebody forgot the box for prereleases on GitHub.
        let unmarked = [release("v0.2.0-alpha.1", false, false, here)];
        assert_eq!(found(&unmarked, "0.1.0", Stable), None);
    }

    #[test]
    fn a_release_without_this_systems_package_is_not_offered() {
        let other = release("v0.3.0", false, false, &["other.zip"]);
        let here = release("v0.2.0", false, false, &["here.zip"]);
        let both = [other.clone(), here];
        assert_eq!(
            found(&both, "0.1.0", Channel::Stable).as_deref(),
            Some("0.2.0")
        );
        assert_eq!(
            found(&[other], "0.1.0", Channel::Stable).as_deref(),
            Some("not here: 0.3.0")
        );
    }

    #[test]
    fn bad_answers_are_problems_and_foreign_addresses_are_left_out() {
        let version = Version::new(0, 1, 0);
        for list in ["", "{}", "[{}]", r#"{"message":"Not Found"}"#] {
            assert!(
                choose(list, &version, Channel::Alpha, "here.zip").is_err(),
                "{list}"
            );
        }
        let foreign = format!("[{}]", release("v9.0.0", false, false, &["here.zip"]))
            .replace("github.com/ariisadev", "example.com/ariisadev");
        let result = choose(&foreign, &version, Channel::Alpha, "here.zip");
        assert_eq!(result, Ok(Found::Latest));
        assert!(ours(&format!(
            "{PROJECT}releases/download/v0.2.0-alpha.1/here.zip"
        )));
        for way_out in ["../../explore", "a/..", "%2e%2e/x", "..\\x", "x?y", "x y"] {
            assert!(!ours(&format!("{PROJECT}{way_out}")), "{way_out}");
        }
        assert_eq!(read("[]\n200"), Ok("[]"));
        assert!(read("{}\n403").unwrap_err().contains("hour"));
        assert!(read("\n502").unwrap_err().contains("502"));
    }

    #[tokio::test]
    async fn an_unreachable_server_is_reported() {
        // Nothing listens on this port, so no network is needed.
        let error = fetch("https://127.0.0.1:9/").await.unwrap_err();
        assert!(error.contains("online"), "{error}");
    }
}

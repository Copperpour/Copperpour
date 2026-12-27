//! Compares this build with the latest GitHub release, only when the user asks
//! (`copperpour status --check-update` or the Settings page) (#1706).

use serde::Serialize;
use std::fmt;

/// What the user is told, on the terminal and on the Settings page.
#[derive(Debug, Serialize)]
pub struct Report {
    message: String,
    release_url: String,
    /// How to upgrade this installation; absent when there is nothing to install.
    upgrade: Option<Upgrade>,
}

#[derive(Debug, Serialize)]
struct Upgrade {
    /// One action each, in order.
    steps: Vec<String>,
    /// The command that the first step introduces, if any.
    command: Option<String>,
    /// For installations or cases that the steps don't fit.
    note: Option<String>,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}\nRelease notes and downloads: {}",
            self.message, self.release_url
        )?;
        let Some(upgrade) = &self.upgrade else {
            return Ok(());
        };
        let mut command = upgrade.command.as_ref();
        for (number, step) in (1..).zip(&upgrade.steps) {
            write!(f, "\n{number}. {step}")?;
            // The command ends its line, so that copying it takes no punctuation along.
            if let Some(command) = command.take() {
                write!(f, ": {command}")?;
            }
        }
        if let Some(note) = &upgrade.note {
            write!(f, "\n{note}")?;
        }
        Ok(())
    }
}

#[cfg(not(feature = "update-check"))]
pub async fn check() -> anyhow::Result<Report> {
    anyhow::bail!(
        "This offline build cannot check for updates. Ask whoever provides your build about \
         newer versions."
    )
}

#[cfg(feature = "update-check")]
pub use online::check;

#[cfg(feature = "update-check")]
mod online {
    use super::{Report, Upgrade};
    use anyhow::{Context, Result, bail};
    use reqwest::{StatusCode, header, redirect::Policy};
    use semver::Version;
    use serde::Deserialize;
    use std::{cmp::Ordering, path::Path, time::Duration};

    /// GitHub leaves drafts and prereleases out of this endpoint.
    const LATEST_RELEASE: &str =
        "https://api.github.com/repos/Copperpour/Copperpour/releases/latest";
    const RELEASES: &str = "https://github.com/Copperpour/Copperpour/releases";
    const TIMEOUT: Duration = Duration::from_secs(10);

    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        draft: bool,
        prerelease: bool,
    }

    pub async fn check() -> Result<Report> {
        let latest = latest_release(LATEST_RELEASE, TIMEOUT)
            .await
            .map_err(failed)?;
        let running = Version::parse(env!("CARGO_PKG_VERSION"))?;
        let exe = copperpour_core::installation::installed_executable_path()?;
        Ok(report(&running, &latest, &exe))
    }

    fn failed(error: anyhow::Error) -> anyhow::Error {
        let message =
            format!("Could not check for updates. {error} See the latest release at {RELEASES}.");
        error.context(message)
    }

    async fn latest_release(url: &str, timeout: Duration) -> Result<Version> {
        let client = reqwest::Client::builder()
            // GitHub requires a user agent. It names no version or machine.
            .user_agent("Copperpour")
            .timeout(timeout)
            .referer(false)
            // GitHub redirects a renamed repository on the same host.
            .redirect(Policy::custom(|attempt| {
                let previous = attempt.previous();
                if previous.len() < 4 && attempt.url().origin() == previous[0].origin() {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }));
        // The mock server must stay local even when the test runner has a proxy, and
        // speaks plain HTTP, so the runner needs no CA certificates.
        #[cfg(test)]
        let client = client.no_proxy().tls_certs_only([]);
        let response = client
            .build()
            .context("HTTPS could not be set up. Check this system's CA certificates.")?
            .get(url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .send()
            .await
            .map_err(unreachable)?;
        let status = response.status();
        let quota_used_up = response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|remaining| remaining == "0");
        if status == StatusCode::TOO_MANY_REQUESTS
            || (status == StatusCode::FORBIDDEN && quota_used_up)
        {
            bail!("GitHub is limiting requests from this network. Try again in an hour.");
        }
        if !status.is_success() {
            bail!("GitHub answered with {status}. Try again in a few minutes.");
        }
        let body = response.bytes().await.map_err(unreachable)?;
        parse_release(&body)
    }

    fn unreachable(error: reqwest::Error) -> anyhow::Error {
        let reason = if error.is_timeout() {
            "GitHub did not answer in time. Check your connection and try again."
        } else {
            "GitHub is unreachable. Check your connection or proxy settings and try again."
        };
        anyhow::Error::new(error).context(reason)
    }

    fn parse_release(body: &[u8]) -> Result<Version> {
        let release: Release =
            serde_json::from_slice(body).context("GitHub's answer is not a release.")?;
        let tag = &release.tag_name;
        // Copperpour's release tags are `v<version>`, and the release link relies on it.
        let version = tag
            .strip_prefix('v')
            .and_then(|version| Version::parse(version).ok())
            .context("GitHub's latest release has no version number.")?;
        if release.draft || release.prerelease || !version.pre.is_empty() {
            bail!("GitHub's latest release is not a stable release.");
        }
        Ok(version)
    }

    fn report(running: &Version, latest: &Version, exe: &Path) -> Report {
        // Build metadata doesn't make one version newer than another.
        let (message, upgrade) = match latest.cmp_precedence(running) {
            Ordering::Greater => (
                format!("Copperpour {latest} is available."),
                Some(upgrade_steps(latest, exe)),
            ),
            Ordering::Equal => (format!("Copperpour {running} is the latest version."), None),
            Ordering::Less => (
                format!("Copperpour {running} is newer than the latest release ({latest})."),
                None,
            ),
        };
        Report {
            message,
            release_url: format!("{RELEASES}/tag/v{latest}"),
            upgrade,
        }
    }

    fn upgrade_steps(latest: &Version, exe: &Path) -> Upgrade {
        const RESTART: &str = "Restart KiCad and your AI client.";
        const CLOSE: &str = "Close KiCad and your AI client.";
        const REOPEN: &str = "Reopen KiCad and your AI client.";
        // A running Copperpour can block its own update, and the page that shows these steps is
        // one. The steps go away with its session, so copying and downloading come first.
        const END_SETTINGS: &str = "Close Copperpour Settings if it is open.";
        let upgrade = |steps: &[&str], command, note| Upgrade {
            steps: steps.iter().map(ToString::to_string).collect(),
            command,
            note,
        };
        // Homebrew and WinGet put a link on PATH; the link's target names the package.
        let target = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
        if copperpour_core::installation::is_kicad_pcm_install(&target) {
            let os = std::env::consts::OS;
            return upgrade(
                &[
                    "Look for a Copperpour update in KiCad's Plugin and Content Manager.",
                    "Close your AI client.",
                    END_SETTINGS,
                    "Install the update in Plugin and Content Manager.",
                    "Restart KiCad and reopen your AI client.",
                ],
                None,
                Some(format!(
                    "If step 1 shows no update, download copperpour-pcm-v{latest}-{os}.zip from \
                     the release page before step 2 and select Install from File in step 4."
                )),
            );
        }
        let parts: Vec<_> = target
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect();
        if parts
            .iter()
            .any(|part| part == crate::settings::client_setup::EXTENSION_ID)
        {
            return upgrade(
                &[
                    "Download the .mcpb file for your system from the release page.",
                    END_SETTINGS,
                    "Install the file in Claude Desktop under Settings, Extensions.",
                    "Restart KiCad and Claude Desktop.",
                ],
                None,
                None,
            );
        }
        if let Some(link) = crate::install::homebrew_link_path(&target) {
            // This installation's own brew: PATH may name another prefix's.
            let brew = link.with_file_name("brew").display().to_string();
            let brew = brew.replace('\'', r"'\''");
            let command = format!("'{brew}' upgrade copperpour");
            let mut steps = vec!["Run this command", RESTART];
            if crate::install::homebrew_stable_exe(&target).is_none() {
                // Unlinked: clients start the versioned path that the upgrade removes.
                steps.insert(
                    1,
                    "Connect Copperpour to your AI client again, because the upgrade removes the \
                     old folder.",
                );
            }
            return upgrade(&steps, Some(command), None);
        }
        // WinGet names the folder `<package ID>_<source>`.
        let winget_id = parts.windows(3).find_map(|window| {
            let (id, _) = window[2].split_once('_')?;
            (window[0].eq_ignore_ascii_case("WinGet") && window[1].eq_ignore_ascii_case("Packages"))
                .then_some(id)
        });
        if let Some(id) = winget_id {
            // Without `--exact`, `--id` also matches longer IDs that contain this one.
            let command = format!("winget upgrade --id {id} --exact");
            return upgrade(
                &[
                    "Copy this command",
                    CLOSE,
                    END_SETTINGS,
                    "Run the command.",
                    REOPEN,
                ],
                Some(command),
                None,
            );
        }
        upgrade(
            &[
                "Download the archive for your system from the release page.",
                CLOSE,
                END_SETTINGS,
                &format!("Replace {}.", exe.display()),
                REOPEN,
            ],
            None,
            Some(
                "If you used a package manager or built from source, skip step 1 and update that \
                 way in step 4."
                    .into(),
            ),
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            thread::JoinHandle,
        };

        fn version(text: &str) -> Version {
            Version::parse(text).unwrap()
        }

        /// Answers one request with `response` and returns the request's head.
        fn answer(listener: &TcpListener, response: &str) -> String {
            let (mut socket, _) = listener.accept().unwrap();
            let head = BufReader::new(&socket)
                .lines()
                .map(Result::unwrap)
                .take_while(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            socket.write_all(response.as_bytes()).unwrap();
            head
        }

        fn serve(response: String) -> (String, JoinHandle<String>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/latest", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || answer(&listener, &response));
            (url, server)
        }

        fn http(status: &str, headers: &str, body: &str) -> String {
            format!(
                "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        }

        fn release(tag: &str, draft: bool, prerelease: bool) -> String {
            serde_json::json!({"tag_name": tag, "draft": draft, "prerelease": prerelease})
                .to_string()
        }

        async fn latest(response: String) -> Result<Version> {
            let (url, _server) = serve(response);
            latest_release(&url, TIMEOUT).await
        }

        #[tokio::test]
        async fn the_request_carries_nothing_about_the_user_or_the_build() {
            let (url, server) = serve(http("200 OK", "", &release("v1.2.3", false, false)));
            assert_eq!(
                latest_release(&url, TIMEOUT).await.unwrap(),
                version("1.2.3")
            );
            assert_only_promised_headers(&server.join().unwrap(), "/latest");
        }

        fn assert_only_promised_headers(head: &str, path: &str) {
            let head = head.to_ascii_lowercase();
            let mut lines: Vec<_> = head.lines().collect();
            assert_eq!(lines.remove(0), format!("get {path} http/1.1"));
            lines.retain(|line| !line.starts_with("host: 127.0.0.1:"));
            lines.sort_unstable();
            assert_eq!(
                lines,
                [
                    "accept: application/vnd.github+json",
                    "user-agent: copperpour"
                ]
            );
        }

        #[tokio::test]
        async fn unusable_answers_name_the_reason() {
            for (response, reason) in [
                (http("404 Not Found", "", ""), "404"),
                (http("403 Forbidden", "", ""), "403"),
                (
                    http("403 Forbidden", "X-RateLimit-Remaining: 0\r\n", ""),
                    "limiting requests",
                ),
                (http("429 Too Many Requests", "", ""), "limiting requests"),
                (http("200 OK", "", "<html>"), "not a release"),
                (http("200 OK", "", "{}"), "not a release"),
                (
                    http("200 OK", "", &release("nightly", false, false)),
                    "no version number",
                ),
                (
                    http("200 OK", "", &release("1.2.3", false, false)),
                    "no version number",
                ),
                (
                    http("200 OK", "", &release("v1.2.3", true, false)),
                    "not a stable release",
                ),
                (
                    http("200 OK", "", &release("v1.2.3", false, true)),
                    "not a stable release",
                ),
                (
                    http("200 OK", "", &release("v1.2.3-rc.1", false, false)),
                    "not a stable release",
                ),
                (
                    "HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\n{".to_owned(),
                    "is unreachable",
                ),
            ] {
                let error = latest(response.clone()).await.unwrap_err().to_string();
                assert!(error.contains(reason), "{response}: {error}");
            }
        }

        #[tokio::test]
        async fn a_redirect_is_followed_only_on_the_same_host() {
            let (other, _unused) = serve(http("200 OK", "", &release("v9.9.9", false, false)));
            let error = latest(http("302 Found", &format!("Location: {other}\r\n"), ""))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("302"), "{error}");

            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/latest", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let moved = http("301 Moved Permanently", "Location: /renamed\r\n", "");
                answer(&listener, &moved);
                answer(
                    &listener,
                    &http("200 OK", "", &release("v1.2.3", false, false)),
                )
            });
            assert_eq!(
                latest_release(&url, TIMEOUT).await.unwrap(),
                version("1.2.3")
            );
            assert_only_promised_headers(&server.join().unwrap(), "/renamed");
        }

        #[tokio::test]
        async fn an_absent_or_silent_server_is_a_clean_error() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            // The backlog accepts the connection; nothing answers it.
            let error = latest_release(&url, Duration::from_millis(200))
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .starts_with("GitHub did not answer in time.")
            );
            drop(listener);
            let error = latest_release(&url, TIMEOUT).await.unwrap_err();
            assert!(error.to_string().contains("is unreachable"));
        }

        #[test]
        fn only_a_newer_release_offers_an_upgrade() {
            for (running, latest, message, upgrade) in [
                ("0.9.0", "0.10.0", "0.10.0 is available.", true),
                ("1.0.0-rc.1", "1.0.0", "1.0.0 is available", true),
                ("1.0.0", "1.0.0", "1.0.0 is the latest version", false),
                (
                    "1.0.0",
                    "1.0.0+build.2",
                    "1.0.0 is the latest version",
                    false,
                ),
                (
                    "1.1.0",
                    "1.0.0",
                    "1.1.0 is newer than the latest release (1.0.0)",
                    false,
                ),
                (
                    "1.1.0-rc.1",
                    "1.0.0",
                    "is newer than the latest release",
                    false,
                ),
            ] {
                let report = report(&version(running), &version(latest), Path::new("copperpour"));
                assert!(report.message.contains(message), "{}", report.message);
                assert_eq!(report.upgrade.is_some(), upgrade, "{running} {latest}");
                assert_eq!(
                    report.release_url,
                    format!("https://github.com/Copperpour/Copperpour/releases/tag/v{latest}")
                );
            }
        }

        /// The upgrade steps as the terminal prints them, after the message and the link.
        fn printed(exe: &Path) -> Vec<String> {
            let text = report(&version("1.0.0"), &version("1.2.3"), exe).to_string();
            text.lines().skip(2).map(str::to_owned).collect()
        }

        #[test]
        fn instructions_follow_the_installation() {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();

            let plugin = root.join("com_github_copperpour_copperpour");
            std::fs::create_dir_all(plugin.join("bin")).unwrap();
            std::fs::write(
                plugin.join("plugin.json"),
                include_str!("../../../plugin/plugin.json"),
            )
            .unwrap();
            let exe = plugin.join("bin/copperpour");
            std::fs::write(&exe, "").unwrap();
            let os = std::env::consts::OS;
            let lines = printed(&exe);
            assert_eq!(lines[2], "3. Close Copperpour Settings if it is open.");
            assert_eq!(
                lines[3],
                "4. Install the update in Plugin and Content Manager."
            );
            assert_eq!(lines.len(), 6);
            let zip = format!("copperpour-pcm-v1.2.3-{os}.zip");
            assert!(lines[5].contains(&zip), "{lines:?}");

            let exe =
                root.join("Claude Extensions/local.mcpb.copperpour.copperpour/server/copperpour");
            let lines = printed(&exe);
            assert!(lines[0].contains(".mcpb file"), "{lines:?}");
            assert_eq!(lines[1], "2. Close Copperpour Settings if it is open.");
            assert_eq!(lines.len(), 4);

            let brew = root.join("bin").join("brew");
            assert_eq!(
                printed(&root.join("Cellar/copperpour/1.0.0/bin/copperpour"))[0],
                format!(
                    "1. Run this command: '{}' upgrade copperpour",
                    brew.display()
                )
            );
            assert_eq!(
                printed(&root.join(
                    "Microsoft/WinGet/Packages/Copperpour.Copperpour_Microsoft.Winget.Source_8wekyb3d8bbwe/copperpour.exe"
                )),
                [
                    "1. Copy this command: winget upgrade --id Copperpour.Copperpour --exact",
                    "2. Close KiCad and your AI client.",
                    "3. Close Copperpour Settings if it is open.",
                    "4. Run the command.",
                    "5. Reopen KiCad and your AI client.",
                ]
            );
            // Another formula's keg, and a plain folder.
            for path in ["Cellar/other/1.0.0/bin/copperpour", "tools/copperpour"] {
                let path = root.join(path);
                let lines = printed(&path);
                assert_eq!(lines[2], "3. Close Copperpour Settings if it is open.");
                assert_eq!(lines[3], format!("4. Replace {}.", path.display()));
                assert!(lines[5].contains("package manager"), "{lines:?}");
            }
        }

        #[cfg(unix)]
        #[test]
        fn a_link_on_path_is_followed_to_its_package() {
            let temp = tempfile::tempdir().unwrap();
            let keg = temp.path().join("Cellar/copperpour/1.0.0/bin");
            std::fs::create_dir_all(&keg).unwrap();
            std::fs::write(keg.join("copperpour"), "").unwrap();
            let unlinked = printed(&keg.join("copperpour"));
            assert_eq!(unlinked.len(), 3);
            assert!(
                unlinked[1].starts_with("2. Connect Copperpour to your AI client again"),
                "{unlinked:?}"
            );

            std::fs::create_dir(temp.path().join("bin")).unwrap();
            let link = temp.path().join("bin/copperpour");
            std::os::unix::fs::symlink(keg.join("copperpour"), &link).unwrap();
            let linked = printed(&link);
            assert!(
                linked[0].ends_with("/bin/brew' upgrade copperpour"),
                "{linked:?}"
            );
            assert_eq!(linked[1..], ["2. Restart KiCad and your AI client."]);
        }
    }
}

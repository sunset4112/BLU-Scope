use crate::{VERSION_LABEL, ui::*};
use eframe::egui::*;
use semver::Version;
use std::{
    cmp::Ordering,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

const LATEST: &str = "https://github.com/sunset4112/BLU-Scope/releases/latest";
const TAG_PREFIX: &str = "https://github.com/sunset4112/BLU-Scope/releases/tag/";

#[derive(Debug, PartialEq)]
pub(super) enum CheckError {
    MissingCurl,
    Network,
    InvalidRelease,
}
type Release = Result<Version, CheckError>;

fn parse_release(reply: &str) -> Release {
    let (status, url) = reply.split_once('\n').ok_or(CheckError::InvalidRelease)?;
    if !matches!(status.trim(), "301" | "302" | "303" | "307" | "308") {
        return Err(CheckError::Network);
    }
    let tag = url
        .trim()
        .strip_prefix(TAG_PREFIX)
        .ok_or(CheckError::InvalidRelease)?;
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    let version = Version::parse(tag).map_err(|_| CheckError::InvalidRelease)?;
    if !version.pre.is_empty() {
        return Err(CheckError::InvalidRelease);
    }
    Ok(version)
}

// Only read GitHub's latest-release redirect. Never follow a server-supplied
// URL or download an artifact. The browser button also uses the fixed URL.
fn latest_release() -> Release {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        use std::path::PathBuf;
        let windows = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or(CheckError::MissingCurl)?;
        let mut cmd = Command::new(windows.join("System32").join("curl.exe"));
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("/usr/bin/curl");
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new("curl");
    let output = cmd
        .args([
            "-q", // Ignore per-user curl configuration.
            "--silent",
            "--head",
            "--proto",
            "=https",
            "--connect-timeout",
            "5",
            "--max-time",
            "12",
            "--output",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
            "--write-out",
            "%{http_code}\\n%{redirect_url}",
            "--user-agent",
            concat!("BLU-Scope/", env!("CARGO_PKG_VERSION")),
            LATEST,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                CheckError::MissingCurl
            } else {
                CheckError::Network
            }
        })?;
    if !output.status.success() {
        return Err(CheckError::Network);
    }
    parse_release(std::str::from_utf8(&output.stdout).map_err(|_| CheckError::InvalidRelease)?)
}

enum State {
    Idle,
    Checking(Receiver<Release>),
    Done(Release),
}

pub(super) struct Updates {
    pub(super) open: bool,
    state: State,
    lookup: fn() -> Release,
}

impl Default for Updates {
    fn default() -> Self {
        Self::new(latest_release)
    }
}

impl Updates {
    pub(super) fn new(lookup: fn() -> Release) -> Self {
        Self {
            open: false,
            state: State::Idle,
            lookup,
        }
    }

    pub(super) fn check(&mut self, ctx: &Context) {
        self.open = true;
        if matches!(self.state, State::Checking(_)) {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        let lookup = self.lookup;
        self.state = match thread::Builder::new()
            .name("check-update".into())
            .spawn(move || {
                let _ = sender.send(lookup());
                ctx.request_repaint();
            }) {
            Ok(_) => State::Checking(receiver),
            Err(_) => State::Done(Err(CheckError::Network)),
        };
    }

    pub(super) fn show(&mut self, ctx: &Context) {
        if let State::Checking(receiver) = &self.state {
            match receiver.try_recv() {
                Ok(result) => self.state = State::Done(result),
                Err(TryRecvError::Disconnected) => {
                    self.state = State::Done(Err(CheckError::Network))
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if !self.open {
            return;
        }
        let colors = palette(ctx);
        let mut retry = false;
        Window::new("检查更新")
            .open(&mut self.open)
            .anchor(Align2::CENTER_TOP, [0., 82.])
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.set_width(270.);
                ui.add_space(4.);
                match &self.state {
                    State::Idle => return,
                    State::Checking(_) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("正在连接 GitHub…");
                        });
                        small(ui, format!("当前版本  {VERSION_LABEL}"));
                        return;
                    }
                    State::Done(Ok(latest)) => {
                        let current =
                            Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo version");
                        let (label, ink) = match latest.cmp_precedence(&current) {
                            Ordering::Greater => ("发现新版本", colors.accent),
                            Ordering::Equal => ("已是最新版本", colors.success),
                            Ordering::Less => ("暂无新版本", colors.success),
                        };
                        ui.label(RichText::new(label).font(bold(17.)).color(ink));
                        small(
                            ui,
                            format!("当前  {VERSION_LABEL}    ·    GitHub  v{latest}"),
                        );
                    }
                    State::Done(Err(err)) => {
                        let label = match err {
                            CheckError::MissingCurl => "未找到系统工具 curl",
                            CheckError::Network => "暂时无法连接 GitHub",
                            CheckError::InvalidRelease => "无法识别 GitHub 版本号",
                        };
                        ui.label(RichText::new(label).color(colors.danger));
                        small(ui, format!("当前版本  {VERSION_LABEL}"));
                    }
                }
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    if action(ui, "查看 GitHub 发布页", true).clicked() {
                        ctx.open_url(OpenUrl::new_tab(LATEST));
                    }
                    if matches!(self.state, State::Done(Err(_))) {
                        retry = action(ui, "重试", false).clicked();
                    }
                });
            });
        if retry {
            self.check(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_redirects_use_numeric_release_order() {
        for (tag, order) in [
            ("v0.2.10", Ordering::Greater),
            ("0.2.9", Ordering::Equal),
            ("v0.2.9+ci.2", Ordering::Equal),
            ("v0.1.99", Ordering::Less),
        ] {
            let v = parse_release(&format!("302\n{TAG_PREFIX}{tag}")).unwrap();
            assert_eq!(v.cmp_precedence(&Version::new(0, 2, 9)), order);
        }
    }

    #[test]
    fn errors_and_unrelated_redirects_never_report_success() {
        for s in [
            "",
            "200\n",
            "403\n",
            "302\nhttps://example.org/tag/v1.2.0",
            "302\nhttps://github.com/other/repo/releases/tag/v9.9.9",
        ] {
            assert!(parse_release(s).is_err());
        }
        for tag in [
            "v1.0.0-rc.1",
            "bad",
            "",
            "1.0",
            "v1.2.3/other",
            "v1.2.3?x=1",
        ] {
            assert_eq!(
                parse_release(&format!("302\n{TAG_PREFIX}{tag}")),
                Err(CheckError::InvalidRelease)
            );
        }
    }

    #[test]
    fn reopening_while_checking_keeps_the_request_in_flight() {
        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        let mut updates = Updates {
            open: false,
            state: State::Checking(rx),
            lookup: || panic!("duplicate check"),
        };
        updates.check(&ctx);
        assert!(updates.open);
        tx.send(Ok(Version::new(0, 2, 3))).unwrap();
        updates.open = false;
        updates.show(&ctx);
        assert!(!updates.open);
        assert!(matches!(updates.state, State::Done(Ok(v)) if v == Version::new(0, 2, 3)));
    }

    #[test]
    #[ignore = "explicit live GitHub check"]
    fn github_smoke() {
        let latest = latest_release().expect("GitHub release");
        println!("GitHub latest v{latest}, local {VERSION_LABEL}");
    }
}

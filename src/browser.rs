//! Host URL dispatch, with separate policies for mail links and authorization,
//! and the dispatch of files to the app the system opens them with.

use std::{path::Path, sync::Arc};

type OpenUrl = dyn Fn(&str) -> Result<(), String> + Send + Sync;
type OpenFile = dyn Fn(&Path) -> Result<(), String> + Send + Sync;

const NO_FILE_APPS: &str = "This device can't open files in other apps";

/// The URL service carried by [`crate::PlatformContext`].
///
/// The default uses the system browser, preferring Linux's desktop portal for
/// authorization. Hosts without desktop launchers supply a callback with
/// [`Self::new`], and hosts with a dedicated sign-in session add it with
/// [`Self::with_authorization`]. Clones share the callbacks' state.
///
/// Files, such as a message's attachments, open in the app the system opens
/// them with. The default hands them to the desktop's launcher. A host with
/// its own URL callback opens files only through [`Self::with_files`].
#[derive(Clone, Default)]
pub struct ExternalUrlOpener {
    handler: Option<Arc<OpenUrl>>,
    authorization: Option<Arc<OpenUrl>>,
    files: Option<Arc<OpenFile>>,
}

impl ExternalUrlOpener {
    /// Use a host callback for both external links and browser authorization.
    ///
    /// Mail links call this on the application event loop; authorization calls
    /// it on a worker thread. Hosts must marshal native API calls to their
    /// required thread. Return promptly after handing the URL to the host,
    /// without waiting for the browser to close. Errors are shown to the user;
    /// a failed host callback never falls back to a desktop launcher.
    pub fn new(opener: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static) -> Self {
        Self {
            handler: Some(Arc::new(opener)),
            authorization: None,
            files: None,
        }
    }

    /// Open files with a host callback, which gets the file's absolute path.
    /// It runs on a worker thread and must return once the host has the
    /// file, without waiting for its app to close. Errors are shown to the
    /// user.
    pub fn with_files(
        mut self,
        open: impl Fn(&Path) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.files = Some(Arc::new(open));
        self
    }

    /// Whether files can open in another app here: the host opens them, or
    /// this is a desktop with its launcher.
    pub(crate) fn opens_files(&self) -> bool {
        self.files.is_some() || (cfg!(desktop) && self.handler.is_none())
    }

    /// Open a file in the app the system opens its type with. Blocks for up
    /// to a second while the launcher starts, so call it off the UI thread.
    pub(crate) fn open_file(&self, path: &Path) -> Result<(), String> {
        // A relative path or one like "-x" could read as a launcher option.
        if !path.is_absolute() {
            return Err("The file's location is not a full path".into());
        }
        match (&self.files, &self.handler) {
            (Some(open), _) => open(path),
            (None, None) => open_system_file(path),
            (None, Some(_)) => Err(NO_FILE_APPS.into()),
        }
    }

    /// Open browser authorization in a host session instead, such as iOS's
    /// ASWebAuthenticationSession, which returns the provider's redirect to
    /// the app. Mail links keep the other handler.
    ///
    /// The callback runs on a worker thread with the provider's HTTPS address
    /// and must return once the session has been handed to the host.
    pub fn with_authorization(
        mut self,
        authorize: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.authorization = Some(Arc::new(authorize));
        self
    }

    pub(super) fn open_external(&self, url: &str) -> Result<(), String> {
        match &self.handler {
            Some(opener) => opener(url),
            None => webbrowser::open(url).map_err(|error| error.to_string()),
        }
    }

    /// Open a web page an online service gave, such as a payment page. Only
    /// an HTTPS address opens: another scheme could start any program the
    /// system has registered for it.
    pub(super) fn open_web_page(&self, url: &str) -> Result<(), String> {
        let address =
            url::Url::parse(url).map_err(|_| "The page's address is invalid".to_owned())?;
        if address.scheme() != "https" || address.host_str().is_none() {
            return Err("The page's address isn't an HTTPS address".into());
        }
        self.open_external(address.as_str())
    }

    pub(super) fn open_authorization(&self, url: &str) -> Result<(), String> {
        let address = url::Url::parse(url).map_err(|_| "Sign-in address is invalid".to_owned())?;
        if address.scheme() != "https" || address.host_str().is_none() {
            return Err("Sign-in requires an HTTPS address".into());
        }
        match self.authorization.as_ref().or(self.handler.as_ref()) {
            Some(opener) => opener(address.as_str()),
            None => open_system_authorization(&address),
        }
    }
}

#[cfg(linux_desktop)]
use std::process::{Command, Stdio};

#[cfg(linux_desktop)]
fn quiet_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

#[cfg(linux_desktop)]
fn launch(mut command: Command) -> Result<(), String> {
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    // xdg-open may exit before the browser starts, or live as long as the browser.
    // Detect immediate failures, but never block authorization on a browser exit.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("the launcher exited with {status}")),
            Err(error) => return Err(error.to_string()),
            Ok(None) if std::time::Instant::now() >= deadline => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(());
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(25)),
        }
    }
}

#[cfg(linux_desktop)]
fn open_with_desktop_portal(address: &url::Url) -> Result<(), String> {
    let address = address.clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async move {
        tokio::time::timeout(std::time::Duration::from_secs(5), async move {
            let request = ashpd::desktop::open_uri::OpenFileRequest::default()
                .send_uri(&address)
                .await
                .map_err(|error| error.to_string())?;
            request.response().map_err(|error| error.to_string())
        })
        .await
        .map_err(|_| "desktop portal did not respond".to_owned())?
    })
}

fn open_system_authorization(address: &url::Url) -> Result<(), String> {
    let url = address.as_str();
    #[cfg(linux_desktop)]
    {
        // The portal is the reliable route from AppImages and desktop
        // containers to the user's host browser. Keep command-based fallbacks
        // for minimal desktops that do not run xdg-desktop-portal.
        if open_with_desktop_portal(address).is_ok() {
            return Ok(());
        }
        let mut xdg = quiet_command("xdg-open");
        xdg.arg(url);
        if launch(xdg).is_ok() {
            return Ok(());
        }
        let mut gio = quiet_command("gio");
        gio.args(["open", url]);
        launch(gio).map_err(|_| "Could not open the default browser".into())
    }
    #[cfg(not(linux_desktop))]
    webbrowser::open(url).map_err(|e| e.to_string())
}

/// Hand a file to the desktop: its launcher picks the app for the file's type.
#[cfg(linux_desktop)]
fn open_system_file(path: &Path) -> Result<(), String> {
    // xdg-open reaches the host's apps from Flatpak through the portal and
    // from an AppImage directly. gio is the fallback where it is missing
    // or fails.
    let mut xdg = quiet_command("xdg-open");
    xdg.arg(path);
    let Err(error) = launch(xdg) else {
        return Ok(());
    };
    let mut gio = quiet_command("gio");
    gio.arg("open").arg(path);
    launch(gio).map_err(|_| format!("No app opened it ({error})"))
}

#[cfg(target_os = "macos")]
fn open_system_file(path: &Path) -> Result<(), String> {
    // open(1) returns once Launch Services has the file, and fails when no
    // app opens its type.
    let status = std::process::Command::new("open")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|error| error.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("No app opened it".into())
    }
}

#[cfg(windows)]
fn open_system_file(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    // Windows keeps the files of the Store build in its package's folder, and
    // other apps find them only there. The way through an address drops the
    // `\\?\` of the real path, which many apps don't take.
    let real = std::fs::canonicalize(path)
        .ok()
        .and_then(|path| url::Url::from_file_path(path).ok()?.to_file_path().ok());
    let file = real.as_deref().unwrap_or(path).as_os_str();
    let file: Vec<u16> = file.encode_wide().chain([0]).collect();
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    // SAFETY: `file` and `verb` are live, NUL-terminated UTF-16 strings, and
    // every other pointer argument may be null.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as usize;
    // Values above 32 report success. SE_ERR_NOASSOC is 31.
    match result {
        33.. => Ok(()),
        31 => Err("No app is set to open this type of file".into()),
        _ => Err(std::io::Error::last_os_error().to_string()),
    }
}

#[cfg(not(any(linux_desktop, target_os = "macos", windows)))]
fn open_system_file(_path: &Path) -> Result<(), String> {
    Err(NO_FILE_APPS.into())
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use crate::mail_render_projection::open_email_link;
    use std::sync::Mutex;

    #[test]
    fn mail_links_preserve_allowed_addresses_and_reject_other_schemes() {
        let addresses = Arc::new(Mutex::new(Vec::new()));
        let recorded = addresses.clone();
        let opener = ExternalUrlOpener::new(move |url| {
            recorded.lock().unwrap().push(url.to_owned());
            Ok(())
        });
        let allowed = [
            "http://example.com/path?q=1#part",
            "https://example.com/a%20b?x=1&y=2",
            "HTTPS://example.com/",
            "mailto:person@example.com?subject=Hello%20there",
            "tel:+123456789",
        ];
        for url in allowed {
            open_email_link(&opener, &format!("  {url}\n")).unwrap();
        }
        for url in [
            "",
            "example.com",
            "/relative/path",
            "#fragment",
            "--help",
            "javascript:alert(1)",
            "data:text/html,hello",
            "file:///tmp/message.html",
            "intent://example.com",
            "https://bank.example@phish.example/",
            "https://user:secret@phish.example/login",
            "http://:secret@phish.example/",
            "https://bank.example@phish.example:99999/",
        ] {
            assert!(open_email_link(&opener, url).is_err(), "{url}");
        }
        assert_eq!(*addresses.lock().unwrap(), allowed);
    }

    #[test]
    fn authorization_validates_before_dispatch_for_default_and_custom_openers() {
        let custom = ExternalUrlOpener::new(|_| panic!("invalid authorization reached the host"));
        for opener in [ExternalUrlOpener::default(), custom] {
            for url in [
                "http://example.com/",
                "file:///tmp/test",
                "mailto:person@example.com",
                "javascript:alert(1)",
                "--help",
                "https://",
                "https://[invalid]/",
                "/relative/path",
            ] {
                assert!(opener.open_authorization(url).is_err(), "{url}");
            }
        }
    }

    #[test]
    fn web_pages_open_only_over_https() {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let seen = opened.clone();
        let opener = ExternalUrlOpener::new(move |url| {
            seen.lock().unwrap().push(url.to_owned());
            Ok(())
        });
        assert!(opener.open_web_page("https://pay.example.com/c/1").is_ok());
        for url in [
            "http://pay.example.com/c/1",
            "file:///etc/passwd",
            "ms-msdt:/id",
            "https://",
            "not a url",
        ] {
            assert!(opener.open_web_page(url).is_err(), "{url}");
        }
        assert_eq!(*opened.lock().unwrap(), ["https://pay.example.com/c/1"]);
    }

    #[test]
    fn a_sign_in_session_takes_authorization_but_not_mail_links() {
        let links = Arc::new(Mutex::new(Vec::new()));
        let sessions = Arc::new(Mutex::new(Vec::new()));
        let (recorded_link, recorded_session) = (links.clone(), sessions.clone());
        let opener = ExternalUrlOpener::new(move |url| {
            recorded_link.lock().unwrap().push(url.to_owned());
            Ok(())
        })
        .with_authorization(move |url| {
            recorded_session.lock().unwrap().push(url.to_owned());
            Ok(())
        });
        open_email_link(&opener, "https://example.com/mail").unwrap();
        opener
            .open_authorization("https://example.com/sign-in?state=s")
            .unwrap();
        // Addresses are still checked before the session sees them.
        assert!(opener.open_authorization("http://example.com/").is_err());
        assert_eq!(*links.lock().unwrap(), ["https://example.com/mail"]);
        assert_eq!(
            *sessions.lock().unwrap(),
            ["https://example.com/sign-in?state=s"]
        );
    }

    #[test]
    fn authorization_and_mail_share_the_host_across_threads() {
        let addresses = Arc::new(Mutex::new(Vec::new()));
        let recorded = addresses.clone();
        let opener = ExternalUrlOpener::new(move |url| {
            recorded.lock().unwrap().push(url.to_owned());
            Ok(())
        });
        open_email_link(&opener, "https://example.com/mail").unwrap();
        let worker_opener = opener.clone();
        std::thread::spawn(move || {
            worker_opener
                .open_authorization("HTTPS://EXAMPLE.COM/sign-in?state=a%2Bb&code_challenge=c")
        })
        .join()
        .unwrap()
        .unwrap();
        assert_eq!(
            *addresses.lock().unwrap(),
            [
                "https://example.com/mail",
                "https://example.com/sign-in?state=a%2Bb&code_challenge=c",
            ]
        );
    }

    #[test]
    fn files_go_to_the_host_and_never_to_a_launcher_it_did_not_give() {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let seen = opened.clone();
        let links = ExternalUrlOpener::new(|_| panic!("a file reached the URL callback"));
        // A host with its own links but no file callback opens no files: a
        // desktop launcher is never its fallback.
        assert!(!links.opens_files());
        let file = std::env::temp_dir().join("report.pdf");
        assert!(links.open_file(&file).is_err());
        let files = links.with_files(move |path| {
            seen.lock().unwrap().push(path.to_owned());
            Err("no app for this type".into())
        });
        assert!(files.opens_files());
        assert_eq!(files.open_file(&file), Err("no app for this type".into()));
        // A relative path could read as a launcher option.
        assert!(files.open_file(Path::new("-report.pdf")).is_err());
        assert_eq!(*opened.lock().unwrap(), [file]);
        assert_eq!(ExternalUrlOpener::default().opens_files(), cfg!(desktop));
    }

    #[test]
    fn host_errors_propagate_without_fallback_or_global_registration() {
        let first = ExternalUrlOpener::new(|_| Err("first host unavailable".into()));
        let second = ExternalUrlOpener::new(|_| Err("second host unavailable".into()));
        for (opener, expected) in [
            (first, "first host unavailable"),
            (second, "second host unavailable"),
        ] {
            assert_eq!(
                open_email_link(&opener, "https://example.com/"),
                Err(expected.to_owned())
            );
            assert_eq!(
                opener.open_authorization("https://example.com/"),
                Err(expected.to_owned())
            );
        }
    }
}

#[cfg(all(test, linux_desktop))]
mod tests {
    use super::*;
    #[test]
    fn detects_launcher_failure() {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 3"]);
        assert!(launch(command).is_err());
    }
    #[test]
    fn detects_launcher_success() {
        let mut command = Command::new("sh");
        command.args(["-c", "exit 0"]);
        assert!(launch(command).is_ok());
    }
    #[test]
    fn foreground_browser_does_not_hold_up_authorization() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 2"]);
        let start = std::time::Instant::now();
        assert!(launch(command).is_ok());
        assert!(start.elapsed() < std::time::Duration::from_millis(1800));
    }
}

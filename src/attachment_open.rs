//! Opening an attachment in the app the system opens its type with. The app
//! gets a read-only copy, so it can't change the file of a message or a draft.
//! A file that can run code when it opens asks first, and names its type.
use crate::ExternalUrlOpener;
use crate::documents::{DocumentFuture, run_request};
use std::cell::RefCell;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Weak};

/// What came of opening a file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    /// The system has the file.
    Opened,
    /// The file can run code. It opens only once the user confirms.
    Confirm(Program),
    /// Why the file did not open.
    Failed(String),
}

/// Opens the files of one reader or one draft, one at a time.
pub(crate) struct FileOpener {
    system: ExternalUrlOpener,
    runtime: tokio::runtime::Handle,
    temp_dir: PathBuf,
    current: RefCell<Option<Current>>,
}

/// The file that opens now. Once it is dropped, the file no longer opens.
struct Current {
    _wanted: Arc<()>,
    /// Where the file is, while it waits for the user to confirm it opens.
    asks: Option<PathBuf>,
}

impl FileOpener {
    /// Copies for other apps go below `temp_dir`.
    pub(crate) fn new(
        system: ExternalUrlOpener,
        runtime: tokio::runtime::Handle,
        temp_dir: PathBuf,
    ) -> Rc<Self> {
        Rc::new(Self {
            system,
            runtime,
            temp_dir,
            current: RefCell::default(),
        })
    }

    /// Whether a click can open a file now: other apps open files here, and
    /// no other file is on its way to one.
    pub(crate) fn ready(&self) -> bool {
        self.system.opens_files()
            && self
                .current
                .borrow()
                .as_ref()
                .is_none_or(|current| current.asks.is_some())
    }

    /// Open the file `source` finds, named `name` where the user sees it, and
    /// hand `show` what came of it, unless the opening was cancelled.
    pub(crate) fn open(
        self: &Rc<Self>,
        name: String,
        source: DocumentFuture<PathBuf>,
        show: impl FnOnce(Opening) + 'static,
    ) {
        self.start(Some(name), source, show);
    }

    /// Open the program that asked, now that the user confirmed it.
    pub(crate) fn open_confirmed(self: &Rc<Self>, show: impl FnOnce(Opening) + 'static) {
        if let Some(path) = self.current.take().and_then(|current| current.asks) {
            self.start(None, Box::pin(std::future::ready(Ok(path))), show);
        }
    }

    /// Forget the file that opens or asks.
    pub(crate) fn cancel(&self) {
        self.current.take();
    }

    /// `name` is what to check for a program, or `None` once confirmed.
    fn start(
        self: &Rc<Self>,
        name: Option<String>,
        source: DocumentFuture<PathBuf>,
        show: impl FnOnce(Opening) + 'static,
    ) {
        let wanted = Arc::new(());
        let still_wanted = Arc::downgrade(&wanted);
        self.current.replace(Some(Current {
            _wanted: wanted,
            asks: None,
        }));
        let (system, temp_dir) = (self.system.clone(), self.temp_dir.clone());
        let request: DocumentFuture<Option<(PathBuf, Program)>> = Box::pin({
            let still_wanted = still_wanted.clone();
            async move {
                let path = source.await?;
                let asks = tokio::task::spawn_blocking(move || {
                    if let Some(program) = name.and_then(|name| program(&name, &path)) {
                        return Ok(Some((path, program)));
                    }
                    hand_over(&system, &temp_dir, &path, &still_wanted).map(|()| None)
                })
                .await
                .map_err(|error| error.to_string())??;
                if asks.is_none() {
                    // The second half of a double click opens nothing more.
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                Ok(asks)
            }
        });
        let opener = Rc::downgrade(self);
        run_request(&self.runtime, request, move |result| {
            let Some(opener) = opener.upgrade() else {
                return;
            };
            let Some(wanted) = still_wanted.upgrade() else {
                return;
            };
            let (asks, opening) = match result {
                Ok(None) => (None, Opening::Opened),
                Ok(Some((path, program))) => (Some(path), Opening::Confirm(program)),
                Err(error) => {
                    tracing::warn!(%error, "an attachment did not open");
                    (None, Opening::Failed(error))
                }
            };
            opener.current.replace(asks.map(|path| Current {
                _wanted: wanted,
                asks: Some(path),
            }));
            show(opening);
        });
    }
}

const COPY_PREFIX: &str = "opened-";

/// Give the system a copy of `path`, unless the user moved on meanwhile.
fn hand_over(
    system: &ExternalUrlOpener,
    temp_dir: &Path,
    path: &Path,
    wanted: &Weak<()>,
) -> Result<(), String> {
    let (directory, copy) = copy(path, temp_dir).map_err(|error| error.to_string())?;
    if wanted.strong_count() == 0 {
        return Ok(());
    }
    system.open_file(&copy)?;
    // The app reads the copy from now on. The next start removes it.
    let _ = directory.keep();
    Ok(())
}

/// A read-only copy of `path`, under the same name, in a directory of its own.
fn copy(path: &Path, temp_dir: &Path) -> std::io::Result<(tempfile::TempDir, PathBuf)> {
    std::fs::create_dir_all(temp_dir)?;
    let directory = tempfile::Builder::new()
        .prefix(COPY_PREFIX)
        .tempdir_in(temp_dir)?;
    let copy = directory.path().join(path.file_name().unwrap_or_default());
    // Only the bytes: `fs::copy` would also give the copy the execute bit.
    let mut file = std::fs::File::create_new(&copy)?;
    std::io::copy(&mut std::fs::File::open(path)?, &mut file)?;
    let mut permissions = file.metadata()?.permissions();
    drop(file);
    #[cfg(windows)]
    crate::documents::mark_of_the_web(&copy);
    permissions.set_readonly(true);
    std::fs::set_permissions(&copy, permissions)?;
    Ok((directory, copy))
}

/// Remove the copies that other apps got before this start.
pub(crate) fn remove_copies(temp_dir: &Path) {
    for entry in std::fs::read_dir(temp_dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(COPY_PREFIX) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Extensions of files that run code, or install or mount something that
/// can, when the system opens them.
const PROGRAM_EXTENSIONS: &[&str] = &[
    // Windows programs, installers, scripts and shortcuts.
    "exe com scr pif cpl msi msix msixbundle msp mst msu appx appxbundle appinstaller application",
    "appref-ms bat cmd ps1 ps1xml ps2 ps2xml psc1 psc2 psd1 psm1 msh msh1 msh2 vb vbs vbe vbp js jse",
    "ws wsf wsh wsc sct hta htc msc lnk url website scf shb shs reg inf ins isp chm hlp gadget xll",
    "xbap diagcab settingcontent-ms library-ms search-ms theme themepack ppkg wsb ade adp mde accde",
    // Disk images, which open as drives that can hold programs.
    "iso img vhd vhdx dmg",
    // Programs, installers and shortcuts elsewhere.
    "app pkg mpkg command tool terminal workflow action scpt scptd applescript prefpane saver",
    "inetloc fileloc webloc desktop appimage flatpak flatpakref flatpakrepo snap deb rpm run jar jnlp",
    // Scripts.
    "sh bash zsh ksh csh tcsh fish py pyc pyo pyw pyz pyzw pl rb php lua",
];

/// Why a file asks before it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Program {
    /// Its extension, with the dot and in lower case, is one that runs code.
    Type(String),
    /// Its content or its permissions are a program's.
    Untyped,
}

impl Program {
    /// What the confirmation names: the extension, or "" without one.
    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Type(extension) => extension,
            Self::Untyped => "",
        }
    }
}

/// Whether `path` can run code when it opens. `name` is the name the user
/// sees, which can differ from the stored file's name: both count.
fn program(name: &str, path: &Path) -> Option<Program> {
    let names = [Some(name), path.file_name().and_then(|name| name.to_str())];
    for name in names.into_iter().flatten() {
        if let Some(extension) = program_extension(name) {
            return Some(Program::Type(extension));
        }
    }
    // Drives without permissions, such as most USB sticks, mark every file as
    // a program, so the mark says nothing about a photo or a document.
    let marked = || crate::attachment_controller::file_kind(name, "") == "file" && executable(path);
    (program_content(path) || marked()).then_some(Program::Untyped)
}

fn program_extension(name: &str) -> Option<String> {
    // Windows drops trailing dots and spaces, so "setup.exe ." runs too.
    let name = name.trim_end_matches(['.', ' ']);
    let (_, extension) = name.rsplit_once('.')?;
    let extension = extension.to_ascii_lowercase();
    PROGRAM_EXTENSIONS
        .iter()
        .flat_map(|extensions| extensions.split(' '))
        .any(|program| program == extension)
        .then(|| format!(".{extension}"))
}

/// Whether a file starts as programs do. Linux desktops pick the app by the
/// content where the name doesn't tell.
fn program_content(path: &Path) -> bool {
    let mut start = Vec::new();
    // Where shared-mime-info looks for the class of an installer.
    let read = std::fs::File::open(path).and_then(|file| file.take(8208).read_to_end(&mut start));
    let installer = |class: u8| {
        let class = [
            class, 0x10, 0x0c, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46,
        ];
        start.windows(class.len()).any(|bytes| bytes == class)
    };
    let programs: [&[u8]; 4] = [b"MZ", b"\x7fELF", b"#!", b"[Desktop Entry]"];
    read.is_ok()
        && (programs.iter().any(|program| start.starts_with(program))
            || start.starts_with(b"\xd0\xcf\x11\xe0") && (installer(0x84) || installer(0x86)))
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(_path: &Path) -> bool {
    false
}

/// An event loop that a test turns, with a window for every component.
#[cfg(test)]
pub(crate) mod test_loop {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{EventLoopProxy, Platform, WindowAdapter};
    use std::{cell::Cell, rc::Rc, sync::mpsc, time::Duration};

    type Event = Box<dyn FnOnce() + Send>;
    struct Proxy(mpsc::Sender<Event>);
    impl EventLoopProxy for Proxy {
        fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
            Ok(())
        }
        fn invoke_from_event_loop(&self, event: Event) -> Result<(), slint::EventLoopError> {
            self.0
                .send(event)
                .map_err(|_| slint::EventLoopError::EventLoopTerminated)
        }
    }
    /// Slint first asks for a proxy for the whole process, which only one test
    /// could give. The ones after that are this thread's own.
    struct Looping(mpsc::Sender<Event>, Cell<bool>);
    impl Platform for Looping {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
        fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
            self.1
                .replace(true)
                .then(|| Box::new(Proxy(self.0.clone())) as _)
        }
    }

    pub(crate) struct TestLoop(mpsc::Receiver<Event>);
    impl TestLoop {
        pub(crate) fn install() -> Self {
            let (events, receiver) = mpsc::channel();
            slint::platform::set_platform(Box::new(Looping(events, Cell::default()))).unwrap();
            Self(receiver)
        }

        /// Turns the event loop and `runtime` until `done`.
        pub(crate) fn turn_until(
            &self,
            runtime: &tokio::runtime::Runtime,
            done: impl Fn() -> bool,
        ) {
            for _ in 0..1000 {
                if done() {
                    return;
                }
                runtime.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
                slint::platform::update_timers_and_animations();
                self.0.try_iter().for_each(|event| event());
            }
            panic!("it never happened");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(directory: &tempfile::TempDir, name: &str, content: &[u8]) -> PathBuf {
        let path = directory.path().join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn programs_and_scripts_ask_and_documents_do_not() {
        let directory = tempfile::tempdir().unwrap();
        let cached = file(&directory, "cached", b"data");
        for (name, expected) in [
            ("setup.exe", Some(".exe")),
            ("Installer.MSI", Some(".msi")),
            ("install.sh", Some(".sh")),
            ("app.desktop", Some(".desktop")),
            ("Viewer.AppImage", Some(".appimage")),
            ("report.pyzw", Some(".pyzw")),
            ("Update.appref-ms", Some(".appref-ms")),
            ("link.inetloc", Some(".inetloc")),
            ("game.flatpak", Some(".flatpak")),
            ("invoice.pdf.exe", Some(".exe")),
            ("setup.exe. ", Some(".exe")),
            ("report.pdf", None),
            ("photo.jpeg", None),
            ("README", None),
            ("exe", None),
        ] {
            assert_eq!(
                program(name, &cached).as_ref().map(Program::label),
                expected,
                "{name}"
            );
        }
        // The stored file's own name counts as well as the shown one.
        let stored = file(&directory, "setup.exe", b"data");
        assert_eq!(
            program("setup", &stored),
            Some(Program::Type(".exe".into()))
        );
    }

    #[test]
    fn a_program_without_its_extension_asks() {
        let directory = tempfile::tempdir().unwrap();
        let mut installer = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1".to_vec();
        installer.resize(1104, 0);
        let mut document = installer.clone();
        installer.extend(b"\x84\x10\x0c\0\0\0\0\0\xc0\0\0\0\0\0\0\x46");
        document.extend(b"\x06\x09\x02\0\0\0\0\0\xc0\0\0\0\0\0\0\x46");
        for (content, expected) in [
            (&b"MZ\x90\0"[..], Some(Program::Untyped)),
            (b"\x7fELF\x02", Some(Program::Untyped)),
            (b"#!/bin/sh\n", Some(Program::Untyped)),
            (&installer, Some(Program::Untyped)),
            (&document, None),
            (b"Dear Ada", None),
        ] {
            let path = file(&directory, "Invoice.2027", content);
            assert_eq!(program("Invoice.2027", &path), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_execute_permission_counts_where_the_name_does_not_tell() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        // Some drives give every file the permission.
        for (name, expected) in [("tool", Some(Program::Untyped)), ("photo.jpg", None)] {
            let path = file(&directory, name, b"data");
            assert_eq!(program(name, &path), None);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(program(name, &path), expected);
        }
    }

    #[test]
    fn other_apps_get_a_read_only_copy_until_the_next_start() {
        let directory = tempfile::tempdir().unwrap();
        let original = file(&directory, "report.pdf", b"data");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = opened.clone();
        let system = ExternalUrlOpener::new(|_| panic!("a file reached the URL callback"))
            .with_files(move |path| {
                seen.lock().unwrap().push(path.to_owned());
                Ok(())
            });
        let temp_dir = directory.path().join("tmp");
        let wanted = Arc::new(());
        let still_wanted = Arc::downgrade(&wanted);
        hand_over(&system, &temp_dir, &original, &still_wanted).unwrap();
        let copy = opened.lock().unwrap()[0].clone();
        assert_ne!(copy, original);
        assert_eq!(copy.file_name(), original.file_name());
        assert_eq!(std::fs::read(&copy).unwrap(), b"data");
        assert!(std::fs::metadata(&copy).unwrap().permissions().readonly());
        assert!(!executable(&copy));

        // A file that is no longer wanted does not open.
        drop(wanted);
        hand_over(&system, &temp_dir, &original, &still_wanted).unwrap();
        assert_eq!(opened.lock().unwrap().len(), 1);

        remove_copies(&temp_dir);
        assert_eq!(std::fs::read_dir(&temp_dir).unwrap().count(), 0);
    }
}

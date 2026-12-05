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
    /// The file's name and place, while it waits for the user to confirm it
    /// opens.
    asks: Option<(String, PathBuf)>,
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
        self.start(name, false, source, show);
    }

    /// Open the program that asked, now that the user confirmed it.
    pub(crate) fn open_confirmed(self: &Rc<Self>, show: impl FnOnce(Opening) + 'static) {
        if let Some((name, path)) = self.current.take().and_then(|current| current.asks) {
            self.start(name, true, Box::pin(std::future::ready(Ok(path))), show);
        }
    }

    /// Forget the file that opens or asks.
    pub(crate) fn cancel(&self) {
        self.current.take();
    }

    fn start(
        self: &Rc<Self>,
        name: String,
        confirmed: bool,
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
        let request: DocumentFuture<Option<(String, PathBuf, Program)>> = Box::pin({
            let still_wanted = still_wanted.clone();
            async move {
                let path = source.await?;
                let asks = tokio::task::spawn_blocking(move || {
                    let name = copy_name(&name, &path);
                    if !confirmed && let Some(program) = program(&name, &path) {
                        return Ok(Some((name, path, program)));
                    }
                    hand_over(&system, &temp_dir, &name, &path, &still_wanted).map(|()| None)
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
                Ok(Some((name, path, program))) => (Some((name, path)), Opening::Confirm(program)),
                Err(error) => {
                    tracing::warn!(%error, "an attachment did not open");
                    (None, Opening::Failed(error))
                }
            };
            opener.current.replace(asks.map(|file| Current {
                _wanted: wanted,
                asks: Some(file),
            }));
            show(opening);
        });
    }
}

const COPY_PREFIX: &str = "opened-";

/// The name the other app gets a file under: the one the user sees. The system
/// picks the app by the extension, so without one the stored name counts.
fn copy_name(shown: &str, path: &Path) -> String {
    let name = flectar_mail_core::safe_filename(shown);
    match path.file_name() {
        Some(stored) if Path::new(&name).extension().is_none() => {
            stored.to_string_lossy().into_owned()
        }
        _ => name,
    }
}

/// Give the system a copy of `path` named `name`, unless the user moved on meanwhile.
fn hand_over(
    system: &ExternalUrlOpener,
    temp_dir: &Path,
    name: &str,
    path: &Path,
    wanted: &Weak<()>,
) -> Result<(), String> {
    let (directory, copy) = copy(name, path, temp_dir).map_err(|error| error.to_string())?;
    if wanted.strong_count() == 0 {
        return Ok(());
    }
    system.open_file(&copy)?;
    // The app reads the copy from now on. The next start removes it.
    let _ = directory.keep();
    Ok(())
}

/// A read-only copy of `path`, named `name`, in a directory of its own.
fn copy(name: &str, path: &Path, temp_dir: &Path) -> std::io::Result<(tempfile::TempDir, PathBuf)> {
    std::fs::create_dir_all(temp_dir)?;
    let directory = tempfile::Builder::new()
        .prefix(COPY_PREFIX)
        .tempdir_in(temp_dir)?;
    let copy = directory.path().join(name);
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

/// Remove the copies that other apps got before this start. Apps offer to save
/// beside the file they opened, so a directory that holds anything but the
/// read-only copy is the user's, and stays.
pub(crate) fn remove_copies(temp_dir: &Path) {
    for entry in std::fs::read_dir(temp_dir).into_iter().flatten().flatten() {
        if !entry.file_name().to_string_lossy().starts_with(COPY_PREFIX) {
            continue;
        }
        let directory = entry.path();
        let files: Vec<_> = std::fs::read_dir(&directory)
            .into_iter()
            .flatten()
            .collect();
        if let [Ok(copy)] = &files[..]
            && copy
                .metadata()
                .is_ok_and(|file| file.is_file() && file.permissions().readonly())
        {
            let _ = std::fs::remove_file(copy.path());
        }
        // Only an empty directory goes.
        let _ = std::fs::remove_dir(directory);
    }
}

/// Extensions of files that run code, or install or mount something that
/// can, when the system opens them. Checked against the types that Chromium
/// and shared-mime-info treat as programs.
const PROGRAM_EXTENSIONS: &[&str] = &[
    // Windows programs, installers, scripts and shortcuts.
    "exe com scr pif cpl msi msix msixbundle msp mst msu appx appxbundle appinstaller application",
    "appref-ms bat cmd ps1 ps1xml ps2 ps2xml psc1 psc2 psd1 psm1 msh msh1 msh2 msh1xml msh2xml mshxml",
    "vb vbs vbe vbp vbscript js jse ws wsf wsh wsc sct hta htc htt msc lnk url website scf shb shs reg",
    "inf ins isp inx isu job mof rgs paf u3p chm hlp gadget xll xbap diagcab diagcfg diagpkg rdp iqy",
    "settingcontent-ms appcontent-ms library-ms search-ms searchconnector-ms xrm-ms theme themepack",
    "deskthemepack ppkg wsb vsto vsix vsmacros printerexport webpnp",
    // Access databases and shortcuts to their macros.
    "ade adp mda mdb mde mdt mdw mdz accda accdb accde accdr mad maf mag mam maq mar mas mau mav maw",
    // Disk images, which open as drives that can hold programs.
    "iso img vhd vhdx dmg dmgpart imgpart sparseimage sparsebundle toast dc42 diskcopy42",
    "dvdr ndif udif",
    // Programs, installers, settings and shortcuts elsewhere.
    "app pkg mpkg xip command tool terminal workflow wflow action caction definition service scpt scptd",
    "applescript osas osax prefpane saver seplugin mobileconfig configprofile internetconnect",
    "networkconnect inetloc fileloc webloc atloc ftploc desktop kdelnk appimage flatpak flatpakref",
    "flatpakrepo xdgapp snap deb udeb rpm pet pup slp apk run jar jnlp class swf spl",
    // Add-ons for browsers and LibreOffice.
    "crx xpi oxt",
    // Scripts.
    "sh bash zsh ksh csh tcsh fish nu shar py pyc pyd pyo pyw pyz pyzw pl rb php lua",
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

/// Whether `path` can run code when it opens under `name`.
fn program(name: &str, path: &Path) -> Option<Program> {
    let Some(extension) = Path::new(name).extension() else {
        return (program_content(path) || executable(path)).then_some(Program::Untyped);
    };
    let extension = extension.to_string_lossy().to_ascii_lowercase();
    if PROGRAM_EXTENSIONS
        .iter()
        .flat_map(|extensions| extensions.split(' '))
        .any(|program| program == extension)
    {
        return Some(Program::Type(format!(".{extension}")));
    }
    // The execute permission says nothing here: drives without permissions,
    // such as most USB sticks, give it to every photo and document.
    program_content(path).then_some(Program::Untyped)
}

/// Whether a file starts as programs, their packages and shortcuts do. Linux
/// desktops pick the app by the content where the name doesn't tell, by the
/// rules of shared-mime-info.
fn program_content(path: &Path) -> bool {
    const STARTS: &[&[u8]] = &[
        b"MZ",
        b"\x7fELF",
        // Programs for macOS, and Java classes.
        b"\xcf\xfa\xed\xfe",
        b"\xca\xfe\xba\xbe",
        b"#!",
        b"[Desktop Action",
        b"# Config File",
        b"# KDE Config File",
        b"!<arch>",
        b"\xed\xab\xee\xdb",
        b"flatpak\0",
        b"xdg-app\0",
    ];
    // Anywhere in the first 256 bytes.
    const EARLY: &[&[u8]] = &[b"Desktop Entry]", b"[Flatpak Re", b"<jnlp"];
    // The class of an installer or its patch, in an OLE file.
    const INSTALLERS: &[&[u8]] = &[
        b"\x84\x10\x0c\0\0\0\0\0\xc0\0\0\0\0\0\0\x46",
        b"\x86\x10\x0c\0\0\0\0\0\xc0\0\0\0\0\0\0\x46",
    ];
    let mut start = Vec::new();
    // Where shared-mime-info looks for the class of an installer.
    let read = std::fs::File::open(path).and_then(|file| file.take(8208).read_to_end(&mut start));
    let holds = |bytes: &[u8], any: &[&[u8]]| {
        any.iter()
            .any(|part| bytes.windows(part.len()).any(|window| window == *part))
    };
    read.is_ok()
        && (STARTS.iter().any(|program| start.starts_with(program))
            || holds(&start[..start.len().min(256)], EARLY)
            || start.starts_with(b"\xd0\xcf\x11\xe0") && holds(&start, INSTALLERS))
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
            ("Invoice.vsto", Some(".vsto")),
            ("Photos.sparseimage", Some(".sparseimage")),
            ("Invoice.kdelnk", Some(".kdelnk")),
            ("report.pdf", None),
            ("photo.jpeg", None),
            ("README", None),
            ("exe", None),
        ] {
            assert_eq!(
                program(&copy_name(name, &cached), &cached)
                    .as_ref()
                    .map(Program::label),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn other_apps_see_the_shown_name_and_a_name_without_a_type_gets_the_stored_one() {
        for (shown, stored, expected) in [
            ("Beach.jpg", "shrunk-photo-x1.jpg", "Beach.jpg"),
            ("report.pdf", "target", "report.pdf"),
            ("attachment", "attachment-5.ics", "attachment-5.ics"),
            ("../C:report.pdf", "report.pdf", "_C_report.pdf"),
        ] {
            assert_eq!(copy_name(shown, Path::new(stored)), expected);
        }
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
            (b"\n[Desktop Entry]\n", Some(Program::Untyped)),
            (b"[KDE Desktop Entry]\n", Some(Program::Untyped)),
            (b"# Config File\n", Some(Program::Untyped)),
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
        for (name, expected) in [("tool", Some(Program::Untyped)), ("plan.dwg", None)] {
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
        hand_over(&system, &temp_dir, "Plan.pdf", &original, &still_wanted).unwrap();
        let copy = opened.lock().unwrap()[0].clone();
        assert_ne!(copy, original);
        assert!(copy.ends_with("Plan.pdf"));
        assert_eq!(std::fs::read(&copy).unwrap(), b"data");
        assert!(std::fs::metadata(&copy).unwrap().permissions().readonly());
        assert!(!executable(&copy));

        hand_over(&system, &temp_dir, "Plan.pdf", &original, &still_wanted).unwrap();

        // A file that is no longer wanted does not open.
        drop(wanted);
        hand_over(&system, &temp_dir, "Plan.pdf", &original, &still_wanted).unwrap();
        assert_eq!(opened.lock().unwrap().len(), 2);

        // The next start removes the copy, but not what the user saved beside
        // another one, nor the app's other files.
        let signed = opened.lock().unwrap()[1].with_file_name("Plan signed.pdf");
        let transfer = temp_dir.join("transfer");
        std::fs::create_dir(&transfer).unwrap();
        let export = file(&directory, "tmp/export.pdf", b"data");
        std::fs::write(&signed, b"data").unwrap();
        remove_copies(&temp_dir);
        assert!(!copy.parent().unwrap().exists());
        assert!(signed.exists() && transfer.exists() && export.exists());

        // A writable file alone is the user's as well.
        std::fs::remove_file(signed.with_file_name("Plan.pdf")).unwrap();
        remove_copies(&temp_dir);
        assert!(signed.exists());
    }
}

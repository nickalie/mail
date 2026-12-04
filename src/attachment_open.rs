//! Opening an attachment in the app the system opens its type with. A file
//! that can run code when it opens asks first, and names its type.
use crate::ExternalUrlOpener;
use std::path::{Path, PathBuf};

/// What came of opening a file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    /// The system has the file.
    Opened,
    /// The file can run code. It opens only once the user confirms.
    Confirm(PathBuf, Program),
    /// Why the file did not open.
    Failed(String),
}

/// Open `path`, named `name` where the user sees it, in the app the system
/// opens its type with. A program asks first unless `confirmed`. This blocks
/// while the launcher starts: run it off the UI thread.
pub(crate) fn open(
    opener: &ExternalUrlOpener,
    name: &str,
    path: PathBuf,
    confirmed: bool,
) -> Opening {
    if !confirmed && let Some(program) = program(name, &path) {
        return Opening::Confirm(path, program);
    }
    match opener.open_file(&path) {
        Ok(()) => Opening::Opened,
        Err(error) => Opening::Failed(error),
    }
}

/// Extensions of files that run code, or install or mount something that
/// can, when the system opens them.
const PROGRAM_EXTENSIONS: &[&str] = &[
    // Windows programs, installers and scripts.
    "exe",
    "com",
    "scr",
    "pif",
    "cpl",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "mst",
    "appx",
    "appxbundle",
    "appinstaller",
    "application",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "vb",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "wsc",
    "hta",
    "msc",
    "lnk",
    "url",
    "scf",
    "reg",
    "inf",
    "chm",
    "gadget",
    "xll",
    "xbap",
    "diagcab",
    "settingcontent-ms",
    "library-ms",
    "search-ms",
    // Disk images, which open as drives that can hold programs.
    "iso",
    "img",
    "vhd",
    "vhdx",
    "dmg",
    // Programs and installers elsewhere.
    "app",
    "pkg",
    "mpkg",
    "command",
    "tool",
    "terminal",
    "workflow",
    "scpt",
    "applescript",
    "desktop",
    "appimage",
    "flatpakref",
    "flatpakrepo",
    "snap",
    "deb",
    "rpm",
    "run",
    "jar",
    "jnlp",
    // Scripts.
    "sh",
    "bash",
    "zsh",
    "ksh",
    "csh",
    "fish",
    "py",
    "pyw",
    "pyz",
    "pl",
    "rb",
    "php",
    "lua",
];

/// Why a file asks before it opens: it is of a type that runs code, such as
/// ".exe", or it is marked as a program. `None` for every other file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Program {
    /// The extension, with its dot and in lower case.
    Type(String),
    /// A file with the execute permission and no such extension.
    Marked,
}

impl Program {
    /// What the confirmation names: the extension, or "" for a file marked
    /// as a program.
    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Type(extension) => extension,
            Self::Marked => "",
        }
    }
}

/// Whether `path` can run code when it opens. `name` is the name the user
/// sees, which can differ from the stored file's name: both count.
pub(crate) fn program(name: &str, path: &Path) -> Option<Program> {
    let names = [Some(name), path.file_name().and_then(|name| name.to_str())];
    for name in names.into_iter().flatten() {
        if let Some(extension) = program_extension(name) {
            return Some(Program::Type(extension));
        }
    }
    executable(path).then_some(Program::Marked)
}

fn program_extension(name: &str) -> Option<String> {
    // Windows drops trailing dots and spaces, so "setup.exe ." runs too.
    let name = name.trim_end_matches(['.', ' ']);
    let (_, extension) = name.rsplit_once('.')?;
    let extension = extension.to_ascii_lowercase();
    PROGRAM_EXTENSIONS
        .contains(&extension.as_str())
        .then(|| format!(".{extension}"))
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

    #[test]
    fn programs_and_scripts_ask_and_documents_do_not() {
        let directory = tempfile::tempdir().unwrap();
        for (name, expected) in [
            ("setup.exe", Some(".exe")),
            ("Installer.MSI", Some(".msi")),
            ("run.bat", Some(".bat")),
            ("tool.cmd", Some(".cmd")),
            ("install.sh", Some(".sh")),
            ("app.desktop", Some(".desktop")),
            ("game.jar", Some(".jar")),
            ("Viewer.AppImage", Some(".appimage")),
            ("script.py", Some(".py")),
            ("invoice.pdf.exe", Some(".exe")),
            ("setup.exe. ", Some(".exe")),
            ("report.pdf", None),
            ("photo.jpeg", None),
            ("notes.txt", None),
            ("README", None),
            ("exe", None),
        ] {
            let path = directory.path().join("cached");
            std::fs::write(&path, b"data").unwrap();
            assert_eq!(
                program(name, &path).as_ref().map(Program::label),
                expected,
                "{name}"
            );
        }
        // The stored file's own name counts as well as the shown one.
        let stored = directory.path().join("setup.exe");
        std::fs::write(&stored, b"MZ").unwrap();
        assert_eq!(
            program("setup", &stored),
            Some(Program::Type(".exe".into()))
        );
    }

    #[test]
    fn a_program_opens_only_once_confirmed_and_errors_come_back() {
        let directory = tempfile::tempdir().unwrap();
        let opened = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = opened.clone();
        let opener = ExternalUrlOpener::new(|_| panic!("a file reached the URL callback"))
            .with_files(move |path| {
                seen.lock().unwrap().push(path.to_owned());
                if path.ends_with("broken.odt") {
                    Err("no app for this type".into())
                } else {
                    Ok(())
                }
            });
        let document = directory.path().join("report.pdf");
        let setup = directory.path().join("setup.exe");
        let broken = directory.path().join("broken.odt");
        assert_eq!(
            open(&opener, "report.pdf", document.clone(), false),
            Opening::Opened
        );
        assert_eq!(
            open(&opener, "setup.exe", setup.clone(), false),
            Opening::Confirm(setup.clone(), Program::Type(".exe".into()))
        );
        assert_eq!(opened.lock().unwrap().len(), 1, "a program asks first");
        assert_eq!(
            open(&opener, "setup.exe", setup.clone(), true),
            Opening::Opened
        );
        assert_eq!(
            open(&opener, "broken.odt", broken.clone(), false),
            Opening::Failed("no app for this type".into())
        );
        assert_eq!(*opened.lock().unwrap(), [document, setup, broken]);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_marked_as_a_program_asks() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tool");
        std::fs::write(&path, b"#!/bin/sh\n").unwrap();
        assert_eq!(program("tool", &path), None);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(program("tool", &path), Some(Program::Marked));
        assert_eq!(Program::Marked.label(), "");
        // A directory is not a program, whatever its permissions.
        assert_eq!(program("folder", directory.path()), None);
    }
}

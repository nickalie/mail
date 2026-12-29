//! A click on an attached file, all the way to the launcher of a Linux
//! desktop: the real window, the real opener, and stand-ins for `xdg-open` and
//! `gio`. Each test runs in a process of its own, which finds no other
//! programs, so no real app can start.
use super::*;
use crate::test_loop::TestLoop;
use flectar_mail_core::accounts::credentials::{CredentialStore, Slot};
use flectar_mail_core::error::{CoreError, Result as CoreResult};
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::window::WindowInner;
use slint::platform::{PointerEventButton, WindowEvent};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Where the stand-ins write what they were started with.
const CALLS: &str = "FLECTAR_TEST_LAUNCHER_CALLS";

/// Runs the test `name` again in a process whose only programs are the
/// stand-ins, and gives true there. `xdg-open` fails for "broken" files, and
/// `gio` for all.
fn with_stand_ins(name: &str) -> bool {
    if std::env::var_os(CALLS).is_some() {
        return true;
    }
    let directory = tempfile::tempdir().unwrap();
    let programs = directory.path().join("bin");
    std::fs::create_dir(&programs).unwrap();
    for (program, ending) in [
        ("xdg-open", "case \"$1\" in */broken*) exit 4;; esac"),
        ("gio", "exit 2"),
    ] {
        let path = programs.join(program);
        let script =
            format!("#!/bin/sh\nprintf '%s\\n' {program} \"$@\" >> \"${CALLS}\"\n{ending}\n");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let home = directory.path().join("home");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--nocapture"])
        .arg(format!("attachment_launcher_tests::{name}"))
        .env("PATH", &programs)
        .env(CALLS, directory.path().join("calls"))
        .env("HOME", &home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("1 passed"),
        "{said}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

/// Each line the stand-ins wrote: a program, then its arguments.
fn calls() -> Vec<String> {
    let calls = std::fs::read_to_string(std::env::var_os(CALLS).unwrap()).unwrap_or_default();
    calls.lines().map(str::to_owned).collect()
}

/// The last shown element labelled `label`: a dialog comes after the view.
fn find(app: &AppWindow, label: &str) -> Option<ItemRc> {
    // Drawing also creates what `if` and `for` show.
    app.window().take_snapshot().unwrap();
    let root = ItemRc::new_root(WindowInner::from_pub(app.window()).component());
    let mut last = None;
    root.visit_descendants(|item| {
        if item.is_visible()
            && item
                .accessible_string_property(AccessibleStringProperty::Label)
                .as_deref()
                == Some(label)
        {
            last = Some(item.clone());
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    last
}

fn click(app: &AppWindow, label: &str) {
    let item = find(app, label).unwrap_or_else(|| panic!("{label} is not shown"));
    let geometry = item.geometry();
    let middle = item.map_to_window(geometry.origin) + geometry.size.to_vector() / 2.0;
    let position = slint::LogicalPosition::new(middle.x, middle.y);
    let button = PointerEventButton::Left;
    for event in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed { position, button },
        WindowEvent::PointerReleased { position, button },
    ] {
        app.window().dispatch_event(event);
    }
}

/// The window of the app with one inbox, as a desktop shows it.
fn window() -> AppWindow {
    let app = AppWindow::new().unwrap();
    app.set_startup_ready(true);
    app.set_connected_accounts(ModelRc::new(VecModel::from(vec![AccountRow {
        id: 1,
        email: "fixture@example.test".into(),
        ..Default::default()
    }])));
    app.global::<MotionSettings>().set_enabled(false);
    app.window().set_size(slint::PhysicalSize::new(1280, 900));
    app.show().unwrap();
    app
}

/// A keyring that no password comes out of. It counts how often the user did
/// something after which it can ask for its password again.
#[derive(Default)]
struct ClosedKeyring(AtomicUsize);

impl ClosedKeyring {
    fn closed<T>() -> CoreResult<T> {
        Err(CoreError::CredentialStoreUnavailable("closed".into()))
    }
}

impl CredentialStore for ClosedKeyring {
    fn store(&self, _: i64, _: Slot, _: &str) -> CoreResult<()> {
        Self::closed()
    }
    fn load(&self, _: i64, _: Slot) -> CoreResult<String> {
        Self::closed()
    }
    fn delete(&self, _: i64, _: Slot) -> CoreResult<()> {
        Self::closed()
    }
    fn delete_all(&self, _: i64) -> CoreResult<()> {
        Self::closed()
    }
    fn ask_again(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// The files of a message or a draft: a document, a program, and one that no
/// app opens.
const FILES: [&str; 3] = ["Überblick März 2027 план.pdf", "setup.sh", "broken.odt"];

fn write_files(directory: &Path) -> Vec<PathBuf> {
    let directory = directory.join("original files");
    std::fs::create_dir(&directory).unwrap();
    FILES
        .iter()
        .map(|name| {
            let path = directory.join(name);
            std::fs::write(&path, content(name)).unwrap();
            path
        })
        .collect()
}

fn content(name: &str) -> Vec<u8> {
    [name.as_bytes(), b"\r\n\0\xff end"].concat()
}

/// `xdg-open` got one argument: the full path of a read-only copy of `name`.
fn assert_opened(call: &[String], name: &str, originals: &[PathBuf]) {
    let [program, path] = call else {
        panic!("not one argument: {call:?}");
    };
    let path = Path::new(path);
    assert_eq!(program, "xdg-open");
    assert!(path.is_absolute());
    assert_eq!(path.file_name().unwrap(), name);
    assert!(!originals.iter().any(|original| original == path));
    assert_eq!(std::fs::read(path).unwrap(), content(name));
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o333, 0, "the copy can be written or run");
}

#[test]
fn a_click_on_a_drafts_file_starts_the_default_app() {
    if !with_stand_ins("a_click_on_a_drafts_file_starts_the_default_app") {
        return;
    }
    let events = TestLoop::install();
    let app = window();
    let (runtime, dir, core, state) = reader_window_tests::open_inbox(&app);
    let originals = write_files(dir.path());
    let _composers = composer::install(
        &app,
        &state,
        runtime.handle(),
        documents::default_provider(),
        ExternalUrlOpener::default(),
        dir.path().join("tmp"),
        true,
    );
    let draft = flectar_mail_core::models::SaveDraftArgs {
        draft_id: None,
        account_id: 1,
        from: None,
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: "Plans".into(),
        body_text: "The plans.".into(),
        body_html: None,
        mode: "new".into(),
        in_reply_to_message_id: None,
        in_reply_to_header: None,
        attachments: FILES
            .iter()
            .zip(&originals)
            .map(
                |(name, path)| flectar_mail_core::models::DraftAttachmentIn {
                    file_path: path.to_string_lossy().into_owned(),
                    filename: (*name).into(),
                    mime_type: None,
                },
            )
            .collect(),
        request_read_receipt: false,
        importance: Default::default(),
    };
    let id = runtime
        .block_on(core.file_core().save_draft(draft))
        .unwrap();
    composer::reopen_draft(id);
    let ui = app.global::<ComposerUi>();
    assert!(ui.get_open());

    click(&app, FILES[0]);
    events.turn_until(&runtime, || calls().len() == 2);
    assert_opened(&calls(), FILES[0], &originals);

    // The click opens no second file until the first is on its way.
    let wait = || {
        let start = std::time::Instant::now();
        events.turn_until(&runtime, || start.elapsed() > Duration::from_millis(800));
    };
    wait();
    click(&app, FILES[1]);
    events.turn_until(&runtime, || ui.get_open_confirmation());
    wait();
    assert_eq!(calls().len(), 2, "the program waits for the user");
    click(&app, "Open");
    events.turn_until(&runtime, || calls().len() == 4);
    assert_opened(&calls()[2..], FILES[1], &originals);

    wait();
    click(&app, FILES[2]);
    events.turn_until(&runtime, || ui.get_notice_is_error());
    let calls = calls();
    assert_eq!(
        (&*calls[4], &*calls[6], &*calls[7]),
        ("xdg-open", "gio", "open")
    );
    assert_eq!(calls[5], calls[8]);
    assert_eq!(ui.get_message().key, "Could not open {}: {}");
    assert_eq!(ui.get_message().argument, FILES[2]);
}

#[test]
fn a_click_on_a_messages_file_starts_the_default_app() {
    if !with_stand_ins("a_click_on_a_messages_file_starts_the_default_app") {
        return;
    }
    let events = TestLoop::install();
    let app = window();
    let (runtime, dir, core, state) = reader_window_tests::open_inbox(&app);
    let originals = write_files(dir.path());
    let mut files = Vec::new();
    for (id, (name, path)) in (1..).zip(FILES.iter().zip(&originals)) {
        let path = path.to_string_lossy().into_owned();
        runtime
            .block_on(core.file_core().db.write(move |conn| {
                conn.execute(
                    "INSERT INTO attachments (id,message_id,filename,file_path)
                     VALUES (?1,1,?2,?3)",
                    (id, name, path),
                )?;
                Ok(())
            }))
            .unwrap();
        files.push(flectar_mail_core::models::AttachmentMeta {
            id,
            filename: Some((*name).into()),
            mime_type: None,
            size: Some(content(name).len() as i64),
            is_inline: false,
            in_body: false,
            holds_files: false,
            inside_message: false,
        });
    }
    attachment_controller::register(
        &ReaderRef::main(&app),
        &state,
        runtime.handle(),
        documents::default_provider(),
        ExternalUrlOpener::default(),
        dir.path().join("tmp"),
    );
    state.borrow_mut().messages[0].attachments = files;
    render_current(&app, &state, runtime.handle()).unwrap();
    let ui = app.global::<MailAttachments>();

    click(&app, FILES[0]);
    events.turn_until(&runtime, || ui.get_opening().is_empty());
    assert_opened(&calls(), FILES[0], &originals);

    click(&app, FILES[1]);
    events.turn_until(&runtime, || ui.get_open_confirmation());
    let start = std::time::Instant::now();
    events.turn_until(&runtime, || start.elapsed() > Duration::from_millis(800));
    assert_eq!(calls().len(), 2, "the program waits for the user");
    click(&app, "Open");
    events.turn_until(&runtime, || {
        ui.get_opening().is_empty() && calls().len() == 4
    });
    assert_opened(&calls()[2..], FILES[1], &originals);

    click(&app, FILES[2]);
    events.turn_until(&runtime, || !ui.get_open_error().is_empty());
    assert!(find(&app, "Could not open the file").is_some());
    let calls = calls();
    assert_eq!(
        (&*calls[4], &*calls[6], &*calls[7]),
        ("xdg-open", "gio", "open")
    );
    assert_eq!(calls[5], calls[8]);
}

/// The user said no when the keyring asked for its password. A click on a file
/// that is only on the server lets the keyring ask again, as a download does.
/// No app starts, so this test needs no stand-ins.
#[test]
fn each_click_on_a_messages_file_lets_the_keyring_ask_again() {
    let events = TestLoop::install();
    let app = window();
    let (runtime, dir, _core, state) = reader_window_tests::open_inbox(&app);
    let keyring = Arc::new(ClosedKeyring::default());
    let profile = tempfile::tempdir().unwrap();
    let core = runtime
        .block_on(CoreMailSource::start(
            flectar_mail_core::config::Paths::for_tests(profile.path()),
            keyring.clone(),
            Arc::new(flectar_mail_core::oauth::redirect::LoopbackRedirectBroker::default()),
        ))
        .unwrap();
    reader_window_tests::seed_inbox(&runtime, &core);
    runtime
        .block_on(core.file_core().db.write(|conn| {
            conn.execute(
                "INSERT INTO attachments (id,message_id,filename) VALUES (1,1,'plan.pdf')",
                [],
            )?;
            Ok(())
        }))
        .unwrap();
    state.borrow_mut().core = Some(core);
    attachment_controller::register(
        &ReaderRef::main(&app),
        &state,
        runtime.handle(),
        documents::default_provider(),
        ExternalUrlOpener::new(|_| panic!("a file reached the URL callback"))
            .with_files(|_| panic!("there is no file to open")),
        dir.path().join("tmp"),
    );
    state.borrow_mut().messages[0].attachments = vec![flectar_mail_core::models::AttachmentMeta {
        id: 1,
        filename: Some("plan.pdf".into()),
        mime_type: None,
        size: Some(40),
        is_inline: false,
        in_body: false,
        holds_files: false,
        inside_message: false,
    }];
    render_current(&app, &state, runtime.handle()).unwrap();
    let ui = app.global::<MailAttachments>();
    let asked = || keyring.0.swap(0, Ordering::Relaxed);
    assert_eq!(asked(), 0, "the message only shows");

    for click_number in 1..=2 {
        click(&app, "plan.pdf");
        assert_eq!(asked(), 1, "click {click_number}");
        events.turn_until(&runtime, || !ui.get_open_error().is_empty());
        ui.invoke_command("open-cancelled".into(), "".into());
        assert!(ui.get_open_error().is_empty());
    }
}

/// A winmail.dat that holds the text file `name`: a signature, a key, then
/// attributes, each a level, an id, a length, its data and a checksum.
fn winmail(name: &str, text: &str) -> Vec<u8> {
    let mut bytes = 0x223E_9F78_u32.to_le_bytes().to_vec();
    bytes.extend([1, 0]);
    for (id, data) in [
        (0x0006_9002_u32, vec![0; 14]),
        (0x0001_8010, format!("{name}\0").into_bytes()),
        (0x0006_800F, text.into()),
    ] {
        bytes.push(2);
        bytes.extend(id.to_le_bytes());
        bytes.extend((data.len() as u32).to_le_bytes());
        let sum = data.iter().map(|byte| u16::from(*byte)).sum::<u16>();
        bytes.extend(data);
        bytes.extend(sum.to_le_bytes());
    }
    bytes
}

/// No other app can open a winmail.dat. A click reads the files inside it,
/// which then list in its place.
#[test]
fn a_click_on_a_winmail_dat_starts_no_app() {
    if !with_stand_ins("a_click_on_a_winmail_dat_starts_no_app") {
        return;
    }
    let events = TestLoop::install();
    let app = window();
    let (runtime, dir, core, state) = reader_window_tests::open_inbox(&app);
    let path = dir.path().join("winmail.dat");
    std::fs::write(&path, winmail("notes.txt", "The plans.")).unwrap();
    let path = path.to_string_lossy().into_owned();
    runtime
        .block_on(core.file_core().db.write(move |conn| {
            conn.execute(
                "INSERT INTO attachments (id,message_id,filename,mime_type,file_path)
                 VALUES (1,1,'winmail.dat','application/ms-tnef',?1)",
                [path],
            )?;
            Ok(())
        }))
        .unwrap();
    attachment_controller::register(
        &ReaderRef::main(&app),
        &state,
        runtime.handle(),
        documents::default_provider(),
        ExternalUrlOpener::default(),
        dir.path().join("tmp"),
    );
    state.borrow_mut().messages[0].attachments = vec![flectar_mail_core::models::AttachmentMeta {
        id: 1,
        filename: Some("winmail.dat".into()),
        mime_type: Some("application/ms-tnef".into()),
        size: None,
        is_inline: false,
        in_body: false,
        holds_files: true,
        inside_message: false,
    }];
    render_current(&app, &state, runtime.handle()).unwrap();
    let ui = app.global::<MailAttachments>();

    click(&app, "winmail.dat");
    assert!(ui.get_opening().is_empty(), "it goes to no other app");
    // The app reads it, and the file inside it takes its place.
    let inside = || {
        runtime
            .block_on(core.file_core().db.read(|conn| {
                let mut files =
                    conn.prepare("SELECT filename FROM attachments WHERE parent_id = 1")?;
                let names = files.query_map([], |row| row.get::<_, String>(0))?;
                Ok(names.collect::<Result<Vec<_>, _>>()?)
            }))
            .unwrap()
    };
    events.turn_until(&runtime, || !inside().is_empty());
    assert_eq!(inside(), ["notes.txt"]);
    assert!(!ui.get_open(), "nothing is left to show or save");
    assert!(calls().is_empty());
}

//! A click on an attached file opens it in the app the system opens its type
//! with: in a draft and in the reader, with the mouse and with the keyboard.
//! The reader still previews a file from a button of its own. A file that
//! can run code asks first and names its type, and a file that did not open
//! says why. The app's handlers stand in for the opener: nothing starts.
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::window::WindowInner;
use slint::platform::{
    Key, Platform, PointerEventButton, WindowAdapter, WindowEvent,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use slint::{ComponentHandle, ModelRc, Rgb8Pixel, SharedString, VecModel};
use std::{cell::Cell, cell::RefCell, ops::ControlFlow, rc::Rc, time::Duration};

slint::slint! {
    #[edition = "1.19"]
    #[library_path(look) = "ui/looks/flectar"]
    import { Palette } from "std-widgets.slint";
    import { EmailComposer } from "../ui/components/email-composer.slint";
    import { BoundReadingPane } from "../ui/reader-ui.slint";
    import { AttachmentOpenDialog } from "../ui/dialogs/attachment-open-dialog.slint";
    import { ComposeAttachment } from "../ui/models.slint";
    export { MailAttachments, MailAttachment } from "../ui/models.slint";
    import { AppTheme } from "../ui/design-system.slint";
    export { MotionSettings } from "../ui/design-system.slint";
    export { AccountMailPreferences } from "../ui/components/account-mail-preferences.slint";
    export { MenuCommands } from "../ui/shortcuts.slint";

    export component ComposerHarness inherits Window {
        preferred-width: 900px;
        preferred-height: 640px;
        in property <bool> dark;
        changed dark => { Palette.color-scheme = root.dark ? ColorScheme.dark : ColorScheme.light; }
        in-out property <[ComposeAttachment]> attachments;
        in-out property <bool> open-confirmation;
        in-out property <string> open-name;
        in-out property <string> open-type;
        callback open-attachment(int);
        callback open-attachment-confirmed();
        callback remove-attachment(int);

        EmailComposer {
            width: parent.width;
            height: parent.height;
            open: true;
            selected-account-id: 1;
            to: "ada@example.com";
            subject: "Plans";
            title-color: AppTheme.title;
            body-color: AppTheme.body;
            muted-color: AppTheme.secondary;
            attachments: root.attachments;
            open-confirmation <=> root.open-confirmation;
            open-name: root.open-name;
            open-type: root.open-type;
            open-attachment(index) => { root.open-attachment(index); }
            open-attachment-confirmed => { root.open-attachment-confirmed(); }
            remove-attachment(index) => { root.remove-attachment(index); }
        }
    }

    export component ReaderHarness inherits Window {
        preferred-width: 1000px;
        preferred-height: 720px;
        in property <bool> dark;
        changed dark => { Palette.color-scheme = root.dark ? ColorScheme.dark : ColorScheme.light; }

        BoundReadingPane {
            width: parent.width;
            height: parent.height;
            // A short message, so its files show without scrolling.
            email-content-aspect: 0.1;
        }
        AttachmentOpenDialog {
            width: parent.width;
            height: parent.height;
        }
    }
}

struct Headless {
    window: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }

    fn duration_since_start(&self) -> Duration {
        self.clock.get()
    }
}

struct Screen {
    window: Rc<MinimalSoftwareWindow>,
    clock: Rc<Cell<Duration>>,
}

impl Screen {
    fn new() -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        let clock = Rc::new(Cell::new(Duration::ZERO));
        slint::platform::set_platform(Box::new(Headless {
            window: window.clone(),
            clock: clock.clone(),
        }))
        .unwrap();
        Self { window, clock }
    }

    /// Lets time pass and draws, which also creates what `if` shows.
    fn settle(&self, window: &slint::Window) {
        self.draw(window);
    }

    /// Pictures of the window in light and dark at a desktop's and a phone's
    /// size. For a look at them: FLECTAR_SCREENSHOT_DIR=<folder>.
    fn shoot(&self, window: &slint::Window, name: &str, set_dark: impl Fn(bool)) {
        let Some(folder) = std::env::var_os("FLECTAR_SCREENSHOT_DIR") else {
            return;
        };
        let before = window.size();
        for (size, width, height) in [("desktop", 1000, 720), ("phone", 390, 844)] {
            window.set_size(slint::PhysicalSize::new(width, height));
            for (theme, dark) in [("light", false), ("dark", true)] {
                set_dark(dark);
                self.draw(window);
                let pixels = self.draw(window);
                let bytes = pixels
                    .iter()
                    .flat_map(|pixel| [pixel.r, pixel.g, pixel.b])
                    .collect::<Vec<_>>();
                image::RgbImage::from_raw(width, height, bytes)
                    .unwrap()
                    .save(
                        std::path::Path::new(&folder)
                            .join(format!("attachment-{name}-{size}-{theme}.png")),
                    )
                    .unwrap();
            }
        }
        set_dark(false);
        window.set_size(before);
        self.draw(window);
    }

    fn draw(&self, window: &slint::Window) -> Vec<Rgb8Pixel> {
        self.clock.set(self.clock.get() + Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        let size = window.size();
        let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, size.width as usize);
        });
        pixels
    }

    fn click(&self, window: &slint::Window, item: &ItemRc) {
        let geometry = item.geometry();
        let middle = item.map_to_window(geometry.origin) + geometry.size.to_vector() / 2.0;
        let position = slint::LogicalPosition::new(middle.x, middle.y);
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        window.dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        self.settle(window);
    }

    fn press(&self, window: &slint::Window, key: Key) {
        let text = SharedString::from(key);
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
        self.settle(window);
    }
}

/// The shown element labelled `label` in the window.
fn find(window: &slint::Window, label: &str) -> Option<ItemRc> {
    let root = ItemRc::new_root(WindowInner::from_pub(window).component());
    root.visit_descendants(|item| {
        if item.is_visible()
            && item
                .accessible_string_property(AccessibleStringProperty::Label)
                .as_deref()
                == Some(label)
        {
            ControlFlow::Break(item.clone())
        } else {
            ControlFlow::Continue(())
        }
    })
}

/// The last shown element labelled `label`: a dialog's button, which comes
/// after the view's own buttons of the same name.
fn find_last(window: &slint::Window, label: &str) -> Option<ItemRc> {
    let root = ItemRc::new_root(WindowInner::from_pub(window).component());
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
        ControlFlow::<()>::Continue(())
    });
    last
}

/// Whether some shown text in the window says `text`.
fn shows(window: &slint::Window, text: &str) -> bool {
    let root = ItemRc::new_root(WindowInner::from_pub(window).component());
    root.visit_descendants(|item| {
        let said = item
            .downcast::<i_slint_core::items::SimpleText>()
            .map(|text| text.as_pin_ref().text())
            .or_else(|| {
                item.downcast::<i_slint_core::items::ComplexText>()
                    .map(|text| text.as_pin_ref().text())
            });
        if item.is_visible() && said.as_deref() == Some(text) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_some()
}

fn composer(screen: &Screen) -> ComposerHarness {
    let ui = ComposerHarness::new().unwrap();
    ui.window().set_size(slint::PhysicalSize::new(900, 640));
    ui.global::<MotionSettings>().set_enabled(false);
    ui.global::<AccountMailPreferences>()
        .set_composer_preferences_ready(true);
    ui.set_attachments(ModelRc::new(VecModel::from(vec![
        ComposeAttachment {
            name: "Budget 2027.xlsx".into(),
            format: "XLSX".into(),
            size: "18 KB".into(),
        },
        ComposeAttachment {
            name: "setup.exe".into(),
            format: "EXE".into(),
            size: "2 MB".into(),
        },
    ])));
    ui.show().unwrap();
    screen.settle(ui.window());
    ui
}

#[test]
fn a_click_or_enter_on_a_draft_file_opens_it_and_remove_stays_apart() {
    let screen = Screen::new();
    let ui = composer(&screen);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let removed = Rc::new(Cell::new(0));
    let seen = opened.clone();
    ui.on_open_attachment(move |index| seen.borrow_mut().push(index));
    let count = removed.clone();
    ui.on_remove_attachment(move |_| count.set(count.get() + 1));

    let file = find(ui.window(), "Budget 2027.xlsx").expect("the attached file");
    screen.click(ui.window(), &file);
    assert_eq!(*opened.borrow(), [0], "a click opens the file");

    // The file keeps the focus the click gave it: Enter and Space open it too.
    screen.press(ui.window(), Key::Return);
    screen.press(ui.window(), Key::Space);
    assert_eq!(*opened.borrow(), [0, 0, 0]);

    let setup = find(ui.window(), "setup.exe").expect("the second file");
    screen.click(ui.window(), &setup);
    assert_eq!(*opened.borrow(), [0, 0, 0, 1]);

    // Remove is a button of its own, and opens nothing.
    let remove = find(ui.window(), "Remove attachment").expect("the remove button");
    screen.click(ui.window(), &remove);
    assert_eq!(removed.get(), 1);
    assert_eq!(opened.borrow().len(), 4);
}

#[test]
fn a_draft_program_asks_first_and_names_its_type() {
    let screen = Screen::new();
    let ui = composer(&screen);
    let confirmed = Rc::new(Cell::new(0));
    let count = confirmed.clone();
    ui.on_open_attachment_confirmed(move || count.set(count.get() + 1));
    // The menu bar leaves the message alone until the question has its answer.
    let menus_wait = || ui.global::<MenuCommands>().get_composer_asks();
    assert!(!menus_wait());

    ui.set_open_name("setup.exe".into());
    ui.set_open_type(".exe".into());
    ui.set_open_confirmation(true);
    screen.settle(ui.window());
    assert!(find(ui.window(), "Open this file?").is_some());
    assert!(menus_wait());
    assert!(shows(ui.window(), "setup.exe"));
    assert!(shows(
        ui.window(),
        ".exe files are programs or scripts. Opening one can run code on this device."
    ));

    screen.shoot(ui.window(), "draft-question", |dark| ui.set_dark(dark));

    // Cancel leaves the file closed.
    screen.click(ui.window(), &find_last(ui.window(), "Cancel").unwrap());
    assert!(!ui.get_open_confirmation());
    assert!(!menus_wait());
    assert_eq!(confirmed.get(), 0);

    // A file without a type says so, and Open opens it.
    ui.set_open_type("".into());
    ui.set_open_confirmation(true);
    screen.settle(ui.window());
    assert!(menus_wait());
    assert!(shows(
        ui.window(),
        "The name of this file doesn't show its type. Opening it can run code on this device."
    ));
    screen.click(ui.window(), &find_last(ui.window(), "Open").unwrap());
    assert!(!ui.get_open_confirmation());
    assert!(!menus_wait());
    assert_eq!(confirmed.get(), 1);
}

/// The commands the reader sent to `MailAttachments`: action and value.
type Commands = Rc<RefCell<Vec<(String, String)>>>;

fn reader(screen: &Screen) -> (ReaderHarness, Commands) {
    let ui = ReaderHarness::new().unwrap();
    ui.window().set_size(slint::PhysicalSize::new(1000, 720));
    ui.global::<MotionSettings>().set_enabled(false);
    let files = ui.global::<MailAttachments>();
    files.set_rows(ModelRc::new(VecModel::from(vec![
        MailAttachment {
            id: "41".into(),
            name: "Q3 report.pdf".into(),
            detail: "application/pdf".into(),
            previewable: true,
            kind: "pdf".into(),
            ..Default::default()
        },
        MailAttachment {
            id: "42".into(),
            name: "Site plans.zip".into(),
            detail: "application/zip".into(),
            previewable: false,
            kind: "archive".into(),
            ..Default::default()
        },
    ])));
    let commands = Rc::new(RefCell::new(Vec::new()));
    let seen = commands.clone();
    files.on_command(move |action, value| {
        seen.borrow_mut()
            .push((action.to_string(), value.to_string()))
    });
    ui.show().unwrap();
    screen.settle(ui.window());
    (ui, commands)
}

fn said(commands: &RefCell<Vec<(String, String)>>) -> Vec<(String, String)> {
    commands.borrow_mut().drain(..).collect()
}

fn command(action: &str, value: &str) -> (String, String) {
    (action.to_owned(), value.to_owned())
}

#[test]
fn a_click_or_enter_on_a_message_file_opens_it_and_preview_is_a_button() {
    let screen = Screen::new();
    let (ui, commands) = reader(&screen);

    // A file the app can preview opens in another app too: the click no
    // longer previews it, and no longer only downloads a file it can't.
    let report = find(ui.window(), "Q3 report.pdf").expect("the report");
    screen.click(ui.window(), &report);
    let plans = find(ui.window(), "Site plans.zip").expect("the plans");
    screen.click(ui.window(), &plans);
    assert_eq!(
        said(&commands),
        [command("open", "41"), command("open", "42")]
    );

    screen.press(ui.window(), Key::Return);
    screen.press(ui.window(), Key::Space);
    assert_eq!(
        said(&commands),
        [command("open", "42"), command("open", "42")]
    );

    // The preview is a button of its own, for the files it can show.
    let previews: Vec<_> = {
        let root = ItemRc::new_root(WindowInner::from_pub(ui.window()).component());
        let mut found = Vec::new();
        root.visit_descendants(|item| {
            if item.is_visible()
                && item
                    .accessible_string_property(AccessibleStringProperty::Label)
                    .as_deref()
                    == Some("Preview")
            {
                found.push(item.clone());
            }
            ControlFlow::<()>::Continue(())
        });
        found
    };
    assert_eq!(previews.len(), 1, "only the PDF can be previewed");
    screen.click(ui.window(), &previews[0]);
    assert_eq!(said(&commands), [command("preview", "41")]);

    // While the file gets ready, its row says so.
    ui.global::<MailAttachments>().set_opening("41".into());
    screen.settle(ui.window());
    assert!(shows(ui.window(), "Opening…"));
}

#[test]
fn a_message_program_asks_first_and_a_file_that_did_not_open_says_why() {
    let screen = Screen::new();
    let (ui, commands) = reader(&screen);
    let files = ui.global::<MailAttachments>();

    files.set_open_name("Invoice.pdf.exe".into());
    files.set_open_type(".exe".into());
    files.set_open_confirmation(true);
    screen.settle(ui.window());
    assert!(find(ui.window(), "Open this file?").is_some());
    assert!(shows(ui.window(), "Invoice.pdf.exe"));
    assert!(shows(
        ui.window(),
        ".exe files are programs or scripts. Opening one can run code on this device."
    ));
    screen.shoot(ui.window(), "question", |dark| ui.set_dark(dark));
    screen.click(ui.window(), &find_last(ui.window(), "Open").unwrap());
    assert_eq!(said(&commands), [command("open-confirmed", "")]);

    // Escape answers no.
    files.set_open_confirmation(false);
    screen.settle(ui.window());
    files.set_open_confirmation(true);
    screen.settle(ui.window());
    screen.press(ui.window(), Key::Escape);
    assert_eq!(said(&commands), [command("open-cancelled", "")]);
    files.set_open_confirmation(false);

    files.set_open_name("Site plans.zip".into());
    files.set_open_error("No app opened it".into());
    screen.settle(ui.window());
    assert!(find(ui.window(), "Could not open the file").is_some());
    assert!(shows(ui.window(), "Site plans.zip"));
    assert!(shows(ui.window(), "No app opened it"));
    screen.shoot(ui.window(), "error", |dark| ui.set_dark(dark));
    // Close is its only button, so Tab and Enter close it too.
    screen.press(ui.window(), Key::Tab);
    screen.press(ui.window(), Key::Return);
    assert_eq!(said(&commands), [command("open-cancelled", "")]);
    files.set_open_error("".into());
    screen.settle(ui.window());
    files.set_open_error("No app opened it".into());
    screen.settle(ui.window());
    screen.click(ui.window(), &find_last(ui.window(), "Close").unwrap());
    assert_eq!(said(&commands), [command("open-cancelled", "")]);
}

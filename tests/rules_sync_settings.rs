//! Settings → Rules for accounts that sync their rules with Gmail or
//! Outlook: the rows tell where each rule is, a locked row shows a filter
//! that rules can't express with its Details, the editor tells where Gmail
//! matches differently, turning off a Gmail rule asks first, and the
//! changes of the sync show with Undo.

use flectar_mail::{
    AccountRow, AppWindow, MailRules, MotionSettings, RuleConditionRow, RuleItemLine, RuleRow,
    RuleSyncEntry,
};
use i_slint_core::accessibility::{AccessibilityAction, AccessibleStringProperty};
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::{AccessibleRole, ScrollBehavior};
use i_slint_core::window::WindowInner;
use slint::platform::{
    Key, Platform, WindowAdapter, WindowEvent,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use slint::{ComponentHandle, ModelRc, Rgb8Pixel, SharedString, VecModel};
use std::{cell::RefCell, ops::ControlFlow, rc::Rc};

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

/// The shown elements whose accessible label is exactly `label`, with
/// `role` if given.
fn all_labelled(app: &AppWindow, label: &str, role: Option<AccessibleRole>) -> Vec<ItemRc> {
    let inner = WindowInner::from_pub(app.window());
    let mut found = Vec::new();
    let _ = ItemRc::new_root(inner.component()).visit_descendants(|item| {
        if item.is_visible()
            && role.is_none_or(|role| item.accessible_role() == role)
            && item
                .accessible_string_property(AccessibleStringProperty::Label)
                .as_deref()
                == Some(label)
        {
            found.push(item.clone());
        }
        ControlFlow::<()>::Continue(())
    });
    found
}

/// Whether some shown text is exactly `text`.
fn shows(app: &AppWindow, text: &str) -> bool {
    !all_labelled(app, text, Some(AccessibleRole::Text)).is_empty()
}

fn row(id: i32, name: &str, place: &str, sync: &str) -> RuleRow {
    RuleRow {
        id,
        name: name.into(),
        account: "ana@example.com".into(),
        enabled: true,
        place: place.into(),
        sync: sync.into(),
        ..Default::default()
    }
}

fn entry(id: i32, kind: &str, name: &str, undoable: bool, undone: bool) -> RuleSyncEntry {
    RuleSyncEntry {
        id,
        kind: kind.into(),
        provider: "Gmail".into(),
        name: name.into(),
        account: "ana@example.com".into(),
        time: "09:41".into(),
        undoable,
        undone,
        ..Default::default()
    }
}

fn strings(values: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        values
            .iter()
            .map(|value| SharedString::from(*value))
            .collect::<Vec<_>>(),
    ))
}

#[test]
fn rules_that_sync_show_where_they_are_and_what_changed() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
    let app = AppWindow::new().unwrap();
    // A question over the editor gives the focus back through this.
    flectar_mail::form_focus::connect(&app);
    app.global::<MotionSettings>().set_enabled(false);
    app.window().set_size(slint::PhysicalSize::new(1320, 1000));
    app.set_startup_ready(true);
    app.set_startup_hydrated(true);
    app.set_connected_accounts(ModelRc::new(VecModel::from(vec![AccountRow {
        id: 1,
        email: "ana@example.com".into(),
        ..Default::default()
    }])));
    let rules = app.global::<MailRules>();
    let shown = Rc::new(RefCell::new(0));
    let opened = shown.clone();
    rules.on_page_shown(move || *opened.borrow_mut() += 1);
    let details = Rc::new(RefCell::new(Vec::new()));
    let asked = details.clone();
    rules.on_details(move |id| asked.borrow_mut().push(id));
    let undone = Rc::new(RefCell::new(Vec::new()));
    let undo = undone.clone();
    rules.on_undo_sync(move |id| undo.borrow_mut().push(id));
    let moves = Rc::new(RefCell::new(Vec::new()));
    let moved = moves.clone();
    rules.on_move(move |id, by| moved.borrow_mut().push((id, by)));
    let cancelled = Rc::new(RefCell::new(0));
    let cancel = cancelled.clone();
    rules.on_cancel_turn_off(move || *cancel.borrow_mut() += 1);
    let closes = Rc::new(RefCell::new(0));
    let closed = closes.clone();
    rules.on_close(move || *closed.borrow_mut() += 1);

    let mut locked = row(0, "From: sam@example.org", "", "gmail");
    locked.locked = true;
    rules.set_rows(ModelRc::new(VecModel::from(vec![
        RuleRow {
            first: true,
            ..row(1, "Receipts", "gmail", "gmail")
        },
        row(2, "Newsletters", "waiting", "gmail"),
        row(3, "Codes", "app", ""),
        RuleRow {
            account: "team@example.com".into(),
            last: true,
            ..row(4, "Team", "server", "")
        },
        locked,
    ])));
    rules.set_sync_log(ModelRc::new(VecModel::from(vec![
        entry(9, "deleted", "Receipts", true, false),
        entry(8, "local-newer", "Boss", false, true),
        RuleSyncEntry {
            from_server: 2,
            from_device: 1,
            same: 1,
            ..entry(7, "merged", "", false, false)
        },
    ])));
    app.show().unwrap();
    let draw = || {
        let size = app.window().size();
        slint::platform::update_timers_and_animations();
        window.request_redraw();
        let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, size.width as usize);
        });
        pixels
    };
    app.set_settings_tab("Rules".into());
    app.invoke_open_settings();
    draw();
    assert_eq!(*shown.borrow(), 1, "the page asks for the newest rules");

    // U1: the rows tell where each rule is.
    for caption in [
        "ana@example.com · Synced with Gmail",
        "ana@example.com · Waiting to sync",
        "ana@example.com · On this device",
        "team@example.com · On the server",
        "ana@example.com · Runs on Gmail. Edit it in Gmail.",
    ] {
        assert!(shows(&app, caption), "no caption {caption:?}");
    }
    // The ends of the rules move no further, also with a locked row below.
    for button in [
        "Move Receipts up",
        "Move Receipts down",
        "Move Team up",
        "Move Team down",
    ] {
        all_labelled(&app, button, Some(AccessibleRole::Button))[0]
            .accessible_action(&AccessibilityAction::Default);
    }
    assert_eq!(*moves.borrow(), [(1, 1), (4, -1)]);
    // The locked row has no switch and no Edit, but Details.
    assert!(all_labelled(&app, "From: sam@example.org", Some(AccessibleRole::Switch)).is_empty());
    assert!(all_labelled(&app, "Edit From: sam@example.org", None).is_empty());
    let more = all_labelled(&app, "Details of From: sam@example.org", None);
    assert_eq!(more.len(), 1);
    more[0].accessible_action(&AccessibilityAction::Default);
    assert_eq!(*details.borrow(), [0]);

    // U4: the changes of the sync, with Undo for the one that can.
    let deleted = "Gmail deleted the rule “Receipts”.";
    assert!(shows(&app, "Changes from Gmail and Outlook"));
    assert!(shows(&app, deleted));
    assert!(shows(
        &app,
        "Gmail had another version of “Boss”. Your edit on this device was newer."
    ));
    assert!(shows(
        &app,
        "Synced the rules with Gmail for ana@example.com: 2 from Gmail, 1 from this device, 1 the same on both."
    ));
    assert!(shows(&app, "09:41 · Undone"));
    let undo_buttons = all_labelled(&app, &format!("Undo: {deleted}"), None);
    assert_eq!(undo_buttons.len(), 1, "one entry can be undone");
    assert!(
        all_labelled(
            &app,
            "Undo: Gmail had another version of “Boss”. Your edit on this device was newer.",
            None
        )
        .is_empty()
    );
    undo_buttons[0].accessible_action(&AccessibilityAction::Default);
    assert_eq!(*undone.borrow(), [9]);

    // U1: Details tells what the filter does, and why it stays as it is.
    rules.set_details_name("From: sam@example.org".into());
    rules.set_details_sync("gmail".into());
    rules.set_details_why("forward".into());
    rules.set_details_lines(ModelRc::new(VecModel::from(vec![
        RuleItemLine {
            part: "from".into(),
            value: "sam@example.org".into(),
            except: false,
        },
        RuleItemLine {
            part: "forward".into(),
            value: "me@example.org".into(),
            except: false,
        },
    ])));
    rules.set_details_open(true);
    draw();
    assert!(shows(&app, "Forwards it to me@example.org"));
    assert!(shows(
        &app,
        "Flectar Mail rules can't forward mail, so this stays as it is in Gmail."
    ));
    let screenshots = std::env::var_os("FLECTAR_SCREENSHOT_DIR");
    let sizes = [
        ("desktop", 1320, 1000),
        ("tablet", 768, 1024),
        ("phone", 390, 844),
    ];
    let shoot = |name: &str| {
        let Some(folder) = &screenshots else {
            return;
        };
        for (size, width, height) in sizes {
            app.window()
                .set_size(slint::PhysicalSize::new(width, height));
            for theme in ["light", "dark"] {
                app.set_theme_mode(theme.into());
                draw();
                let pixels = draw();
                let bytes = pixels
                    .iter()
                    .flat_map(|pixel| [pixel.r, pixel.g, pixel.b])
                    .collect::<Vec<_>>();
                image::RgbImage::from_raw(width, height, bytes)
                    .unwrap()
                    .save(
                        std::path::Path::new(folder)
                            .join(format!("rules-sync-{name}-{size}-{theme}.png")),
                    )
                    .unwrap();
            }
        }
        app.window().set_size(slint::PhysicalSize::new(1320, 1000));
        app.set_theme_mode("light".into());
        draw();
    };
    shoot("details");
    rules.set_details_open(false);
    draw();
    shoot("rows");
    // The log, lower on the page.
    if screenshots.is_some() {
        let log = all_labelled(&app, "Changes from Gmail and Outlook", None);
        log[0].try_scroll_into_visible(ScrollBehavior::Instant);
        shoot("log");
    }

    // U2: under a condition of a Gmail account that syncs, how Gmail
    // matches. The note follows the account.
    rules.set_conditions(ModelRc::new(VecModel::from(vec![RuleConditionRow {
        field: 0,
        op: 0,
        value: "shop.example".into(),
        ..Default::default()
    }])));
    rules.set_name("Receipts".into());
    rules.set_editing_id(1);
    rules.set_place("gmail".into());
    rules.set_place_sync("gmail".into());
    rules.set_sync("gmail".into());
    rules.set_stop(true);
    let notes = ModelRc::new(VecModel::from(vec![strings(&["words", "words", ""])]));
    rules.set_condition_notes(notes);
    rules.set_editing(true);
    draw();
    for note in [
        "Gmail matches whole words, not parts of words.",
        "Gmail filters have no names, so the name stays on this device.",
        "Gmail runs every filter that matches, so Stop here works only in Flectar Mail.",
        "Synced with Gmail, so it runs on Gmail and on your other devices that sync with Gmail.",
    ] {
        assert!(shows(&app, note), "no note {note:?}");
    }
    shoot("editor");
    // An IMAP account has no notes.
    rules.set_sync("".into());
    rules.set_condition_notes(ModelRc::default());
    rules.set_place("server".into());
    rules.set_place_sync("".into());
    draw();
    assert!(!shows(
        &app,
        "Gmail matches whole words, not parts of words."
    ));
    assert!(!shows(
        &app,
        "Gmail filters have no names, so the name stays on this device."
    ));
    assert!(shows(
        &app,
        "Runs on the server, so it works while Flectar Mail is closed."
    ));
    rules.set_editing(false);
    draw();

    // U3: turning off a Gmail rule asks, and Cancel leaves it on.
    rules.set_question_name("Receipts".into());
    rules.set_question_sync("gmail".into());
    rules.set_turn_off_open(true);
    draw();
    assert!(shows(&app, "Turn off this rule?"));
    shoot("turn-off");
    let cancel = all_labelled(&app, "Cancel", Some(AccessibleRole::Button));
    assert!(!cancel.is_empty(), "the question has Cancel");
    cancel[0].accessible_action(&AccessibilityAction::Default);
    draw();
    assert_eq!(*cancelled.borrow(), 1);
    assert!(!rules.get_turn_off_open());

    // Escape closes Details, and then Settings.
    let escape = || {
        let text = SharedString::from(Key::Escape);
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        draw();
    };
    // Cancel on a question over the editor gives the focus back to the
    // editor, so Escape closes the editor and not Settings.
    for (delete, question) in [
        (true, "Delete this rule?"),
        (false, "Run this rule on the Inbox?"),
    ] {
        let before = *closes.borrow();
        rules.set_editing(true);
        draw();
        if delete {
            rules.set_delete_open(true);
        } else {
            rules.set_run_open(true);
        }
        draw();
        assert!(shows(&app, question), "no question {question:?}");
        let cancel = all_labelled(&app, "Cancel", Some(AccessibleRole::Button));
        cancel
            .last()
            .expect("the question has Cancel")
            .accessible_action(&AccessibilityAction::Default);
        draw();
        assert!(!shows(&app, question), "Cancel closes {question:?}");
        escape();
        assert_eq!(*closes.borrow(), before + 1, "Escape after {question:?}");
        assert_eq!(app.get_active_view(), "settings");
        rules.set_editing(false);
        draw();
    }
    rules.set_details_open(true);
    draw();
    escape();
    assert!(!rules.get_details_open());
    assert_eq!(app.get_active_view(), "settings");
    escape();
    assert_ne!(app.get_active_view(), "settings");
    app.hide().unwrap();
}

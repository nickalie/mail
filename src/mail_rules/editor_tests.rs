//! The rule editor while an AI agent changes the rule it shows.

use super::*;
use flectar_mail_core::db::repo;
use flectar_mail_core::rule_sync::state::{
    self as rule_state, Link, Local, Origin, ReadOnly, State,
};
use i_slint_core::accessibility::{AccessibilityAction, AccessibleStringProperty};
use i_slint_core::items::AccessibleRole;
use slint::platform::{
    EventLoopProxy, Platform, WindowAdapter,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};

type Task = Box<dyn FnOnce() + Send>;

/// A platform without a screen. It gives `window`, or a new one, and hands
/// the tasks of the UI thread to `tasks`, for a test that runs them.
#[derive(Default)]
struct Headless {
    window: Option<Rc<MinimalSoftwareWindow>>,
    tasks: Option<std::sync::mpsc::Sender<Task>>,
    /// Slint asked for a proxy before. It first asks for one for the whole
    /// process, which only one test could give. The next one is for this
    /// thread alone.
    asked: std::cell::Cell<bool>,
}

struct Proxy(std::sync::mpsc::Sender<Task>);

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, task: Task) -> Result<(), slint::EventLoopError> {
        self.0
            .send(task)
            .map_err(|_| slint::EventLoopError::EventLoopTerminated)
    }
}

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self
            .window
            .clone()
            .unwrap_or_else(|| MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer)))
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        let tasks = self.tasks.clone()?;
        if !self.asked.replace(true) {
            return None;
        }
        Some(Box::new(Proxy(tasks)))
    }
}

fn rule(name: &str) -> MailRule {
    MailRule {
        id: 3,
        account_id: None,
        name: name.into(),
        enabled: true,
        match_all: true,
        conditions: vec![RuleCondition {
            field: RuleField::From,
            header: String::new(),
            op: RuleOp::Contains,
            value: "supplier.example".into(),
            negate: false,
        }],
        actions: vec![RuleAction::MarkRead],
        stop: false,
    }
}

/// The window, with the rules installed, as the app has it before its core
/// is there.
fn installed() -> (AppWindow, tokio::runtime::Runtime, tempfile::TempDir) {
    // Each test of this module runs on its own thread, and sets the
    // platform of that thread.
    let _ = slint::platform::set_platform(Box::new(Headless::default()));
    let app = AppWindow::new().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    install_on(&app, &runtime, &dir, None);
    (app, runtime, dir)
}

/// Installs the rules on `app`, with `core` if it is there.
fn install_on(
    app: &AppWindow,
    runtime: &tokio::runtime::Runtime,
    dir: &tempfile::TempDir,
    core: Option<CoreMailSource>,
) {
    let (favicons, _) = bounded_ui_channel();
    let (avatars, _) = bounded_ui_channel();
    let mut state = InboxState::empty(
        None,
        UiSender::new(favicons, UiWake::new(app.as_weak(), |_| {})),
        None,
        UiSender::new(avatars, UiWake::new(app.as_weak(), |_| {})),
        false,
        false,
        WarmStartCacheWriter::spawn(runtime.handle(), dir.path().join("warm.json")),
    );
    state.core = core;
    install(
        app,
        &Rc::new(RefCell::new(state)),
        runtime.handle(),
        ExternalUrlOpener::new(|_| Ok(())),
    );
}

#[test]
fn an_open_editor_follows_its_rule_until_the_user_edits_it() {
    let (app, _runtime, _dir) = installed();
    let ui = app.global::<MailRules>();
    // The list as it is after something changed the rules.
    let now = |rules: Vec<MailRule>| {
        with_controller(|controller| {
            *controller.rules.borrow_mut() = rules;
            controller.follow(&app, Choices::default());
        });
    };
    let open = |rule: MailRule| {
        with_controller(|controller| {
            *controller.rules.borrow_mut() = vec![rule.clone()];
            controller.show(&app, Choices::default(), Some(rule));
        });
    };

    open(rule("Invoices"));
    now(vec![rule("Bills")]);
    assert_eq!(ui.get_name(), "Bills");
    assert!(ui.get_editing());
    // Deleted, it has nothing to show.
    now(Vec::new());
    assert!(!ui.get_editing());

    // What the user wrote stays.
    open(rule("Invoices"));
    ui.set_name("My invoices".into());
    now(vec![rule("Bills")]);
    assert_eq!(ui.get_name(), "My invoices");
    now(Vec::new());
    assert!(ui.get_editing());

    // A new rule follows none.
    with_controller(|controller| {
        controller.finish(&app);
        controller.show(&app, Choices::default(), None);
    });
    now(Vec::new());
    assert!(ui.get_editing());
}

#[test]
fn an_open_editor_shows_where_its_rule_runs_after_a_pass() {
    let (app, _runtime, _dir) = installed();
    let ui = app.global::<MailRules>();
    let rule = MailRule {
        account_id: Some(1),
        ..rule("Shop")
    };
    with_controller(|controller| {
        *controller.rules.borrow_mut() = vec![rule.clone()];
        controller.show(&app, two_accounts(), Some(rule.clone()));
    });
    assert_ne!(ui.get_place(), "gmail");
    assert_eq!(ui.get_condition_notes().row_count(), 0);
    // The pass links the rule to Gmail, and changes nothing else.
    with_controller(|controller| {
        *controller.syncs.borrow_mut() = gmail_syncs();
        controller.follow(&app, two_accounts());
    });
    assert!(ui.get_editing());
    assert_eq!(ui.get_place(), "gmail");
    assert_eq!(ui.get_place_sync(), "gmail");
    assert_eq!(ui.get_sync(), "gmail");
    assert_eq!(ui.get_condition_notes().row_count(), FIELDS.len());
}

fn account(
    id: i64,
    provider: Provider,
    mail_protocol: MailProtocol,
) -> flectar_mail_core::models::Account {
    flectar_mail_core::models::Account {
        id,
        email: format!("person{id}@example.com"),
        display_name: None,
        name: None,
        avatar_url: None,
        provider,
        auth_kind: flectar_mail_core::models::AuthKind::Oauth2,
        mail_protocol,
        sync_state: String::new(),
        sync_error: None,
        sync_retry_at: None,
        can_create_top_level_mailbox: true,
        server_keeps_mail_days: None,
        caught_up_at: None,
        shared: false,
        read_only: false,
    }
}

/// Gmail account 1 syncs its rules: rule 3 is on Gmail.
fn gmail_syncs() -> Vec<SyncView> {
    vec![SyncView {
        account_id: 1,
        provider: SyncProvider::Gmail,
        personal_microsoft: false,
        rules: vec![flectar_mail_core::rule_sync::view::SyncedRule {
            rule_id: 3,
            place: flectar_mail_core::rule_sync::view::SyncPlace::Synced,
        }],
        read_only: Vec::new(),
    }]
}

/// Gmail account 1, which syncs, and IMAP account 2, which doesn't.
fn two_accounts() -> Choices {
    Choices {
        accounts: vec![
            account(1, Provider::Gmail, MailProtocol::Gmail),
            account(2, Provider::Generic, MailProtocol::Imap),
        ],
        ..Choices::default()
    }
}

#[test]
fn conditions_tell_how_gmail_matches_for_an_account_that_syncs() {
    let (app, _runtime, _dir) = installed();
    let ui = app.global::<MailRules>();
    let synced = MailRule {
        account_id: Some(1),
        ..rule("Shop")
    };
    with_controller(|controller| {
        *controller.syncs.borrow_mut() = gmail_syncs();
        *controller.rules.borrow_mut() = vec![synced.clone()];
        controller.show(&app, two_accounts(), Some(synced.clone()));
    });
    assert_eq!(ui.get_sync(), "gmail");
    assert_eq!(ui.get_place(), "gmail");
    assert_eq!(ui.get_place_sync(), "gmail");
    // From contains: Gmail matches words.
    let notes = ui.get_condition_notes();
    assert_eq!(notes.row_count(), FIELDS.len());
    assert_eq!(notes.row_data(0).unwrap().row_data(0).unwrap(), "words");
    assert!(!ui.get_moves(), "marking read moves nothing");

    // An IMAP account has none.
    with_controller(|controller| controller.choose_account(2));
    assert_eq!(ui.get_sync(), "");
    assert_eq!(ui.get_condition_notes().row_count(), 0);

    // Moving mail tells the editor, for the note of Outlook.
    with_controller(|controller| {
        controller.actions.set_vec(vec![RuleActionRow {
            kind: index_of(&KINDS, &Kind::Archive),
            target: 0,
        }]);
        controller.actions_changed();
    });
    assert!(ui.get_moves());
}

/// The app's loop, as the test runs it: what tasks hand to the UI thread.
struct Loop {
    tasks: std::sync::mpsc::Receiver<Task>,
    window: Rc<MinimalSoftwareWindow>,
}

impl Loop {
    /// Runs the tasks and draws, until `done`.
    fn until(&self, what: &str, done: impl Fn() -> bool) {
        for _ in 0..400 {
            while let Ok(task) = self.tasks.try_recv() {
                task();
            }
            slint::platform::update_timers_and_animations();
            self.window.request_redraw();
            self.window.draw_if_needed(|renderer| {
                let mut pixels = vec![slint::Rgb8Pixel::default(); 1320 * 1000];
                renderer.render(&mut pixels, 1320);
            });
            if done() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{what} never happened");
    }
}

/// The switch of rule `name` in Settings → Rules.
fn switch_of(app: &AppWindow, name: &str) -> Option<i_slint_core::item_tree::ItemRc> {
    let window = i_slint_core::window::WindowInner::from_pub(app.window());
    let mut found = None;
    let _ = i_slint_core::item_tree::ItemRc::new_root(window.component()).visit_descendants(
        |item| -> std::ops::ControlFlow<()> {
            if item.accessible_role() == AccessibleRole::Switch
                && item
                    .accessible_string_property(AccessibleStringProperty::Label)
                    .as_deref()
                    == Some(name)
            {
                found = Some(item.clone());
            }
            std::ops::ControlFlow::Continue(())
        },
    );
    found
}

/// Whether the switch of rule `name` shows the rule on.
fn shows_on(app: &AppWindow, name: &str) -> Option<bool> {
    switch_of(app, name)?
        .accessible_string_property(AccessibleStringProperty::Checked)
        .map(|checked| checked == "true")
}

fn press(app: &AppWindow, name: &str) {
    switch_of(app, name)
        .unwrap()
        .accessible_action(&AccessibilityAction::Default);
}

#[test]
fn the_switch_of_a_rule_follows_the_question_and_the_rule() {
    let (sender, tasks) = std::sync::mpsc::channel();
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless {
        window: Some(window.clone()),
        tasks: Some(sender),
        ..Default::default()
    }))
    .unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = runtime
        .block_on(CoreMailSource::start(
            flectar_mail_core::config::Paths::for_tests(dir.path()),
            Arc::new(
                flectar_mail_core::accounts::credentials::DevelopmentFileCredentialStore::new(
                    dir.path().join("credentials.json"),
                ),
            ),
            Arc::new(flectar_mail_core::oauth::redirect::LoopbackRedirectBroker::default()),
        ))
        .unwrap();
    // Gmail has Shop and a filter that forwards. Boss is new, and not on
    // Gmail yet. The app may not write to Gmail, so no pass reaches it.
    let (shop, boss) = runtime
        .block_on(core.file_core().db.write(|conn| {
            conn.execute(
                "INSERT INTO accounts (id,email,provider,auth_kind,username,incoming_host,incoming_port,smtp_host,smtp_port,created_at,mail_protocol,settings_json)
                 VALUES (1,'ana@example.com','gmail','oauth2','ana','imap.example.com',993,'smtp.example.com',465,0,'gmail','{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"tls\"}}')",
                [],
            )?;
            let save = |name: &str| {
                let rule = MailRule {
                    id: 0,
                    account_id: Some(1),
                    ..rule(name)
                };
                repo::rules::save(conn, &rule, 1)
            };
            let (shop, boss) = (save("Shop")?, save("Boss")?);
            let mut settings = repo::settings::get(conn)?;
            settings.rules_sync_gmail = true;
            repo::settings::set(conn, &settings)?;
            let mut state = State::new(SyncProvider::Gmail, "ana@example.com");
            state.links.push(Link {
                rule_id: shop.id,
                server_id: "F1".into(),
                server: serde_json::json!({}),
                rule: flectar_mail_core::rule_sync::gmail::digest(&shop),
                local: Local::default(),
                origin: Origin::App,
                synced_at: 1,
                sequence: None,
                moving: None,
            });
            state.read_only.push(ReadOnly {
                server_id: "F2".into(),
                item: serde_json::json!({
                    "id": "F2",
                    "criteria": { "from": "sam@example.org" },
                    "action": { "forward": "me@example.org" },
                }),
                why: flectar_mail_core::models::ReadOnlyWhy::Forward,
                place: 0,
            });
            rule_state::write(conn, 1, &state)?;
            Ok((shop.id, boss.id))
        }))
        .unwrap();
    let app = AppWindow::new().unwrap();
    app.window().set_size(slint::PhysicalSize::new(1320, 1000));
    app.global::<crate::MotionSettings>().set_enabled(false);
    app.set_startup_ready(true);
    app.set_startup_hydrated(true);
    app.set_connected_accounts(ModelRc::new(VecModel::from(vec![crate::AccountRow {
        id: 1,
        email: "ana@example.com".into(),
        ..Default::default()
    }])));
    install_on(&app, &runtime, &dir, Some(core.clone()));
    app.show().unwrap();
    app.set_settings_tab("Rules".into());
    app.invoke_open_settings();
    let ui_loop = Loop { tasks, window };
    let on = |id: i64| {
        runtime
            .block_on(core.mail_rules())
            .unwrap()
            .into_iter()
            .find(|rule| rule.id == id)
            .unwrap()
            .enabled
    };
    with_controller(|controller| controller.refresh());
    ui_loop.until("the list", || shows_on(&app, "Boss") == Some(true));
    let ui = app.global::<MailRules>();
    // The locked filter after them is none of the rules to move past.
    let ends = ui
        .get_rows()
        .iter()
        .map(|row| (row.first, row.last, row.locked))
        .collect::<Vec<_>>();
    assert_eq!(
        ends,
        [
            (true, false, false),
            (false, true, false),
            (false, false, true)
        ]
    );

    // Turning off a rule that Gmail has asks, and Cancel turns its switch
    // back on.
    press(&app, "Shop");
    assert!(ui.get_turn_off_open(), "Gmail filters can't be off");
    assert_eq!(ui.get_question_name(), "Shop");
    assert_eq!(ui.get_question_sync(), "gmail");
    assert_eq!(shows_on(&app, "Shop"), Some(false));
    ui.set_turn_off_open(false);
    ui.invoke_cancel_turn_off();
    assert_eq!(shows_on(&app, "Shop"), Some(true));
    assert!(on(shop));

    // Turn off turns the rule off.
    press(&app, "Shop");
    ui.set_turn_off_open(false);
    ui.invoke_confirm_turn_off();
    ui_loop.until("the rule off", || !on(shop));
    ui_loop.until("the row of it", || {
        with_rules(|rules| rules.iter().any(|rule| rule.id == shop && !rule.enabled))
    });
    assert_eq!(shows_on(&app, "Shop"), Some(false));

    // Undo of a change of the sync can turn it on again, and the switch
    // follows.
    runtime
        .block_on(core.set_mail_rule_enabled(shop, true))
        .unwrap();
    with_controller(|controller| controller.refresh());
    ui_loop.until("the switch on", || shows_on(&app, "Shop") == Some(true));

    // Gmail doesn't have Boss yet, so it goes off without a question.
    press(&app, "Boss");
    assert!(!ui.get_turn_off_open());
    ui_loop.until("the other rule off", || !on(boss));
    app.hide().unwrap();
}

/// What the controller has of the rules now.
fn with_rules(test: impl Fn(&[MailRule]) -> bool) -> bool {
    let mut found = false;
    with_controller(|controller| found = test(&controller.rules.borrow()));
    found
}

#[test]
fn a_rule_that_syncs_asks_before_it_is_deleted() {
    let (app, _runtime, _dir) = installed();
    let ui = app.global::<MailRules>();
    let synced = MailRule {
        account_id: Some(1),
        ..rule("Shop")
    };
    with_controller(|controller| {
        *controller.syncs.borrow_mut() = gmail_syncs();
        *controller.rules.borrow_mut() = vec![synced.clone()];
        controller.show(&app, two_accounts(), Some(synced.clone()));
        controller.delete();
    });
    assert!(ui.get_delete_open());
    assert_eq!(ui.get_question_sync(), "gmail");
    // The question goes with the rule and its editor.
    with_controller(|controller| {
        controller.rules.borrow_mut().clear();
        controller.follow(&app, two_accounts());
    });
    assert!(!ui.get_delete_open() && !ui.get_editing());

    // A rule of an account that doesn't sync is deleted as before.
    let here = MailRule {
        id: 4,
        account_id: Some(2),
        ..rule("Club")
    };
    with_controller(|controller| {
        *controller.rules.borrow_mut() = vec![here.clone()];
        controller.show(&app, two_accounts(), Some(here.clone()));
        controller.delete();
    });
    assert!(!ui.get_delete_open());
}

#[test]
fn gmail_and_outlook_open_where_their_users_edit_rules() {
    let page = |provider, account: &str, personal_microsoft| {
        server_page(&Locked {
            provider,
            account: account.into(),
            personal_microsoft,
            item: ReadOnlyItem {
                server_id: "F1".into(),
                name: String::new(),
                why: flectar_mail_core::models::ReadOnlyWhy::Forward,
                rules_before: None,
                lines: Vec::new(),
            },
        })
    };
    assert_eq!(
        page(SyncProvider::Gmail, "ana@example.com", false),
        "https://mail.google.com/mail/?authuser=ana%40example.com#settings/filters"
    );
    assert_eq!(
        page(SyncProvider::Outlook, "sam@hotmail.co.uk", true),
        "https://outlook.live.com/mail/0/options/mail/rules"
    );
    assert_eq!(
        page(SyncProvider::Outlook, "sam@live.example.edu", false),
        "https://outlook.office.com/mail/options/mail/rules"
    );
}

/// A core on the data of `dir`, as the app starts it.
fn start_core(runtime: &tokio::runtime::Runtime, dir: &tempfile::TempDir) -> CoreMailSource {
    runtime
        .block_on(CoreMailSource::start(
            flectar_mail_core::config::Paths::for_tests(dir.path()),
            Arc::new(
                flectar_mail_core::accounts::credentials::DevelopmentFileCredentialStore::new(
                    dir.path().join("credentials.json"),
                ),
            ),
            Arc::new(flectar_mail_core::oauth::redirect::LoopbackRedirectBroker::default()),
        ))
        .unwrap()
}

/// The shown element with accessible label `label` and `role`.
fn shown(
    app: &AppWindow,
    label: &str,
    role: AccessibleRole,
) -> Option<i_slint_core::item_tree::ItemRc> {
    let window = i_slint_core::window::WindowInner::from_pub(app.window());
    let mut found = None;
    let _ = i_slint_core::item_tree::ItemRc::new_root(window.component()).visit_descendants(
        |item| -> std::ops::ControlFlow<()> {
            if item.is_visible()
                && item.accessible_role() == role
                && item
                    .accessible_string_property(AccessibleStringProperty::Label)
                    .as_deref()
                    == Some(label)
            {
                found = Some(item.clone());
                return std::ops::ControlFlow::Break(());
            }
            std::ops::ControlFlow::Continue(())
        },
    );
    found
}

/// Whether the switch `label` of the sync shows, and whether it is on.
fn sync_switch(app: &AppWindow, label: &str) -> Option<bool> {
    shown(app, label, AccessibleRole::Switch).map(|item| {
        item.accessible_string_property(AccessibleStringProperty::Checked)
            .as_deref()
            == Some("true")
    })
}

/// Clicks the middle of the switch `label` with the pointer.
fn click_switch(app: &AppWindow, label: &str) {
    let item = shown(app, label, AccessibleRole::Switch).unwrap();
    let size = item.geometry().size;
    let at = item.map_to_window(item.geometry().origin);
    let position = slint::LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.);
    for event in [
        slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Left,
        },
        slint::platform::WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Left,
        },
    ] {
        app.window().dispatch_event(event);
    }
}

/// The kinds of the notices of the page.
fn notice_kinds(app: &AppWindow) -> Vec<String> {
    app.global::<MailRules>()
        .get_notices()
        .iter()
        .map(|notice| format!("{} {}", notice.account, notice.kind))
        .collect()
}

const ALLOW_GMAIL: &str = "To sync rules with Gmail for ana@example.com, Google asks you to let \
     Flectar Mail change Gmail settings.";

/// Tells the window about the first `count` accounts of the test, as the
/// app does when an account is added.
fn connected(app: &AppWindow, count: usize) {
    let accounts = ["me@mail.example", "ana@example.com", "sam@example.com"]
        .into_iter()
        .zip(1..)
        .take(count)
        .map(|(email, id)| crate::AccountRow {
            id,
            email: email.into(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    app.set_connected_accounts(ModelRc::new(VecModel::from(accounts)));
}

#[test]
fn the_switches_of_the_sync_turn_the_core_and_keep_after_a_restart() {
    let (sender, tasks) = std::sync::mpsc::channel();
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless {
        window: Some(window.clone()),
        tasks: Some(sender),
        ..Default::default()
    }))
    .unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = start_core(&runtime, &dir);
    let add = |core: &CoreMailSource, sql: &'static str| {
        runtime
            .block_on(core.file_core().db.write(move |conn| {
                conn.execute_batch(sql)?;
                Ok(())
            }))
            .unwrap();
    };
    // An IMAP account with one rule.
    add(
        &core,
        "INSERT INTO accounts (id,email,provider,auth_kind,username,incoming_host,incoming_port,smtp_host,smtp_port,created_at,mail_protocol,settings_json)
         VALUES (1,'me@mail.example','generic','password','me','imap.example.com',993,'smtp.example.com',465,0,'imap','{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"tls\"}}');",
    );
    let save = |core: &CoreMailSource, account: i64, name: &str| {
        let rule = MailRule {
            id: 0,
            account_id: Some(account),
            ..rule(name)
        };
        runtime
            .block_on(
                core.file_core()
                    .db
                    .write(move |conn| repo::rules::save(conn, &rule, 1)),
            )
            .unwrap()
    };
    save(&core, 1, "Club");
    let app = AppWindow::new().unwrap();
    app.window().set_size(slint::PhysicalSize::new(1320, 1000));
    app.global::<crate::MotionSettings>().set_enabled(false);
    app.set_startup_ready(true);
    app.set_startup_hydrated(true);
    install_on(&app, &runtime, &dir, Some(core.clone()));
    connected(&app, 1);
    app.show().unwrap();
    app.set_settings_tab("Rules".into());
    app.invoke_open_settings();
    let ui_loop = Loop { tasks, window };
    let ui = app.global::<MailRules>();
    let switches = |core: &CoreMailSource| {
        runtime
            .block_on(core.file_core().rules_sync_switches())
            .unwrap()
    };
    let rule_names = |core: &CoreMailSource| {
        runtime
            .block_on(core.mail_rules())
            .unwrap()
            .into_iter()
            .map(|rule| rule.name)
            .collect::<Vec<_>>()
    };

    // No Gmail and no Outlook account: no switch.
    with_controller(|controller| controller.refresh());
    ui_loop.until("the rows", || ui.get_rows().row_count() > 0);
    let rows = ui
        .get_rows()
        .iter()
        .map(|row| row.name.to_string())
        .collect::<Vec<_>>();
    assert_eq!(rows, ["Club"]);
    ui_loop.until("the rule of the IMAP account", || {
        shows_on(&app, "Club").is_some()
    });
    assert_eq!(sync_switch(&app, "Sync with Gmail"), None);
    assert_eq!(sync_switch(&app, "Sync with Outlook"), None);

    // A Gmail account: only the Gmail switch, off.
    add(
        &core,
        "INSERT INTO accounts (id,email,provider,auth_kind,username,incoming_host,incoming_port,smtp_host,smtp_port,created_at,mail_protocol,settings_json)
         VALUES (2,'ana@example.com','gmail','oauth2','ana','imap.example.com',993,'smtp.example.com',465,0,'gmail','{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"tls\"}}');",
    );
    save(&core, 2, "Shop");
    connected(&app, 2);
    with_controller(|controller| controller.refresh());
    ui_loop.until("the Gmail switch", || {
        sync_switch(&app, "Sync with Gmail").is_some()
    });
    assert_eq!(sync_switch(&app, "Sync with Gmail"), Some(false));
    assert_eq!(sync_switch(&app, "Sync with Outlook"), None);
    assert_eq!(ui.get_gmail_accounts(), "ana@example.com");

    // An Outlook account too: both switches, off.
    add(
        &core,
        "INSERT INTO accounts (id,email,provider,auth_kind,username,incoming_host,incoming_port,smtp_host,smtp_port,created_at,mail_protocol,settings_json)
         VALUES (3,'sam@example.com','microsoft','oauth2','sam','outlook.office365.com',993,'smtp.office365.com',587,0,'imap','{\"connection\":{\"incomingSecurity\":\"tls\",\"smtpSecurity\":\"starttls\"}}');",
    );
    connected(&app, 3);
    with_controller(|controller| controller.refresh());
    ui_loop.until("the Outlook switch", || {
        sync_switch(&app, "Sync with Outlook").is_some()
    });
    assert_eq!(sync_switch(&app, "Sync with Gmail"), Some(false));
    assert_eq!(sync_switch(&app, "Sync with Outlook"), Some(false));
    assert_eq!(ui.get_outlook_accounts(), "sam@example.com");
    let off = switches(&core);
    assert!(!off.gmail && !off.outlook);
    assert!(notice_kinds(&app).is_empty(), "{:?}", notice_kinds(&app));
    let names = rule_names(&core);

    // The user clicks the Gmail switch: the core turns the sync on, and
    // the account asks for the permission. The Outlook switch stays off.
    click_switch(&app, "Sync with Gmail");
    ui_loop.until("the sync on in the core", || switches(&core).gmail);
    ui_loop.until("the Allow notice", || {
        shown(&app, ALLOW_GMAIL, AccessibleRole::Text).is_some()
    });
    assert_eq!(notice_kinds(&app), ["ana@example.com sync-allow"]);
    assert!(shown(&app, "Allow", AccessibleRole::Button).is_some());
    assert_eq!(sync_switch(&app, "Sync with Gmail"), Some(true));
    assert_eq!(sync_switch(&app, "Sync with Outlook"), Some(false));
    assert!(!switches(&core).outlook);
    assert_eq!(rule_names(&core), names);

    // Off: no Allow notice of the sync, and the rules stay. The core test
    // `the_gmail_switch_off_calls_nothing_and_keeps_the_rules` checks that
    // the one-way push asks for nothing: this account has no size rule.
    click_switch(&app, "Sync with Gmail");
    ui_loop.until("the sync off in the core", || !switches(&core).gmail);
    ui_loop.until("no notice", || notice_kinds(&app).is_empty());
    assert_eq!(sync_switch(&app, "Sync with Gmail"), Some(false));
    assert!(shown(&app, ALLOW_GMAIL, AccessibleRole::Text).is_none());
    assert_eq!(rule_names(&core), names);
    ui_loop.until("the row of the Gmail rule", || {
        shows_on(&app, "Shop") == Some(true)
    });

    // On again: it asks for the permission again.
    click_switch(&app, "Sync with Gmail");
    ui_loop.until("the sync on again", || switches(&core).gmail);
    ui_loop.until("the Allow notice again", || {
        notice_kinds(&app) == ["ana@example.com sync-allow"]
    });

    // A restart of the app: the switches show as they were, and the
    // account still asks.
    app.hide().unwrap();
    drop(core);
    let core = start_core(&runtime, &dir);
    let app = AppWindow::new().unwrap();
    app.window().set_size(slint::PhysicalSize::new(1320, 1000));
    app.global::<crate::MotionSettings>().set_enabled(false);
    app.set_startup_ready(true);
    app.set_startup_hydrated(true);
    install_on(&app, &runtime, &dir, Some(core.clone()));
    connected(&app, 3);
    app.show().unwrap();
    app.set_settings_tab("Rules".into());
    app.invoke_open_settings();
    with_controller(|controller| controller.refresh());
    ui_loop.until("the switches after the restart", || {
        sync_switch(&app, "Sync with Gmail") == Some(true)
    });
    assert_eq!(sync_switch(&app, "Sync with Outlook"), Some(false));
    assert_eq!(notice_kinds(&app), ["ana@example.com sync-allow"]);
    assert_eq!(rule_names(&core), names);
    app.hide().unwrap();
}

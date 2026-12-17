//! The rule editor while an AI agent changes the rule it shows.

use super::*;
use slint::platform::{
    Platform, WindowAdapter,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};

struct Headless;

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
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
    let _ = slint::platform::set_platform(Box::new(Headless));
    let app = AppWindow::new().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (favicons, _) = bounded_ui_channel();
    let (avatars, _) = bounded_ui_channel();
    let state = InboxState::empty(
        None,
        UiSender::new(favicons, UiWake::new(app.as_weak(), |_| {})),
        None,
        UiSender::new(avatars, UiWake::new(app.as_weak(), |_| {})),
        false,
        false,
        WarmStartCacheWriter::spawn(runtime.handle(), dir.path().join("warm.json")),
    );
    install(
        &app,
        &Rc::new(RefCell::new(state)),
        runtime.handle(),
        ExternalUrlOpener::new(|_| Ok(())),
    );
    (app, runtime, dir)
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
    with_controller(|controller| controller.show(&app, Choices::default(), None));
    now(Vec::new());
    assert!(ui.get_editing());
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
    }
}

/// Gmail account 1 syncs its rules: rule 3 is on Gmail.
fn gmail_syncs() -> Vec<SyncView> {
    vec![SyncView {
        account_id: 1,
        provider: SyncProvider::Gmail,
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

#[test]
fn turning_off_a_gmail_rule_asks_and_cancel_keeps_it_on() {
    let (app, _runtime, _dir) = installed();
    let ui = app.global::<MailRules>();
    let synced = MailRule {
        account_id: Some(1),
        ..rule("Shop")
    };
    let here = MailRule {
        id: 4,
        account_id: Some(2),
        ..rule("Club")
    };
    let row = |rule: &MailRule, sync: &str| RuleRow {
        id: i32::try_from(rule.id).unwrap(),
        name: rule.name.as_str().into(),
        enabled: true,
        sync: sync.into(),
        ..Default::default()
    };
    with_controller(|controller| {
        *controller.syncs.borrow_mut() = gmail_syncs();
        *controller.rules.borrow_mut() = vec![synced.clone(), here.clone()];
        controller
            .rows
            .set_vec(vec![row(&synced, "gmail"), row(&here, "")]);
        controller.toggle(3, false);
    });
    assert!(ui.get_turn_off_open(), "Gmail filters can't be off");
    assert_eq!(ui.get_question_name(), "Shop");
    assert_eq!(ui.get_question_sync(), "gmail");
    ui.set_turn_off_open(false);
    with_controller(|controller| {
        controller.cancel_turn_off();
        assert_eq!(controller.turning_off.get(), 0);
        assert!(controller.rules.borrow()[0].enabled);
        assert!(controller.rows.row_data(0).unwrap().enabled);
    });

    // A rule that doesn't sync goes off without a question.
    with_controller(|controller| controller.toggle(4, false));
    assert!(!ui.get_turn_off_open());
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
    ui.set_delete_open(false);

    // A rule of an account that doesn't sync is deleted as before.
    let here = MailRule {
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
    assert_eq!(
        server_page(SyncProvider::Gmail, "ana@example.com"),
        "https://mail.google.com/mail/?authuser=ana%40example.com#settings/filters"
    );
    assert_eq!(
        server_page(SyncProvider::Outlook, "sam@hotmail.co.uk"),
        "https://outlook.live.com/mail/0/options/mail/rules"
    );
    assert_eq!(
        server_page(SyncProvider::Outlook, "sam@work.example"),
        "https://outlook.office.com/mail/options/mail/rules"
    );
}

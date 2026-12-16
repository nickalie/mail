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

#[test]
fn an_open_editor_follows_its_rule_until_the_user_edits_it() {
    slint::platform::set_platform(Box::new(Headless)).unwrap();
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

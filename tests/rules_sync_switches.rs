//! Settings → Rules: the switches of the sync of rules with Gmail and
//! Outlook. A switch shows only for a provider of the accounts on this
//! device, and it is off by default. Turning it on or off tells the app.
//! An account that syncs asks for the permission of the sync, and a notice
//! about rules that another device changed tells how to sync them here too.

use flectar_mail::{AccountRow, AppWindow, MailRules, MotionSettings, RulesNotice};
use i_slint_core::accessibility::{AccessibilityAction, AccessibleStringProperty};
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::AccessibleRole;
use i_slint_core::window::WindowInner;
use slint::platform::{
    Platform, WindowAdapter,
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
};
use slint::{ComponentHandle, ModelRc, Rgb8Pixel, VecModel};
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

/// The switch labelled `label`, if it shows.
fn switch(app: &AppWindow, label: &str) -> Option<ItemRc> {
    all_labelled(app, label, Some(AccessibleRole::Switch))
        .into_iter()
        .next()
}

fn checked(item: &ItemRc) -> bool {
    item.accessible_string_property(AccessibleStringProperty::Checked)
        .as_deref()
        == Some("true")
}

/// Whether some shown text is exactly `text`.
fn shows(app: &AppWindow, text: &str) -> bool {
    !all_labelled(app, text, Some(AccessibleRole::Text)).is_empty()
}

fn notice(id: i32, account: &str, kind: &str, detail: &str) -> RulesNotice {
    RulesNotice {
        account_id: id,
        account: account.into(),
        kind: kind.into(),
        detail: detail.into(),
        has_rules: true,
    }
}

const GMAIL: &str = "Your Gmail filters show here, and a change on either side goes to the other. \
     Gmail can match text a little differently. A Gmail filter cannot change, so your other \
     devices can see an edit as a delete and a new rule. For ana@example.com, team@example.com.";
const OUTLOOK: &str = "Your Outlook rules show here, and a change on either side goes to the \
     other. Outlook can match text a little differently. For sam@example.com.";

#[test]
fn the_switches_of_the_sync_show_for_the_providers_here() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
    let app = AppWindow::new().unwrap();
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
    let turned = Rc::new(RefCell::new(Vec::new()));
    let turns = turned.clone();
    rules.on_turn_sync(move |provider, on| turns.borrow_mut().push((provider.to_string(), on)));
    let answered = Rc::new(RefCell::new(Vec::new()));
    let answers = answered.clone();
    rules.on_notice_action(move |id| answers.borrow_mut().push(id));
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

    // U5: no Gmail or Outlook account, no switch.
    assert!(switch(&app, "Sync with Gmail").is_none());
    assert!(switch(&app, "Sync with Outlook").is_none());

    // U5: only Gmail accounts, only the Gmail switch, off.
    rules.set_gmail_accounts("ana@example.com, team@example.com".into());
    draw();
    let gmail = switch(&app, "Sync with Gmail").expect("no Gmail switch");
    assert!(!checked(&gmail), "the switch is off by default");
    assert!(switch(&app, "Sync with Outlook").is_none());
    assert!(shows(&app, GMAIL));

    // U5: both providers, both switches, off.
    rules.set_outlook_accounts("sam@example.com".into());
    draw();
    let outlook = switch(&app, "Sync with Outlook").expect("no Outlook switch");
    assert!(!checked(&outlook));
    assert!(shows(&app, OUTLOOK));

    // U6: the user turns the Gmail switch on, and the app hears it.
    let gmail = switch(&app, "Sync with Gmail").unwrap();
    gmail.accessible_action(&AccessibilityAction::Default);
    draw();
    assert_eq!(*turned.borrow(), [("gmail".to_owned(), true)]);
    assert!(rules.get_sync_gmail());
    assert!(checked(&switch(&app, "Sync with Gmail").unwrap()));

    // U6: an account without the permission asks for it. Allow opens the
    // consent in the browser.
    rules.set_notices(ModelRc::new(VecModel::from(vec![
        notice(1, "ana@example.com", "sync-allow", "google"),
        notice(3, "sam@example.com", "sync-allow", "microsoft"),
    ])));
    draw();
    assert!(shows(
        &app,
        "To sync rules with Gmail for ana@example.com, Google asks you to let Flectar Mail change Gmail settings."
    ));
    assert!(shows(
        &app,
        "To sync rules with Outlook for sam@example.com, Microsoft asks you to let Flectar Mail change Outlook settings and see your folders."
    ));
    let allow = all_labelled(&app, "Allow", Some(AccessibleRole::Button));
    assert_eq!(allow.len(), 2);
    allow[0].accessible_action(&AccessibilityAction::Default);
    assert_eq!(*answered.borrow(), [1]);

    // For a look at the page: FLECTAR_SCREENSHOT_DIR=<folder>.
    let screenshots = std::env::var_os("FLECTAR_SCREENSHOT_DIR");
    let shoot = |name: &str| {
        let Some(folder) = &screenshots else {
            return;
        };
        for (size, width, height) in [
            ("desktop", 1320, 1000),
            ("tablet", 768, 1024),
            ("phone", 390, 844),
        ] {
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
                            .join(format!("rules-switches-{name}-{size}-{theme}.png")),
                    )
                    .unwrap();
            }
        }
        app.window().set_size(slint::PhysicalSize::new(1320, 1000));
        app.set_theme_mode("light".into());
        draw();
    };
    shoot("allow");

    // U7: the user turns it off again, and the app hears it. The core shows
    // no one-way Allow notice then, so the page has none.
    rules.set_notices(ModelRc::default());
    draw();
    switch(&app, "Sync with Gmail")
        .unwrap()
        .accessible_action(&AccessibilityAction::Default);
    draw();
    assert_eq!(
        *turned.borrow(),
        [("gmail".to_owned(), true), ("gmail".to_owned(), false)]
    );
    assert!(!rules.get_sync_gmail());
    assert!(all_labelled(&app, "Allow", Some(AccessibleRole::Button)).is_empty());

    // R11: rules that this device put on the server changed elsewhere,
    // maybe by a device that syncs. The notice tells how to sync here too.
    rules.set_notices(ModelRc::new(VecModel::from(vec![
        notice(1, "ana@example.com", "changed", "google"),
        RulesNotice {
            has_rules: false,
            ..notice(3, "sam@example.com", "changed", "microsoft")
        },
    ])));
    draw();
    assert!(shows(
        &app,
        "The rules Flectar Mail put on the server for ana@example.com were changed elsewhere, so the rules here run while Flectar Mail is open. If another device syncs these rules with Gmail, turn on Sync with Gmail here too."
    ));
    assert!(shows(
        &app,
        "The rules Flectar Mail put on the server for sam@example.com were changed elsewhere. If another device syncs these rules with Outlook, turn on Sync with Outlook here too."
    ));
    shoot("changed");

    // The switches follow the app, as when the page loads.
    rules.set_sync_outlook(true);
    draw();
    assert!(checked(&switch(&app, "Sync with Outlook").unwrap()));
    assert_eq!(turned.borrow().len(), 2, "a load is not a turn");
}

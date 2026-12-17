//! The notice that asks the user to let the app send a Microsoft account's
//! mail through Microsoft Graph, as Microsoft refuses its SMTP sign-in (#670).
//! The mail waits meanwhile. Allow opens Microsoft's page in the browser, and
//! the mail goes out after that. Close leaves it unsent in Drafts.

use super::*;

/// Mail of account `account_id`, the sends `action_ids` among it, waits for
/// the permission.
pub(crate) fn ask(app: &AppWindow, account_id: i64, action_ids: &[i64]) {
    with_undo(|undo| {
        // The notice is in the main window, so a composer that waits for its
        // message hands it over and closes, as with an undo delay.
        for (action_id, draft_id) in composer::hand_over_sends(action_ids) {
            undo.watch(action_id, draft_id);
        }
        for pending in undo.pending.borrow_mut().iter_mut() {
            if action_ids.contains(&pending.action_id) {
                pending.needs_permission = Some(account_id);
                pending.awake.release();
            }
        }
        undo.asking.borrow_mut().insert(account_id);
        if !undo.consenting.get() {
            undo.show_ask(app, account_id);
        }
    });
}

impl Undo {
    fn show_ask(self: &Rc<Self>, app: &AppWindow, account_id: i64) {
        let email = self
            .state
            .borrow()
            .connected_accounts
            .iter()
            .find(|account| account.id == account_id)
            .map(|account| account.email.clone())
            .unwrap_or_default();
        self.show(
            app,
            Shown::Permission { account_id },
            UiMessage::detail(
                "Microsoft needs your permission before Flectar Mail can send mail from {}. Your message waits until you allow it.",
                email,
            ),
            "allow-send",
            None,
        );
    }

    /// Another notice closed: ask again for what mail still waits for.
    pub(super) fn ask_again(self: &Rc<Self>, app: &AppWindow) {
        let next = self.asking.borrow().first().copied();
        if let Some(account_id) = next {
            if self.consenting.get() {
                self.show_consenting(app, account_id);
            } else {
                self.show_ask(app, account_id);
            }
        }
    }

    fn show_consenting(self: &Rc<Self>, app: &AppWindow, account_id: i64) {
        self.show(
            app,
            Shown::Permission { account_id },
            UiMessage::plain(
                "Allow Flectar Mail to send mail in your browser. Your message goes out after that.",
            ),
            "cancel-allow",
            None,
        );
    }

    /// Nothing waits for account `account_id`'s permission any more. Whether
    /// its notice showed.
    pub(super) fn stop_asking(self: &Rc<Self>, account_id: i64) -> bool {
        self.asking.borrow_mut().remove(&account_id);
        let showed = self.shown.borrow().as_ref() == Some(&Shown::Permission { account_id });
        if showed {
            self.hide_notice();
        }
        showed
    }

    pub(super) fn allow(self: &Rc<Self>, app: &AppWindow, account_id: i64) {
        let Some(core) = self.state.borrow().core.clone() else {
            return;
        };
        if app.get_oauth_in_progress() {
            self.show(
                app,
                Shown::Permission { account_id },
                UiMessage::plain(
                    "Another browser authorization is already in progress; finish it or choose Cancel.",
                ),
                "allow-send",
                None,
            );
            return;
        }
        if self.consenting.replace(true) {
            return;
        }
        let core = core.account_preferences_core();
        let weak = app.as_weak();
        let opener = self.opener.clone();
        self.runtime.spawn(async move {
            let browser_app = weak.clone();
            let result = core
                .allow_sending_through_graph(account_id, move |url| {
                    let _ = browser_app.upgrade_in_event_loop(move |app| {
                        app.set_oauth_in_progress(true);
                        app.set_oauth_browser_error(false);
                        with_undo(|undo| undo.show_consenting(&app, account_id));
                    });
                    oauth_browser::begin(browser_app, url, opener)
                })
                .await
                .map_err(|error| error.to_string());
            let _ = weak.upgrade_in_event_loop(move |app| {
                with_undo(|undo| undo.allowed(&app, account_id, result));
            });
        });
    }

    /// The browser's answer came, or none did.
    pub(super) fn allowed(
        self: &Rc<Self>,
        app: &AppWindow,
        account_id: i64,
        result: Result<(), String>,
    ) {
        self.consenting.set(false);
        app.set_oauth_in_progress(false);
        app.set_oauth_authorization_url("".into());
        app.set_oauth_browser_error(false);
        // Closed meanwhile.
        if !self.asking.borrow().contains(&account_id) {
            return;
        }
        if let Err(error) = result {
            // Stopped by Cancel here or by the app's other Cancel sign-in.
            if error.ends_with("sign-in cancelled") {
                self.show_ask(app, account_id);
                return;
            }
            tracing::warn!(account_id, %error, "sending through Graph wasn't allowed");
            self.show(
                app,
                Shown::Permission { account_id },
                UiMessage::detail("Your message still waits for permission: {}", error),
                "allow-send",
                None,
            );
            return;
        }
        self.asking.borrow_mut().remove(&account_id);
        let mut watched = None;
        for pending in self.pending.borrow_mut().iter_mut() {
            if pending.needs_permission == Some(account_id) {
                pending.needs_permission = None;
                pending.awake.hold();
                watched = Some((pending.action_id, pending.draft_id));
            }
        }
        // The end of a message sent here replaces the notice. One that
        // waited since an earlier start, or in Scheduled, isn't followed.
        let (shown, hide_after) = match watched {
            Some((action_id, draft_id)) => (
                Shown::Send {
                    action_id,
                    draft_id,
                },
                None,
            ),
            None => (Shown::Note, Some(SENT_NOTICE_FOR)),
        };
        self.show(
            app,
            shown,
            UiMessage::plain("Sending message…"),
            "",
            hide_after,
        );
    }

    /// The consent in the browser ends, and [`Self::allowed`] hears of it.
    pub(super) fn cancel_allow(&self) {
        if let Some(core) = self.state.borrow().core.as_ref() {
            core.cancel_oauth();
        }
    }

    /// The user closed the notice: their messages stay in Drafts, which the
    /// end of each send tells.
    pub(super) fn decline(self: &Rc<Self>, account_id: i64) {
        if self.consenting.get() {
            self.cancel_allow();
        }
        self.asking.borrow_mut().remove(&account_id);
        self.hide_notice();
        let Some(core) = self.state.borrow().core.clone() else {
            return;
        };
        let core = core.account_preferences_core();
        self.runtime.spawn(async move {
            if let Err(error) = core.decline_sending_through_graph(account_id).await {
                tracing::warn!(account_id, %error, "could not stop sends that wait for permission");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};

    struct Headless(Rc<MinimalSoftwareWindow>);

    impl slint::platform::Platform for Headless {
        fn create_window_adapter(
            &self,
        ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    /// The notice stays with the user until they decide: it comes back after
    /// others, through a cancelled and a failed consent, and ends with the
    /// permission or with Close.
    #[test]
    fn the_notice_asks_until_the_user_decides() {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window))).unwrap();
        let app = AppWindow::new().unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (favicons, _) = bounded_ui_channel();
        let (avatars, _) = bounded_ui_channel();
        let state = Rc::new(RefCell::new(InboxState::empty(
            None,
            UiSender::new(favicons, UiWake::new(app.as_weak(), |_| {})),
            None,
            UiSender::new(avatars, UiWake::new(app.as_weak(), |_| {})),
            false,
            false,
            WarmStartCacheWriter::spawn(runtime.handle(), dir.path().join("warm.json")),
        )));
        install(&app, &state, runtime.handle(), ExternalUrlOpener::default());
        let notice = app.global::<Notice>();
        let asks = || {
            assert!(notice.get_shown());
            assert_eq!(notice.get_action(), "allow-send");
        };

        ask(&app, 7, &[1]);
        asks();
        assert!(
            notice
                .get_message()
                .key
                .starts_with("Microsoft needs your permission")
        );

        // Another notice covers it for a while.
        warn(&app, UiMessage::plain("This can no longer be undone."));
        assert_eq!(notice.get_action(), "");
        notice.invoke_dismiss();
        asks();

        with_undo(|undo| {
            undo.consenting.set(true);
            undo.show_consenting(&app, 7);
            assert_eq!(notice.get_action(), "cancel-allow");
            undo.allowed(&app, 7, Err("auth failed: sign-in cancelled".into()));
            asks();
            undo.allowed(&app, 7, Err("no browser".into()));
            asks();
            assert_eq!(notice.get_message().argument, "no browser");
            undo.allowed(&app, 7, Ok(()));
        });
        assert_eq!(notice.get_message().key, "Sending message…");
        assert_eq!(notice.get_action(), "");
        notice.invoke_dismiss();
        assert!(!notice.get_shown());

        // Close says no, and the notice doesn't come back by itself.
        ask(&app, 7, &[2]);
        asks();
        notice.invoke_dismiss();
        assert!(!notice.get_shown());
        with_undo(|undo| assert!(undo.asking.borrow().is_empty()));
    }
}

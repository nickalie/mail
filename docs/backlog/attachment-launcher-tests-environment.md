---
worth: yes
where: src/attachment_launcher_tests.rs (with_stand_ins, window)
added: 2026-12-05
---
# The launcher tests depend on the environment of the machine

The test process gets two things from the machine:

- **Language.** The tests find the button "Open" by its English label. With `LANG=de_DE.UTF-8`, both tests fail. Select
  the language "en" in `window()`, as the test in `src/tabs.rs` does.
- **Session bus.** The tests remove `DBUS_SESSION_BUS_ADDRESS`, but zbus then uses the bus in `XDG_RUNTIME_DIR`. The
  code that opens a file does not use the bus now. Set the variable to an address that cannot connect.

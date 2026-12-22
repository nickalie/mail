//! Shared fixtures for tests that need host-independent core and document services.

use flectar_mail_core::{
    Core, accounts::credentials::DevelopmentFileCredentialStore, config::Paths,
};
use std::sync::Arc;

pub(crate) async fn start_core(paths: Paths) -> Core {
    let credentials = Arc::new(DevelopmentFileCredentialStore::for_profile(&paths));
    Core::start_mail_ui_with_credentials(paths, credentials)
        .await
        .expect("starting the test core")
}

/// Runs the test `name` again in a process of its own, and returns whether it
/// did. A process has one event loop proxy, which only one test can give. In
/// the new process this returns false, and the test does its work.
pub(crate) fn ran_in_own_process(name: &str) -> bool {
    const OWN: &str = "FLECTAR_TEST_IN_OWN_PROCESS";
    if std::env::var_os(OWN).is_some() {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name, "--exact", "--nocapture"])
        .env(OWN, "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

pub(crate) struct NoDocuments;

impl crate::documents::DocumentProvider for NoDocuments {
    fn import(
        &self,
    ) -> crate::documents::DocumentFuture<Option<crate::documents::ImportedDocument>> {
        Box::pin(async { Ok(None) })
    }

    fn export(
        &self,
        _path: std::path::PathBuf,
        _name: String,
    ) -> crate::documents::DocumentFuture<bool> {
        Box::pin(async { Ok(false) })
    }
}

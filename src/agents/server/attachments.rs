//! Files on the user's computer that agents attach to their drafts. An agent
//! names a file, and the app reads it. Thus each file must pass all the checks
//! here before the draft changes.

use super::Failure;
use flectar_mail_core::{
    Core, MAX_DRAFT_ATTACHMENT_BYTES, MAX_DRAFT_ATTACHMENTS, mime::shown_attachment_name,
    models::DraftAttachmentIn,
};
use std::{
    io::ErrorKind,
    path::{Component, Path, Prefix},
};

/// The text that the Flatpak adds when it does not find a file.
pub(super) const SANDBOXED: &str = if cfg!(feature = "flatpak") {
    " Flectar Mail runs in a sandbox, and sees only the folders the user shares with it."
} else {
    ""
};

/// Adds the files at `paths` to the `attachments` of a draft and returns their
/// names. A file replaces an attachment of the same name. Thus an agent can
/// repeat its call, and a name always identifies one attachment. All names
/// here are names as agents read them in the message: see `shown`.
pub(super) async fn attach(
    core: &Core,
    attachments: &mut Vec<DraftAttachmentIn>,
    paths: &[&str],
) -> Result<Vec<String>, Failure> {
    let mut attached = Vec::with_capacity(paths.len());
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let file = local_file(core, path).await?;
        // The same file, with another spelling of its path.
        if files.contains(&file.file_path) {
            continue;
        }
        files.push(file.file_path.clone());
        let name = shown(&file.filename);
        if attached.contains(&name) {
            return Err(Failure::Failed(format!(
                "Two of the files are named {name}. Give one of them another name."
            )));
        }
        attachments.retain(|attachment| !is_named(attachment, &name));
        attached.push(name);
        attachments.push(file);
    }
    if attached.is_empty() {
        return Ok(attached);
    }
    if attachments.len() > MAX_DRAFT_ATTACHMENTS {
        return Err(Failure::Failed(format!(
            "A draft can hold {MAX_DRAFT_ATTACHMENTS} attachments at most."
        )));
    }
    let mut total = 0_u64;
    for attachment in attachments.iter() {
        let size = tokio::fs::metadata(&attachment.file_path)
            .await
            .map_err(|error| {
                Failure::Failed(format!(
                    "Flectar Mail can't read the attachment {}: {error}",
                    shown(&attachment.filename)
                ))
            })?
            .len();
        total = total.saturating_add(size);
        if total > MAX_DRAFT_ATTACHMENT_BYTES as u64 {
            return Err(Failure::Failed(format!(
                "{} doesn't fit. A draft's attachments can take {} MB in all.",
                shown(&attachment.filename),
                MAX_DRAFT_ATTACHMENT_BYTES / (1024 * 1024)
            )));
        }
    }
    Ok(attached)
}

/// Removes the attachments with these `names` from a draft. The names are
/// names as agents read them: see `shown`.
pub(super) fn remove(
    attachments: &mut Vec<DraftAttachmentIn>,
    names: &[&str],
) -> Result<(), Failure> {
    for name in names {
        let before = attachments.len();
        attachments.retain(|attachment| !is_named(attachment, name));
        if attachments.len() == before {
            return Err(Failure::Failed(format!(
                "The draft has no attachment named {name}."
            )));
        }
    }
    Ok(())
}

/// The names of `attachments`, as `remove` takes them.
pub(super) fn names(attachments: &[DraftAttachmentIn]) -> Vec<String> {
    attachments
        .iter()
        .map(|attachment| shown(&attachment.filename))
        .collect()
}

/// The name of an attachment as `read_message` shows it to agents. Agents
/// give this name back, thus the names of the drafts compare in this form.
/// Apply it only to a stored name: a second pass can change a shown name.
fn shown(filename: &str) -> String {
    super::one_line(&shown_attachment_name(filename))
}

/// Whether an agent that reads the draft sees `attachment` as `name`.
fn is_named(attachment: &DraftAttachmentIn, name: &str) -> bool {
    shown(&attachment.filename) == name
}

/// A sentence such as " Attached plan.pdf.", or nothing without `names`.
pub(super) fn summary(what: &str, names: &[impl AsRef<str>]) -> String {
    if names.is_empty() {
        return String::new();
    }
    let names = names.iter().map(AsRef::as_ref).collect::<Vec<_>>();
    format!(" {what} {}.", names.join(", "))
}

/// `path`, when it is the absolute path of a place on this computer.
pub(super) fn path_on_this_computer(path: &str) -> Result<&Path, Failure> {
    let given = Path::new(path);
    // On Windows, the user signs in to a server when the app opens its path.
    let on_a_server = matches!(
        given.components().next(),
        Some(Component::Prefix(prefix))
            if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    );
    if !given.is_absolute() || on_a_server {
        return Err(Failure::Failed(format!(
            "{path} isn't the absolute path of a file on this computer."
        )));
    }
    Ok(given)
}

/// The file at `path`, checked.
async fn local_file(core: &Core, path: &str) -> Result<DraftAttachmentIn, Failure> {
    let given = path_on_this_computer(path)?;
    let unreadable =
        |error: std::io::Error| Failure::Failed(format!("Flectar Mail can't read {path}: {error}"));
    // The draft shows the name of the file itself, not the name of a link to it.
    let file = match tokio::fs::canonicalize(given).await {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(Failure::Failed(format!(
                "There's no file at {path}.{SANDBOXED}"
            )));
        }
        Err(error) => return Err(unreadable(error)),
    };
    if core.keeps_file(&file).await {
        return Err(Failure::Refused(
            "Agents can't attach the files Flectar Mail keeps its own data in.".to_owned(),
        ));
    }
    // Do this check before the app opens the file. A pipe blocks until a
    // process writes to it.
    if !tokio::fs::metadata(&file)
        .await
        .map_err(unreadable)?
        .is_file()
    {
        return Err(Failure::Failed(format!("{path} isn't a regular file.")));
    }
    tokio::fs::File::open(&file).await.map_err(unreadable)?;
    let (Some(file_path), Some(filename)) = (
        file.to_str(),
        file.file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.chars().any(char::is_control)),
    ) else {
        return Err(Failure::Failed(format!(
            "{path} has characters in its name that an attachment can't have."
        )));
    };
    Ok(DraftAttachmentIn {
        file_path: file_path.to_owned(),
        filename: filename.to_owned(),
        // The core finds the type from the name, as for the files of the user.
        mime_type: None,
    })
}

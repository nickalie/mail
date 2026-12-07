//! Attachments of received messages that agents save on the user's computer.
//! The same rules as for `read_message` decide which messages an agent can
//! use here.

use super::{
    Answer, Arguments, Changes, Failure, Scope,
    attachments::{SANDBOXED, path_on_this_computer},
    is_downloaded, listed_attachments, readable_message,
};
use crate::agents::{protocol::ANSWER_TIMEOUT, tools::MAX_PATH_CHARS};
use flectar_mail_core::{Core, agents::is_end_to_end_encrypted, models::MessageDetail};
use serde_json::json;
use std::{
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

/// The time that the app keeps free to write the file and to answer.
const TIME_TO_SAVE: Duration = Duration::from_secs(10);

pub(super) async fn save_attachment(
    core: &Core,
    scope: &Scope,
    arguments: Arguments<'_>,
) -> Result<Answer, Failure> {
    let started = Instant::now();
    let message_id = arguments.required_integer("message_id")?;
    let attachment_id = arguments.required_integer("attachment_id")?;
    let path = arguments
        .string("path")?
        .ok_or_else(|| Failure::Failed("path is missing.".into()))?;
    let (message, folder_ids) = readable_message(core, scope, message_id).await?;
    check_attachment(&message, attachment_id)?;
    let destination = new_file(core, path).await?;
    let cached = core
        .original_attachment(attachment_id)
        .await
        .map_err(|error| {
            Failure::Failed(format!("Flectar Mail can't get the attachment: {error}"))
        })?;
    // The bridge soon stops its wait for the answer, or already did. Then the
    // agent does not know of a file that appears. The next call is fast,
    // because the cache has the download.
    if started.elapsed() + TIME_TO_SAVE > ANSWER_TIMEOUT {
        return Err(Failure::Failed(
            "The download took too long, so nothing was saved. Try again.".to_owned(),
        ));
    }
    crate::documents::save_copy(Path::new(&cached), &destination)
        .await
        .map_err(|error| {
            Failure::Failed(format!(
                "Flectar Mail can't save the attachment at {path}: {error}"
            ))
        })?;
    let size = tokio::fs::metadata(&destination)
        .await
        .map_err(|error| Failure::Failed(format!("Flectar Mail can't read {path}: {error}")))?
        .len();
    Ok(Answer {
        text: format!("Saved the attachment at {path} ({size} bytes)."),
        structured: json!({ "path": path, "size": size }),
        account_id: Some(message.account_id),
        folder_id: folder_ids.first().copied(),
        items: 1,
        changes: Changes::NONE,
    })
}

/// Tells if an agent that can read `message` can save this attachment of it.
fn check_attachment(message: &MessageDetail, attachment_id: i64) -> Result<(), Failure> {
    if is_end_to_end_encrypted(message) {
        return Err(Failure::Refused(
            "This message is end-to-end encrypted, so its attachments are withheld. The user can \
             open it in Flectar Mail."
                .to_owned(),
        ));
    }
    // The files of a draft have ids of a different kind.
    if message.is_draft {
        return Err(Failure::Failed(
            "This message is a draft. Agents can save only the attachments of other messages."
                .to_owned(),
        ));
    }
    // Only the text tells if some messages are encrypted.
    if !is_downloaded(message) {
        return Err(Failure::Failed(
            "The message is still downloading. Try again in a moment.".to_owned(),
        ));
    }
    if !listed_attachments(message).any(|attachment| attachment.id == attachment_id) {
        return Err(Failure::Failed(format!(
            "The message has no attachment with id {attachment_id}. Use read_message to find it."
        )));
    }
    Ok(())
}

/// The file to make at `path`, checked. Nothing is there, and its folder
/// exists.
async fn new_file(core: &Core, path: &str) -> Result<PathBuf, Failure> {
    if path.chars().count() > MAX_PATH_CHARS {
        return Err(Failure::Failed(format!(
            "path can hold {MAX_PATH_CHARS} characters at most."
        )));
    }
    let given = path_on_this_computer(path)?;
    let unusable =
        |error: std::io::Error| Failure::Failed(format!("Flectar Mail can't use {path}: {error}"));
    let names_folder = || {
        Failure::Failed(format!(
            "{path} is a folder. Add the name of the new file to it."
        ))
    };
    let (Some(folder), Some(name), false) = (
        given.parent(),
        given.file_name(),
        path.ends_with(std::path::is_separator),
    ) else {
        return Err(names_folder());
    };
    let no_folder = || {
        Failure::Failed(format!(
            "There's no folder at {}.{SANDBOXED}",
            folder.display()
        ))
    };
    let resolved = match tokio::fs::canonicalize(folder).await {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(no_folder()),
        Err(error) => return Err(unusable(error)),
    };
    if core.keeps_file(&resolved).await {
        return Err(Failure::Refused(
            "Agents can't save files in the folders Flectar Mail keeps its own data in.".to_owned(),
        ));
    }
    // The sender controls the file. Programs read their settings, and the
    // system finds what it starts, in these places.
    if holds_settings(&resolved.join(name)) {
        return Err(Failure::Refused(format!(
            "Agents can't save files at {path}. Hidden files and folders, and folders where apps \
             keep their settings, are closed to them."
        )));
    }
    if !tokio::fs::metadata(&resolved)
        .await
        .map_err(unusable)?
        .is_dir()
    {
        return Err(no_folder());
    }
    // Use the folder that the checks examined. The resolved paths of Windows
    // also permit names that other programs cannot open.
    let file = if cfg!(windows) {
        given.to_path_buf()
    } else {
        resolved.join(name)
    };
    // Do not follow a link here. A link to a missing file is also in the way.
    match tokio::fs::symlink_metadata(&file).await {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(file),
        Err(error) => Err(unusable(error)),
        Ok(there) if there.is_dir() => Err(names_folder()),
        Ok(_) => Err(Failure::Failed(format!(
            "There's already a file at {path}. Flectar Mail doesn't replace it."
        ))),
    }
}

/// Tells if `file`, in a resolved folder, is hidden or in a folder where apps
/// keep their settings.
pub(super) fn holds_settings(file: &Path) -> bool {
    in_hidden_folder(file) || has_settings_name(file)
}

/// Tells if a folder of `file` has the hidden attribute of Windows. The check
/// reads each folder by its path again. Thus a folder that changes to a
/// junction after the caller resolved `file` can pass it.
pub(super) fn in_hidden_folder(file: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
        // Windows also marks the root of a drive as hidden.
        let mut folders = file
            .ancestors()
            .skip(1)
            .filter(|folder| folder.file_name().is_some());
        folders.any(|folder| {
            folder.metadata().map_or(true, |folder| {
                folder.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
            })
        })
    }
    #[cfg(not(windows))]
    {
        let _ = file;
        false
    }
}

/// Tells if a name in `path` is hidden, or is a folder where apps keep their
/// settings. The check reads only the text of `path`.
pub(super) fn has_settings_name(path: &Path) -> bool {
    let mut names = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_string_lossy()),
            _ => None,
        })
        .peekable();
    while let Some(name) = names.next() {
        // The user can make these folders of Windows visible.
        if name.starts_with('.')
            || (cfg!(windows)
                && (name.eq_ignore_ascii_case("AppData")
                    || name.eq_ignore_ascii_case("ProgramData")))
        {
            return true;
        }
        // The folders of OneDrive, iCloud Drive and other file services are
        // in Library too.
        if cfg!(target_os = "macos")
            && name.eq_ignore_ascii_case("Library")
            && !names.peek().is_some_and(|next| {
                next.eq_ignore_ascii_case("CloudStorage")
                    || next.eq_ignore_ascii_case("Mobile Documents")
            })
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use flectar_mail_core::models::AttachmentMeta;

    #[test]
    fn only_listed_attachments_of_downloaded_messages_are_saved() {
        let mut message = super::super::tests::message("Hello.");
        let attachment = |id, filename: Option<&str>, is_inline| AttachmentMeta {
            id,
            filename: filename.map(Into::into),
            mime_type: Some("application/pdf".into()),
            size: Some(10),
            is_inline,
        };
        // Some apps send a file with a name as an inline part.
        message.attachments = vec![
            attachment(1, Some("invoice.pdf"), false),
            attachment(2, None, true),
            attachment(4, Some("act.pdf"), true),
        ];
        message.body_state = "cached".into();
        assert!(check_attachment(&message, 1).is_ok());
        assert!(check_attachment(&message, 2).is_err());
        assert!(check_attachment(&message, 3).is_err());
        assert!(check_attachment(&message, 4).is_ok());
        let read = super::super::render_message(&message, &[], 100).structured;
        assert_eq!(read["attachments"][0]["id"], 1);
        assert_eq!(read["attachments"][1]["id"], 4);
        assert_eq!(read["attachments"].as_array().unwrap().len(), 2);

        // Before the text is here, the app cannot tell if it is encrypted.
        for state in ["none", "fetching"] {
            message.body_state = state.into();
            assert!(matches!(
                check_attachment(&message, 1),
                Err(Failure::Failed(text)) if text.contains("still downloading")
            ));
        }
        message.body_state = "cached".into();
        message.is_draft = true;
        assert!(check_attachment(&message, 1).is_err());
    }
}

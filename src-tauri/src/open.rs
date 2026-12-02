//! The merged "Open" action: one native dialog for images and sessions,
//! then one apply step that dispatches on the file extension.
//!
//! Picking and applying are two commands on purpose. Between them the
//! frontend asks the user to save a modified session before it is replaced;
//! meanwhile the picked path stays in backend state, so the webview never
//! chooses a path on disk (the same rule as `SessionPaths` in session.rs).

use crate::error::{err, AppError};
use crate::image_processing::{load_image_from_path, LoadedImageInfo};
use crate::locks::MutexExt;
use crate::session::{load_session_from_path, LoadedSession};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

/// Extensions accepted by the dialog and the classifier. Kept in one place
/// so the filters and the dispatch can never drift apart.
pub(crate) const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif"];
pub(crate) const SESSION_EXTENSIONS: &[&str] = &["wysiwyl", "soundmap"];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenKind {
    Image,
    Session,
}

/// What the picker returned: the kind (the frontend must know whether
/// opening replaces the whole session) and the file's display name, used
/// by the unsaved-changes prompt.
#[derive(Serialize, Debug)]
pub struct PickedFile {
    pub kind: OpenKind,
    pub name: String,
}

/// The applied file's payload: what the former `load_image` and
/// `load_session` commands returned, tagged so the frontend dispatches on
/// a single value.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpenedFile {
    Image { image: LoadedImageInfo },
    // Boxed: a LoadedSession is much larger than the image payload, and
    // clippy::large_enum_variant is fatal in CI (-D warnings). Box<T> keeps
    // the serialized shape unchanged.
    Session { session: Box<LoadedSession> },
}

/// The file picked by the last `pick_open_file`, waiting for
/// `open_picked_file`. One-shot: applying consumes it.
#[derive(Default)]
pub struct PendingOpen(Mutex<Option<(PathBuf, OpenKind)>>);

/// Session files are recognized by their extension (`.wysiwyl`, and the
/// legacy `.soundmap`); images by the formats the image crate decodes for
/// the app. Content sniffing is deliberately avoided: a file of the wrong
/// kind must fail with a clear error, not be guessed.
pub(crate) fn classify_path(path: &Path) -> Option<OpenKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        Some(OpenKind::Image)
    } else if SESSION_EXTENSIONS.contains(&ext.as_str()) {
        Some(OpenKind::Session)
    } else {
        None
    }
}

/// Opens the native picker with images and sessions in one dialog and keeps
/// the chosen path in `PendingOpen`. `None` means the dialog was canceled
/// (the pending slot is then cleared). Nothing is read or applied here.
#[tauri::command]
pub async fn pick_open_file(app: AppHandle) -> Result<Option<PickedFile>, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_dialog::DialogExt;

        let all: Vec<&str> = IMAGE_EXTENSIONS
            .iter()
            .chain(SESSION_EXTENSIONS)
            .copied()
            .collect();

        // The first filter is the dialog's default: "all supported" so
        // neither kind is hidden behind the filter dropdown.
        let file_path = app
            .dialog()
            .file()
            .add_filter("All supported files", &all)
            .add_filter("Images", IMAGE_EXTENSIONS)
            .add_filter("Wysiwyl session", SESSION_EXTENSIONS)
            .blocking_pick_file();

        let Some(file_path) = file_path else {
            *app.state::<PendingOpen>().0.lock_safe() = None;
            return Ok(None);
        };
        let path = file_path
            .as_path()
            .ok_or_else(|| err("invalid_file_path"))?
            .to_path_buf();

        let Some(kind) = classify_path(&path) else {
            let extension = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("?")
                .to_string();
            return Err(err("unsupported_file_type").with_param("extension", extension));
        };
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();

        *app.state::<PendingOpen>().0.lock_safe() = Some((path, kind));
        Ok(Some(PickedFile { kind, name }))
    })
    .await
    .map_err(|e| err("processing_failed").with_param("details", e))?
}

/// Applies the file kept by `pick_open_file` (there is no path argument, so
/// the webview cannot make the backend read an arbitrary file). An image
/// branch replaces the original image; a session branch reinstalls the
/// whole session. Both are validated before any state is replaced.
#[tauri::command]
pub async fn open_picked_file(app: AppHandle) -> Result<OpenedFile, AppError> {
    let pending = app
        .state::<PendingOpen>()
        .0
        .lock_safe()
        .take()
        .ok_or_else(|| err("no_file_selected"))?;

    tauri::async_runtime::spawn_blocking(move || {
        let (path, kind) = pending;
        match kind {
            OpenKind::Image => {
                let image = load_image_from_path(&app, &path)?;
                Ok(OpenedFile::Image { image })
            }
            OpenKind::Session => {
                let session = load_session_from_path(&app, path)?;
                Ok(OpenedFile::Session {
                    session: Box::new(session),
                })
            }
        }
    })
    .await
    .map_err(|e| err("processing_failed").with_param("details", e))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_every_supported_extension_case_insensitively() {
        for ext in IMAGE_EXTENSIONS {
            let upper = ext.to_ascii_uppercase();
            assert_eq!(
                classify_path(Path::new(&format!("photo.{upper}"))),
                Some(OpenKind::Image),
                "{upper} should be an image"
            );
        }
        for ext in SESSION_EXTENSIONS {
            let upper = ext.to_ascii_uppercase();
            assert_eq!(
                classify_path(Path::new(&format!("set.{upper}"))),
                Some(OpenKind::Session),
                "{upper} should be a session"
            );
        }
    }

    #[test]
    fn rejects_unknown_or_missing_extensions() {
        assert_eq!(classify_path(Path::new("photo.txt")), None);
        assert_eq!(classify_path(Path::new("photo")), None);
        assert_eq!(classify_path(Path::new(".wysiwyl")), None);
    }
}

use std::path::PathBuf;

use crate::parser::SUPPORTED_EXTENSIONS;

#[derive(Debug, Clone, thiserror::Error)]
pub enum FilePickerError {
    #[error("dialog window closed without selecting a file")]
    DialogClosed,
    #[error("IO error: {0}")]
    IoError(String),
}

#[derive(Debug, Clone)]
pub struct TabFile {
    pub contents: Vec<u8>,
    pub path: PathBuf,
}

/// Opens a file dialog and returns the content of the picked file.
pub async fn open_file_dialog(picker_folder: Option<PathBuf>) -> Result<TabFile, FilePickerError> {
    let mut picker = rfd::AsyncFileDialog::new()
        .add_filter("Guitar Pro files", &SUPPORTED_EXTENSIONS)
        .set_title("Select a Guitar Pro file");

    if let Some(folder) = picker_folder {
        picker = picker.set_directory(folder);
    }

    let picked_file = picker
        .pick_file()
        .await
        .ok_or(FilePickerError::DialogClosed)?;
    load_file(picked_file.path()).await
}

/// Loads the content of a file at the given path.
///
/// Return the content of the file and its name.
pub async fn load_file(path: impl Into<PathBuf>) -> Result<TabFile, FilePickerError> {
    let path = path.into();
    let tab_path = std::fs::canonicalize(&path).unwrap_or(path);
    let file_extension = tab_path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();
    if !SUPPORTED_EXTENSIONS.contains(&file_extension.as_str()) {
        return Err(FilePickerError::IoError(format!(
            "Unsupported file extension: {file_extension}"
        )));
    }
    log::info!("Loading file: {tab_path:?}");
    tokio::fs::read(&tab_path)
        .await
        .map_err(|error| FilePickerError::IoError(error.to_string()))
        .map(|contents| TabFile {
            contents,
            path: tab_path,
        })
}

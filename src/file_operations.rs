use std::path::{Path, PathBuf};

/// Create the destination folder if it does not exist yet. Existing
/// folders are fine: re-running a measurement series with adjusted
/// parameters must not fail.
pub fn create_folder_if_missing(path: &str) -> std::io::Result<()> {
    let folder = Path::new(path);
    if !folder.exists() {
        std::fs::create_dir_all(folder)?;
    }
    Ok(())
}

/// Copy `source` into `destination_folder`, keeping its file name. A copy
/// onto itself is skipped (happens when the files of a measurement folder
/// are swept into the destination folder they already live in).
pub fn copy_file_to_folder(source: &str, destination_folder: &str) -> std::io::Result<()> {
    let source_path = Path::new(source);
    let file_name = source_path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("could not extract the file name of '{source}'"),
        )
    })?;
    let destination_path = Path::new(destination_folder).join(file_name);
    let same_file = match (source_path.canonicalize(), destination_path.canonicalize()) {
        (Ok(source), Ok(destination)) => source == destination,
        _ => false,
    };
    if !same_file {
        std::fs::copy(source_path, destination_path)?;
    }
    Ok(())
}

fn add_suffix_to_file_name(original: &str, suffix: &str) -> std::path::PathBuf {
    let path = Path::new(original);

    // Split filename and extension
    let stem = path.file_stem().unwrap().to_string_lossy();
    let ext = path.extension().unwrap_or_default().to_string_lossy();

    // Build new filename: name.suffix.ext
    let new_filename = format!("{}.{}.{}", stem, suffix, ext);

    // Return new path in the same directory
    path.with_file_name(new_filename)
}

/// Path of the temporary parameter file that the runner patches per
/// combination. It lives in the measurement destination folder, next to
/// the copied configuration files.
///
/// A leftover temporary file (from an aborted run) is disposable and
/// therefore removed.
pub fn get_temporary_config_file_path(config_file: &str, destination_file_path: &str) -> PathBuf {
    let config_file = std::path::Path::new(destination_file_path).join(
        std::path::Path::new(&config_file)
            .file_name()
            .expect("Could not extract config_file file name."),
    );
    let extension = "temp".to_string();
    let temp_file_path = add_suffix_to_file_name(config_file.to_str().unwrap(), &extension);
    if temp_file_path.as_path().exists() {
        println!(
            "Removing leftover temporary config file '{}'.",
            temp_file_path.display()
        );
        std::fs::remove_file(&temp_file_path)
            .unwrap_or_else(|e| panic!("Could not remove leftover temporary config file: {e}"));
    }
    temp_file_path
}

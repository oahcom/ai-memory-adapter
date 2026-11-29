//! Service-private filesystem handling for the Adapter SQLite database.

use std::path::{Path, PathBuf};

use crate::adapter::{AdapterError, AdapterResult};

#[cfg(unix)]
pub(super) fn prepare_database_path(path: &Path) -> AdapterResult<PathBuf> {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    let file_name = path.file_name().ok_or_else(|| {
        AdapterError::Storage("SQLite database path must include a filename".into())
    })?;
    let requested_parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    // Preserve the adapter's existing contract: opening a database never
    // creates missing parent directories as a side effect.
    let parent = fs::canonicalize(requested_parent).map_err(storage_error)?;
    let parent_metadata = fs::symlink_metadata(&parent).map_err(storage_error)?;
    if !parent_metadata.is_dir() {
        return Err(AdapterError::Storage(
            "SQLite database parent must be a real directory".into(),
        ));
    }
    // The parent must be provisioned privately by the service owner. Reject
    // existing shared directories instead of chmodding them: they may contain
    // unrelated application data, and silently changing their mode is unsafe.
    let parent_metadata = fs::metadata(&parent).map_err(storage_error)?;
    if parent_metadata.uid() != unsafe { libc::geteuid() } {
        return Err(AdapterError::Storage(
            "SQLite database parent must be owned by the service user".into(),
        ));
    }
    if parent_metadata.mode() & 0o077 != 0 {
        return Err(AdapterError::Storage(
            "SQLite database parent must have mode 0700 or stricter".into(),
        ));
    }

    let database = parent.join(file_name);
    // Create a missing database with restrictive permissions from the first
    // filesystem operation; chmod after SQLite opens it would leave a window
    // in which the file is readable by other users under a permissive umask.
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&database)
    {
        Ok(file) => drop(file),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(storage_error(error)),
    }
    match fs::symlink_metadata(&database) {
        Ok(metadata) => {
            if !metadata.file_type().is_file() {
                return Err(AdapterError::Storage(
                    "SQLite database must be a regular non-symlink file".into(),
                ));
            }
            if metadata.uid() != unsafe { libc::geteuid() } {
                return Err(AdapterError::Storage(
                    "SQLite database must be owned by the service user".into(),
                ));
            }
            fs::set_permissions(&database, fs::Permissions::from_mode(0o600))
                .map_err(storage_error)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(storage_error(error)),
    }
    Ok(database)
}

#[cfg(unix)]
pub(super) fn secure_database_artifacts(database: &Path) -> AdapterResult<()> {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    for suffix in ["", "-wal", "-shm", "-journal"] {
        let artifact = PathBuf::from(format!("{}{}", database.display(), suffix));
        let metadata = match fs::symlink_metadata(&artifact) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(storage_error(error)),
        };
        if !metadata.file_type().is_file() {
            return Err(AdapterError::Storage(format!(
                "SQLite artifact must be a regular non-symlink file: {}",
                artifact.display()
            )));
        }
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(AdapterError::Storage(format!(
                "SQLite artifact must be owned by the service user: {}",
                artifact.display()
            )));
        }
        fs::set_permissions(&artifact, fs::Permissions::from_mode(0o600)).map_err(storage_error)?;
        let secured = fs::symlink_metadata(&artifact).map_err(storage_error)?;
        if secured.mode() & 0o077 != 0 {
            return Err(AdapterError::Storage(format!(
                "SQLite artifact must have mode 0600 or stricter: {}",
                artifact.display()
            )));
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn prepare_database_path(_path: &Path) -> AdapterResult<PathBuf> {
    Err(AdapterError::Storage(
        "private SQLite filesystem permissions require a Unix platform".into(),
    ))
}

#[cfg(not(unix))]
pub(super) fn secure_database_artifacts(_database: &Path) -> AdapterResult<()> {
    Err(AdapterError::Storage(
        "private SQLite filesystem permissions require a Unix platform".into(),
    ))
}

fn storage_error(error: impl std::fmt::Display) -> AdapterError {
    AdapterError::Storage(error.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::{prepare_database_path, secure_database_artifacts};
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn unique_path(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "adapter-sqlite-permissions-{label}-{}-{nonce}",
            std::process::id()
        ))
    }

    #[test]
    fn creates_database_and_parent_with_private_modes() {
        let parent = unique_path("create");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        let database = prepare_database_path(&parent.join("memory.sqlite3")).unwrap();
        let parent_mode = fs::metadata(&parent).unwrap().mode() & 0o777;
        let database_mode = fs::metadata(&database).unwrap().mode() & 0o777;
        assert_eq!(parent_mode, 0o700);
        assert_eq!(database_mode, 0o600);
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn rejects_existing_shared_parent_without_chmodding_it() {
        let parent = unique_path("shared");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
        let result = prepare_database_path(&parent.join("memory.sqlite3"));
        assert!(result.is_err());
        assert_eq!(fs::metadata(&parent).unwrap().mode() & 0o777, 0o755);
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn rejects_symlink_database() {
        let parent = unique_path("symlink");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        let target = parent.join("target.sqlite3");
        fs::write(&target, b"not a database").unwrap();
        std::os::unix::fs::symlink(&target, parent.join("memory.sqlite3")).unwrap();
        assert!(prepare_database_path(&parent.join("memory.sqlite3")).is_err());
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn secures_database_sidecars_and_rejects_symlink_sidecars() {
        let parent = unique_path("sidecars");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        let database = parent.join("memory.sqlite3");
        fs::write(&database, b"db").unwrap();
        fs::write(format!("{}-wal", database.display()), b"wal").unwrap();
        fs::set_permissions(&database, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(
            format!("{}-wal", database.display()),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        secure_database_artifacts(&database).unwrap();
        assert_eq!(fs::metadata(&database).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(format!("{}-wal", database.display()))
                .unwrap()
                .mode()
                & 0o777,
            0o600
        );
        fs::remove_file(format!("{}-wal", database.display())).unwrap();
        let target = parent.join("target");
        fs::write(&target, b"target").unwrap();
        std::os::unix::fs::symlink(&target, format!("{}-wal", database.display())).unwrap();
        assert!(secure_database_artifacts(&database).is_err());
        fs::remove_dir_all(parent).unwrap();
    }
}

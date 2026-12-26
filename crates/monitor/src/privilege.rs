//! Keeps the database usable by the service when an administrator runs a command as root.
//!
//! SQLite creates files next to the database, and a file made by root cannot be written
//! by the service. So commands that open the database as root first switch to the
//! account that owns its directory.

use nix::unistd::{AccessFlags, Gid, Group, Uid, User, access, geteuid, setgid, setgroups, setuid};
use std::fs::{DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, fchown};
use std::path::{Path, PathBuf};

use crate::storage::CURRENT_VERSION;

const SERVICE_USER: &str = "seebeck";

/// Creates the state directory if needed, repairs files an earlier version left behind
/// as root, and switches to the directory's owner. Does nothing unless run as root.
pub fn become_state_owner(db_path: &Path) -> Result<(), String> {
    if !geteuid().is_root() {
        return Ok(());
    }
    let dir = state_dir(db_path);
    if !dir.exists() {
        create_state_dir(&dir)?;
    }
    let meta = std::fs::metadata(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if meta.uid() == 0 {
        return Ok(());
    }
    for file in database_files(db_path) {
        give_to(&file, meta.uid(), meta.gid())
            .map_err(|e| format!("could not change the owner of {}: {e}", file.display()))?;
    }
    drop_to(Uid::from_raw(meta.uid()), Gid::from_raw(meta.gid()))
        .map_err(|e| format!("could not switch to the owner of {}: {e}", dir.display()))
}

fn state_dir(db_path: &Path) -> PathBuf {
    match db_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

fn create_state_dir(dir: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("could not create {}: {e}", dir.display());
    DirBuilder::new()
        .recursive(true)
        .mode(0o750)
        .create(dir)
        .map_err(failed)?;
    if let (Ok(Some(user)), Ok(Some(group))) = (
        User::from_name(SERVICE_USER),
        Group::from_name(SERVICE_USER),
    ) {
        std::os::unix::fs::lchown(dir, Some(user.uid.as_raw()), Some(group.gid.as_raw()))
            .map_err(failed)?;
    }
    Ok(())
}

fn database_files(db_path: &Path) -> impl Iterator<Item = PathBuf> {
    let backups = (1..CURRENT_VERSION).map(|version| format!(".v{version}-backup"));
    ["", "-wal", "-shm", ".lock"]
        .map(String::from)
        .into_iter()
        .chain(backups)
        .map(|suffix| {
            let mut name = db_path.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        })
}

/// Changes the owner of a regular file.
///
/// The directory belongs to an unprivileged account, which could have put a link to
/// some other file here. Links are therefore never followed.
fn give_to(path: &Path, uid: u32, gid: u32) -> std::io::Result<()> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if meta.uid() == uid && meta.gid() == gid {
        return Ok(());
    }
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(std::io::Error::other("it is a link or not a regular file"));
    }
    fchown(&file, Some(uid), Some(gid))
}

fn drop_to(uid: Uid, gid: Gid) -> nix::Result<()> {
    setgroups(&[gid])?;
    setgid(gid)?;
    setuid(uid)
}

pub fn may_write(path: &Path) -> bool {
    access(path, AccessFlags::W_OK).is_ok()
}

/// Name of the account this process runs as, for messages.
pub fn current_user() -> String {
    let uid = geteuid();
    match User::from_uid(uid) {
        Ok(Some(u)) => u.name,
        _ => format!("uid {uid}"),
    }
}

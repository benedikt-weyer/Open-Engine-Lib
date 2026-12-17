//! The SoundSwitch part of "sync to other library" (see `mirror`): the `SoundSwitch` folder of
//! the library whose state is wanted is copied to the drive of the library that changes.
//!
//! SoundSwitch's files are not documented (see `docs/soundswitch-format.md`), so nothing in
//! them is read or merged: they are copied as files. Each folder in `SoundSwitch` (a project,
//! `<name>.ssproj`) is made an exact copy of the master's: files it lacks or that differ are
//! copied, files and folders the master's lacks are deleted. A file directly in `SoundSwitch`
//! (a fixture profile, `*.plfix`) is copied if it is missing or differs. What only the other
//! side has at the top (a whole project, a fixture profile) is deleted only with
//! `remove_missing`. If the master has no `SoundSwitch` folder, nothing is done.
//!
//! Before anything there is changed, the top-level entries that change are copied to a backup
//! folder (only the latest is kept), and a failure puts them back from it.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::progress::{Phase, Progress};
use crate::track_sync::copy_file;

/// The folder SoundSwitch keeps its projects in, at the top of the drive (the folder that
/// holds the `Engine Library` folder).
pub const FOLDER: &str = "SoundSwitch";
/// FAT, the file system of many sticks, keeps modification times to two seconds.
const TIME_SLACK: Duration = Duration::from_secs(2);

/// What making the other side's `SoundSwitch` folder like the master's does.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The master's `SoundSwitch` folder.
    from: PathBuf,
    /// The `SoundSwitch` folder that changes.
    to: PathBuf,
    /// Files to copy, relative to the folders, with their size.
    pub copies: Vec<(PathBuf, u64)>,
    /// Files and folders to delete, relative to the changing folder.
    pub removals: Vec<PathBuf>,
    /// The names of the entries in `SoundSwitch` that change (projects, fixture profiles),
    /// sorted.
    pub changed: Vec<String>,
}

impl Plan {
    pub fn bytes(&self) -> u64 {
        self.copies.iter().map(|(_, size)| size).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.copies.is_empty() && self.removals.is_empty()
    }
}

/// What `apply` did.
#[derive(Debug, Default)]
pub struct Applied {
    pub copied: u32,
    pub removed: u32,
    /// Where what was replaced or deleted was kept; `None` if nothing was.
    pub backup: Option<PathBuf>,
}

/// What would make the `SoundSwitch` folder on the drive `to` like the one on the drive
/// `from`. Nothing is changed.
pub fn plan(from: &Path, to: &Path, remove_missing: bool) -> io::Result<Plan> {
    let mut plan = Plan {
        from: from.join(FOLDER),
        to: to.join(FOLDER),
        ..Plan::default()
    };
    if !plan.from.is_dir() {
        return Ok(plan);
    }
    let mut changed = BTreeSet::new();
    let master = names(&plan.from)?;
    for name in &master {
        let relative = PathBuf::from(name);
        let before = (plan.copies.len(), plan.removals.len());
        if plan.from.join(name).is_dir() {
            mirror_folder(
                &plan.from,
                &plan.to,
                &relative,
                &mut plan.copies,
                &mut plan.removals,
            )?;
        } else {
            compare_file(
                &plan.from,
                &plan.to,
                &relative,
                &mut plan.copies,
                &mut plan.removals,
            )?;
        }
        if (plan.copies.len(), plan.removals.len()) != before {
            changed.insert(name.clone());
        }
    }
    if remove_missing && plan.to.is_dir() {
        for name in names(&plan.to)? {
            if !master.contains(&name) {
                plan.removals.push(PathBuf::from(&name));
                changed.insert(name);
            }
        }
    }
    plan.changed = changed.into_iter().collect();
    Ok(plan)
}

/// The names in a folder, sorted.
fn names(folder: &Path) -> io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(folder)? {
        names.insert(entry?.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

/// Plans making `to/relative` an exact copy of the folder `from/relative`.
fn mirror_folder(
    from: &Path,
    to: &Path,
    relative: &Path,
    copies: &mut Vec<(PathBuf, u64)>,
    removals: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let target = to.join(relative);
    if target.exists() && !target.is_dir() {
        // A file where the folder goes.
        removals.push(relative.to_path_buf());
    }
    let master = names(&from.join(relative))?;
    for name in &master {
        let inner = relative.join(name);
        if from.join(&inner).is_dir() {
            mirror_folder(from, to, &inner, copies, removals)?;
        } else {
            compare_file(from, to, &inner, copies, removals)?;
        }
    }
    if target.is_dir() {
        for name in names(&target)? {
            if !master.contains(&name) {
                removals.push(relative.join(name));
            }
        }
    }
    Ok(())
}

/// Plans copying the file `from/relative` to `to/relative` unless the same file is there.
fn compare_file(
    from: &Path,
    to: &Path,
    relative: &Path,
    copies: &mut Vec<(PathBuf, u64)>,
    removals: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let source = fs::metadata(from.join(relative))?;
    let target = to.join(relative);
    match fs::metadata(&target) {
        Ok(existing) if existing.is_dir() => removals.push(relative.to_path_buf()),
        Ok(existing) if same_file(&from.join(relative), &source, &target, &existing)? => {
            return Ok(());
        }
        _ => {}
    }
    copies.push((relative.to_path_buf(), source.len()));
    Ok(())
}

/// Whether the file at `b` is the one at `a`: the same size and, unless both were modified at
/// the same time, the same bytes.
fn same_file(a: &Path, a_meta: &fs::Metadata, b: &Path, b_meta: &fs::Metadata) -> io::Result<bool> {
    if a_meta.len() != b_meta.len() {
        return Ok(false);
    }
    if let (Ok(x), Ok(y)) = (a_meta.modified(), b_meta.modified()) {
        let apart = x.duration_since(y).or_else(|_| y.duration_since(x));
        if apart.is_ok_and(|apart| apart <= TIME_SLACK) {
            return Ok(true);
        }
    }
    same_bytes(a, b)
}

fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (fs::File::open(a)?, fs::File::open(b)?);
    let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let read = a.read(&mut x)?;
        if read == 0 {
            return Ok(b.read(&mut y[..1])? == 0);
        }
        b.read_exact(&mut y[..read])?;
        if x[..read] != y[..read] {
            return Ok(false);
        }
    }
}

/// Does what `plan` says, after keeping the top-level entries of the changing `SoundSwitch`
/// folder that change in `backup` (which is replaced). If it fails, those entries are put
/// back as they were.
pub fn apply(plan: &Plan, backup: &Path, progress: &Progress) -> io::Result<Applied> {
    let mut applied = Applied::default();
    if plan.is_empty() {
        return Ok(applied);
    }
    let _ = fs::remove_dir_all(backup);
    let mut kept = Vec::new();
    for name in &plan.changed {
        let entry = plan.to.join(name);
        if fs::symlink_metadata(&entry).is_ok() {
            copy_tree(&entry, &backup.join(name))?;
            kept.push(name.clone());
        }
    }
    if !kept.is_empty() {
        applied.backup = Some(backup.to_path_buf());
    }

    progress.phase(Phase::CopyingTracks, plan.bytes(), plan.copies.len() as u32);
    let result = (|| -> io::Result<()> {
        for removal in &plan.removals {
            let path = plan.to.join(removal);
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() => fs::remove_dir_all(&path)?,
                Ok(_) => fs::remove_file(&path)?,
                Err(_) => continue,
            }
            applied.removed += 1;
        }
        for (relative, _) in &plan.copies {
            let (from, to) = (plan.from.join(relative), plan.to.join(relative));
            copy_file(&from, &to, progress)?;
            keep_time(&from, &to);
            applied.copied += 1;
        }
        Ok(())
    })();
    if let Err(error) = result {
        // Back as it was: each entry that changed is what was kept, or gone if it was new.
        for name in &plan.changed {
            let entry = plan.to.join(name);
            let _ = fs::remove_dir_all(&entry).or_else(|_| fs::remove_file(&entry));
            if kept.contains(name) {
                let _ = copy_tree(&backup.join(name), &entry);
            }
        }
        return Err(error);
    }
    Ok(applied)
}

/// Gives `to` the modification time of `from`, so that the next sync sees the same file
/// without reading it.
fn keep_time(from: &Path, to: &Path) {
    let time = fs::metadata(from).and_then(|meta| meta.modified());
    if let (Ok(time), Ok(file)) = (time, fs::File::options().write(true).open(to)) {
        let _ = file.set_modified(time);
    }
}

/// Copies the file or folder `from` to `to`, with the files' modification times.
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    if fs::metadata(from)?.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        if let Some(folder) = to.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::copy(from, to)?;
        keep_time(from, to);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "oel-soundswitch-sync-{name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    /// Everything below `folder`, as relative paths with the files' contents.
    fn tree(folder: &Path) -> Vec<(String, Option<Vec<u8>>)> {
        fn walk(root: &Path, folder: &Path, out: &mut Vec<(String, Option<Vec<u8>>)>) {
            let mut entries: Vec<_> = fs::read_dir(folder).unwrap().flatten().collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let path = entry.path();
                let relative = path.strip_prefix(root).unwrap().display().to_string();
                if path.is_dir() {
                    out.push((relative, None));
                    walk(root, &path, out);
                } else {
                    out.push((relative, Some(fs::read(&path).unwrap())));
                }
            }
        }
        let mut out = Vec::new();
        walk(folder, folder, &mut out);
        out
    }

    /// A master drive with two projects and a fixture profile, and another drive whose
    /// SoundSwitch differs from it in every way there is.
    fn drives(root: &Path) -> (PathBuf, PathBuf) {
        let (from, to) = (root.join("from"), root.join("to"));
        let ss = from.join(FOLDER);
        write(&ss.join("laptop.ssproj/.ssproj"), b"{\"id\": 1}");
        write(
            &ss.join("laptop.ssproj/SoundSwitchTrackMap.bin"),
            b"new map",
        );
        write(&ss.join("laptop.ssproj/{A}.ssa"), b"lighting a");
        write(&ss.join("laptop.ssproj/recordable/0.dat"), b"controls");
        write(&ss.join("default.ssproj/.ssproj"), b"{\"id\": 2}");
        write(&ss.join("bar.plfix"), b"fixture");

        let other = to.join(FOLDER);
        write(&other.join("laptop.ssproj/.ssproj"), b"{\"id\": 1}");
        // Differs, with the same size, and older.
        let old = other.join("laptop.ssproj/SoundSwitchTrackMap.bin");
        write(&old, b"old map");
        fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        // Only here, inside a project the master has.
        write(&other.join("laptop.ssproj/{B}.ssa"), b"lighting b");
        write(&other.join("laptop.ssproj/old/x.dat"), b"x");
        // A project and a fixture profile only this side has.
        write(&other.join("phone.ssproj/.ssproj"), b"{\"id\": 3}");
        write(&other.join("own.plfix"), b"own");
        (from, to)
    }

    #[test]
    fn a_project_becomes_an_exact_copy_and_what_only_the_other_side_has_stays_unless_asked() {
        let temp = TempDir::new("mirror");
        let (from, to) = drives(&temp.0);

        let found = plan(&from, &to, false).unwrap();
        assert_eq!(
            found.changed,
            ["bar.plfix", "default.ssproj", "laptop.ssproj"],
            "phone.ssproj and own.plfix are only on the other side"
        );
        let applied = apply(&found, &temp.0.join("backup"), &Progress::default()).unwrap();
        assert_eq!((applied.copied, applied.removed), (5, 2));
        let mut wanted = tree(&from.join(FOLDER));
        wanted.push(("own.plfix".into(), Some(b"own".to_vec())));
        wanted.push(("phone.ssproj".into(), None));
        wanted.push(("phone.ssproj/.ssproj".into(), Some(b"{\"id\": 3}".to_vec())));
        wanted.sort();
        let mut got = tree(&to.join(FOLDER));
        got.sort();
        assert_eq!(got, wanted);
        // What was replaced was kept.
        assert_eq!(
            fs::read(temp.0.join("backup/laptop.ssproj/SoundSwitchTrackMap.bin")).unwrap(),
            b"old map"
        );
        assert_eq!(
            fs::read(temp.0.join("backup/laptop.ssproj/{B}.ssa")).unwrap(),
            b"lighting b"
        );

        let again = plan(&from, &to, false).unwrap();
        assert!(again.is_empty(), "the same now: {again:?}");
    }

    #[test]
    fn with_remove_missing_the_other_side_becomes_the_masters() {
        let temp = TempDir::new("prune");
        let (from, to) = drives(&temp.0);

        let found = plan(&from, &to, true).unwrap();
        assert_eq!(
            found.changed,
            [
                "bar.plfix",
                "default.ssproj",
                "laptop.ssproj",
                "own.plfix",
                "phone.ssproj"
            ]
        );
        apply(&found, &temp.0.join("backup"), &Progress::default()).unwrap();
        assert_eq!(tree(&to.join(FOLDER)), tree(&from.join(FOLDER)));
        assert!(temp.0.join("backup/phone.ssproj/.ssproj").is_file());
    }

    #[test]
    fn a_drive_without_soundswitch_changes_nothing_and_one_gets_it_whole() {
        let temp = TempDir::new("none");
        let (from, to) = drives(&temp.0);
        let empty = temp.0.join("empty");
        fs::create_dir_all(&empty).unwrap();

        assert!(plan(&empty, &to, true).unwrap().is_empty());
        let found = plan(&from, &empty, true).unwrap();
        let applied = apply(&found, &temp.0.join("backup"), &Progress::default()).unwrap();
        assert_eq!(applied.backup, None, "nothing was there to keep");
        assert_eq!(tree(&empty.join(FOLDER)), tree(&from.join(FOLDER)));
        drop(to);
    }

    #[test]
    fn a_failure_puts_back_what_was_there() {
        let temp = TempDir::new("fail");
        let (from, to) = drives(&temp.0);
        let before = tree(&to.join(FOLDER));
        let mut found = plan(&from, &to, true).unwrap();
        // A file that is gone by the time it is copied.
        found
            .copies
            .push((PathBuf::from("laptop.ssproj/gone.bin"), 1));

        assert!(apply(&found, &temp.0.join("backup"), &Progress::default()).is_err());
        let mut after = tree(&to.join(FOLDER));
        after.sort();
        let mut before = before;
        before.sort();
        let new: Vec<_> = after
            .iter()
            .filter(|entry| !before.contains(entry))
            .map(|entry| entry.0.clone())
            .collect();
        // bar.plfix and default.ssproj were new: they are gone again.
        assert!(new.is_empty(), "left behind: {new:?}");
        assert_eq!(after, before);
    }
}

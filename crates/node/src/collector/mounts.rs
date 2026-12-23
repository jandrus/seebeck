//! The kernel's mount table, and where a path in it really leads. Works on text only and
//! never looks at a mounted path.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Major and minor number of a block device.
pub type DevNum = (u32, u32);

/// One line of `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub id: u32,
    pub parent: u32,
    pub dev: DevNum,
    /// The folder of the file system that is shown. "/" is all of it.
    pub root: OsString,
    pub point: PathBuf,
    pub fs_type: String,
    pub source: PathBuf,
    /// Options of the file system itself. A service that may only read has `ro` in the
    /// options of every mount, but not in these.
    pub options: String,
}

impl Mount {
    pub fn has_option(&self, name: &str) -> bool {
        self.options.split(',').any(|o| o == name)
    }

    /// Whether an option like `logdev=/dev/sdb1` is set.
    pub fn names_device(&self, option: &str) -> bool {
        let mut set = self.options.split(',').filter_map(|o| o.split_once('='));
        set.any(|(name, value)| name == option && value != "none")
    }

    /// Whether this is the same mount, also if its options have changed.
    pub fn is(&self, other: &Self) -> bool {
        (self.id, self.parent, self.dev) == (other.id, other.parent, other.dev)
            && (&self.root, &self.point) == (&other.root, &other.point)
            && self.fs_type == other.fs_type
    }
}

#[derive(Debug, Clone, Default)]
pub struct MountTable(Vec<Mount>);

impl MountTable {
    pub fn parse(raw: &[u8]) -> io::Result<Self> {
        let lines = raw.split(|b| *b == b'\n').filter(|l| !l.is_empty());
        let mounts = lines.map(|line| {
            parse_line(line).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "a line that makes no sense")
            })
        });
        Ok(Self(mounts.collect::<io::Result<_>>()?))
    }

    pub fn mounts(&self) -> &[Mount] {
        &self.0
    }

    pub fn by_id(&self, id: u32) -> Option<&Mount> {
        self.0.iter().find(|m| m.id == id)
    }

    /// Every mount that the kernel passes on its way to `path`. The last one is where the
    /// path ends. A mount that was covered later stays in the table and looks normal, so
    /// its parents do not tell what is on the way now. What was mounted over `/` is not on
    /// the way: the kernel starts at the root folder of the process.
    pub fn walk(&self, path: &Path) -> Vec<&Mount> {
        let is_top = |m: &&Mount| {
            m.point == Path::new("/") && (m.parent == m.id || self.by_id(m.parent).is_none())
        };
        let Some(top) = self.0.iter().rfind(is_top) else {
            return Vec::new();
        };
        let mut passed = vec![top];
        let mut at = PathBuf::from("/");
        for part in path.components().skip(1) {
            at.push(part);
            self.enter(&at, &mut passed);
        }
        passed
    }

    /// Steps into what is mounted at `at`, and into what is mounted on top of that.
    fn enter<'a>(&'a self, at: &Path, passed: &mut Vec<&'a Mount>) {
        while let Some(here) = passed.last().map(|m| m.id) {
            let on_top = |m: &&Mount| m.parent == here && m.id != here && m.point == at;
            match self.0.iter().rfind(on_top) {
                Some(next) if !passed.iter().any(|m| m.id == next.id) => passed.push(next),
                _ => return,
            }
        }
    }
}

fn parse_line(line: &[u8]) -> Option<Mount> {
    let fields: Vec<&[u8]> = line.split(|b| *b == b' ').collect();
    // Between the mount options and the hyphen are any number of optional fields.
    let hyphen = 6 + fields.get(6..)?.iter().position(|f| *f == b"-")?;
    let number = |f: &[u8]| std::str::from_utf8(f).ok()?.parse::<u32>().ok();
    let mut dev = fields[2].split(|b| *b == b':');
    Some(Mount {
        id: number(fields[0])?,
        parent: number(fields[1])?,
        dev: (number(dev.next()?)?, number(dev.next()?)?),
        root: unescape(fields[3]),
        point: unescape(fields[4]).into(),
        fs_type: String::from_utf8_lossy(fields.get(hyphen + 1)?).into_owned(),
        source: unescape(fields.get(hyphen + 2)?).into(),
        options: String::from_utf8_lossy(fields.get(hyphen + 3)?).into_owned(),
    })
}

/// The kernel writes a space, for example, as `\040`.
fn unescape(field: &[u8]) -> OsString {
    let mut out = Vec::with_capacity(field.len());
    let mut rest = field;
    while let Some((&byte, tail)) = rest.split_first() {
        let octal = |b: &u8| (b'0'..=b'7').contains(b);
        if byte == b'\\' && tail.len() >= 3 && tail[..3].iter().all(octal) {
            let value = tail[..3]
                .iter()
                .fold(0u32, |v, b| v * 8 + u32::from(b - b'0'));
            out.push(value as u8);
            rest = &tail[3..];
        } else {
            out.push(byte);
            rest = tail;
        }
    }
    OsString::from_vec(out)
}

/// Whether the mount shows all of its file system.
pub fn shows_all(mount: &Mount) -> bool {
    mount.root.as_bytes() == b"/"
}

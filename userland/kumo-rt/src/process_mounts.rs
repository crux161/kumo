//J995_r62_001
//! PLAN/032 N1: a process's mount table, which names the session that serves each path.
//!
//! The entries come from the startup grants, are laid down before any other thread runs, and
//! never change. The longest prefix wins. A [`Source::Directory`] entry has no session: it is a
//! directory that exists only to hold mount points (`/initrd`, `/media`).
//!
//! A mount's path on its own server is always a tail of the path the program used, so routing
//! copies nothing: `/initrd/bin/ls` is `/bin/ls` there, and `/media/DISK/a` is `/a`.
//!
//! relibc compiles this file into libc (see `process_state.rs`). — TEAL

/// The most entries a table holds.
pub const MOUNT_MAX: usize = 8;
/// The longest mount point: `/media/` and a 32-byte label.
pub const MOUNT_PATH_MAX: usize = 39;

/// A second path for a session already granted: `[tag][the session's startup tag][mount point]`,
/// with no handle. The mount point must end in `/bin`, the only directory the boot image's
/// session serves. The launcher sends it after the session itself.
pub const STARTUP_TAG_BIND: u8 = b'D';

/// Who serves a mount.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// Nobody: the directory exists only in the table.
    Directory,
    /// The filesystem grant.
    Root,
    /// The read-only view of the boot image's programs.
    Image,
    /// The removable volume.
    Media,
}

#[derive(Clone, Copy)]
struct Mount {
    path: [u8; MOUNT_PATH_MAX],
    len: usize,
    /// Where the server's own path begins in a path under this mount.
    cut: usize,
    source: Source,
    bind: bool,
}

const UNUSED: Mount = Mount {
    path: [0; MOUNT_PATH_MAX],
    len: 0,
    cut: 0,
    source: Source::Directory,
    bind: false,
};

pub struct MountTable {
    mounts: [Mount; MOUNT_MAX],
    count: usize,
}

/// `path` below `dir`, without the leading `/`: empty when they are equal, `None` when `path`
/// is elsewhere. Both are canonical and absolute.
fn below<'a>(dir: &[u8], path: &'a [u8]) -> Option<&'a [u8]> {
    if dir == b"/" {
        return path.strip_prefix(b"/");
    }
    match path.strip_prefix(dir)? {
        b"" => Some(b""),
        rest => rest.strip_prefix(b"/"),
    }
}

impl MountTable {
    pub const fn new() -> Self {
        Self {
            mounts: [UNUSED; MOUNT_MAX],
            count: 0,
        }
    }

    /// Add `path`, served by `source` from its directory `served`. Refused when the path is not
    /// canonical, too long or already mounted, when the table is full, or when `path` does not
    /// end in `served` (which routing without a copy needs; `/` always will).
    pub fn mount(&mut self, path: &[u8], source: Source, served: &[u8]) -> bool {
        self.add(path, source, served, false)
    }

    /// [`Self::mount`], for a session that is already mounted somewhere else.
    pub fn bind(&mut self, path: &[u8], source: Source, served: &[u8]) -> bool {
        self.mounts().any(|mount| mount.source == source) && self.add(path, source, served, true)
    }

    fn add(&mut self, path: &[u8], source: Source, served: &[u8], bind: bool) -> bool {
        let canonical = path == b"/"
            || path.strip_prefix(b"/").is_some_and(|names| {
                names
                    .split(|&byte| byte == b'/')
                    .all(|name| !matches!(name, b"" | b"." | b".."))
            });
        let served = if served == b"/" { b"" } else { served };
        if !canonical
            || path.len() > MOUNT_PATH_MAX
            || !path.ends_with(served)
            || self.count == MOUNT_MAX
            || self.mounts().any(|mount| mount.path() == path)
        {
            return false;
        }
        let mount = &mut self.mounts[self.count];
        mount.path[..path.len()].copy_from_slice(path);
        mount.len = path.len();
        mount.cut = if path == b"/" {
            0
        } else {
            path.len() - served.len()
        };
        mount.source = source;
        mount.bind = bind;
        self.count += 1;
        true
    }

    fn mounts(&self) -> impl Iterator<Item = &Mount> {
        self.mounts[..self.count].iter()
    }

    fn serving(&self, path: &[u8]) -> Option<&Mount> {
        self.mounts()
            .filter(|mount| below(mount.path(), path).is_some())
            .max_by_key(|mount| mount.len)
    }

    /// Who serves `path`, and the name it has there. An empty table is one filesystem grant.
    pub fn route<'a>(&self, path: &'a [u8]) -> (Source, &'a [u8]) {
        match self.serving(path) {
            None => (Source::Root, path),
            Some(mount) => match &path[mount.cut..] {
                b"" => (mount.source, b"/"),
                served => (mount.source, served),
            },
        }
    }

    /// The number, from 1, of the directory `path` when it exists only in the table.
    pub fn directory(&self, path: &[u8]) -> Option<u64> {
        self.mounts()
            .position(|mount| mount.source == Source::Directory && mount.path() == path)
            .map(|index| index as u64 + 1)
    }

    /// The names that mounts put into directory `dir`, each once.
    pub fn children<'t>(&'t self, dir: &'t [u8]) -> impl Iterator<Item = &'t [u8]> {
        let name = move |mount: &'t Mount| {
            below(dir, mount.path())
                .filter(|rest| !rest.is_empty())?
                .split(|&byte| byte == b'/')
                .next()
        };
        self.mounts().enumerate().filter_map(move |(index, mount)| {
            let found = name(mount)?;
            let first = self
                .mounts()
                .take(index)
                .all(|earlier| name(earlier) != Some(found));
            first.then_some(found)
        })
    }

    /// The mount points added by [`Self::bind`], for a child that gets the same table.
    pub fn binds(&self) -> impl Iterator<Item = (&[u8], Source)> {
        self.mounts()
            .filter(|mount| mount.bind)
            .map(|mount| (mount.path(), mount.source))
    }
}

impl Mount {
    fn path(&self) -> &[u8] {
        &self.path[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn login() -> MountTable {
        let mut table = MountTable::new();
        assert!(table.mount(b"/", Source::Root, b"/"));
        assert!(table.mount(b"/initrd", Source::Directory, b"/"));
        assert!(table.mount(b"/initrd/bin", Source::Image, b"/bin"));
        assert!(table.mount(b"/media", Source::Directory, b"/"));
        assert!(table.mount(b"/media/DISK", Source::Media, b"/"));
        table
    }

    fn names<'t>(table: &'t MountTable, dir: &'t [u8]) -> Vec<&'t [u8]> {
        table.children(dir).collect()
    }

    #[test]
    fn the_longest_prefix_serves_a_path() {
        let table = login();
        let cases: [(&[u8], Source, &[u8]); 12] = [
            (b"/", Source::Root, b"/"),
            (b"/etc/passwd", Source::Root, b"/etc/passwd"),
            (b"/initrd2/bin", Source::Root, b"/initrd2/bin"),
            (b"/mediafoo", Source::Root, b"/mediafoo"),
            (b"/initrd", Source::Directory, b"/"),
            (b"/initrd/etc", Source::Directory, b"/etc"),
            (b"/initrd/bin", Source::Image, b"/bin"),
            (b"/initrd/bin/ls", Source::Image, b"/bin/ls"),
            (b"/initrd/binary", Source::Directory, b"/binary"),
            (b"/media/DISK", Source::Media, b"/"),
            (b"/media/DISK/a/b", Source::Media, b"/a/b"),
            (b"/media/DISK2", Source::Directory, b"/DISK2"),
        ];
        for (path, source, served) in cases {
            assert_eq!(table.route(path), (source, served), "{path:?}");
        }
        assert_eq!(
            MountTable::new().route(b"/a"),
            (Source::Root, b"/a".as_slice())
        );
    }

    #[test]
    fn mount_points_are_listed_once_in_their_parent() {
        let mut table = login();
        assert_eq!(names(&table, b"/"), [b"initrd".as_slice(), b"media"]);
        assert_eq!(names(&table, b"/initrd"), [b"bin".as_slice()]);
        assert_eq!(names(&table, b"/media"), [b"DISK".as_slice()]);
        assert!(names(&table, b"/usr").is_empty());
        assert!(names(&table, b"/initrd/bin").is_empty());
        assert!(names(&table, b"/media/DISK").is_empty());
        assert!(names(&table, b"/med").is_empty());
        assert!(table.bind(b"/usr/bin", Source::Image, b"/bin"));
        assert_eq!(
            names(&table, b"/"),
            [b"initrd".as_slice(), b"media", b"usr"]
        );
        assert_eq!(names(&table, b"/usr"), [b"bin".as_slice()]);
        assert_eq!(table.directory(b"/initrd"), Some(2));
        assert_eq!(table.directory(b"/media"), Some(4));
        assert_eq!(table.directory(b"/usr"), None);
        assert_eq!(table.directory(b"/media/DISK"), None);
    }

    #[test]
    fn a_bind_shows_a_granted_session_at_a_second_path() {
        let mut table = login();
        assert!(table.bind(b"/bin", Source::Image, b"/bin"));
        assert!(table.bind(b"/usr/bin", Source::Image, b"/bin"));
        assert_eq!(
            table.route(b"/bin/ls"),
            (Source::Image, b"/bin/ls".as_slice())
        );
        assert_eq!(
            table.route(b"/usr/bin"),
            (Source::Image, b"/bin".as_slice())
        );
        assert_eq!(
            table.route(b"/usr/lib"),
            (Source::Root, b"/usr/lib".as_slice())
        );
        let binds: Vec<_> = table.binds().collect();
        assert_eq!(
            binds,
            [
                (b"/bin".as_slice(), Source::Image),
                (b"/usr/bin", Source::Image)
            ]
        );
        // Without the session there is nothing to bind.
        let mut bare = MountTable::new();
        assert!(bare.mount(b"/", Source::Root, b"/"));
        assert!(!bare.bind(b"/bin", Source::Image, b"/bin"));
        assert_eq!(
            bare.route(b"/bin/ls"),
            (Source::Root, b"/bin/ls".as_slice())
        );
    }

    #[test]
    fn a_bad_mount_is_refused_and_changes_nothing() {
        let mut table = login();
        for path in [
            b"".as_slice(),
            b"bin",
            b"//",
            b"/bin/",
            b"/a//bin",
            b"/./bin",
            b"/../bin",
            b"/initrd/bin",
            &[b'/'; MOUNT_PATH_MAX + 1],
        ] {
            assert!(!table.bind(path, Source::Image, b"/bin"), "{path:?}");
        }
        assert!(!table.bind(b"/tools", Source::Image, b"/bin"));
        assert_eq!(table.binds().count(), 0);
        let mut label = [b'x'; MOUNT_PATH_MAX];
        label[..7].copy_from_slice(b"/media/");
        for last in [b'a', b'b', b'c'] {
            label[MOUNT_PATH_MAX - 1] = last;
            assert!(table.mount(&label, Source::Media, b"/"));
        }
        assert!(!table.mount(b"/more", Source::Media, b"/"));
        assert_eq!(table.route(&label), (Source::Media, b"/".as_slice()));
    }
}

//! Is a folder on a network file system? Network folders get more I/O
//! threads (each request waits on a round trip, not on the CPU) and
//! periodic rescans (change notifications from file servers are unreliable,
//! and on Linux inotify never sees changes made by other machines).
//!
//! Detection without `unsafe`:
//! - Windows: `\\server\share` paths, and mapped drive letters, which
//!   canonicalize to `\\?\UNC\server\share\...`.
//! - Linux: the file-system type of the mount holding the folder, from
//!   `/proc/self/mountinfo` (cifs, nfs, sshfs, ...).
//! - macOS: the type of that mount from `mount`'s output (smbfs, nfs, ...).

use std::path::Path;

/// File-system types that live on another machine.
const NETWORK_TYPES: &[&str] = &[
    "cifs",
    "smb3",
    "smbfs",
    "nfs",
    "nfs4",
    "afs",
    "afpfs",
    "ncpfs",
    "9p",
    "webdav",
    "davfs",
    "ceph",
    "glusterfs",
    "lustre",
    "fuse.sshfs",
    "fuse.rclone",
    "fuse.davfs2",
    "fuse.s3fs",
    "fuse.glusterfs",
];

fn network_type(fs_type: &str) -> bool {
    NETWORK_TYPES.contains(&fs_type)
}

/// A UNC path as written: `\\server\share`, `\\?\UNC\...` or `//server/share`.
pub fn is_unc(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with(r"\\?\UNC\")
        || (s.starts_with(r"\\") && !s.starts_with(r"\\?\") && !s.starts_with(r"\\.\"))
        || (cfg!(windows) && s.starts_with("//"))
}

/// Whether `path` is on a network file system. Unknown counts as local.
pub fn is_network_path(path: &Path) -> bool {
    if is_unc(path) {
        return true;
    }
    let Ok(real) = std::fs::canonicalize(path) else {
        return false;
    };
    if cfg!(windows) {
        is_unc(&real)
    } else if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/self/mountinfo")
            .ok()
            .and_then(|t| mount_type_linux(&t, &real.to_string_lossy()))
            .is_some_and(|t| network_type(&t))
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("/sbin/mount")
            .output()
            .ok()
            .and_then(|o| {
                mount_type_macos(&String::from_utf8_lossy(&o.stdout), &real.to_string_lossy())
            })
            .is_some_and(|t| network_type(&t))
    } else {
        false
    }
}

/// Folder names cloud-sync clients create for their synced folders, matched
/// as one path component: Dropbox, Google Drive ("My Drive" inside it),
/// Box, iCloud for Windows and OneDrive (any component starting with
/// "OneDrive", e.g. "OneDrive - Company").
const CLOUD_FOLDERS: &[&str] = &[
    "Dropbox",
    "Google Drive",
    "My Drive",
    "Box",
    "iCloudDrive",
    "iCloud Drive",
];

/// Whether `path` is in a folder a cloud service syncs (iCloud Drive,
/// OneDrive, Dropbox, Google Drive, Box...), where files may have to be
/// downloaded before they can be read. From the path alone:
/// `~/Library/Mobile Documents` (iCloud) and `~/Library/CloudStorage` (the
/// File Provider services) on macOS, the clients' folder names elsewhere.
pub fn is_cloud_path(path: &Path) -> bool {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    cloud_components(&real) || cloud_components(path)
}

fn cloud_components(path: &Path) -> bool {
    let parts: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let library = parts
        .windows(2)
        .any(|w| w[0] == "Library" && (w[1] == "Mobile Documents" || w[1] == "CloudStorage"));
    library
        || parts.iter().any(|p| {
            CLOUD_FOLDERS.iter().any(|c| p.eq_ignore_ascii_case(c))
                || p.to_ascii_lowercase().starts_with("onedrive")
        })
}

/// Whether reaching `path` can take long: a network file system or a
/// cloud-synced folder. Slow vaults get longer waits.
pub fn is_slow_path(path: &Path) -> bool {
    is_cloud_path(path) || is_network_path(path)
}

/// Undoes mountinfo's octal escapes (`\040` for a space).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether mount point `mount` holds `path` (both absolute, `/` separators).
fn holds(mount: &str, path: &str) -> bool {
    mount == "/"
        || path == mount
        || (path.starts_with(mount) && path.as_bytes().get(mount.len()) == Some(&b'/'))
}

/// The file-system type of the deepest mount holding `path`, from the text
/// of `/proc/self/mountinfo`.
fn mount_type_linux(mountinfo: &str, path: &str) -> Option<String> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(' ').collect();
            let mount = unescape(fields.get(4)?);
            let dash = fields.iter().position(|f| *f == "-")?;
            let fs_type = fields.get(dash + 1)?.to_string();
            Some((mount, fs_type))
        })
        .filter(|(mount, _)| holds(mount, path))
        .max_by_key(|(mount, _)| mount.len())
        .map(|(_, t)| t)
}

/// The same from macOS `mount` output:
/// `//user@server/share on /Volumes/share (smbfs, nodev, nosuid, ...)`.
fn mount_type_macos(mount_output: &str, path: &str) -> Option<String> {
    mount_output
        .lines()
        .filter_map(|line| {
            let (_, rest) = line.split_once(" on ")?;
            let open = rest.rfind(" (")?;
            let mount = rest[..open].to_string();
            let fs_type = rest[open + 2..]
                .split([',', ')'])
                .next()?
                .trim()
                .to_string();
            Some((mount, fs_type))
        })
        .filter(|(mount, _)| holds(mount, path))
        .max_by_key(|(mount, _)| mount.len())
        .map(|(_, t)| t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_folders() {
        let icloud = "/Users/me/Library/Mobile Documents/iCloud~md~obsidian/Documents/Notes";
        assert!(cloud_components(Path::new(icloud)));
        assert!(cloud_components(Path::new(
            "/Users/me/Library/CloudStorage/GoogleDrive-me@x.com/My Drive/kb"
        )));
        // Backslashes separate folders only on Windows.
        if cfg!(windows) {
            assert!(cloud_components(Path::new(
                r"C:\Users\me\OneDrive - Company\kb"
            )));
            assert!(cloud_components(Path::new(r"C:\Users\me\iCloudDrive\kb")));
        }
        assert!(cloud_components(Path::new(
            "/home/me/OneDrive - Company/kb"
        )));
        assert!(cloud_components(Path::new("/home/me/Dropbox/kb")));
        assert!(!cloud_components(Path::new("/Users/me/Documents/kb")));
        assert!(!cloud_components(Path::new(
            "/Users/me/Library/Application Support/x"
        )));
        assert!(!cloud_components(Path::new("/home/me/Boxes/kb")));
    }

    #[test]
    fn unc_paths() {
        assert!(is_unc(Path::new(r"\\?\UNC\server\share\kb")));
        assert!(is_unc(Path::new(r"\\server\share")));
        assert!(!is_unc(Path::new(r"\\?\C:\Users")));
        assert!(!is_unc(Path::new(r"\\.\pipe\x")));
        assert!(!is_unc(Path::new("/home/me/kb")));
    }

    #[test]
    fn linux_mounts() {
        let info = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw
40 22 0:40 / /mnt/kb rw,relatime shared:20 - cifs //server/TeamShare rw,vers=3.1.1
41 22 0:41 / /mnt/my\\040share rw - nfs4 server:/export rw
42 40 0:42 / /mnt/kb/local rw - tmpfs tmpfs rw";
        assert_eq!(mount_type_linux(info, "/home/me").as_deref(), Some("ext4"));
        assert_eq!(
            mount_type_linux(info, "/mnt/kb/notes").as_deref(),
            Some("cifs")
        );
        assert_eq!(mount_type_linux(info, "/mnt/kb").as_deref(), Some("cifs"));
        assert_eq!(mount_type_linux(info, "/mnt/kbx").as_deref(), Some("ext4"));
        assert_eq!(
            mount_type_linux(info, "/mnt/kb/local/x").as_deref(),
            Some("tmpfs")
        );
        assert_eq!(
            mount_type_linux(info, "/mnt/my share/a").as_deref(),
            Some("nfs4")
        );
        assert!(network_type("cifs") && network_type("fuse.sshfs") && !network_type("ext4"));
    }

    #[test]
    fn macos_mounts() {
        let out = "\
/dev/disk3s1s1 on / (apfs, sealed, local, read-only, journaled)
/dev/disk3s5 on /System/Volumes/Data (apfs, local, journaled, nobrowse)
//me@server/TeamShare on /Volumes/Team Share (smbfs, nodev, nosuid, mounted by me)
server:/export on /Volumes/nfs (nfs)";
        assert_eq!(mount_type_macos(out, "/Users/me").as_deref(), Some("apfs"));
        assert_eq!(
            mount_type_macos(out, "/Volumes/Team Share/kb").as_deref(),
            Some("smbfs")
        );
        assert_eq!(
            mount_type_macos(out, "/Volumes/nfs").as_deref(),
            Some("nfs")
        );
    }

    #[test]
    fn local_temp_folder_is_local() {
        assert!(!is_network_path(&std::env::temp_dir()));
    }
}

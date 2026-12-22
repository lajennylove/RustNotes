//! Installing and removing plugins. A [`Package`] is read from a folder, a
//! `.zip` (with or without one top folder) or files built into the app, and
//! checked completely (manifest, code, `rn_init`) before anything is
//! written. [`Package::install`] writes it next to the plugins folder's
//! other plugins and swaps it in, so a failed install leaves the plugin
//! that was there.

use crate::{Host, Manifest};
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// The most a plugin may hold, all files together.
pub const MAX_SIZE: u64 = 64 << 20;

/// A plugin ready to install.
#[derive(Debug, Clone)]
pub struct Package {
    pub manifest: Manifest,
    /// Relative paths (with `/`) and contents.
    pub files: Vec<(String, Vec<u8>)>,
}

/// A folder in the plugins folder.
#[derive(Debug, Clone)]
pub struct Installed {
    pub dir: PathBuf,
    /// Its manifest, or why it could not be read.
    pub manifest: Result<Manifest, String>,
}

impl Package {
    /// From files: needs `manifest.json` and `plugin.wasm` or `plugin.wat`
    /// at the top, and a plugin that loads.
    pub fn from_files(files: Vec<(String, Vec<u8>)>) -> Result<Package, String> {
        let get = |name: &str| files.iter().find(|(p, _)| p == name).map(|(_, b)| b);
        let manifest = get("manifest.json").ok_or("there is no manifest.json")?;
        let manifest = String::from_utf8_lossy(manifest).into_owned();
        let code = get("plugin.wasm")
            .or_else(|| get("plugin.wat"))
            .ok_or("there is no plugin.wasm or plugin.wat")?;
        let total: u64 = files.iter().map(|(_, b)| b.len() as u64).sum();
        if total > MAX_SIZE {
            return Err("the plugin is larger than 64 MiB".into());
        }
        // Loading runs rn_init in the sandbox: a plugin that does not load
        // is not installed.
        Host::new().add(&manifest, code)?;
        Ok(Package {
            manifest: Manifest::parse(&manifest)?,
            files,
        })
    }

    /// From a plugin folder (its files and subfolders; hidden ones and
    /// links left out).
    pub fn from_dir(dir: &Path) -> Result<Package, String> {
        let mut files = Vec::new();
        let mut total = 0u64;
        let mut stack = vec![(dir.to_path_buf(), String::new())];
        while let Some((d, prefix)) = stack.pop() {
            let entries = std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))?;
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(kind) = e.file_type() else { continue };
                if name.starts_with('.') || kind.is_symlink() {
                    continue;
                }
                let rel = format!("{prefix}{name}");
                if kind.is_dir() {
                    stack.push((e.path(), format!("{rel}/")));
                } else {
                    total += e.metadata().map(|m| m.len()).unwrap_or(0);
                    if total > MAX_SIZE {
                        return Err("the plugin is larger than 64 MiB".into());
                    }
                    let bytes = std::fs::read(e.path()).map_err(|e| format!("{rel}: {e}"))?;
                    files.push((rel, bytes));
                }
            }
        }
        files.sort();
        Package::from_files(files)
    }

    /// From a `.zip`: the plugin's files at the top, or in one folder.
    pub fn from_zip(bytes: &[u8]) -> Result<Package, String> {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .map_err(|e| format!("not a zip file: {e}"))?;
        let mut files = Vec::new();
        let mut total = 0u64;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            if entry.is_dir() {
                continue;
            }
            // Names that would leave the folder (`../`, absolute) are refused.
            let Some(path) = entry.enclosed_name() else {
                let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
                return Err(format!("unsafe file name in the zip: {name}"));
            };
            let rel: Vec<String> = path
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            if rel.iter().any(|c| c.starts_with('.')) || rel.contains(&"__MACOSX".to_string()) {
                continue;
            }
            // Read at most what is left of the limit, whatever the header says.
            let mut data = Vec::new();
            (&mut entry)
                .take(MAX_SIZE - total + 1)
                .read_to_end(&mut data)
                .map_err(|e| e.to_string())?;
            total += data.len() as u64;
            if total > MAX_SIZE {
                return Err("the plugin is larger than 64 MiB".into());
            }
            files.push((rel.join("/"), data));
        }
        // Everything in one folder (`my-plugin/manifest.json`): drop it.
        let has_top = files.iter().any(|(p, _)| p == "manifest.json");
        if !has_top {
            let tops: std::collections::BTreeSet<&str> = files
                .iter()
                .filter_map(|(p, _)| p.split_once('/').map(|(t, _)| t))
                .collect();
            let inside = files.iter().all(|(p, _)| p.contains('/'));
            if tops.len() == 1 && inside {
                let top = format!("{}/", tops.into_iter().next().unwrap_or_default());
                files = files
                    .into_iter()
                    .map(|(p, b)| (p[top.len()..].to_string(), b))
                    .collect();
            }
        }
        files.sort();
        Package::from_files(files)
    }

    /// Installs into `plugins_dir/<id>`, replacing the plugin with the same
    /// id (in whatever folder it was). Returns the plugin's folder.
    pub fn install(&self, plugins_dir: &Path) -> Result<PathBuf, String> {
        let id = &self.manifest.id;
        let fail = |e: std::io::Error| e.to_string();
        std::fs::create_dir_all(plugins_dir).map_err(fail)?;
        let target = plugins_dir.join(id);
        let staging = plugins_dir.join(format!(".{id}.installing"));
        let old = plugins_dir.join(format!(".{id}.old"));
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_dir_all(&old);
        for (rel, bytes) in &self.files {
            let mut path = staging.clone();
            path.extend(rel.split('/'));
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(fail)?;
            }
            std::fs::write(&path, bytes).map_err(fail)?;
        }
        // The same plugin in another folder (copied there by hand) would
        // clash with the new one: it goes too.
        for other in installed(plugins_dir) {
            if other.dir != target && other.manifest.as_ref().is_ok_and(|m| &m.id == id) {
                std::fs::remove_dir_all(&other.dir).map_err(fail)?;
            }
        }
        if target.exists() {
            std::fs::rename(&target, &old).map_err(fail)?;
        }
        if let Err(e) = std::fs::rename(&staging, &target) {
            // Put the previous version back.
            let _ = std::fs::rename(&old, &target);
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e.to_string());
        }
        let _ = std::fs::remove_dir_all(&old);
        Ok(target)
    }
}

/// Plugins that come with the app (`bundled/`), offered in the plugin
/// manager; installed like any other, so they can be removed.
pub fn bundled() -> Vec<Package> {
    const COVER_IMAGE: [(&str, &str); 2] = [
        (
            "manifest.json",
            include_str!("../bundled/cover-image/manifest.json"),
        ),
        (
            "plugin.wat",
            include_str!("../bundled/cover-image/plugin.wat"),
        ),
    ];
    [COVER_IMAGE]
        .into_iter()
        .filter_map(|files| {
            let files = files
                .iter()
                .map(|(name, text)| (name.to_string(), text.as_bytes().to_vec()))
                .collect();
            Package::from_files(files)
                .inspect_err(|e| eprintln!("bundled plugin: {e}"))
                .ok()
        })
        .collect()
}

/// The plugin folders in `plugins_dir`, by folder name.
pub fn installed(plugins_dir: &Path) -> Vec<Installed> {
    let mut out: Vec<Installed> = std::fs::read_dir(plugins_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path().join("manifest.json")).ok()?;
            Some(Installed {
                dir: e.path(),
                manifest: Manifest::parse(&text),
            })
        })
        .collect();
    out.sort_by(|a, b| a.dir.cmp(&b.dir));
    out
}

/// Removes an installed plugin's folder; refuses one outside `plugins_dir`.
pub fn remove(plugins_dir: &Path, dir: &Path) -> Result<(), String> {
    let inside = dir.parent() == Some(plugins_dir)
        && dir
            .file_name()
            .is_some_and(|n| !n.to_string_lossy().starts_with('.'));
    if !inside {
        return Err(format!("{} is not in the plugins folder", dir.display()));
    }
    std::fs::remove_dir_all(dir).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    const COVER: &str = include_str!("../bundled/cover-image/plugin.wat");
    const COVER_MANIFEST: &str = include_str!("../bundled/cover-image/manifest.json");

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in files {
            out.start_file(*name, options).unwrap();
            out.write_all(bytes).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    #[test]
    fn installs_from_a_zip_and_replaces_older_versions() {
        let dir = tempfile::tempdir().unwrap();
        let plugins = dir.path().join("plugins");
        // A zip with everything in one folder, plus macOS clutter.
        let bytes = zip(&[
            ("cover/manifest.json", COVER_MANIFEST.as_bytes()),
            ("cover/plugin.wat", COVER.as_bytes()),
            ("cover/docs/README.md", b"read me"),
            ("__MACOSX/cover/._plugin.wat", b"junk"),
        ]);
        let package = Package::from_zip(&bytes).unwrap();
        assert_eq!(package.manifest.id, "cover-image");
        let target = package.install(&plugins).unwrap();
        assert_eq!(target, plugins.join("cover-image"));
        assert_eq!(
            std::fs::read_to_string(target.join("docs/README.md")).unwrap(),
            "read me"
        );
        // A copy by hand under another folder name is replaced too.
        let by_hand = plugins.join("my-cover");
        std::fs::create_dir(&by_hand).unwrap();
        std::fs::write(by_hand.join("manifest.json"), COVER_MANIFEST).unwrap();
        let newer = COVER_MANIFEST.replace("1.0.0", "1.1.0");
        let package = Package::from_files(vec![
            ("manifest.json".into(), newer.into_bytes()),
            ("plugin.wat".into(), COVER.as_bytes().to_vec()),
        ])
        .unwrap();
        package.install(&plugins).unwrap();
        let all = installed(&plugins);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].manifest.as_ref().unwrap().version, "1.1.0");
        assert!(!target.join("docs").exists());
        let host = Host::load_dir_except(&plugins, &[]);
        assert_eq!(host.plugins.len(), 1);
        assert!(
            Host::load_dir_except(&plugins, &["cover-image".into()])
                .plugins
                .is_empty()
        );
        remove(&plugins, &target).unwrap();
        assert!(installed(&plugins).is_empty());
        assert!(remove(&plugins, dir.path()).is_err());
    }

    #[test]
    fn refuses_broken_or_unsafe_packages() {
        let e = Package::from_zip(b"nope").unwrap_err();
        assert!(e.contains("not a zip"), "{e}");
        let e = Package::from_zip(&zip(&[("plugin.wat", COVER.as_bytes())])).unwrap_err();
        assert!(e.contains("manifest.json"), "{e}");
        let e = Package::from_zip(&zip(&[
            ("manifest.json", COVER_MANIFEST.as_bytes()),
            (
                "plugin.wat",
                b"(module (func (export \"rn_init\") unreachable))",
            ),
        ]))
        .unwrap_err();
        assert!(e.contains("unreachable"), "{e}");
        let e = Package::from_zip(&zip(&[
            ("manifest.json", COVER_MANIFEST.as_bytes()),
            ("plugin.wat", COVER.as_bytes()),
            ("../evil.txt", b"x"),
        ]))
        .unwrap_err();
        assert!(e.contains("unsafe"), "{e}");
    }

    #[test]
    fn bundled_plugins_load() {
        let all = bundled();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].manifest.id, "cover-image");
    }

    #[test]
    fn reads_plugin_folders() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("assets")).unwrap();
        std::fs::create_dir_all(src.join(".git")).unwrap();
        std::fs::write(src.join("manifest.json"), COVER_MANIFEST).unwrap();
        std::fs::write(src.join("plugin.wat"), COVER).unwrap();
        std::fs::write(src.join("assets/x.txt"), "x").unwrap();
        std::fs::write(src.join(".git/HEAD"), "x").unwrap();
        let p = Package::from_dir(&src).unwrap();
        let names: Vec<&str> = p.files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["assets/x.txt", "manifest.json", "plugin.wat"]);
    }
}

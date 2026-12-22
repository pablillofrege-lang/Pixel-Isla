//! Browser extensions for the web drawer: Chrome Web Store
//! links and unpacked folders (with a `manifest.json`) given in Settings are
//! loaded into the drawer's own WebView2 profile.
//!
//! A store link is downloaded once (the extension's `.crx` from Google's update
//! service), unpacked under `%LOCALAPPDATA%\PixelIsla\extensions\<id>` and loaded
//! from there. That network use happens only for a link the user added and only
//! the first time and again when it is older than a week (only while the drawer
//! is open); with none, nothing here runs. An extension taken out of Settings
//! is deleted from that folder, and the drawer drops it from its profile.

use std::{
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};

/// A store extension is downloaded again when its copy is older than this.
const REFRESH_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);
/// Most a `.crx` may weigh.
const MAX_CRX_BYTES: u64 = 64 * 1024 * 1024;

/// The store ids the settings ask for (what `refresh_stale` looks after).
static WANTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What the drawer loads: folders that exist and have a manifest.
static LOADED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The folders to load into the next drawer.
#[must_use]
pub fn loaded() -> Vec<PathBuf> {
    LOADED.lock().map(|g| g.clone()).unwrap_or_default()
}

fn set_loaded(folders: Vec<PathBuf>) {
    if let Ok(mut guard) = LOADED.lock() {
        *guard = folders;
    }
}

/// The 32-letter id (`a`–`p`) of a Chrome Web Store address, or of a bare id.
#[must_use]
pub fn store_id(link: &str) -> Option<String> {
    let link = link.trim();
    let candidate = if link.starts_with("https://") {
        let rest = link.strip_prefix("https://")?;
        let (host, path) = rest.split_once('/')?;
        if !matches!(host, "chrome.google.com" | "chromewebstore.google.com") {
            return None;
        }
        path.split(['/', '?', '#']).find(|part| is_id(part))?
    } else {
        link
    };
    is_id(candidate).then(|| candidate.to_owned())
}

fn is_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

/// The ZIP inside a `.crx` file (versions 2 and 3).
#[must_use]
pub fn crx_zip(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.get(0..4)? != b"Cr24" {
        return None;
    }
    let version = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?);
    let start = match version {
        3 => 12 + u32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?) as usize,
        2 => {
            let key = u32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?) as usize;
            let sig = u32::from_le_bytes(bytes.get(12..16)?.try_into().ok()?) as usize;
            16 + key + sig
        }
        _ => return None,
    };
    bytes.get(start..)
}

/// Unpacks a ZIP into `dest`, refusing any entry that would leave it.
pub fn unpack(zip_bytes: &[u8], dest: &Path) -> Result<usize, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).map_err(|e| e.to_string())?;
    let mut written = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(relative) = entry.enclosed_name() else {
            continue; // `..` or an absolute path: skipped.
        };
        let target = dest.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            continue;
        }
        if entry.size() > 64 * 1024 * 1024 {
            return Err("archivo demasiado grande".into());
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|e| e.to_string())?;
        std::fs::write(&target, data).map_err(|e| e.to_string())?;
        written += 1;
    }
    Ok(written)
}

fn is_extension_folder(path: &Path) -> bool {
    path.join("manifest.json").is_file()
}

fn store_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("PixelIsla")
        .join("extensions")
}

/// Whether a redirect of the download may be followed: only Google's own hosts.
fn is_google_host(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some_and(|host| {
            host == "google.com"
                || host.ends_with(".google.com")
                || host.ends_with(".googleusercontent.com")
                || host.ends_with(".gvt1.com")
        })
}

/// Downloads and unpacks one store extension, replacing the copy there (which
/// stays if anything fails). The `.crx` is not checked against its signature:
/// what protects it is HTTPS to Google and redirects only to Google's hosts.
fn download(id: &str) -> Option<PathBuf> {
    let store = store_dir();
    let dest = store.join(id);
    let url = format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prod=chromecrx&prodversion=130.0.0.0&acceptformat=crx2,crx3&x=id%3D{id}%26uc"
    );
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && is_google_host(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .ok()?;
    let answer = client.get(url).send().ok()?;
    if !answer.status().is_success() {
        return None;
    }
    // Read at most one byte over the limit, never the whole answer first.
    let mut bytes = Vec::new();
    answer
        .take(MAX_CRX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_CRX_BYTES {
        return None;
    }
    let zip = crx_zip(&bytes)?;
    let partial = store.join(format!("{id}.partial"));
    let _ = std::fs::remove_dir_all(&partial);
    unpack(zip, &partial).ok()?;
    if !is_extension_folder(&partial) {
        let _ = std::fs::remove_dir_all(&partial);
        return None;
    }
    swap_in(&partial, &dest)?;
    Some(dest)
}

/// Puts `new` in place of `dest`; the old one comes back if the move fails.
fn swap_in(new: &Path, dest: &Path) -> Option<()> {
    let old = dest.with_extension("old");
    let _ = std::fs::remove_dir_all(&old);
    if dest.exists() {
        std::fs::rename(dest, &old).ok()?;
    }
    if std::fs::rename(new, dest).is_err() {
        let _ = std::fs::rename(&old, dest);
        let _ = std::fs::remove_dir_all(new);
        return None;
    }
    let _ = std::fs::remove_dir_all(&old);
    Some(())
}

fn install(id: &str) -> Option<PathBuf> {
    let dest = store_dir().join(id);
    if is_extension_folder(&dest) {
        return Some(dest);
    }
    download(id)
}

/// Whether a copy last written at `modified` is due to be downloaded again.
fn is_stale(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified)
        .is_ok_and(|age| age >= REFRESH_AFTER)
}

/// Deletes from the store the extensions the settings no longer list.
fn prune(store: &Path, keep: &[String]) {
    let Ok(entries) = std::fs::read_dir(store) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Only folders that are exactly a store id (never a half download of ours).
        if is_id(&name) && !keep.contains(&name) && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// With the drawer open: download again the store extensions whose copy is
/// older than a week, in the background. What fails leaves the old copy.
pub fn refresh_stale() {
    let ids = WANTED.lock().map(|g| g.clone()).unwrap_or_default();
    let now = SystemTime::now();
    let stale: Vec<String> = ids
        .into_iter()
        .filter(|id| {
            std::fs::metadata(store_dir().join(id).join("manifest.json"))
                .and_then(|meta| meta.modified())
                .is_ok_and(|modified| is_stale(modified, now))
        })
        .collect();
    if stale.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("pixel-isla-extensions-refresh".into())
        .spawn(move || {
            for id in &stale {
                if download(id).is_some() {
                    // The new copy is loaded the next time the drawer opens.
                    pixel_shell::log::line(&format!("extensión {id} actualizada"));
                }
            }
        });
}

/// Applies the settings: the unpacked folders are loaded at once; the store links
/// are downloaded in the background (first time only) and added when ready.
/// A store extension no longer listed is deleted.
pub fn apply(folders: &[String], links: &[String]) {
    let mut ready: Vec<PathBuf> = folders
        .iter()
        .map(PathBuf::from)
        .filter(|p| is_extension_folder(p))
        .collect();
    let ids: Vec<String> = links.iter().filter_map(|l| store_id(l)).collect();
    prune(&store_dir(), &ids);
    if let Ok(mut wanted) = WANTED.lock() {
        wanted.clone_from(&ids);
    }
    for id in &ids {
        let dest = store_dir().join(id);
        if is_extension_folder(&dest) {
            ready.push(dest);
        }
    }
    set_loaded(ready.clone());
    let missing: Vec<String> = ids
        .into_iter()
        .filter(|id| !is_extension_folder(&store_dir().join(id)))
        .collect();
    if missing.is_empty() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("pixel-isla-extensions".into())
        .spawn(move || {
            let mut all = ready;
            for id in &missing {
                if let Some(path) = install(id) {
                    all.push(path);
                }
            }
            set_loaded(all);
        });
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write;

    const ID: &str = "cjpalhdlnbpafiamejdnhcphjbkeiagm";

    fn zip_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut out);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in files {
                writer.start_file(*name, options).expect("start");
                writer.write_all(data).expect("write");
            }
            writer.finish().expect("finish");
        }
        out.into_inner()
    }

    #[test]
    fn store_links_and_ids_are_recognised() {
        for link in [
            format!("https://chromewebstore.google.com/detail/ublock-origin-lite/{ID}"),
            format!("https://chrome.google.com/webstore/detail/{ID}?hl=es"),
            ID.to_owned(),
        ] {
            assert_eq!(store_id(&link).as_deref(), Some(ID), "{link}");
        }
        for bad in [
            "",
            "https://evil.example/detail/cjpalhdlnbpafiamejdnhcphjbkeiagm",
            "http://chromewebstore.google.com/detail/cjpalhdlnbpafiamejdnhcphjbkeiagm",
            "https://chromewebstore.google.com/detail/short",
            "cjpalhdlnbpafiamejdnhcphjbkeiagz",
        ] {
            assert_eq!(store_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_crx_is_cut_down_to_its_zip_in_both_versions() {
        let zip = zip_with(&[("manifest.json", b"{}")]);
        let mut v3 = b"Cr24".to_vec();
        v3.extend(3u32.to_le_bytes());
        v3.extend(5u32.to_le_bytes());
        v3.extend([9u8; 5]);
        v3.extend(&zip);
        assert_eq!(crx_zip(&v3), Some(&zip[..]));
        let mut v2 = b"Cr24".to_vec();
        v2.extend(2u32.to_le_bytes());
        v2.extend(2u32.to_le_bytes());
        v2.extend(3u32.to_le_bytes());
        v2.extend([1u8; 5]);
        v2.extend(&zip);
        assert_eq!(crx_zip(&v2), Some(&zip[..]));
        assert_eq!(crx_zip(b"PK\x03\x04"), None);
        assert_eq!(crx_zip(b"Cr24"), None);
    }

    #[test]
    fn unpacking_stays_inside_the_folder() {
        let dest = std::env::temp_dir().join(format!("pixel-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dest);
        let zip = zip_with(&[
            ("manifest.json", b"{\"name\":\"x\"}"),
            ("js/a.js", b"1"),
            ("../escapa.txt", b"no"),
        ]);
        let n = unpack(&zip, &dest).expect("unpack");
        assert_eq!(n, 2);
        assert!(is_extension_folder(&dest) && dest.join("js").join("a.js").is_file());
        assert!(!dest.parent().expect("parent").join("escapa.txt").exists());
        assert!(unpack(b"no es un zip", &dest).is_err());
        let _ = std::fs::remove_dir_all(&dest);
    }

    #[test]
    fn a_removed_store_extension_is_deleted_and_a_week_old_one_is_stale() {
        let store = std::env::temp_dir().join(format!("pixel-ext-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&store);
        let keep = ID.to_owned();
        let gone = "a".repeat(32);
        for name in [&keep, &gone, &"b".repeat(32)] {
            std::fs::create_dir_all(store.join(name)).expect("dir");
            std::fs::write(store.join(name).join("manifest.json"), "{}").expect("file");
        }
        // Not ours (a half download, a stray folder): left alone.
        std::fs::create_dir_all(store.join(format!("{keep}.partial"))).expect("dir");
        std::fs::create_dir_all(store.join("notes")).expect("dir");
        prune(&store, std::slice::from_ref(&keep));
        assert!(store.join(&keep).is_dir());
        assert!(!store.join(&gone).exists() && !store.join("b".repeat(32)).exists());
        assert!(store.join(format!("{keep}.partial")).is_dir() && store.join("notes").is_dir());
        let _ = std::fs::remove_dir_all(&store);

        let now = SystemTime::now();
        assert!(!is_stale(now - Duration::from_secs(6 * 24 * 3600), now));
        assert!(is_stale(now - Duration::from_secs(8 * 24 * 3600), now));
        assert!(
            !is_stale(now + Duration::from_secs(60), now),
            "a future date is not stale"
        );
    }

    #[test]
    fn a_new_copy_replaces_the_old_one_and_a_failed_move_keeps_it() {
        let root = std::env::temp_dir().join(format!("pixel-ext-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (dest, new) = (root.join("dest"), root.join("new"));
        std::fs::create_dir_all(&dest).expect("dir");
        std::fs::write(dest.join("manifest.json"), "viejo").expect("file");
        std::fs::create_dir_all(&new).expect("dir");
        std::fs::write(new.join("manifest.json"), "nuevo").expect("file");
        assert!(swap_in(&new, &dest).is_some());
        assert_eq!(
            std::fs::read_to_string(dest.join("manifest.json")).expect("read"),
            "nuevo"
        );
        assert!(!new.exists() && !root.join("dest.old").exists());
        // Nothing to move in: the failure leaves what was there.
        assert!(swap_in(&root.join("no-existe"), &dest).is_none());
        assert_eq!(
            std::fs::read_to_string(dest.join("manifest.json")).expect("read"),
            "nuevo"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn downloads_only_follow_redirects_to_google() {
        let google = |text: &str| is_google_host(&reqwest::Url::parse(text).expect("url"));
        assert!(google("https://clients2.google.com/x"));
        assert!(google("https://clients2.googleusercontent.com/crx/blobs/a"));
        assert!(!google("https://evil.example/"));
        assert!(!google("https://google.com.evil.example/"));
        assert!(!google("http://clients2.google.com/x"));
    }

    #[test]
    fn only_unpacked_folders_with_a_manifest_are_loaded_and_no_links_means_no_network() {
        let dir = std::env::temp_dir().join(format!("pixel-ext-load-{}", std::process::id()));
        let good = dir.join("good");
        std::fs::create_dir_all(&good).expect("dir");
        std::fs::write(good.join("manifest.json"), "{}").expect("manifest");
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).expect("dir");
        apply(
            &[
                good.to_string_lossy().into_owned(),
                empty.to_string_lossy().into_owned(),
                "C:\\no\\existe".into(),
            ],
            &[],
        );
        assert_eq!(loaded(), [good]);
        apply(&[], &[]);
        assert!(loaded().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

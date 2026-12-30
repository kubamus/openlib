//! Read OpenLib's own local storage from the previous macOS WebKit app.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::SystemTime,
};

use rusqlite::{Connection, OpenFlags};
use walkdir::WalkDir;

const ORIGIN: &[u8] =
    b"\x07\0\0\0\x01openlib\x03\0\0\0\x01app\0\x07\0\0\0\x01openlib\x03\0\0\0\x01app\0";

static CACHED_STORES: OnceLock<Vec<PathBuf>> = OnceLock::new();

pub(super) fn read(prefix: &str) -> Vec<(String, String)> {
    let stores = CACHED_STORES.get_or_init(|| {
        if !cfg!(target_os = "macos") {
            return Vec::new();
        }
        let Some(home) = std::env::home_dir() else {
            return Vec::new();
        };
        discover_stores(&home.join("Library/WebKit"))
    });
    let mut entries = BTreeMap::new();
    for store in stores {
        entries.extend(load_store(store.clone(), prefix));
    }
    entries.into_iter().collect()
}

#[cfg(test)]
fn read_from(webkit: &Path, prefix: &str) -> Vec<(String, String)> {
    let mut entries = BTreeMap::new();
    for store in discover_stores(webkit) {
        entries.extend(load_store(store, prefix));
    }
    entries.into_iter().collect()
}

fn discover_stores(webkit: &Path) -> Vec<PathBuf> {
    let mut stores = Vec::new();
    for app in ["org.openlib.desktop", "openlib"] {
        let root = webkit.join(app).join("WebsiteData");
        for entry in WalkDir::new(&root)
            .max_depth(5)
            .into_iter()
            .filter_map(Result::ok)
        {
            if !entry.file_type().is_file() || entry.file_name() != "localstorage.sqlite3" {
                continue;
            }
            let db = entry.into_path();
            let origin = db
                .parent()
                .and_then(Path::parent)
                .map(|directory| directory.join("origin"));
            if origin.and_then(|path| fs::read(path).ok()).as_deref() == Some(ORIGIN) {
                let timestamp = [db.clone(), db.with_file_name("localstorage.sqlite3-wal")]
                    .iter()
                    .filter_map(|path| fs::metadata(path).ok()?.modified().ok())
                    .max()
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                stores.push((timestamp, db));
            }
        }
        let older = root.join("LocalStorage/openlib_app_0.localstorage");
        if let Ok(timestamp) = fs::metadata(&older).and_then(|entry| entry.modified()) {
            stores.push((timestamp, older));
        }
    }
    stores.sort_by_key(|(timestamp, _)| *timestamp);
    stores.into_iter().map(|(_, path)| path).collect()
}

fn load_store(store: PathBuf, prefix: &str) -> Vec<(String, String)> {
    let Ok(db) = Connection::open_with_flags(store, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return Vec::new();
    };
    let Ok(mut query) =
        db.prepare("SELECT key, value FROM ItemTable WHERE substr(key, 1, length(?1)) = ?1")
    else {
        return Vec::new();
    };
    let rows = query.query_map([prefix], |row| {
        use rusqlite::types::ValueRef;
        let key = row.get::<_, String>(0)?;
        let value = match row.get_ref(1)? {
            ValueRef::Text(text) => std::str::from_utf8(text).ok().map(str::to_owned),
            ValueRef::Blob(data) if data.len() % 2 == 0 => {
                let units: Vec<_> = data
                    .chunks_exact(2)
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .collect();
                String::from_utf16(&units).ok()
            }
            _ => None,
        };
        Ok(value.map(|value| (key, value)))
    });
    rows.map(|rows| rows.filter_map(Result::ok).flatten().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_only_matching_keys_from_openlib_origin() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp
            .path()
            .join("org.openlib.desktop/WebsiteData/Default/site");
        for (domain, origin) in [("other", b"unrelated".as_slice()), ("app", ORIGIN)] {
            let origin_directory = root.join(domain);
            let folder = origin_directory.join("LocalStorage");
            fs::create_dir_all(&folder)?;
            fs::write(origin_directory.join("origin"), origin)?;
            let db = Connection::open(folder.join("localstorage.sqlite3"))?;
            db.execute("CREATE TABLE ItemTable (key TEXT, value BLOB)", [])?;
            let payload: Vec<u8> = domain.encode_utf16().flat_map(u16::to_le_bytes).collect();
            db.execute(
                "INSERT INTO ItemTable VALUES (?1, ?2)",
                ("openlib.trackTable.v1", payload),
            )?;
        }
        assert_eq!(
            read_from(temp.path(), "openlib.trackTable.v1"),
            vec![("openlib.trackTable.v1".into(), "app".into())]
        );
        assert!(read_from(temp.path(), "openlib.metadataDraft.").is_empty());
        Ok(())
    }
}

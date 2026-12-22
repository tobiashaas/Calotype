//! Lightroom catalogs as the Bridge knows them (ADR 014 update "which Lightroom catalog"): a
//! catalog's identity (`Adobe_storeProviderID`), its folders — each a Shoot, identified by
//! the folder's `id_global` — and, for a catalog Lightroom does not have open, a folder's
//! Photos read from the file. Never writes a catalog; Lightroom's open one is read through
//! SQLite's read-only mode (its WAL holds the newest changes), others `immutable`.

use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

use anyhow::{Context, Result};
use calotype_edit::sliders::FormatType;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;

use crate::catalog::{open_live, parse_settings};
use crate::workspace::{state_keys, WorkspacePhoto};

/// A folder of a catalog: one Shoot.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CatalogFolder {
    /// The folder's `id_global`: stays when the folder is moved or relinked.
    pub folder_id: String,
    pub parent: Option<String>,
    pub name: String,
    /// Where the folder is now (the catalog's root folder path + the path below it).
    pub path: String,
    /// Photos directly in it (not its subfolders').
    pub photos: usize,
}

#[derive(Debug, Clone)]
pub struct CatalogContents {
    /// `Adobe_storeProviderID`: the catalog's identity, kept when the file moves.
    pub store_id: String,
    pub folders: Vec<CatalogFolder>,
}

fn open(path: &Path) -> Result<Connection> {
    open_live(path).with_context(|| format!("cannot open catalog {}", path.display()))
}

/// The catalog's identity alone (to add or recognise it).
pub fn store_id(path: &Path) -> Result<String> {
    read_store_id(&open(path)?)
}

fn read_store_id(conn: &Connection) -> Result<String> {
    conn.query_row(
        "SELECT value FROM Adobe_variablesTable WHERE name = 'Adobe_storeProviderID'",
        [],
        |r| r.get::<_, String>(0),
    )
    .context("not a Lightroom catalog (no Adobe_storeProviderID)")
}

/// The catalog's identity and folders, parents before children, by path.
pub fn contents(path: &Path) -> Result<CatalogContents> {
    let conn = open(path)?;
    let store_id = read_store_id(&conn)?;
    let mut stmt = conn.prepare(
        "SELECT f.id_global, p.id_global, r.absolutePath, f.pathFromRoot,
                (SELECT count(*) FROM Adobe_images i JOIN AgLibraryFile fi ON fi.id_local = i.rootFile
                  WHERE fi.folder = f.id_local)
         FROM AgLibraryFolder f
         JOIN AgLibraryRootFolder r ON r.id_local = f.rootFolder
         LEFT JOIN AgLibraryFolder p ON p.id_local = f.parentId",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, i64>(4)?,
        ))
    })?;
    let mut folders = Vec::new();
    for row in rows {
        let (folder_id, parent, root, below, photos) = row?;
        let path = folder_path(&root, below.as_deref().unwrap_or(""));
        let name = Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        folders.push(CatalogFolder {
            folder_id,
            parent,
            name,
            path,
            photos: photos.max(0) as usize,
        });
    }
    folders.sort_by_key(|a| a.path.to_lowercase());
    Ok(CatalogContents { store_id, folders })
}

/// Lightroom keeps forward slashes and a trailing slash; the Bridge uses the OS's form, as the
/// plugin's `folder:getPath()` gives it.
fn folder_path(root: &str, below: &str) -> String {
    let joined = format!("{root}{below}");
    let trimmed = joined.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.replace('/', "\\")
    } else {
        trimmed.to_owned()
    }
}

/// "raw", "jpeg_tiff" or none, by Lightroom's `fileFormat` (as the plugin's PhotoData).
fn format_type(file_format: &str) -> Option<FormatType> {
    match file_format {
        "RAW" | "DNG" => Some(FormatType::Raw),
        "JPG" | "TIFF" | "PNG" | "HEIC" => Some(FormatType::JpegTiff),
        _ => None,
    }
}

/// The catalog stores a colour label's name in Lightroom's UI language; the plugin's
/// `colorNameForLabel` (and the Markers) use the colour.
fn label_colour(label: &str) -> Option<String> {
    let l = label.trim().to_lowercase();
    let colour = match l.as_str() {
        "" | "none" | "keine" => return None,
        "rot" | "red" => "red",
        "gelb" | "yellow" => "yellow",
        "grün" | "green" => "green",
        "blau" | "blue" => "blue",
        "lila" | "violett" | "purple" => "purple",
        _ => return Some(l), // a custom label set: kept as it is
    };
    Some(colour.into())
}

/// The Photos of a closed catalog's folder, as the plugin's `folder_photos` answers for the
/// open one: capture order, the develop keys of `state_keys`.
pub fn folder_photos(path: &Path, folder_id: &str) -> Result<Vec<WorkspacePhoto>> {
    let conn = open(path)?;
    let mut stmt = conn.prepare(
        "SELECT i.id_global, f.baseName, f.extension, i.copyName, i.fileFormat, i.rating, i.pick,
                i.colorLabels, i.masterImage IS NOT NULL, i.captureTime, s.text
         FROM Adobe_images i
         JOIN AgLibraryFile f ON f.id_local = i.rootFile
         JOIN AgLibraryFolder fo ON fo.id_local = f.folder
         LEFT JOIN Adobe_imageDevelopSettings s ON s.image = i.id_local
         WHERE fo.id_global = ?1
         ORDER BY i.captureTime, f.baseName",
    )?;
    let keys = state_keys();
    let rows = stmt.query_map([folder_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<f64>>(5)?,
            r.get::<_, Option<f64>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, bool>(8)?,
            r.get::<_, Option<String>>(9)?,
            r.get::<_, Option<String>>(10)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (uuid, base, ext, copy_name, format, rating, pick, label, copy, captured, text) = row?;
        let all = text.as_deref().map(parse_settings).unwrap_or_default();
        let settings: serde_json::Map<String, Value> = keys
            .iter()
            .filter_map(|k| Some(((*k).to_owned(), all.get(*k)?.clone())))
            .collect();
        let format = format.unwrap_or_default();
        out.push(WorkspacePhoto {
            uuid,
            name: Some(format!("{base}.{ext}")),
            copy_name,
            format_type: format_type(&format),
            file_format: Some(format),
            rating: rating.map(|r| r.round() as i64).filter(|r| *r > 0),
            pick_status: pick.map(|p| p.round() as i64),
            label: label.as_deref().and_then(label_colour),
            virtual_copy: copy,
            captured: captured.as_deref().and_then(capture_seconds),
            settings: Value::Object(settings),
        });
    }
    Ok(out)
}

/// `2025-07-12T14:55:11` (maybe with fractions) → seconds, only for ordering.
fn capture_seconds(s: &str) -> Option<f64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (
        n(11..13).unwrap_or(0),
        n(14..16).unwrap_or(0),
        n(17..19).unwrap_or(0),
    );
    // Days since 1970 (Howard Hinnant's days_from_civil).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + hh * 3600 + mm * 60 + ss) as f64)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tiny catalog with the tables and columns the Bridge reads.
    pub(crate) fn fixture(dir: &Path) -> PathBuf {
        let path = dir.join("Test Catalog.lrcat");
        let c = Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE TABLE Adobe_variablesTable (id_local INTEGER PRIMARY KEY, id_global TEXT, name TEXT, type TEXT, value TEXT);
             INSERT INTO Adobe_variablesTable (name, value) VALUES ('Adobe_storeProviderID', 'STORE-1');
             CREATE TABLE AgLibraryRootFolder (id_local INTEGER PRIMARY KEY, id_global TEXT, absolutePath TEXT, name TEXT, relativePathFromCatalog TEXT);
             INSERT INTO AgLibraryRootFolder VALUES (1, 'R1', 'C:/Shoots/', 'Shoots', NULL);
             CREATE TABLE AgLibraryFolder (id_local INTEGER PRIMARY KEY, id_global TEXT, parentId INTEGER, pathFromRoot TEXT, rootFolder INTEGER, visibility INTEGER);
             INSERT INTO AgLibraryFolder VALUES (10, 'F-ROOT', NULL, '', 1, NULL);
             INSERT INTO AgLibraryFolder VALUES (11, 'F-WEDDING', 10, 'Wedding/', 1, NULL);
             CREATE TABLE AgLibraryFile (id_local INTEGER PRIMARY KEY, baseName TEXT, extension TEXT, folder INTEGER);
             INSERT INTO AgLibraryFile VALUES (100, 'IMG_1', 'CR3', 11);
             INSERT INTO AgLibraryFile VALUES (101, 'IMG_2', 'CR3', 11);
             INSERT INTO AgLibraryFile VALUES (102, 'CLIP', 'MP4', 11);
             CREATE TABLE Adobe_images (id_local INTEGER PRIMARY KEY, id_global TEXT, rootFile INTEGER, copyName TEXT, fileFormat TEXT,
                 rating REAL, pick REAL, colorLabels TEXT, masterImage INTEGER, captureTime TEXT);
             INSERT INTO Adobe_images VALUES (1000, 'U-2', 101, NULL, 'RAW', 4, 1, 'Grün', NULL, '2025-07-12T14:56:00');
             INSERT INTO Adobe_images VALUES (1001, 'U-1', 100, NULL, 'RAW', NULL, 0, '', NULL, '2025-07-12T14:55:11.25');
             INSERT INTO Adobe_images VALUES (1002, 'U-3', 102, NULL, 'VIDEO', NULL, 0, '', NULL, '2025-07-12T15:00:00');
             CREATE TABLE Adobe_imageDevelopSettings (id_local INTEGER PRIMARY KEY, image INTEGER, text TEXT);
             INSERT INTO Adobe_imageDevelopSettings (image, text) VALUES (1000, 's = { Exposure2012 = 0.5, Clarity2012 = 10, WhiteBalance = \"As Shot\", }');",
        )
        .unwrap();
        path
    }

    #[test]
    fn reads_identity_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path());
        let c = contents(&path).unwrap();
        assert_eq!(c.store_id, "STORE-1");
        assert_eq!(c.folders.len(), 2);
        let wedding = c
            .folders
            .iter()
            .find(|f| f.folder_id == "F-WEDDING")
            .unwrap();
        assert_eq!(wedding.name, "Wedding");
        assert_eq!(wedding.parent.as_deref(), Some("F-ROOT"));
        assert_eq!(wedding.photos, 3);
        let expected = if cfg!(windows) {
            "C:\\Shoots\\Wedding"
        } else {
            "C:/Shoots/Wedding"
        };
        assert_eq!(wedding.path, expected);
        assert_eq!(store_id(&path).unwrap(), "STORE-1");
    }

    #[test]
    fn a_file_without_identity_is_no_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.lrcat");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE t (a);")
            .unwrap();
        assert!(store_id(&path).is_err());
    }

    #[test]
    fn reads_a_folders_photos_like_the_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path());
        let photos = folder_photos(&path, "F-WEDDING").unwrap();
        let uuids: Vec<&str> = photos.iter().map(|p| p.uuid.as_str()).collect();
        assert_eq!(uuids, ["U-1", "U-2", "U-3"], "capture order");
        let green = &photos[1];
        assert_eq!(
            green.label.as_deref(),
            Some("green"),
            "German label name → colour"
        );
        assert_eq!((green.rating, green.pick_status), (Some(4), Some(1)));
        assert_eq!(green.format_type, Some(FormatType::Raw));
        assert_eq!(green.settings["Exposure2012"], 0.5);
        assert!(
            green.settings.get("Clarity2012").is_none(),
            "only the state keys"
        );
        assert_eq!(photos[0].label, None);
        assert_eq!(photos[0].rating, None);
        assert_eq!(photos[2].format_type, None, "a video is not edited");
        assert_eq!(capture_seconds("1970-01-02T00:00:01"), Some(86_401.0));
        assert_eq!(capture_seconds("2000-03-01T00:00:00"), Some(951_868_800.0));
    }
}

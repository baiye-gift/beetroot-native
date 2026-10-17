//! SQLite history and owned image files. No production clipboard is opened here.
use crate::commands::{Capture, ClipboardContent, ClipboardItem};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const MARKER: &str = "beetroot-native-profile-v1";
const SCHEMA:&str="CREATE TABLE IF NOT EXISTS clipboard_items (
 id INTEGER PRIMARY KEY AUTOINCREMENT,content TEXT NOT NULL,content_hash TEXT NOT NULL UNIQUE,
 content_type TEXT NOT NULL,image_path TEXT,html_content TEXT,note TEXT,pinned INTEGER NOT NULL DEFAULT 0,
 created_at TEXT NOT NULL,last_used TEXT NOT NULL,source_app TEXT,source_title TEXT);
 CREATE INDEX IF NOT EXISTS idx_history_recent ON clipboard_items(last_used DESC,id DESC);";
const SELECT:&str="SELECT id,content,content_hash,content_type,image_path,html_content,note,pinned,created_at,last_used,source_app,source_title FROM clipboard_items";
const TEXT_LIMIT: usize = 1024 * 1024;
const NOTE_LIMIT: usize = 100 * 1024;
const PNG_LIMIT: usize = 16 * 1024 * 1024;
const IMPORT_LIMIT: u64 = 128 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    format: String,
    version: u32,
    items: Vec<ArchiveItem>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchiveItem {
    item: ClipboardItem,
    png: Option<Vec<u8>>,
}
pub struct Store {
    pub connection: Connection,
    root: PathBuf,
}
impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        if root.exists() {
            if root.join("preview-profile.txt").exists() {
                return Err("Prototype profiles cannot be opened as native profiles".into());
            }
            let marker = root.join("native-profile.txt");
            if marker.exists() {
                if std::fs::read_to_string(&marker)? != MARKER {
                    return Err("Unrecognized native profile marker".into());
                }
            } else if std::fs::read_dir(root)?.next().is_some() {
                return Err("Refusing an unmarked nonempty directory or prototype profile".into());
            }
        } else {
            std::fs::create_dir_all(root)?;
        }
        let root = root.canonicalize()?;
        let marker = root.join("native-profile.txt");
        if !marker.exists() {
            crate::settings::atomic_write(&marker, MARKER.as_bytes())?;
        }
        let images = root.join("images");
        std::fs::create_dir_all(&images)?;
        if images.canonicalize()?.parent() != Some(root.as_path()) {
            return Err("Profile image directory must be owned".into());
        }
        let db = root.join("clipboard.db");
        if db.exists() && db.canonicalize()?.parent() != Some(root.as_path()) {
            return Err("Database must be inside the native profile".into());
        }
        let connection = Connection::open(db)?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
        )?;
        connection.execute_batch(SCHEMA)?;
        Ok(Self { connection, root })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn all(&self) -> Result<Vec<ClipboardItem>> {
        read_items(&self.connection)
    }
    pub fn insert(&mut self, capture: &Capture) -> Result<i64> {
        let now = now();
        let (content, kind, html, png) = match &capture.content {
            ClipboardContent::Text { text, html } => {
                bounded(text, TEXT_LIMIT, "Text")?;
                if let Some(h) = html {
                    bounded(h, TEXT_LIMIT, "HTML")?;
                }
                (text.clone(), "text", html.clone(), None)
            }
            ClipboardContent::Image { png } => {
                let (w, h) = validate_png(png)?;
                (
                    format!("图片 {w} × {h}"),
                    "image",
                    None,
                    Some(png.as_slice()),
                )
            }
        };
        let mut item = ClipboardItem {
            id: 0,
            content,
            content_hash: String::new(),
            content_type: kind.into(),
            image_path: None,
            html_content: html,
            note: None,
            starred: false,
            created_at: now.clone(),
            last_used: now,
            source_app: capture.source_app.clone(),
            source_title: capture.source_title.clone(),
        };
        validate_metadata(&item)?;
        item.content_hash = content_hash(&item, png.as_deref())?;
        let (path, created) = if let Some(bytes) = &png {
            let (p, c) = self.ensure_image(&item.content_hash, bytes)?;
            (Some(p), c)
        } else {
            (None, false)
        };
        item.image_path = path.as_ref().map(|p| p.to_string_lossy().into_owned());
        let result = (|| -> Result<i64> {
            self.connection.execute("INSERT INTO clipboard_items(content,content_hash,content_type,image_path,html_content,note,pinned,created_at,last_used,source_app,source_title) VALUES(?1,?2,?3,?4,?5,NULL,0,?6,?6,?7,?8)
    ON CONFLICT(content_hash) DO UPDATE SET last_used=excluded.last_used,html_content=excluded.html_content,source_app=excluded.source_app,source_title=excluded.source_title,image_path=excluded.image_path",params![item.content,item.content_hash,item.content_type,item.image_path,item.html_content,item.last_used,item.source_app,item.source_title])?;
            Ok(self.connection.query_row(
                "SELECT id FROM clipboard_items WHERE content_hash=?1",
                [&item.content_hash],
                |r| r.get(0),
            )?)
        })();
        if result.is_err() && created {
            if let Some(p) = path {
                self.remove_unreferenced(&p);
            }
        }
        result
    }
    pub fn toggle_star(&self, id: i64) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE clipboard_items SET pinned=CASE WHEN pinned=0 THEN 1 ELSE 0 END WHERE id=?1",
            [id],
        )?;
        if changed != 1 {
            return Err("The clipboard record no longer exists".into());
        }
        Ok(())
    }
    pub fn set_note(&self, id: i64, note: &str) -> Result<()> {
        bounded(note, NOTE_LIMIT, "Note")?;
        let changed = self.connection.execute(
            "UPDATE clipboard_items SET note=?1 WHERE id=?2",
            params![if note.is_empty() { None } else { Some(note) }, id],
        )?;
        if changed != 1 {
            return Err("The clipboard record no longer exists".into());
        }
        Ok(())
    }
    /// Recency is best-effort: records already removed by pruning are ignored.
    pub fn touch(&self, id: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE clipboard_items SET last_used=?1 WHERE id=?2",
            params![now(), id],
        )?;
        Ok(())
    }
    pub fn delete(&mut self, id: i64) -> Result<()> {
        let transaction = self.connection.transaction()?;
        let path: Option<String> = transaction
            .query_row(
                "SELECT image_path FROM clipboard_items WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        transaction.execute("DELETE FROM clipboard_items WHERE id=?1", [id])?;
        transaction.commit()?;
        if let Some(p) = path {
            self.remove_unreferenced(Path::new(&p));
        }
        Ok(())
    }
    pub fn prune(&mut self, max: usize, days: u32) -> Result<usize> {
        if days > 36500 {
            return Err("Expiry exceeds 36500 days".into());
        }
        let cutoff = (chrono::Utc::now() - chrono::Duration::days(i64::from(days)))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let transaction = self.connection.transaction()?;
        let candidates: Vec<(i64, Option<String>, String)> = {
            let mut st=transaction.prepare("SELECT id,image_path,last_used FROM clipboard_items WHERE pinned=0 ORDER BY last_used DESC,id DESC")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let removed: Vec<_> = candidates
            .into_iter()
            .enumerate()
            .filter(|(n, (_, _, last))| *n >= max || (days > 0 && last < &cutoff))
            .map(|(_, v)| v)
            .collect();
        for (id, _, _) in &removed {
            transaction.execute("DELETE FROM clipboard_items WHERE id=?1", [id])?;
        }
        transaction.commit()?;
        for (_, path, _) in &removed {
            if let Some(path) = path {
                self.remove_unreferenced(Path::new(path));
            }
        }
        Ok(removed.len())
    }
    pub fn backup(&self) -> Result<PathBuf> {
        let backups = self.root.join("backups");
        std::fs::create_dir_all(&backups)?;
        if backups.canonicalize()?.parent() != Some(self.root.as_path()) {
            return Err("Backup directory must be owned".into());
        }
        let path = backups.join(format!(
            "{}-{}",
            chrono::Utc::now().format("%Y%m%dT%H%M%S%.9f"),
            std::process::id()
        ));
        std::fs::create_dir(&path)?;
        self.snapshot_into(&path)?;
        Ok(path)
    }
    fn snapshot_into(&self,path:&Path)->Result<()> {
        let mut destination = Connection::open(path.join("clipboard.db"))?;
        rusqlite::backup::Backup::new(&self.connection, &mut destination)?.run_to_completion(
            128,
            std::time::Duration::from_millis(5),
            None,
        )?;
        drop(destination);
        let mut snapshot = Connection::open(path.join("clipboard.db"))?;
        let entries = read_items(&snapshot)?;
        let transaction = snapshot.transaction()?;
        std::fs::create_dir(path.join("images"))?;
        for item in entries {
            if let Some(original) = item.image_path {
                let original = self.owned_image(Path::new(&original))?;
                let name = original.file_name().ok_or("Image has no filename")?;
                let copied = path.join("images").join(name);
                let bytes=read_bounded(&original,PNG_LIMIT as u64)?;
                validate_png(&bytes)?;
                std::fs::write(&copied,bytes)?;
                transaction.execute(
                    "UPDATE clipboard_items SET image_path=?1 WHERE id=?2",
                    params![copied.to_string_lossy().as_ref(), item.id],
                )?;
            }
        }
        transaction.commit()?;
        drop(snapshot);
        std::fs::write(path.join("native-profile.txt"), MARKER)?;
        if self.root.join("settings.json").exists() {
            std::fs::copy(self.root.join("settings.json"), path.join("settings.json"))?;
        }
        Ok(())
    }
    pub fn copy_profile_to(&self,target:&Path)->Result<PathBuf>{
        if !target.is_absolute() || !target.is_dir(){return Err("请选择已创建的本地空文件夹".into());}
        let target=target.canonicalize()?;
        #[cfg(windows)]
        if let Some(std::path::Component::Prefix(prefix))=target.components().next(){
            use std::path::Prefix;
            match prefix.kind(){
                Prefix::UNC(_,_)|Prefix::VerbatimUNC(_,_)=>return Err("请选择本地磁盘上的空文件夹".into()),
                Prefix::Disk(drive)|Prefix::VerbatimDisk(drive)=>{
                    let root=[u16::from(drive),':' as u16,'\\' as u16,0];
                    if unsafe{windows::Win32::Storage::FileSystem::GetDriveTypeW(windows::core::PCWSTR(root.as_ptr()))}==4{return Err("请使用本地磁盘，不支持网络映射目录".into());}
                },
                _=>{},
            }
        }
        if target.starts_with(&self.root) || self.root.starts_with(&target){return Err("新目录不能位于当前数据目录内，也不能包含当前目录".into());}
        if std::fs::read_dir(&target)?.next().is_some(){return Err("目标目录不是空文件夹，请换一个空目录".into());}
        crate::settings::Settings::load(&self.root)?;
        self.snapshot_into(&target)?;
        let copied=Store::open(&target)?;
        let rows=copied.all()?;
        if rows.len()!=self.all()?.len(){return Err("迁移后的记录数不一致，原目录继续保留".into());}
        let integrity:String=copied.connection.query_row("PRAGMA quick_check",[],|r|r.get(0))?;
        if integrity!="ok"{return Err("新数据库验证失败，原目录继续保留".into());}
        for item in rows {if let Some(path)=item.image_path {copied.owned_image(Path::new(&path))?;}}
        crate::settings::Settings::load(&target)?;
        Ok(target)
    }
    pub fn export_json(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            if parent.exists() && parent.canonicalize()?.starts_with(&self.root) {
                return Err("Choose an export destination outside the live native profile".into());
            }
        }
        let mut entries = Vec::new();
        let mut bytes = 0usize;
        for mut item in self.all()? {
            let png = if item.content_type == "image" {
                let owned = self.owned_image(Path::new(
                    item.image_path.as_deref().ok_or("Missing owned image")?,
                ))?;
                let data = read_bounded(&owned, PNG_LIMIT as u64)?;
                validate_png(&data)?;
                Some(data)
            } else {
                None
            };
            bytes = bytes.saturating_add(item.content.len() + png.as_ref().map_or(0, Vec::len));
            if bytes > IMPORT_LIMIT as usize / 5 {
                return Err("History is too large for one portable export".into());
            }
            item.image_path = None;
            entries.push(ArchiveItem { item, png });
        }
        let data = serde_json::to_vec(&Archive {
            format: "beetroot-native".into(),
            version: 1,
            items: entries,
        })?;
        if data.len() as u64 > IMPORT_LIMIT {
            return Err("Portable export exceeds 128 MiB".into());
        }
        crate::settings::atomic_write(path, &data)
    }
    pub fn import_json(&mut self, path: &Path) -> Result<usize> {
        let bytes = read_bounded(path, IMPORT_LIMIT)?;
        let mut archive: Archive = serde_json::from_slice(&bytes)?;
        if archive.format != "beetroot-native"
            || archive.version != 1
            || archive.items.len() > 100_000
        {
            return Err("Unsupported or excessive archive".into());
        }
        for entry in &mut archive.items {
            if entry.item.image_path.is_some() {
                return Err(
                    "Portable archives must embed image bytes, not filesystem paths".into(),
                );
            }
            validate_entry(entry)?;
        }
        self.backup()?;
        self.import_entries(archive.items)
    }
    pub fn import_legacy(&mut self, legacy_db: &Path) -> Result<usize> {
        let legacy_db = legacy_db.canonicalize()?;
        if legacy_db == self.root.join("clipboard.db") {
            return Err("Cannot import the current native database into itself".into());
        }
        let source_root = legacy_db
            .parent()
            .ok_or("Legacy database has no parent")?
            .canonicalize()?;
        let mut connection = Connection::open_with_flags(
            &legacy_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.execute_batch("PRAGMA query_only=ON;")?;
        let transaction = connection.transaction()?;
        // Bound text allocation before SQLite materializes legacy history.
        let (count, bytes, oversized): (i64,i64,i64) = transaction.query_row(
            "SELECT count(*),COALESCE(sum(length(CAST(content AS BLOB))+COALESCE(length(CAST(html_content AS BLOB)),0)+COALESCE(length(CAST(note AS BLOB)),0)+COALESCE(length(CAST(source_app AS BLOB)),0)+COALESCE(length(CAST(source_title AS BLOB)),0)+COALESCE(length(CAST(image_path AS BLOB)),0)+length(CAST(content_hash AS BLOB))+length(CAST(created_at AS BLOB))+length(CAST(last_used AS BLOB))),0),COALESCE(sum(CASE WHEN length(CAST(content AS BLOB))>1048576 OR length(CAST(html_content AS BLOB))>1048576 OR length(CAST(note AS BLOB))>102400 OR length(CAST(source_app AS BLOB))>16384 OR length(CAST(source_title AS BLOB))>16384 OR length(CAST(content_hash AS BLOB))>128 OR length(CAST(image_path AS BLOB))>32768 OR length(CAST(created_at AS BLOB))>128 OR length(CAST(last_used AS BLOB))>128 OR length(CAST(content_type AS BLOB))>16 THEN 1 ELSE 0 END),0) FROM clipboard_items",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        if count > 100_000 || bytes > IMPORT_LIMIT as i64 || oversized > 0 {
            return Err("Legacy history exceeds import limits".into());
        }
        let rows = read_items(&transaction)?;
        if rows.len() > 100_000 {
            return Err("Legacy history is too large".into());
        }
        let mut entries = Vec::with_capacity(rows.len());
        let mut total = 0usize;
        for mut item in rows {
            let png = if item.content_type == "image" {
                let images = source_root.join("images").canonicalize()?;
                if !images.starts_with(&source_root) {
                    return Err("Legacy image directory escapes its source profile".into());
                }
                let original = PathBuf::from(
                    item.image_path
                        .as_deref()
                        .ok_or("Legacy image has no path")?,
                );
                let resolved = if original.is_absolute() {
                    original
                } else {
                    source_root.join(original)
                }
                .canonicalize()?;
                if !resolved.starts_with(&images) || !resolved.is_file() {
                    return Err("Legacy image is outside the source image directory".into());
                }
                Some(read_bounded(&resolved, PNG_LIMIT as u64)?)
            } else {
                None
            };
            item.image_path = None;
            let mut entry = ArchiveItem { item, png };
            validate_entry(&mut entry)?;
            total = total
                .saturating_add(entry.item.content.len() + entry.png.as_ref().map_or(0, Vec::len));
            if total > IMPORT_LIMIT as usize {
                return Err("Legacy import exceeds 128 MiB; export a smaller history first".into());
            }
            entries.push(entry);
        }
        transaction.commit()?;
        drop(connection);
        self.backup()?;
        self.import_entries(entries)
    }
    fn import_entries(&mut self, mut entries: Vec<ArchiveItem>) -> Result<usize> {
        let mut created = Vec::new();
        let write = (|| -> Result<usize> {
            for entry in &mut entries {
                if let Some(bytes) = &entry.png {
                    let (path, new) = self.ensure_image(&entry.item.content_hash, bytes)?;
                    if new {
                        created.push(path.clone());
                    }
                    entry.item.image_path = Some(path.to_string_lossy().into_owned());
                }
            }
            let transaction = self.connection.transaction()?;
            let mut added = 0;
            for entry in entries {
                let i = entry.item;
                let exists: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM clipboard_items WHERE content_hash=?1)",
                    [&i.content_hash],
                    |r| r.get(0),
                )?;
                transaction.execute("INSERT INTO clipboard_items(content,content_hash,content_type,image_path,html_content,note,pinned,created_at,last_used,source_app,source_title) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
     ON CONFLICT(content_hash) DO UPDATE SET pinned=MAX(clipboard_items.pinned,excluded.pinned),note=COALESCE(NULLIF(clipboard_items.note,''),excluded.note),last_used=MAX(clipboard_items.last_used,excluded.last_used)",params![i.content,i.content_hash,i.content_type,i.image_path,i.html_content,i.note,i.starred,i.created_at,i.last_used,i.source_app,i.source_title])?;
                if !exists {
                    added += 1;
                }
            }
            transaction.commit()?;
            Ok(added)
        })();
        if write.is_err() {
            for path in created {
                self.remove_unreferenced(&path);
            }
        }
        write
    }
    fn ensure_image(&self, hash: &str, bytes: &[u8]) -> Result<(PathBuf, bool)> {
        let images = self.root.join("images");
        if images.canonicalize()?.parent() != Some(self.root.as_path()) {
            return Err("Owned image directory changed".into());
        }
        let path = images.join(format!("{hash}.png"));
        if path.exists() {
            self.owned_image(&path)?;
            if read_bounded(&path, PNG_LIMIT as u64)? != bytes {
                return Err("Owned image is corrupt".into());
            }
            return Ok((path, false));
        }
        crate::settings::atomic_write(&path, bytes)?;
        self.owned_image(&path)?;
        Ok((path, true))
    }
    fn owned_image(&self, path: &Path) -> Result<PathBuf> {
        let images = self.root.join("images").canonicalize()?;
        if images.parent() != Some(self.root.as_path()) {
            return Err("Image directory is outside the owned profile".into());
        }
        let canonical = path.canonicalize()?;
        if canonical.parent() != Some(images.as_path())
            || !canonical.is_file()
            || canonical.extension().and_then(|s| s.to_str()) != Some("png")
        {
            return Err("Image path is not owned by this profile".into());
        }
        Ok(canonical)
    }
    fn remove_unreferenced(&self, path: &Path) {
        let Ok(owned) = self.owned_image(path) else {
            return;
        };
        // Only fetch paths: deletion must not reload every large text record.
        let references = (|| -> Result<Vec<String>> {
            let mut statement = self
                .connection
                .prepare("SELECT image_path FROM clipboard_items WHERE image_path IS NOT NULL")?;
            let rows = statement.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<std::result::Result<_, _>>()?)
        })();
        let Ok(references) = references else { return };
        if references
            .iter()
            .any(|p| Path::new(p).canonicalize().ok().as_ref() == Some(&owned))
        {
            return;
        } // Recheck both ownership and references immediately before unlinking.
        if self.owned_image(&owned).ok().as_ref() == Some(&owned) {
            let _ = std::fs::remove_file(owned);
        }
    }
}
pub fn default_profile() -> Result<PathBuf> {
    let original=dirs_next::data_local_dir()
        .ok_or("No local data directory")?
        .join("BeetrootNative");
    crate::profile_location::read(&crate::profile_location::pointer_file()?,&original)
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}
fn read_items(connection: &Connection) -> Result<Vec<ClipboardItem>> {
    let mut st = connection.prepare(&format!("{SELECT} ORDER BY last_used DESC,id DESC"))?;
    let rows = st.query_map([], |r| {
        Ok(ClipboardItem {
            id: r.get(0)?,
            content: r.get(1)?,
            content_hash: r.get(2)?,
            content_type: r.get(3)?,
            image_path: r.get(4)?,
            html_content: r.get(5)?,
            note: r.get(6)?,
            starred: r.get(7)?,
            created_at: r.get(8)?,
            last_used: r.get(9)?,
            source_app: r.get(10)?,
            source_title: r.get(11)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}
fn bounded(value: &str, max: usize, label: &str) -> Result<()> {
    if value.len() > max {
        return Err(format!("{label} exceeds its size limit").into());
    }
    Ok(())
}
fn validate_metadata(i: &ClipboardItem) -> Result<()> {
    bounded(&i.content, TEXT_LIMIT, "Text")?;
    if let Some(s) = &i.html_content {
        bounded(s, TEXT_LIMIT, "HTML")?;
    }
    if let Some(s) = &i.note {
        bounded(s, NOTE_LIMIT, "Note")?;
    }
    for s in [&i.source_app, &i.source_title].into_iter().flatten() {
        bounded(s, 16 * 1024, "Source metadata")?;
    }
    Ok(())
}
fn validated_png_dimensions(png: &[u8]) -> Result<(u32, u32)> {
    if png.len() > PNG_LIMIT {
        return Err("PNG exceeds 16 MiB".into());
    }
    let dimensions = image::ImageReader::with_format(Cursor::new(png), image::ImageFormat::Png)
        .into_dimensions()?;
    if dimensions.0 == 0
        || dimensions.1 == 0
        || u64::from(dimensions.0) * u64::from(dimensions.1) > 16_777_216
    {
        return Err("PNG exceeds 16777216 decoded pixels".into());
    }
    Ok(dimensions)
}
fn validate_png(png: &[u8]) -> Result<(u32, u32)> {
    let dimensions = validated_png_dimensions(png)?;
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    reader.decode()?;
    Ok(dimensions)
}
fn content_hash(item: &ClipboardItem, png: Option<&[u8]>) -> Result<String> {
    let mut sha = Sha256::new();
    if item.content_type == "image" {
        sha.update(b"image\0");
        sha.update(png.ok_or("Image bytes required")?);
    } else if item.content_type == "text" {
        sha.update(b"text\0");
        sha.update(item.content.as_bytes());
    } else {
        return Err("Unsupported clipboard content type".into());
    }
    Ok(format!("{:x}", sha.finalize()))
}
fn normalize_time(value: &str) -> Result<String> {
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(value) {
        return Ok(t
            .with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true));
    }
    for pattern in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"] {
        if let Ok(t) = chrono::NaiveDateTime::parse_from_str(value, pattern) {
            return Ok(t
                .and_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true));
        }
    }
    Err("Invalid history timestamp".into())
}
fn validate_entry(entry: &mut ArchiveItem) -> Result<()> {
    validate_metadata(&entry.item)?;
    match entry.item.content_type.as_str() {
        "image" => {
            validate_png(entry.png.as_deref().ok_or("Missing embedded PNG")?)?;
        }
        "text" => {
            if entry.png.is_some() {
                return Err("Text entry cannot contain image bytes".into());
            }
        }
        _ => return Err("Unsupported clipboard content type".into()),
    }
    entry.item.content_hash = content_hash(&entry.item, entry.png.as_deref())?;
    entry.item.created_at = normalize_time(&entry.item.created_at)?;
    entry.item.last_used = normalize_time(&entry.item.last_used)?;
    Ok(())
}
fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > max {
        return Err("Input file exceeds its size limit".into());
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err("Input file exceeds its size limit".into());
    }
    Ok(bytes)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn relocation_copy_preserves_notes_favorites_images_settings_and_source(){
        let d=tempfile::tempdir().unwrap();let source=d.path().join("source");let target=d.path().join("target");std::fs::create_dir(&target).unwrap();
        let mut store=Store::open(&source).unwrap();let id=store.insert(&text("move fixture")).unwrap();store.toggle_star(id).unwrap();store.set_note(id,"keep note").unwrap();store.insert(&image()).unwrap();
        let prefs=crate::settings::Settings{hotkey:"Ctrl+Alt+V".into(),..Default::default()};prefs.save(&source).unwrap();let original=store.all().unwrap();
        let copied=store.copy_profile_to(&target).unwrap();let destination=Store::open(&copied).unwrap();let rows=destination.all().unwrap();
        assert_eq!(rows.len(),2);assert!(rows.iter().any(|row|row.id==id&&row.starred&&row.note.as_deref()==Some("keep note")));
        let image=rows.iter().find(|row|row.content_type=="image").unwrap();let image_path=Path::new(image.image_path.as_ref().unwrap());assert!(image_path.starts_with(&copied));assert_eq!(std::fs::read(image_path).unwrap(),png());
        assert_eq!(crate::settings::Settings::load(&copied).unwrap(),prefs);assert_eq!(serde_json::to_value(store.all().unwrap()).unwrap(),serde_json::to_value(original).unwrap());
    }
    #[test]
    fn relocation_refuses_nonempty_and_nested_targets_without_overwriting(){
        let d=tempfile::tempdir().unwrap();let mut store=Store::open(&d.path().join("source")).unwrap();store.insert(&text("keep")).unwrap();let target=d.path().join("target");std::fs::create_dir(&target).unwrap();std::fs::write(target.join("unrelated.txt"),b"untouched").unwrap();
        assert!(store.copy_profile_to(&target).is_err());assert_eq!(std::fs::read(target.join("unrelated.txt")).unwrap(),b"untouched");
        let nested=store.root().join("nested");std::fs::create_dir(&nested).unwrap();assert!(store.copy_profile_to(&nested).is_err());assert!(std::fs::read_dir(nested).unwrap().next().is_none());assert_eq!(store.all().unwrap().len(),1);
    }
    fn text(s: &str) -> Capture {
        Capture {
            content: ClipboardContent::Text {
                text: s.into(),
                html: None,
            },
            source_app: Some("Fixture.exe".into()),
            source_title: None,
        }
    }
    fn png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(2, 3, image::Rgba([1, 2, 3, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }
    fn image() -> Capture {
        Capture {
            content: ClipboardContent::Image { png: png() },
            source_app: None,
            source_title: None,
        }
    }
    #[test]
    fn new_native_profile_is_empty_and_persists() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("profile");
        let mut s = Store::open(&root).unwrap();
        assert!(s.all().unwrap().is_empty());
        s.insert(&text("fixture")).unwrap();
        drop(s);
        assert_eq!(Store::open(&root).unwrap().all().unwrap().len(), 1);
    }
    #[test]
    fn rejects_foreign_and_preview_profiles_without_modification() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("preview-profile.txt"),
            "beetroot-native-preview-synthetic-v1",
        )
        .unwrap();
        assert!(Store::open(d.path()).is_err());
        assert!(!d.path().join("clipboard.db").exists());
    }
    #[test]
    fn dedup_preserves_star_note_and_touch_order() {
        let d = tempfile::tempdir().unwrap();
        let mut s = Store::open(d.path()).unwrap();
        let a = s.insert(&text("same")).unwrap();
        s.toggle_star(a).unwrap();
        s.set_note(a, "keep note").unwrap();
        let b = s.insert(&text("new")).unwrap();
        assert_eq!(s.all().unwrap()[0].id, b);
        assert_eq!(s.insert(&text("same")).unwrap(), a);
        let items = s.all().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, a);
        assert!(items[0].starred);
        assert_eq!(items[0].note.as_deref(), Some("keep note"));
        s.touch(b).unwrap();
        assert_eq!(s.all().unwrap()[0].id, b);
    }
    #[test]
    fn prune_preserves_pinned_and_expires_unpinned() {
        let d = tempfile::tempdir().unwrap();
        let mut s = Store::open(d.path()).unwrap();
        let p = s.insert(&text("pinned")).unwrap();
        s.toggle_star(p).unwrap();
        for t in ["old", "middle", "new"] {
            s.insert(&text(t)).unwrap();
        }
        assert_eq!(s.prune(1, 0).unwrap(), 2);
        assert_eq!(s.all().unwrap().len(), 2);
        s.connection
            .execute(
                "UPDATE clipboard_items SET last_used='2000-01-01T00:00:00.000Z'",
                [],
            )
            .unwrap();
        assert_eq!(s.prune(100, 1).unwrap(), 1);
        assert_eq!(s.all().unwrap()[0].id, p);
    }
    #[test]
    fn deletion_never_removes_foreign_file_or_referenced_owned_image() {
        let d = tempfile::tempdir().unwrap();
        let foreign = d.path().join("sentinel.png");
        std::fs::write(&foreign, "keep").unwrap();
        let mut s = Store::open(&d.path().join("native")).unwrap();
        let a = s.insert(&image()).unwrap();
        let owned = PathBuf::from(s.all().unwrap()[0].image_path.as_ref().unwrap());
        let b = s.insert(&text("reference")).unwrap();
        s.connection
            .execute(
                "UPDATE clipboard_items SET image_path=?1 WHERE id=?2",
                params![owned.to_str(), b],
            )
            .unwrap();
        s.delete(a).unwrap();
        assert!(owned.exists());
        s.connection
            .execute(
                "UPDATE clipboard_items SET image_path=?1 WHERE id=?2",
                params![foreign.to_str(), b],
            )
            .unwrap();
        s.delete(b).unwrap();
        assert!(foreign.exists());
    }
    #[test]
    fn corrupt_import_is_all_or_nothing_and_exports_embed_images() {
        let d = tempfile::tempdir().unwrap();
        let mut source = Store::open(&d.path().join("a")).unwrap();
        source.insert(&text("portable")).unwrap();
        source.insert(&image()).unwrap();
        let export = d.path().join("export.json");
        source.export_json(&export).unwrap();
        let mut dest = Store::open(&d.path().join("b")).unwrap();
        assert_eq!(dest.import_json(&export).unwrap(), 2);
        let item = dest
            .all()
            .unwrap()
            .into_iter()
            .find(|i| i.content_type == "image")
            .unwrap();
        assert!(Path::new(item.image_path.as_ref().unwrap()).starts_with(dest.root()));
        let mut doc: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&export).unwrap()).unwrap();
        doc["items"][1]["item"]["note"] = serde_json::Value::String("x".repeat(102401));
        std::fs::write(&export, serde_json::to_vec(&doc).unwrap()).unwrap();
        let mut clean = Store::open(&d.path().join("c")).unwrap();
        clean.insert(&text("sentinel")).unwrap();
        assert!(clean.import_json(&export).is_err());
        assert_eq!(clean.all().unwrap().len(), 1);
    }
    #[test]
    fn legacy_import_copies_owned_images_and_does_not_change_source() {
        let d = tempfile::tempdir().unwrap();
        let mut old = Store::open(&d.path().join("old")).unwrap();
        let id = old.insert(&image()).unwrap();
        old.toggle_star(id).unwrap();
        old.set_note(id, "legacy note").unwrap();
        old.insert(&text("legacy text")).unwrap();
        old.connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        drop(old);
        let db = d.path().join("old/clipboard.db");
        let before = std::fs::read(&db).unwrap();
        let mut new = Store::open(&d.path().join("new")).unwrap();
        assert_eq!(new.import_legacy(&db).unwrap(), 2);
        assert_eq!(std::fs::read(&db).unwrap(), before);
        let rows = new.all().unwrap();
        let image = rows.iter().find(|i| i.content_type == "image").unwrap();
        assert!(image.starred);
        assert_eq!(image.note.as_deref(), Some("legacy note"));
        let path = Path::new(image.image_path.as_ref().unwrap());
        assert!(path.starts_with(new.root()));
        assert_eq!(std::fs::read(path).unwrap(), png());
        assert!(new.root().join("backups").exists());
    }
    #[test]
    fn invalid_image_and_oversized_text_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        let mut s = Store::open(d.path()).unwrap();
        assert!(s.insert(&text(&"x".repeat(1048577))).is_err());
        assert!(s
            .insert(&Capture {
                content: ClipboardContent::Image { png: vec![0; 8] },
                source_app: None,
                source_title: None
            })
            .is_err());
        assert!(s.all().unwrap().is_empty());
    }
    #[test]
    fn refuses_prototype_marker_even_if_native_marker_is_also_present() {
        let d = tempfile::tempdir().unwrap();
        let store = Store::open(d.path()).unwrap();
        drop(store);
        std::fs::write(
            d.path().join("preview-profile.txt"),
            "beetroot-native-preview-synthetic-v1",
        )
        .unwrap();
        assert!(Store::open(d.path()).is_err());
    }
    #[test]
    fn excessive_expiry_is_an_error_without_panicking_or_deleting() {
        let d = tempfile::tempdir().unwrap();
        let mut s = Store::open(d.path()).unwrap();
        s.insert(&text("keep")).unwrap();
        assert!(s.prune(500, u32::MAX).is_err());
        assert_eq!(s.all().unwrap().len(), 1);
    }
    #[test]
    fn backup_is_a_reopenable_independent_native_profile() {
        let d = tempfile::tempdir().unwrap();
        let mut s = Store::open(&d.path().join("native")).unwrap();
        s.insert(&image()).unwrap();
        let path = s.backup().unwrap();
        let mut b = Store::open(&path).unwrap();
        assert_eq!(b.all().unwrap().len(), 1);
        let item = b.all().unwrap().remove(0);
        assert!(Path::new(item.image_path.as_ref().unwrap()).starts_with(&path));
        b.delete(item.id).unwrap();
        assert!(Path::new(s.all().unwrap()[0].image_path.as_ref().unwrap()).exists());
    }
    #[test]
    fn transaction_failure_removes_only_new_unreferenced_image_files() {
        let d = tempfile::tempdir().unwrap();
        let mut source = Store::open(&d.path().join("source")).unwrap();
        source.insert(&text("rejected")).unwrap();
        source.insert(&image()).unwrap();
        let json = d.path().join("export.json");
        source.export_json(&json).unwrap();
        let mut target = Store::open(&d.path().join("target")).unwrap();
        target.insert(&text("sentinel")).unwrap();
        target.connection.execute_batch("CREATE TRIGGER reject_import BEFORE INSERT ON clipboard_items WHEN NEW.content='rejected' BEGIN SELECT RAISE(ABORT,'fixture transaction failure'); END;").unwrap();
        assert!(target.import_json(&json).is_err());
        assert_eq!(target.all().unwrap().len(), 1);
        assert_eq!(
            std::fs::read_dir(target.root().join("images"))
                .unwrap()
                .count(),
            0
        );
    }
    #[test]
    fn legacy_foreign_image_path_is_rejected_without_partial_import() {
        let d = tempfile::tempdir().unwrap();
        let mut source = Store::open(&d.path().join("source")).unwrap();
        source.insert(&text("valid")).unwrap();
        let id = source.insert(&image()).unwrap();
        let foreign = d.path().join("outside.png");
        std::fs::write(&foreign, png()).unwrap();
        source
            .connection
            .execute(
                "UPDATE clipboard_items SET image_path=?1 WHERE id=?2",
                params![foreign.to_str(), id],
            )
            .unwrap();
        source
            .connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        drop(source);
        let mut target = Store::open(&d.path().join("target")).unwrap();
        assert!(target
            .import_legacy(&d.path().join("source/clipboard.db"))
            .is_err());
        assert!(target.all().unwrap().is_empty());
        assert_eq!(std::fs::read(&foreign).unwrap(), png());
    }
    #[test]
    fn deleted_record_cannot_report_note_as_saved() {
        let d = tempfile::tempdir().unwrap();
        let mut store = Store::open(d.path()).unwrap();
        let id = store
            .insert(&text("record removed while its modal is open"))
            .unwrap();
        store.delete(id).unwrap();
        assert!(store.set_note(id, "draft").is_err());
        assert!(store.all().unwrap().is_empty());
        // Access timestamps are deliberately idempotent for a record removed by pruning.
        assert!(store.touch(id).is_ok());
    }
    #[test]
    fn deleted_record_cannot_report_favorite_update_as_saved() {
        let d = tempfile::tempdir().unwrap();
        let mut store = Store::open(d.path()).unwrap();
        let id = store
            .insert(&text("record removed while its modal is open"))
            .unwrap();
        store.delete(id).unwrap();
        assert!(store.toggle_star(id).is_err());
        assert!(store.all().unwrap().is_empty());
    }
    // Rewrites only IHDR metadata. ImageReader::into_dimensions does not allocate pixels.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut data = png();
        data[16..20].copy_from_slice(&width.to_be_bytes());
        data[20..24].copy_from_slice(&height.to_be_bytes());
        let mut crc = u32::MAX;
        for byte in &data[12..29] {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ if crc & 1 != 0 { 0xedb88320 } else { 0 };
            }
        }
        data[29..33].copy_from_slice(&(!crc).to_be_bytes());
        data
    }
    #[test]
    fn common_4k_png_header_is_accepted_without_pixel_allocation() {
        assert_eq!(
            validated_png_dimensions(&png_header(3840, 2160)).unwrap(),
            (3840, 2160)
        );
    }
    #[test]
    fn png_dimension_cap_accepts_4096_square_and_rejects_one_pixel_wider_or_taller() {
        assert_eq!(
            validated_png_dimensions(&png_header(4096, 4096)).unwrap(),
            (4096, 4096)
        );
        assert!(validated_png_dimensions(&png_header(4097, 4096)).is_err());
        assert!(validated_png_dimensions(&png_header(4096, 4097)).is_err());
    }
}

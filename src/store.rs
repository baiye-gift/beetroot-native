use crate::commands::ClipboardItem;
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const MARKER: &str = "beetroot-native-preview-synthetic-v1";

pub struct Store {
    pub connection: Connection,
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        if root.exists() {
            if std::fs::read_to_string(root.join("preview-profile.txt")).ok().as_deref()
                != Some(MARKER)
            {
                return Err("Refusing to write an existing directory without the preview marker".into());
            }
        } else {
            std::fs::create_dir_all(root)?;
            std::fs::write(root.join("preview-profile.txt"), MARKER)?;
        }
        let connection = Connection::open(root.join("clipboard.db"))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS clipboard_items (
               id INTEGER PRIMARY KEY, content TEXT NOT NULL, content_hash TEXT NOT NULL UNIQUE,
               content_type TEXT NOT NULL, image_path TEXT, html_content TEXT, note TEXT,
               pinned INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, last_used TEXT NOT NULL,
               source_app TEXT, source_title TEXT
             );",
        )?;
        let mut store = Self { connection };
        let count: i64 = store.connection.query_row("SELECT count(*) FROM clipboard_items", [], |r| r.get(0))?;
        if count == 0 {
            store.seed(root, 500)?;
        }
        Ok(store)
    }

    fn seed(&mut self, root: &Path, count: i64) -> Result<()> {
        let picture = root.join("sample.png");
        let mut image = image::RgbaImage::new(1600, 1000);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let in_bar = (180..1420).contains(&x) && (380..620).contains(&y);
            *pixel = if in_bar {
                image::Rgba([217, 78, 130, 255])
            } else {
                image::Rgba([26 + (x / 80) as u8, 20 + (y / 70) as u8, 30 + (x / 100) as u8, 255])
            };
        }
        image.save(&picture)?;
        let picture = picture.canonicalize()?.to_string_lossy().to_string();
        let transaction = self.connection.transaction()?;
        let samples = [
            "发布检查清单：运行测试、核对变更，然后更新说明。",
            r#"{ "project": "Beetroot", "tasks": ["搜索", "预览", "本地历史"] }"#,
            "你好，这是一条中文剪贴板记录。键盘选择、中文搜索和长文本都应保持清晰。",
            "https://example.com/docs/quick-start",
            "SELECT title, updated_at FROM notes WHERE archived = false ORDER BY updated_at DESC;",
            "#D94E82",
            "Review notes: keep the interface clear, labels short, and keyboard navigation predictable.",
            "const unique = [...new Set(items)];",
        ];
        for index in 0..count {
            let is_image = index % 25 == 8;
            let content = if is_image { "设计参考 · 1600 × 1000".into() } else {
                format!("{}{}", samples[index as usize % samples.len()], if index >= 8 { format!("  · 记录 {}", index + 1) } else { String::new() })
            };
            let note = (index % 7 == 0).then_some("本地预览记录，不包含真实剪贴板内容");
            transaction.execute(
                "INSERT INTO clipboard_items VALUES (?1,?2,?3,?4,?5,NULL,?6,?7,?8,?8,?9,?10)",
                params![index + 1, content, format!("fixture-{}", index + 1), if is_image { "image" } else { "text" },
                    if is_image { Some(&picture) } else { None }, note, index % 13 == 0,
                    "2026-10-17T08:00:00", if is_image { "图片" } else { "笔记" }, "原生界面预览"],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn all(&self) -> Result<Vec<ClipboardItem>> {
        let mut statement = self.connection.prepare(
            "SELECT id,content,content_hash,content_type,image_path,html_content,note,pinned,created_at,last_used,source_app,source_title FROM clipboard_items ORDER BY id ASC",
        )?;
        let rows = statement.query_map([], |row| Ok(ClipboardItem {
            id: row.get(0)?, content: row.get(1)?, content_hash: row.get(2)?, content_type: row.get(3)?,
            image_path: row.get(4)?, html_content: row.get(5)?, note: row.get(6)?, starred: row.get(7)?,
            created_at: row.get(8)?, last_used: row.get(9)?, source_app: row.get(10)?, source_title: row.get(11)?,
        }))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn toggle_star(&self, id: i64) -> Result<()> {
        self.connection.execute("UPDATE clipboard_items SET pinned=1-pinned WHERE id=?1", [id])?;
        Ok(())
    }
}

pub fn default_profile() -> Result<PathBuf> {
    Ok(std::env::current_exe()?.parent().ok_or("No executable directory")?.join("native-preview-profile"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolated_path(label: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/prototype-tests").join(format!("{label}-{}-{stamp}", std::process::id()))
    }

    #[test]
    fn rejects_existing_unmarked_directory_without_writing() {
        let root = isolated_path("foreign");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("sentinel.txt"), "keep").unwrap();
        assert!(Store::open(&root).is_err());
        assert_eq!(std::fs::read_to_string(root.join("sentinel.txt")).unwrap(), "keep");
        assert!(!root.join("clipboard.db").exists());
    }

    #[test]
    fn synthetic_history_search_and_star_persist_on_reopen() {
        let root = isolated_path("history");
        let store = Store::open(&root).unwrap();
        let items = store.all().unwrap();
        assert_eq!(items.len(), 500);
        assert_eq!(items.iter().filter(|item| item.content_type == "image").count(), 20);
        let (matches, _) = crate::search::run_search(&items, "中文", "fuzzy");
        assert!(!matches.is_empty());
        assert!(items[0].starred);
        store.toggle_star(items[0].id).unwrap();
        drop(store);
        let reopened = Store::open(&root).unwrap();
        assert_eq!(reopened.all().unwrap().len(), 500);
        assert!(!reopened.all().unwrap()[0].starred);
    }
}

// Model compatibility for the reused upstream search engine (Apache-2.0).
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub enum ClipboardContent {
    Text { text: String, html: Option<String> },
    Image { png: Vec<u8> },
}

#[derive(Debug, Clone)]
pub struct Capture {
    pub content: ClipboardContent,
    pub source_app: Option<String>,
    pub source_title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub id: i64,
    pub content: String,
    pub content_hash: String,
    pub content_type: String,
    pub image_path: Option<String>,
    pub html_content: Option<String>,
    pub note: Option<String>,
    pub starred: bool,
    pub created_at: String,
    pub last_used: String,
    pub source_app: Option<String>,
    pub source_title: Option<String>,
}

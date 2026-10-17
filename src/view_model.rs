use crate::commands::ClipboardItem;
pub fn selected_after_refresh(items: &[ClipboardItem], id: Option<i64>, previous: usize) -> i32 {
    id.and_then(|id| items.iter().position(|item| item.id == id))
        .unwrap_or_else(|| previous.min(items.len().saturating_sub(1))) as i32
}
pub fn filtered(
    items: &[ClipboardItem],
    query: &str,
    mode: &str,
    filter: i32,
    app: &str,
) -> (Vec<ClipboardItem>, bool) {
    let (hits, error) = if mode == "plain" {
        let query = query.trim().to_lowercase();
        (
            items
                .iter()
                .filter(|item| {
                    [
                        &item.content,
                        item.note.as_ref().unwrap_or(&String::new()),
                        item.source_app.as_ref().unwrap_or(&String::new()),
                    ]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&query))
                })
                .cloned()
                .collect::<Vec<_>>(),
            false,
        )
    } else {
        let (results, error) = crate::search::run_search(items, query, mode);
        (results.into_iter().map(|hit| hit.item).collect(), error)
    };
    (
        hits.into_iter()
            .filter(|item| {
                (app.is_empty() || item.source_app.as_deref() == Some(app))
                    && match filter {
                        1 => item.starred,
                        2 => item.content_type != "image",
                        3 => item.content_type == "image",
                        4 => item.note.as_ref().is_some_and(|n| !n.is_empty()),
                        _ => true,
                    }
            })
            .collect(),
        error,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    fn item(id: i64, text: &str, kind: &str, starred: bool) -> ClipboardItem {
        ClipboardItem {
            id,
            content: text.into(),
            content_hash: id.to_string(),
            content_type: kind.into(),
            image_path: None,
            html_content: None,
            note: None,
            starred,
            created_at: "".into(),
            last_used: "".into(),
            source_app: Some("编辑器".into()),
            source_title: None,
        }
    }
    #[test]
    fn selection_survives_favorite_toggle_and_removed_rows_clamp() {
        let rows = vec![item(10, "a", "text", false), item(20, "b", "text", false)];
        assert_eq!(selected_after_refresh(&rows, Some(20), 0), 1);
        assert_eq!(selected_after_refresh(&rows, Some(999), 100), 1);
        assert_eq!(selected_after_refresh(&[], None, 10), 0);
    }
    #[test]
    fn search_filters_intersect_and_report_bad_regex() {
        let rows = vec![
            item(1, "中文", "text", true),
            item(2, "中文图片", "image", false),
            item(3, "English", "text", false),
        ];
        assert_eq!(filtered(&rows, "中文", "fuzzy", 1, "编辑器").0.len(), 1);
        assert_eq!(filtered(&rows, "", "fuzzy", 3, "").0[0].id, 2);
        assert!(filtered(&rows, "[", "regex", 0, "").1);
        assert!(filtered(&rows, "中文", "plain", 0, "不存在").0.is_empty());
    }
}

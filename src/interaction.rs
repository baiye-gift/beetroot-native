//! Pure UI interaction policy; no clipboard, database, or window dependencies.
use crate::commands::ClipboardItem;

#[derive(Debug, Clone, Default)]
pub struct Interaction {
    pub modal_item: Option<ClipboardItem>,
    pub generation: u64,
    pub data_busy: bool,
}

impl Interaction {
    /// Freeze the complete record so live history changes cannot retarget a modal.
    pub fn freeze(&mut self, item: ClipboardItem) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.modal_item = Some(item);
        self.generation
    }

    /// Invalidate async work and release all frozen record payloads.
    pub fn close(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.modal_item = None;
    }

    pub fn current(
        &self,
        rows: &[ClipboardItem],
        index: usize,
        modal_active: bool,
    ) -> Option<ClipboardItem> {
        if modal_active {
            if let Some(item) = &self.modal_item {
                return Some(item.clone());
            }
        }
        rows.get(index).cloned()
    }

    pub fn accepts_ocr(&self, source_id: i64, generation: u64) -> bool {
        !self.data_busy
            && self.generation == generation
            && self
                .modal_item
                .as_ref()
                .is_some_and(|item| item.id == source_id)
    }

    pub fn begin_data(&mut self, ocr_pending: bool) -> Result<(), String> {
        if self.data_busy {
            return Err("Another data operation is still running".into());
        }
        if ocr_pending {
            return Err("Wait for OCR to finish before changing history".into());
        }
        self.data_busy = true;
        Ok(())
    }

    pub fn end_data(&mut self) {
        self.data_busy = false;
    }
    pub fn may_mutate(&self) -> bool {
        !self.data_busy
    }
    pub fn may_quit(&self) -> bool {
        !self.data_busy
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: i64, content: &str) -> ClipboardItem {
        ClipboardItem {
            id,
            content: content.into(),
            content_hash: format!("fixture-{id}"),
            content_type: "text".into(),
            image_path: None,
            html_content: Some(format!("<b>{content}</b>")),
            note: Some("saved note".into()),
            starred: true,
            created_at: "2026-10-17T00:00:00Z".into(),
            last_used: "2026-10-17T00:00:00Z".into(),
            source_app: Some("Fixture.exe".into()),
            source_title: Some("Owned fixture".into()),
        }
    }

    #[test]
    fn prepended_capture_does_not_retarget_frozen_note_or_preview() {
        let mut state = Interaction::default();
        let original = item(10, "selected record");
        let generation = state.freeze(original.clone());
        let mut rows = vec![original];
        rows.insert(0, item(20, "new capture"));
        let selected = state.current(&rows, 0, true).unwrap();
        assert_eq!(selected.id, 10);
        assert_eq!(selected.content, "selected record");
        assert_eq!(selected.note.as_deref(), Some("saved note"));
        assert_eq!(
            selected.html_content.as_deref(),
            Some("<b>selected record</b>")
        );
        assert_eq!(state.generation, generation);
        assert_eq!(state.current(&rows, 0, false).unwrap().id, 20);
        assert!(state.current(&[], 0, true).is_some());
    }

    #[test]
    fn closed_or_reopened_modal_rejects_late_ocr_even_for_same_record() {
        let mut state = Interaction::default();
        let first = state.freeze(item(10, "A"));
        assert!(state.accepts_ocr(10, first));
        assert!(!state.accepts_ocr(20, first));
        state.close();
        assert!(!state.accepts_ocr(10, first));
        let second = state.freeze(item(20, "B"));
        assert!(second > first);
        assert!(!state.accepts_ocr(10, first));
        assert!(state.accepts_ocr(20, second));
        state.close();
        let third = state.freeze(item(10, "A reopened"));
        assert!(third > second);
        assert!(!state.accepts_ocr(10, first));
        assert!(state.accepts_ocr(10, third));
    }

    #[test]
    fn data_work_blocks_concurrent_mutation_quit_and_ocr_until_completion() {
        let mut state = Interaction::default();
        let generation = state.freeze(item(10, "A"));
        assert!(state.may_mutate());
        assert!(state.may_quit());
        state.begin_data(false).unwrap();
        assert!(state.data_busy);
        assert!(!state.may_mutate());
        assert!(!state.may_quit());
        assert!(!state.accepts_ocr(10, generation));
        assert!(state.begin_data(false).is_err());
        state.end_data();
        assert!(!state.data_busy);
        assert!(state.may_mutate());
        assert!(state.may_quit());
        assert!(state.accepts_ocr(10, generation));
        state.begin_data(false).unwrap();
    }

    #[test]
    fn pending_ocr_refuses_data_work_without_changing_state() {
        let mut state = Interaction::default();
        let generation = state.freeze(item(10, "A"));
        assert!(state.begin_data(true).is_err());
        assert!(!state.data_busy);
        assert_eq!(state.generation, generation);
        assert!(state.accepts_ocr(10, generation));
        assert!(state.may_mutate());
        assert!(state.may_quit());
    }

    #[test]
    fn close_drops_full_snapshot_and_advances_generation() {
        let mut state = Interaction::default();
        let opened = state.freeze(item(10, "snapshot payload"));
        assert!(state.modal_item.is_some());
        state.close();
        assert!(state.modal_item.is_none());
        assert!(state.generation > opened);
        assert!(state.current(&[], 0, true).is_none());
        // A settings modal can use current rows when it owns no record snapshot.
        assert_eq!(
            state.current(&[item(30, "current")], 0, true).unwrap().id,
            30
        );
        assert!(state.current(&[], usize::MAX, false).is_none());
    }
}

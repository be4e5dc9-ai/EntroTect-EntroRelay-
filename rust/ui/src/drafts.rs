use crate::bridge::call;
use entrotect_core::Draft;
use leptos::{prelude::*, task::spawn_local};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Copy, Clone)]
pub struct Drafts {
    pub values: RwSignal<BTreeMap<String, Draft>>,
    pending: StoredValue<BTreeMap<String, Draft>>,
    pub saving: RwSignal<bool>,
    pub failure: RwSignal<String>,
    closing: StoredValue<bool>,
}
pub fn uuid() -> String {
    web_sys::window().unwrap().crypto().unwrap().random_uuid()
}
impl Drafts {
    pub fn new() -> Self {
        Self {
            values: RwSignal::new(BTreeMap::new()),
            pending: StoredValue::new(BTreeMap::new()),
            saving: RwSignal::new(false),
            failure: RwSignal::new(String::new()),
            closing: StoredValue::new(false),
        }
    }
    pub fn edit(self, scope: String, f: impl FnOnce(&mut Draft)) {
        if scope.is_empty() {
            return;
        }
        let mut draft = self
            .values
            .with_untracked(|all| all.get(&scope).cloned().unwrap_or_default());
        f(&mut draft);
        draft.submission = uuid();
        self.values.update(|all| {
            if draft.text.is_empty() && draft.notes.is_empty() {
                all.remove(&scope);
            } else {
                all.insert(scope.clone(), draft.clone());
            }
        });
        self.pending.update_value(|pending| {
            pending.insert(scope, draft);
        });
        self.flush();
    }
    pub fn close(self) {
        self.closing.set_value(true);
        self.flush();
    }
    pub fn flush(self) {
        if self.saving.get_untracked() {
            return;
        }
        self.saving.set(true);
        self.failure.set(String::new());
        spawn_local(async move {
            loop {
                let next = self.pending.try_update_value(|p| p.pop_first()).flatten();
                let Some((scope, draft)) = next else { break };
                if let Err(e) =
                    call::<Value>("save_draft", json!({"scope":scope,"draft":draft})).await
                {
                    self.pending.update_value(|p| {
                        p.entry(scope).or_insert(draft);
                    });
                    self.failure.set(e);
                    self.closing.set_value(false);
                    break;
                }
            }
            self.saving.set(false);
            if self.closing.get_value() {
                if let Err(e) = call::<Value>("finish_close", json!({})).await {
                    self.failure.set(e);
                    self.closing.set_value(false);
                }
            }
        });
    }
}

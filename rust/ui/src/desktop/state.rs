use super::{
    bridge::call,
    i18n::{appearance, Language},
};
use entrotect_core::{api_selection, login_selection, project_key, Annotation, Draft, Workbench};
use leptos::{prelude::*, task::spawn_local};
use serde_json::{json, Value};
use std::collections::HashMap;

pub const ENGINES: [(&str, &str); 5] = [
    ("deepseek", "DeepSeek Harness"),
    ("zcode", "ZCode"),
    ("kimi", "Kimi Code"),
    ("opencode", "OpenCode"),
    ("codex", "Codex"),
];
pub fn name(engine: &str) -> &'static str {
    ENGINES
        .iter()
        .find(|(id, _)| *id == engine)
        .map(|(_, name)| *name)
        .unwrap_or("Harness")
}
pub fn txt(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
pub fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn maybe(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.trim().is_empty())
}
pub fn file_name(path: &str) -> &str {
    path.trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
}
pub fn engine_config<'a>(settings: &'a Value, engine: &str) -> &'a Value {
    if matches!(engine, "deepseek" | "zcode") {
        &settings[engine]
    } else {
        &settings["agents"][engine]
    }
}
pub fn default_model(settings: &Value, engine: &str) -> String {
    let connection = engine_config(settings, engine);
    let route = txt(&connection["authMode"]);
    if route == "api" {
        if let Some(id) = maybe(&connection["apiProviderId"]) {
            if let Some(provider) = items(&settings["apiProviders"])
                .iter()
                .find(|row| row["id"] == id)
            {
                return format!("api:{id}:{}", txt(&provider["model"]));
            }
        }
    }
    let shared = match route {
        "api" => maybe(&settings["sharedApi"]["application"]["model"]),
        "native-api" => maybe(&settings["sharedApi"]["standalone"]["model"]),
        _ => None,
    };
    if let Some(shared) = shared {
        return shared.into();
    }
    if engine != "deepseek" && matches!(route, "login" | "native-api") {
        return format!("{engine}:default");
    }
    if let Some(model) = maybe(&connection["model"]) {
        return model.into();
    }
    match engine {
        "deepseek" => "deepseek-flash".into(),
        "zcode" => "glm-5.3".into(),
        _ => format!("{engine}:default"),
    }
}
pub fn model_label(model: &str, lang: Language) -> String {
    if let Some((_, id)) = api_selection(model) {
        return id.to_owned();
    }
    if let Some((engine, id)) = login_selection(model) {
        return if id.is_empty() {
            lang.format("{0} · 默认模型", &[name(engine)])
        } else {
            id.to_owned()
        };
    }
    if let Some(engine) = model.strip_suffix(":default") {
        return lang.format("{0} · 默认模型", &[name(engine)]);
    }
    model
        .split_once(":model:")
        .map(|(_, id)| id)
        .unwrap_or(model)
        .to_owned()
}
pub fn is_busy(chat: &Value) -> bool {
    matches!(
        txt(&chat["state"]),
        "starting" | "running" | "waiting" | "stopping" | "syncing"
    )
}
pub fn uuid() -> String {
    web_sys::window()
        .and_then(|window| window.crypto().ok())
        .map(|crypto| crypto.random_uuid())
        .unwrap_or_default()
}

#[derive(Clone, Copy)]
pub struct Ui {
    pub lang: Language,
    pub boot: RwSignal<Value>,
    pub board: RwSignal<Workbench>,
    pub chats: RwSignal<Vec<Value>>,
    pub display: RwSignal<Vec<Value>>,
    pub selected: RwSignal<String>,
    pub workspace: RwSignal<String>,
    pub harness: RwSignal<String>,
    pub draft_model: RwSignal<String>,
    pub pending: RwSignal<bool>,
    pub switch_target: RwSignal<String>,
    pub error: RwSignal<String>,
    pub settings: RwSignal<String>,
    pub extension_project: RwSignal<String>,
    pub left: RwSignal<bool>,
    pub right: RwSignal<bool>,
    pub preview: RwSignal<Value>,
    pub note: RwSignal<Option<Annotation>>,
    pub modal: RwSignal<String>,
    pub approvals: RwSignal<Vec<Value>>,
    pub logs: RwSignal<Vec<String>>,
    pub app_update: RwSignal<Value>,
    pub harness_updates: RwSignal<Value>,
    pub usage: RwSignal<Value>,
    pub native_models: RwSignal<HashMap<String, Value>>,
    pub colors: RwSignal<(String, String)>,
    pub draft_level: RwSignal<String>,
    pub draft_permissions: RwSignal<HashMap<String, String>>,
    pub maximized: RwSignal<bool>,
    pub browser: RwSignal<Value>,
    pub follow: RwSignal<bool>,
    pub system_language: RwSignal<String>,
    pub ready: RwSignal<bool>,
    page: StoredValue<String>,
    board_order: StoredValue<u64>,
    board_pending: StoredValue<Option<Workbench>>,
    board_saving: StoredValue<bool>,
    item_queue: StoredValue<Vec<Value>>,
    item_frame: StoredValue<bool>,
}

impl Ui {
    pub fn new() -> Self {
        Self {
            lang: Language(RwSignal::new(false)),
            boot: RwSignal::new(Value::Null),
            board: RwSignal::new(Workbench::default()),
            chats: RwSignal::new(Vec::new()),
            display: RwSignal::new(Vec::new()),
            selected: RwSignal::new(String::new()),
            workspace: RwSignal::new(String::new()),
            harness: RwSignal::new("deepseek".into()),
            draft_model: RwSignal::new(String::new()),
            pending: RwSignal::new(false),
            switch_target: RwSignal::new(String::new()),
            error: RwSignal::new(String::new()),
            settings: RwSignal::new(String::new()),
            extension_project: RwSignal::new(String::new()),
            left: RwSignal::new(true),
            right: RwSignal::new(false),
            preview: RwSignal::new(Value::Null),
            note: RwSignal::new(None),
            modal: RwSignal::new(String::new()),
            approvals: RwSignal::new(Vec::new()),
            logs: RwSignal::new(Vec::new()),
            app_update: RwSignal::new(Value::Null),
            harness_updates: RwSignal::new(Value::Null),
            usage: RwSignal::new(Value::Null),
            native_models: RwSignal::new(HashMap::new()),
            colors: RwSignal::new(("light".into(), "pink".into())),
            draft_level: RwSignal::new(String::new()),
            draft_permissions: RwSignal::new(HashMap::new()),
            maximized: RwSignal::new(false),
            browser: RwSignal::new(Value::Null),
            follow: RwSignal::new(true),
            system_language: RwSignal::new("zh-CN".into()),
            ready: RwSignal::new(false),
            page: StoredValue::new(uuid()),
            board_order: StoredValue::new(0),
            board_pending: StoredValue::new(None),
            board_saving: StoredValue::new(false),
            item_queue: StoredValue::new(Vec::new()),
            item_frame: StoredValue::new(false),
        }
    }

    pub fn chat(self) -> Value {
        let id = self.selected.get();
        self.chats.with(|chats| {
            chats
                .iter()
                .find(|chat| chat["id"] == id)
                .cloned()
                .unwrap_or_default()
        })
    }
    pub fn scope(self) -> String {
        let selected = self.selected.get();
        if selected.is_empty() {
            format!("project:{}", project_key(&self.workspace.get()))
        } else {
            selected
        }
    }
    pub fn draft(self) -> Draft {
        let scope = self.scope();
        self.board
            .with(|board| board.drafts.get(&scope).cloned().unwrap_or_default())
    }
    pub fn model(self) -> String {
        let chosen = if self.selected.get().is_empty() {
            self.draft_model.get()
        } else {
            txt(&self.chat()["modelId"]).into()
        };
        if chosen.is_empty() {
            self.boot
                .with(|boot| default_model(&boot["settings"], &self.harness.get()))
        } else {
            chosen
        }
    }
    pub fn busy(self) -> bool {
        self.pending.get() || is_busy(&self.chat())
    }

    pub async fn load(self, first: bool) -> Result<(), String> {
        let boot = call("bootstrap", json!({})).await?;
        self.apply_settings(&boot["settings"]);
        if first {
            self.board
                .set(serde_json::from_value(boot["workbench"].clone()).unwrap_or_default());
            self.approvals.set(items(&boot["approvals"]).to_vec());
            if let Some(home) = maybe(&boot["settings"]["defaultWorkspace"]) {
                self.workspace.set(home.into());
            }
            if let Some(harness) = maybe(&boot["startupRoute"]["harness"]) {
                self.harness.set(harness.into());
            }
        }
        self.chats.set(items(&boot["conversations"]).to_vec());
        self.boot.set(boot.clone());
        if first {
            if let Some(id) = maybe(&boot["startupRoute"]["conversationId"]) {
                self.open_chat(id.into()).await?;
            }
            self.ready.set(true);
        }
        Ok(())
    }

    pub fn apply_settings(self, settings: &Value) {
        let language = maybe(&settings["language"]).unwrap_or("system");
        self.lang.0.set(
            language == "en"
                || (language == "system"
                    && !self.system_language.get_untracked().starts_with("zh")),
        );
        self.colors.set((
            maybe(&settings["theme"]).unwrap_or("light").into(),
            maybe(&settings["accentColor"]).unwrap_or("pink").into(),
        ));
    }
    pub fn sync_appearance(self) {
        let (theme, accent) = self.colors.get();
        appearance(&theme, &accent, self.lang.0.get());
    }

    pub fn event(self, event: Value) {
        match txt(&event["type"]) {
            "conversation" => {
                let chat = event["conversation"].clone();
                if self.selected.get_untracked() == chat["id"] {
                    if !is_busy(&chat) {
                        self.flush_items();
                    }
                    self.harness.set(txt(&chat["harness"]).into());
                    self.workspace.set(txt(&chat["workspace"]).into());
                }
                self.upsert(chat);
            }
            "item" if self.selected.get_untracked() == event["conversationId"] => {
                let item = event["item"].clone();
                self.item_queue.update_value(|rows| {
                    if let Some(entry) = rows.iter_mut().find(|row| row["id"] == item["id"]) {
                        *entry = item;
                    } else {
                        rows.push(item);
                    }
                });
                if !self.item_frame.get_value() {
                    self.item_frame.set_value(true);
                    request_animation_frame(move || {
                        self.item_frame.set_value(false);
                        self.flush_items();
                    });
                }
            }
            "approval" => {
                let approval = event["approval"].clone();
                self.approvals.update(|items| {
                    items.retain(|row| row["id"] != approval["id"]);
                    items.push(approval);
                });
            }
            "approval-cleared" => self
                .approvals
                .update(|items| items.retain(|row| row["id"] != event["id"])),
            "diagnostic" if self.selected.get_untracked() == event["conversationId"] => {
                self.logs.update(|rows| {
                    rows.push(txt(&event["message"]).to_owned());
                    if rows.len() > 40 {
                        rows.remove(0);
                    }
                })
            }
            "app-update" => self.app_update.set(event["status"].clone()),
            "harness-updates" => self.harness_updates.set(event["status"].clone()),
            _ => {}
        }
    }

    fn flush_items(self) {
        let queue = self
            .item_queue
            .try_update_value(std::mem::take)
            .unwrap_or_default();
        if queue.is_empty() {
            return;
        }
        self.display.update(|rows| {
            for item in queue {
                if let Some(entry) = rows.iter_mut().find(|row| row["id"] == item["id"]) {
                    *entry = item;
                } else {
                    rows.push(item);
                }
            }
        });
    }

    pub fn upsert(self, chat: Value) {
        self.chats.update(|rows| {
            if let Some(saved) = rows.iter_mut().find(|saved| saved["id"] == chat["id"]) {
                *saved = chat;
            } else {
                rows.push(chat);
            }
            rows.sort_by(|a, b| b["updatedAt"].as_u64().cmp(&a["updatedAt"].as_u64()));
        });
    }

    pub async fn open_chat(self, id: String) -> Result<(), String> {
        let reply = call("conversation:load", json!({"id":id})).await?;
        let chat = reply["conversation"].clone();
        let workspace = txt(&chat["workspace"]);
        if project_key(&self.workspace.get_untracked()) != project_key(workspace) {
            self.preview.set(Value::Null);
        }
        self.selected.set(id);
        self.harness.set(txt(&chat["harness"]).into());
        self.workspace.set(workspace.into());
        self.item_queue.set_value(Vec::new());
        self.display.set(items(&reply["items"]).to_vec());
        self.logs.set(Vec::new());
        self.error.set(String::new());
        self.follow.set(true);
        self.upsert(chat);
        let _=call("runtime:selection",json!({"harness":self.harness.get_untracked(),"conversationId":self.selected.get_untracked()})).await;
        Ok(())
    }

    pub fn new_chat(self, workspace: Option<String>, engine: Option<String>) {
        if self.pending.get_untracked() {
            return;
        }
        let chosen = if engine.is_some() {
            String::new()
        } else if self.selected.get_untracked().is_empty() {
            self.draft_model.get_untracked()
        } else {
            txt(&self.chat()["modelId"]).to_owned()
        };
        self.selected.set(String::new());
        self.item_queue.set_value(Vec::new());
        self.display.set(Vec::new());
        self.logs.set(Vec::new());
        self.draft_model.set(chosen);
        self.draft_level.set(String::new());
        self.draft_permissions.update(HashMap::clear);
        self.error.set(String::new());
        if let Some(workspace) = workspace {
            if project_key(&self.workspace.get_untracked()) != project_key(&workspace) {
                self.preview.set(Value::Null);
            }
            self.workspace.set(workspace);
        }
        if let Some(engine) = engine {
            self.harness.set(engine);
        }
        spawn_local(async move {
            let _ = call(
                "runtime:selection",
                json!({"harness":self.harness.get_untracked()}),
            )
            .await;
        });
    }

    pub fn update_board(self, change: impl FnOnce(&mut Workbench)) {
        self.board.update(change);
        self.board_pending
            .set_value(Some(self.board.get_untracked()));
        self.flush_board();
    }

    fn flush_board(self) {
        if self.board_saving.get_value() {
            return;
        }
        self.board_saving.set_value(true);
        spawn_local(async move {
            loop {
                let board = self
                    .board_pending
                    .try_update_value(|board| board.take())
                    .flatten();
                let Some(board) = board else { break };
                let Some(order) = self.board_order.try_update_value(|order| {
                    *order += 1;
                    *order
                }) else {
                    break;
                };
                if let Err(error) = call(
                    "workbench:save",
                    json!({"value":board,"page":self.page.get_value(),"order":order}),
                )
                .await
                {
                    if self.board_pending.get_value().is_none() {
                        self.board_pending.set_value(Some(board));
                    }
                    self.error.set(error);
                    break;
                }
            }
            self.board_saving.set_value(false);
        });
    }

    pub async fn flush_latest_board(self) -> Result<(), String> {
        if !self.board_saving.get_value() && self.board_pending.get_value().is_none() {
            return Ok(());
        }
        let board = self.board.get_untracked();
        let order = self
            .board_order
            .try_update_value(|order| {
                *order += 1;
                *order
            })
            .unwrap_or_default();
        self.board_pending.set_value(None);
        call(
            "workbench:save",
            json!({"value":board,"page":self.page.get_value(),"order":order}),
        )
        .await?;
        Ok(())
    }

    pub fn edit_draft(self, callback: impl FnOnce(&mut Draft)) {
        let scope = self.scope();
        self.update_board(|board| {
            let draft = board.drafts.entry(scope.clone()).or_default();
            callback(draft);
            draft.submission = uuid();
            if draft.text.is_empty() && draft.notes.is_empty() && !draft.extra.contains_key("attachments") {
                board.drafts.remove(&scope);
            }
        });
    }

    pub fn open_preview(self, target: Value) {
        self.preview.set(target);
        self.right.set(true);
    }

    pub fn act<F>(self, work: F)
    where
        F: std::future::Future<Output = Result<(), String>> + 'static,
    {
        spawn_local(async move {
            if let Err(error) = work.await {
                self.error.set(error);
            }
        });
    }

    pub fn send(self) {
        if self.busy() || self.workspace.get_untracked().is_empty() {
            return;
        }
        let draft = self.draft();
        if (draft.text.trim().is_empty() && draft.notes.is_empty() && !draft.extra.contains_key("attachments")) || draft.text.trim() == "/" {
            return;
        }
        self.pending.set(true);
        self.error.set(String::new());
        let original = self.scope();
        let workspace = self.workspace.get_untracked();
        let engine = self.harness.get_untracked();
        let mut model = self.draft_model.get_untracked();
        if model.is_empty() {
            let default = self
                .boot
                .with_untracked(|boot| default_model(&boot["settings"], &engine));
            if api_selection(&default).is_some() {
                model = default;
            }
        }
        let level = self.draft_level.get_untracked();
        let permissions = self.draft_permissions.get_untracked();
        let permission = permissions.get(&engine).cloned();
        let mut id = self.selected.get_untracked();
        let submission = if draft.submission.is_empty() {
            uuid()
        } else {
            draft.submission.clone()
        };
        spawn_local(async move {
            let result = async {
                if id.is_empty() {
                    let chat = call(
                        "conversation:create",
                        json!({"workspace":workspace,"harness":engine}),
                    )
                    .await?;
                    id = txt(&chat["id"]).into();
                    self.selected.set(id.clone());
                    self.upsert(chat);
                    if !model.is_empty() {
                        self.upsert(
                            call("conversation:selection", json!({"id":id,"modelId":model}))
                                .await?,
                        );
                    }
                    if !level.is_empty() {
                        self.upsert(
                            call("conversation:reasoning", json!({"id":id,"level":level})).await?,
                        );
                    }
                    if let Some(mode) = permission {
                        self.upsert(
                            call(
                                "conversation:permission",
                                json!({"id":id,"harness":engine,"mode":mode}),
                            )
                            .await?,
                        );
                    }
                    let new = id.clone();
                    self.update_board(|board| {
                        if let Some(draft) = board.drafts.remove(&original) {
                            board.drafts.insert(new, draft);
                        }
                    });
                }
                let notes = super::inspector::resolve_notes(&workspace, &draft.notes).await;
                let input = task_text(&draft.text, &notes);
                self.follow.set(true);
                call(
                    "conversation:send",
                    json!({"id":id,"text":if input.is_empty() {self.lang.t("请查看附件")}else{input},"submission":submission,"attachments":draft.extra.get("attachments")}),
                )
                .await?;
                self.update_board(|board| {
                    if board
                        .drafts
                        .get(&id)
                        .is_some_and(|saved| saved.submission == submission)
                    {
                        board.drafts.remove(&id);
                    }
                });
                Ok::<_, String>(())
            }
            .await;
            if let Err(error) = result {
                self.error.set(error);
            }
            self.pending.set(false);
        });
    }

    pub fn switch(self, engine: String) {
        if self.busy() || self.harness.get_untracked() == engine {
            return;
        }
        let id = self.selected.get_untracked();
        if id.is_empty() {
            if self
                .draft_model
                .with_untracked(|model| login_selection(model).is_some())
            {
                self.draft_model.set(format!("login:{engine}:"));
            }
            self.harness.set(engine.clone());
            self.draft_level.set(String::new());
            self.act(async move {
                call("runtime:selection", json!({"harness":engine})).await?;
                Ok(())
            });
            return;
        }
        self.error.set(String::new());
        self.pending.set(true);
        self.switch_target.set(engine.clone());
        spawn_local(async move {
            match call("conversation:switch", json!({"id":id,"harness":engine})).await {
                Ok(chat) => {
                    self.harness.set(engine);
                    self.upsert(chat);
                    self.error.set(String::new());
                }
                Err(error) => self.error.set(error),
            }
            self.switch_target.set(String::new());
            self.pending.set(false);
        });
    }

    pub fn set_model(self, model: String) {
        if self.busy() || self.model() == model {
            return;
        }
        self.error.set(String::new());
        let id = self.selected.get_untracked();
        if id.is_empty() {
            self.draft_model.set(model);
            self.draft_level.set(String::new());
            return;
        }
        self.pending.set(true);
        self.act(async move {
            let result = call("conversation:selection", json!({"id":id,"modelId":model})).await;
            self.pending.set(false);
            self.upsert(result?);
            Ok(())
        });
    }

    pub fn level(self, level: String) {
        if self.busy() {
            return;
        }
        let id = self.selected.get_untracked();
        if id.is_empty() {
            self.draft_level.set(level);
            return;
        }
        self.pending.set(true);
        self.act(async move {
            let result = call("conversation:reasoning", json!({"id":id,"level":level})).await;
            self.pending.set(false);
            self.upsert(result?);
            Ok(())
        });
    }

    pub fn permission(self, mode: String) {
        if self.busy() {
            return;
        }
        let engine = self.harness.get_untracked();
        let id = self.selected.get_untracked();
        if id.is_empty() {
            self.draft_permissions.update(|modes| {
                modes.insert(engine, mode);
            });
            return;
        }
        self.pending.set(true);
        self.act(async move {
            let result = call(
                "conversation:permission",
                json!({"id":id,"harness":engine,"mode":mode}),
            )
            .await;
            self.pending.set(false);
            self.upsert(result?);
            Ok(())
        });
    }
}

fn task_text(input: &str, notes: &[Annotation]) -> String {
    let mut paragraphs = Vec::new();
    if !input.trim().is_empty() {
        paragraphs.push(input.trim().to_owned());
    }
    for (index, note) in notes.iter().enumerate() {
        let mut path = if note.extra.get("side").is_some_and(|side| side == "old") {
            note.extra
                .get("oldPath")
                .and_then(maybe)
                .unwrap_or(&note.path)
                .to_owned()
        } else {
            note.path.clone()
        };
        if let Some(start) = note.line {
            path.push_str(&format!("#L{start}"));
            if let Some(end) = note.end.filter(|end| *end > start) {
                path.push_str(&format!("-L{end}"));
            }
        }
        let mut lines = vec![format!("[{}] {path}", index + 1)];
        let mut detail: Vec<_> = ["stage", "side", "role", "selector"]
            .into_iter()
            .filter_map(|key| note.extra.get(key).and_then(maybe))
            .collect();
        if note.extra.get("stale").is_some_and(|value| value == true) {
            detail.push("original location changed");
        }
        if !detail.is_empty() {
            lines.push(detail.join(" · "));
        }
        if !note.quote.is_empty() {
            lines.push(note.quote.clone());
        }
        lines.push(note.comment.clone());
        paragraphs.push(lines.join("\n"));
    }
    paragraphs.join("\n\n")
}

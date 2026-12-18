use super::{
    aria,
    bridge::call,
    chat::{append, normalize_url},
    choose_workspace, icon,
    state::{file_name, items, maybe, txt, uuid, Ui},
};
use entrotect_core::{project_key, Annotation};
use leptos::{html, prelude::*, task::spawn_local};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;
use wasm_bindgen::{closure::Closure, JsCast};
use web_sys::{MutationObserver, MutationObserverInit, ResizeObserver};
mod source;

#[derive(Clone, PartialEq)]
struct ViewFile {
    kind: &'static str,
    revision: u64,
    restore: Option<(i32, i32)>,
    data: Value,
    target: Value,
    selection: Option<(usize, usize)>,
}

#[derive(Clone)]
struct FileTab {
    path: String,
    target: Value,
    scroll: Option<(i32, i32)>,
}

#[derive(Clone, Copy)]
struct Panel {
    ui: Ui,
    tab: RwSignal<&'static str>,
    query: RwSignal<String>,
    search: RwSignal<Value>,
    git: RwSignal<Value>,
    error: RwSignal<String>,
    revision: RwSignal<u64>,
    open: RwSignal<Option<ViewFile>>,
    files: RwSignal<Vec<FileTab>>,
    diff: RwSignal<Option<ViewFile>>,
    focused: RwSignal<bool>,
    preview_percent: RwSignal<i32>,
    folders: RwSignal<HashSet<String>>,
    expanded: RwSignal<bool>,
    versions: RwSignal<Value>,
    only_open: RwSignal<bool>,
    file_ticket: StoredValue<u64>,
    git_ticket: StoredValue<u64>,
    search_id: StoredValue<String>,
    history: StoredValue<Vec<Value>>,
    cursor: RwSignal<usize>,
    browsing: StoredValue<bool>,
    web_route: RwSignal<Value>,
}

impl Panel {
    fn new(ui: Ui) -> Self {
        Self {
            ui,
            tab: RwSignal::new("files"),
            query: RwSignal::new(String::new()),
            search: RwSignal::new(Value::Null),
            git: RwSignal::new(Value::Null),
            error: RwSignal::new(String::new()),
            revision: RwSignal::new(0),
            open: RwSignal::new(None),
            files: RwSignal::new(Vec::new()),
            diff: RwSignal::new(None),
            focused: RwSignal::new(false),
            preview_percent: RwSignal::new(
                window()
                    .local_storage()
                    .ok()
                    .flatten()
                    .and_then(|store| store.get_item(SPLIT_KEY).ok().flatten())
                    .and_then(|value| value.parse::<i32>().ok())
                    .unwrap_or(DEFAULT_SPLIT)
                    .clamp(25, 75),
            ),
            folders: RwSignal::new(HashSet::new()),
            expanded: RwSignal::new(false),
            versions: RwSignal::new(Value::Null),
            only_open: RwSignal::new(false),
            file_ticket: StoredValue::new(0),
            git_ticket: StoredValue::new(0),
            search_id: StoredValue::new(String::new()),
            history: StoredValue::new(Vec::new()),
            cursor: RwSignal::new(0),
            browsing: StoredValue::new(false),
            web_route: RwSignal::new(Value::Null),
        }
    }
    fn file(self, path: String) {
        self.show(json!({"kind":"file","reference":{"path":path}}), true);
    }
    fn switch_file(self, path: &str) {
        if self
            .open
            .with_untracked(|f| f.as_ref().is_some_and(|v| v.data["path"] == path))
        {
            self.activate("files");
        } else if let Some(tab) = self
            .files
            .with_untracked(|tabs| tabs.iter().find(|t| t.path == path).cloned())
        {
            self.show_at(tab.target, true, tab.scroll);
        }
    }
    fn dismiss(self, path: &str) {
        let next = self
            .files
            .try_update(|tabs| {
                let index = tabs.iter().position(|t| t.path == path)?;
                tabs.remove(index);
                tabs.get(index).or_else(|| tabs.last()).cloned()
            })
            .flatten();
        if self
            .open
            .with_untracked(|f| f.as_ref().is_some_and(|v| v.data["path"] == path))
        {
            self.open.set(None);
            if self.tab.get_untracked() == "files" {
                self.close();
                if let Some(next) = next {
                    self.show_at(next.target, true, next.scroll);
                }
            }
        }
    }
    fn select(self, tab: &'static str) {
        if self.tab.get_untracked() == tab {
            return;
        }
        self.file_ticket.update_value(|ticket| *ticket += 1);
        self.expanded.set(false);
        self.focused.set(false);
        self.error.set(String::new());
        if tab == "changes" {
            self.query.set(String::new());
        }
        self.tab.set(tab);
    }
    fn activate(self, tab: &'static str) {
        self.select(tab);
        if tab == "web" {
            return;
        }
        // Defer refreshing hidden previews until they are visible again.
        let revision = self.revision.get_untracked();
        let stale = self.current().with_untracked(|slot| {
            slot.as_ref()
                .filter(|view| view.revision != revision)
                .map(|view| view.target.clone())
        });
        if let Some(target) = stale {
            self.show(target, false);
        }
    }
    fn current(self) -> RwSignal<Option<ViewFile>> {
        if self.tab.get_untracked() == "changes" {
            self.diff
        } else {
            self.open
        }
    }
    fn close(self) {
        self.file_ticket.update_value(|ticket| *ticket += 1);
        self.current().set(None);
        self.focused.set(false);
        self.expanded.set(false);
    }
    fn show(self, target: Value, record: bool) {
        self.show_at(target, record, None);
    }
    fn show_at(self, target: Value, record: bool, restore: Option<(i32, i32)>) {
        let kind = match txt(&target["kind"]) {
            "web" => {
                self.select("web");
                self.web_route.set(target.clone());
                if record {
                    self.record(target);
                }
                return;
            }
            "changes" => {
                self.select("changes");
                if !target["path"].is_string() {
                    self.close();
                    return;
                }
                "diff"
            }
            "diff" => {
                self.select("changes");
                "diff"
            }
            "file" => {
                self.select("files");
                "file"
            }
            _ => return,
        };
        let old = self
            .file_ticket
            .try_update_value(|ticket| {
                *ticket += 1;
                *ticket
            })
            .unwrap_or_default();
        let workspace = self.ui.workspace.get_untracked();
        let revision = self.revision.get_untracked();
        self.error.set(String::new());
        spawn_local(async move {
            let result = if kind == "diff" {
                call(
                    "workspace:diff",
                    json!({"workspace":workspace,"path":target["path"]}),
                )
                .await
            } else {
                call(
                    "workspace:read-reference",
                    json!({"workspace":workspace,"reference":target["reference"]}),
                )
                .await
            };
            if self.file_ticket.get_value() != old || self.ui.workspace.get_untracked() != workspace
            {
                return;
            }
            match result {
                Ok(data) => {
                    let selection = if kind == "file" {
                        let path = txt(&data["path"]).to_owned();
                        self.files.update(|tabs| {
                            let entry = FileTab {
                                path: path.clone(),
                                target: target.clone(),
                                scroll: restore,
                            };
                            if let Some(tab) = tabs.iter_mut().find(|tab| tab.path == path) {
                                *tab = entry;
                            } else {
                                tabs.push(entry);
                            }
                        });
                        self.folders.update(|folders| {
                            for (i, _) in path.match_indices('/') {
                                folders.insert(path[..i].to_owned());
                            }
                        });
                        let coords = selection(&target["reference"], "line", "endLine");
                        let anchor = &target["anchor"];
                        if anchor.is_object() {
                            locate(txt(&data["text"]), anchor, txt(&data["version"]))
                        } else {
                            coords
                        }
                    } else {
                        None
                    };
                    self.current().set(Some(ViewFile {
                        kind,
                        revision,
                        restore,
                        data,
                        target: target.clone(),
                        selection,
                    }));
                    if record {
                        self.record(target);
                    }
                }
                Err(error) => {
                    self.focused.set(false);
                    self.error.set(error);
                }
            }
        });
    }
    fn record(self, target: Value) {
        if self.browsing.get_value() {
            self.browsing.set_value(false);
            return;
        }
        let cursor = self.cursor.get_untracked();
        if let Some(next) = self.history.try_update_value(|history| {
            if history.get(cursor).is_some_and(|current| {
                current == &target
                    || (target["kind"] == "web"
                        && current["kind"] == "web"
                        && current["url"] == target["url"]
                        && target["anchor"].is_null())
            }) {
                return cursor;
            }
            history.truncate(cursor.saturating_add(1));
            history.push(target);
            if history.len() > 64 {
                history.remove(0);
            }
            history.len() - 1
        }) {
            self.cursor.set(next);
        }
    }
    fn step(self, delta: isize) {
        let Some(index) = self.cursor.get_untracked().checked_add_signed(delta) else {
            return;
        };
        let target = self
            .history
            .with_value(|history| history.get(index).cloned());
        if let Some(target) = target {
            self.cursor.set(index);
            self.browsing.set_value(target["kind"] == "web");
            self.show(target, false);
        }
    }
    fn refresh(self) {
        self.revision.update(|revision| *revision += 1);
        self.activate(self.tab.get_untracked());
    }
    fn review_key(self, path: &str) -> String {
        self.git.with(|git| {
            json!([
                project_key(&self.ui.workspace.get()),
                txt(&git["branch"]),
                path
            ])
            .to_string()
        })
    }
    fn reviewed(self, path: &str) -> bool {
        let version = self.versions.with(|v| maybe(&v[path]).map(str::to_owned));
        version.is_some_and(|version| {
            self.ui
                .board
                .with(|board| board.reviewed.get(&self.review_key(path)) == Some(&version))
        })
    }
    fn mark(self, view: ViewFile) {
        let path = txt(&view.data["path"]).to_owned();
        let version = txt(&view.data["version"]).to_owned();
        let directory = self.ui.workspace.get_untracked();
        let key = self.review_key(&path);
        let ticket = self.file_ticket.get_value();
        if self.reviewed(&path) {
            self.ui.update_board(|board| {
                board.reviewed.remove(&key);
            });
            return;
        }
        self.ui.act(async move {
            let result = call(
                "workspace:versions",
                json!({"workspace":directory,"paths":[path]}),
            )
            .await?;
            if self.ui.workspace.get_untracked() != directory
                || self.file_ticket.get_value() != ticket
            {
                return Ok(());
            }
            if version.is_empty() || result[&path] != version {
                self.error.set(self.ui.lang.t("改动已更新，请刷新"));
                return Ok(());
            }
            self.versions
                .update(|versions| versions[&path] = json!(version));
            self.ui.update_board(|board| {
                board.reviewed.insert(key, version);
            });
            if let Some(next) = self.git.with_untracked(|git| {
                items(&git["changes"]).iter().find_map(|row| {
                    let other = txt(&row["path"]);
                    (other != path && !self.reviewed(other)).then(|| other.to_owned())
                })
            }) {
                self.show(json!({"kind":"changes","path":next}), true);
            } else {
                self.close();
            }
            Ok(())
        });
    }
}

#[component]
pub fn Inspector(ui: Ui, reading: RwSignal<bool>, wide: RwSignal<bool>) -> impl IntoView {
    let panel = Panel::new(ui);
    let hide_changes = RwSignal::new(false);
    let hide_files = RwSignal::new(false);
    let folded = RwSignal::new(HashSet::<String>::new());
    let has_preview = Memo::new(move |_| match panel.tab.get() {
        "files" => panel.open.with(Option::is_some),
        "changes" => panel.diff.with(Option::is_some),
        _ => true,
    });
    Effect::new(move |_| reading.set(has_preview.get()));
    let directory = Memo::new(move |_| ui.workspace.get());
    Effect::watch(
        move || project_key(&directory.get()),
        move |_, previous, _| {
            if previous.is_none() {
                return;
            }
            panel.close();
            panel.open.set(None);
            panel.files.set(Vec::new());
            folded.update(HashSet::clear);
            hide_files.set(false);
            hide_changes.set(false);
            panel.diff.set(None);
            panel.folders.update(HashSet::clear);
            panel.git_ticket.update_value(|ticket| *ticket += 1);
            panel.only_open.set(false);
            panel.browsing.set_value(false);
            panel.git.set(Value::Null);
            panel.error.set(String::new());
            panel.versions.set(Value::Null);
            panel.query.set(String::new());
            panel.search.set(Value::Null);
            panel.history.set_value(Vec::new());
            panel.cursor.set(0);
            panel.web_route.set(Value::Null);
            panel.tab.set("files");
        },
        true,
    );
    Effect::new(move |_| {
        let target = ui.preview.get();
        if target.is_object() {
            if target["kind"] == "file" {
                hide_files.set(false);
                panel.query.set(String::new());
            }
            untrack(|| panel.show(target, true));
        }
    });
    let visible = move || {
        ui.right.get()
            && ui.settings.with(String::is_empty)
            && ui.modal.with(String::is_empty)
            && ui.note.with(Option::is_none)
    };
    let active = move || visible() && !directory.with(String::is_empty);
    let git_revision = Memo::new(move |_| ui.chat()["lastSyncAt"].clone());
    Effect::new(move |_| {
        if !active() {
            return;
        }
        let directory = directory.get();
        git_revision.track();
        panel.revision.track();
        let id = panel
            .git_ticket
            .try_update_value(|ticket| {
                *ticket += 1;
                *ticket
            })
            .unwrap_or_default();
        spawn_local(async move {
            match call("workspace:git", json!({"workspace":directory})).await {
                Ok(status) => {
                    if id != panel.git_ticket.get_value() {
                        return;
                    }
                    let branch = txt(&status["branch"]);
                    let key = project_key(&directory);
                    let tracked = ui.board.with_untracked(|board| {
                        items(&status["changes"])
                            .iter()
                            .filter_map(|row| {
                                let path = txt(&row["path"]);
                                board
                                    .reviewed
                                    .contains_key(&json!([key, branch, path]).to_string())
                                    .then(|| path.to_owned())
                            })
                            .collect::<Vec<_>>()
                    });
                    let versions = if tracked.is_empty() {
                        json!({})
                    } else {
                        call(
                            "workspace:versions",
                            json!({"workspace":directory,"paths":tracked}),
                        )
                        .await
                        .unwrap_or_else(|_| json!({}))
                    };
                    if id == panel.git_ticket.get_value() {
                        panel.versions.set(versions);
                        panel.git.set(status);
                    }
                }
                Err(error) => {
                    if id == panel.git_ticket.get_value() {
                        panel.error.set(error);
                    }
                }
            }
        });
    });
    Effect::watch(
        move || {
            (
                panel.query.get(),
                directory.get(),
                panel.revision.get(),
                active(),
            )
        },
        move |(query, workspace, _, active), _, _| {
            let previous = panel.search_id.get_value();
            panel.search.set(Value::Null);
            if !previous.is_empty() {
                spawn_local(async move {
                    let _ = call("workspace:cancel-search", json!({"ticket":previous})).await;
                });
            }
            let ticket = if *active && !workspace.is_empty() && !query.trim().is_empty() {
                uuid()
            } else {
                String::new()
            };
            panel.search_id.set_value(ticket.clone());
            if ticket.is_empty() {
                return;
            }
            let (query, workspace) = (query.clone(), workspace.clone());
            set_timeout(
                move || {
                    if panel.search_id.get_value() != ticket {
                        return;
                    }
                    spawn_local(async move {
                        let result = call(
                            "workspace:search",
                            json!({"workspace":workspace,"query":query,"ticket":ticket}),
                        )
                        .await;
                        if panel.search_id.get_value() != ticket {
                            return;
                        }
                        match result {
                            Ok(results) => panel.search.set(results),
                            Err(error) => panel.error.set(error),
                        }
                    });
                },
                Duration::from_millis(125),
            );
        },
        true,
    );
    let changes = Memo::new(move |_| panel.git.with(|value| items(&value["changes"]).to_vec()));
    let statuses = Memo::new(move |_| {
        changes.with(|rows| {
            rows.iter()
                .map(|item| (txt(&item["path"]).to_owned(), change_code(item)))
                .collect::<HashMap<_, _>>()
        })
    });
    let reviewed = Memo::new(move |_| {
        changes.with(|rows| {
            rows.iter()
                .filter(|row| panel.reviewed(txt(&row["path"])))
                .count()
        })
    });
    let tab = panel.tab;
    let combined = move || wide.get() && has_preview.get() && tab.get() != "web";
    let search_input = NodeRef::<html::Input>::new();
    let pick_file = move |_| {
        panel.focused.set(false);
        hide_files.set(false);
        if !combined() {
            panel.activate("files");
        }
        request_animation_frame(move || {
            if let Some(input) = search_input.get_untracked() {
                let _ = input.focus();
                input.select();
            }
        });
    };
    let clear_query = move || {
        panel.query.set(String::new());
        if let Some(input) = search_input.get_untracked() {
            let _ = input.focus();
        }
    };
    let close_error = move |_| panel.error.set(String::new());
    view! {
        <aside class="project-sidebar" class:reading=combined aria-label=move ||ui.lang.t("项目侧栏") hidden=move ||!ui.right.get()>
            <div class="inspector-top">
            <header class="project-sidebar-header">
                <button class="project-folder" title=move ||ui.lang.t("选择工作目录") aria-label=move ||ui.lang.t("选择工作目录")
                    disabled=move ||ui.busy() on:click=move |_|choose_workspace(ui)>
                    {icon("folder-open")}<span title=move ||directory.get()>{move ||directory.with(|path|
                        if path.is_empty(){ui.lang.t("项目")}else{file_name(path).to_owned()})}</span>{icon("down")}
                </button>
                <div>
                    <button class="icon-button" title=move ||ui.lang.t("上一个预览") disabled=move ||panel.cursor.get()==0
                        on:click=move |_|panel.step(-1)>{icon("back")}</button>
                    <button class="icon-button" title=move ||ui.lang.t("下一个预览")
                        disabled=move ||panel.history.with_value(|history|panel.cursor.get()+1>=history.len())
                        on:click=move |_|panel.step(1)>{icon("forward")}</button>
                    <button class="icon-button" title=move ||ui.lang.t("在文件管理器中打开") disabled=move ||directory.with(String::is_empty)
                        on:click=move |_|{let path=directory.get_untracked();ui.act(async move{call("path:open",json!({"path":path})).await?;Ok(())});}>{icon("external")}</button>
                    <button class="icon-button" title=move ||ui.lang.t("刷新项目") disabled=move ||directory.with(String::is_empty)
                        on:click=move |_|panel.refresh()>{icon("refresh")}</button>
                </div>
            </header>
            <div class="project-tabs" role="tablist" aria-label=move ||ui.lang.t("项目工具")>
                {[("files","文件","file"),("changes","改动","git"),("web","网页","globe")].into_iter().map(|(id,label,glyph)|view!{
                    <button role="tab" aria-label=move ||ui.lang.t(label) title=move ||ui.lang.t(label)
                        aria-selected=move ||aria(tab.get()==id) on:click=move |_|{
                            panel.focused.set(false);
                            if id=="changes"{hide_changes.set(false);panel.query.set(String::new());}
                            if id=="files"{hide_files.set(false);}
                            panel.activate(id);
                        }>
                        {icon(glyph)}<span class="project-tab-label">{move ||ui.lang.t(label)}</span>
                        {(id=="changes").then(||view!{<Show when=move ||!changes.with(Vec::is_empty)><span class="change-count">{move ||changes.with(Vec::len)}</span></Show>})}
                    </button>
                }).collect_view()}
            </div>
            <Show when=move ||!panel.files.with(Vec::is_empty)>
                <div class="reader-strip">
                    <FileTabs panel/>
                    <button class="icon-button" title=move ||ui.lang.t("打开其他文件") on:click=pick_file>{icon("plus")}</button>
                </div>
            </Show>
            </div>
            <Show when=move ||!panel.error.with(String::is_empty)>
                <div class="project-error" role="alert">{move ||ui.lang.t(&panel.error.get())}
                    <button class="icon-button" aria-label=move ||ui.lang.t("关闭") on:click=close_error>{icon("x")}</button>
                </div>
            </Show>
            <div class="inspector-body" hidden=move ||tab.get()=="web" style:--preview-height=move ||format!("{}%",panel.preview_percent.get())>
            <div class="inspector-nav" hidden=move ||panel.focused.get()>
                <Show when=move ||!directory.with(String::is_empty)>
                    <div class="file-search" hidden=move ||!combined()&&tab.get()!="files">{icon("search")}
                        <input node_ref=search_input class="file-query" aria-label=move ||ui.lang.t("搜索文件") placeholder=move ||ui.lang.t("搜索文件")
                            prop:value=move ||panel.query.get() on:input=move |event|panel.query.set(event_target_value(&event))
                            on:keydown=move |event:web_sys::KeyboardEvent|match event.key().as_str(){
                                "Escape" => {event.stop_propagation();clear_query();},
                                "Enter" if !event.is_composing() => {
                                    if let Some(path)=panel.search.with_untracked(|v|v[0].as_str().map(str::to_owned)){
                                        panel.file(path);
                                    }
                                },
                                _=>{}
                            }/>
                        <Show when=move ||!panel.query.with(String::is_empty)>
                            <button class="icon-button" title=move ||ui.lang.t("清除搜索") on:click=move |_|clear_query()>{icon("x")}</button>
                        </Show>
                        <button class="icon-button" title=move ||ui.lang.t("折叠所有文件夹")
                            hidden=move ||!panel.query.with(String::is_empty) disabled=move ||panel.folders.with(HashSet::is_empty)
                            on:click=move |_|panel.folders.update(HashSet::clear)>{icon("fold-all")}</button>
                    </div>
                </Show>
            <button class="tree-section all-files" hidden=move ||!combined()||!panel.query.with(String::is_empty)
                aria-expanded=move ||aria(!hide_files.get()) on:click=move |_|hide_files.update(|v|*v=!*v)>
                {icon("chevron")}{move ||ui.lang.t("所有文件")}
            </button>
            <div class="project-content file-list" role="tabpanel" aria-label=move ||ui.lang.t("项目文件")
                hidden=move ||if combined(){hide_files.get()&&panel.query.with(String::is_empty)}else{tab.get()!="files"}>
                <Show when=move ||panel.query.with(|query|query.trim().is_empty()) fallback=move ||view!{
                    <div class="file-results">
                        {move ||panel.search.with(|search|{
                            if search.is_null(){return view!{<p class="tree-loading">{icon("spinner")}{ui.lang.t("搜索文件")}</p>}.into_any();}
                            if items(search).is_empty(){return view!{<p class="tree-empty">{ui.lang.t("没有匹配的文件")}</p>}.into_any();}
                            items(search).iter().filter_map(|row|row.as_str()).map(|path|{
                                let title=path.to_owned();let target=title.clone();let name=file_name(path).to_owned();
                                view!{<button title=title.clone() on:click=move |_|panel.file(target.clone())>
                                    {icon("file")}<span>{name}<small>{title.clone()}</small></span>
                                </button>}
                            }).collect_view().into_any()
                        })}
                    </div>
                }>
                    <Touched panel/>
                    <Show when=move ||!directory.with(String::is_empty)&&ui.right.get()>
                        <FileTree panel statuses path=String::new() depth=0/>
                    </Show>
                </Show>
            </div>
            <button class="tree-section" hidden=move ||!combined()||!panel.query.with(String::is_empty)||changes.with(Vec::is_empty)
                aria-expanded=move ||aria(!hide_changes.get()) on:click=move |_|hide_changes.update(|v|*v=!*v)>
                {icon("chevron")}{move ||ui.lang.t("已更改的文件")}<small>{move ||changes.with(Vec::len)}</small>
            </button>
            <div class="project-content change-list" role="tabpanel" aria-label=move ||ui.lang.t("Git 改动")
                hidden=move ||if combined(){hide_changes.get()||!panel.query.with(String::is_empty)||changes.with(Vec::is_empty)}else{tab.get()!="changes"}>
                <Show when=move ||!changes.with(Vec::is_empty) fallback=move ||view!{
                    <div class="project-empty">{icon("git")}<p>{move ||ui.lang.t(if panel.git.get()["repository"]==true{"没有文件改动"}else{"无 Git 仓库"})}</p></div>
                }>
                    <div class="review-progress" hidden=move ||tab.get()!="changes"><span>{move ||{
                        ui.lang.format("已审阅 {0} / {1}",&[&reviewed.get().to_string(),&changes.with(Vec::len).to_string()])
                    }}</span><label><input type="checkbox" prop:checked=move ||panel.only_open.get()
                        on:change=move |e|panel.only_open.set(event_target_checked(&e))/>
                        {move ||ui.lang.t("只看待审阅")}</label></div>
                    <progress class="review-meter" hidden=move ||tab.get()!="changes" max=move ||changes.with(Vec::len) value=move ||reviewed.get()></progress>
                    <Show when=move ||tab.get()=="changes"&&panel.only_open.get()&&reviewed.get()==changes.with(Vec::len)>
                        <div class="project-empty">{icon("check")}<p>{move ||ui.lang.t("已审阅全部改动")}</p></div>
                    </Show>
                    {move ||{
                        let mut groups=BTreeMap::<String,Vec<Value>>::new();
                        let grouped=combined();
                        let pending=tab.get()=="changes"&&panel.only_open.get();
                        for row in changes.get(){
                            let path=txt(&row["path"]);
                            if pending&&panel.reviewed(path){continue;}
                            let dir=if grouped{path.rsplit_once('/').map_or("",|p|p.0)}else{""};
                            groups.entry(dir.to_owned()).or_default().push(row);
                        }
                        groups.into_iter().map(|(dir,rows)|{
                            let nested=!dir.is_empty();
                            let name=StoredValue::new(dir.clone());
                            let collapsed=move ||name.with_value(|key|folded.with(|set|set.contains(key)));
                            view!{
                                {nested.then(||view!{
                                    <button class="change-folder" aria-expanded=move ||aria(!collapsed())
                                        on:click=move |_|folded.update(|set|{let key=name.get_value();if !set.remove(&key){set.insert(key);}})>
                                        {icon("chevron")}<span>{dir}</span>
                                    </button>
                                })}
                                <div class:nested-changes=nested hidden=collapsed>
                                    {rows.into_iter().map(|item|view!{<ChangeRow panel item nested/>}).collect_view()}
                                </div>
                            }
                        }).collect_view()
                    }}
                </Show>
            </div>
            </div>
            { [("files",panel.open),("changes",panel.diff)].into_iter().map(|(id,slot)|view!{
                <Show when=move ||slot.with(Option::is_some)>
                <div class="project-preview" hidden=move ||tab.get()!=id class:preview-focused=move ||panel.focused.get()>
                    <PreviewDivider panel/>
                    {move ||slot.get().map(|file|{
                        let diff=file.kind=="diff";let saved=StoredValue::new(file.clone());
                        let reviewed=move ||saved.with_value(|f|panel.reviewed(txt(&f.data["path"])));
                        view!{
                            <Show when=move ||diff>
                                <button class="review-next" on:click=move |_|panel.mark(saved.get_value())>
                                    {move ||icon(if reviewed(){"back"}else{"check"})}
                                    {move ||ui.lang.t(if reviewed(){"标记为未审阅"}else{"已审阅并看下一个"})}</button>
                            </Show>
                            <Viewer panel file inline=true wide=wide/>
                            <Show when=move ||panel.expanded.get()&&tab.get()==id>
                                <Expanded panel file=saved.get_value()/>
                            </Show>
                        }
                    })}
                </div>
                </Show>
            }).collect_view()}
            </div>
            <WebPreview panel active=Signal::derive(move || visible()&&tab.get()=="web")/>
            <footer class="project-sidebar-footer">{icon("git")}
                <span>{move ||panel.git.with(|git|maybe(&git["branch"]).map(str::to_owned).unwrap_or_else(||{
                    ui.lang.t(if git["repository"]==true{"Git 仓库"}else{"无 Git 仓库"})
                }))}</span>
                <Show when=move ||!changes.with(Vec::is_empty)>
                    <button class="footer-changes" on:click=move |_|{panel.focused.set(false);panel.activate("changes");}>
                        {move ||{
                            let count=changes.with(Vec::len);
                            ui.lang.format(if count==1{"1 个改动"}else{"{0} 个改动"},&[&count.to_string()])
                        }}
                    </button>
                </Show>
            </footer>
        </aside>
    }
}

#[component]
fn FileTabs(panel: Panel) -> impl IntoView {
    let ui = panel.ui;
    let tabs = NodeRef::<html::Div>::new();
    let paths = Memo::new(move |_| {
        panel
            .files
            .with(|tabs| tabs.iter().map(|t| t.path.clone()).collect::<Vec<_>>())
    });
    let active = Memo::new(move |_| {
        panel
            .open
            .with(|file| file.as_ref().map(|f| txt(&f.data["path"]).to_owned()))
    });
    Effect::new(move |_| {
        active.track();
        paths.track();
        panel.tab.track();
        request_animation_frame(move || {
            let Some(strip) = tabs.get_untracked() else {
                return;
            };
            if let Ok(Some(button)) = strip.query_selector("[aria-selected=true]") {
                let bounds = button.get_bounding_client_rect();
                let viewport = strip.get_bounding_client_rect();
                let delta = (bounds.left() - viewport.left()).min(0.)
                    + (bounds.right() + 26. - viewport.right()).max(0.);
                strip.set_scroll_left(strip.scroll_left() + delta.round() as i32);
            }
        });
    });
    view! {
        <div class="reader-tabs" role="tablist" aria-label=move ||ui.lang.t("已打开的文件") node_ref=tabs
            on:wheel=move |e:web_sys::WheelEvent|{
                if let Some(strip)=tabs.get_untracked(){
                    if !e.ctrl_key()&&e.delta_y().abs()>e.delta_x().abs()&&strip.scroll_width()>strip.client_width(){
                        e.prevent_default();
                        strip.set_scroll_left(strip.scroll_left()+e.delta_y() as i32);
                    }
                }
            }>
            {move ||paths.get().into_iter().map(|path|{
                let name=file_name(&path).to_owned();
                let selected=path.clone();
                let close=path.clone();
                let title=path.clone();
                let label=name.clone();
                view!{<div class="reader-tab">
                    <button role="tab" title=title aria-selected=move ||aria(panel.tab.get()=="files"&&active.with(|v|v.as_ref()==Some(&selected)))
                        on:click=move |_|panel.switch_file(&path)>{icon("file")}<span>{name}</span></button>
                    <button class="tab-dismiss" title=move ||ui.lang.format("关闭 {0}",&[&label])
                        on:click=move |_|panel.dismiss(&close)>{icon("x")}</button>
                </div>}
            }).collect_view()}
        </div>
    }
}

const SPLIT_KEY: &str = "entrotect.inspectorPreviewPercent";
const DEFAULT_SPLIT: i32 = 58;

#[component]
fn PreviewDivider(panel: Panel) -> impl IntoView {
    let handle = NodeRef::<html::Div>::new();
    let drag = StoredValue::new(None::<(i32, i32, i32)>);
    let save = move |percent: i32| {
        let percent = percent.clamp(25, 75);
        panel.preview_percent.set(percent);
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = storage.set_item(SPLIT_KEY, &percent.to_string());
        }
    };
    let reset = move || {
        drag.set_value(None);
        if let Some(el) = handle.get_untracked() {
            let _ = el.remove_attribute("data-dragging");
            let _ = web_sys::HtmlElement::style(&el).remove_property("transform");
        }
    };
    let distance = move |y: i32, origin: i32, height: i32| {
        let percent = panel.preview_percent.get_untracked();
        (y - origin).clamp((percent - 75) * height / 100, (percent - 25) * height / 100)
    };
    view! {
        <div class="preview-divider" node_ref=handle role="separator" tabindex="0" aria-orientation="horizontal"
            hidden=move ||panel.focused.get()
            aria-valuemin="25" aria-valuemax="75" aria-valuenow=move ||100-panel.preview_percent.get()
            aria-label=move ||panel.ui.lang.t("调整预览高度")
            title=move ||panel.ui.lang.format("{0} · 双击恢复默认",&[&panel.ui.lang.t("调整预览高度")])
            on:dblclick=move |_|save(DEFAULT_SPLIT)
            on:keydown=move |e:web_sys::KeyboardEvent|{
                let current=panel.preview_percent.get_untracked();
                let next=match e.key().as_str(){
                    "ArrowUp"=>current+5,"ArrowDown"=>current-5,"Home"=>75,"End"=>25,
                    "Escape"=>{reset();return;},_=>return
                };
                e.prevent_default();
                save(next);
            }
            on:pointerdown=move |e:web_sys::PointerEvent|{
                if e.button()!=0 || !e.is_primary(){return;}
                let Some(el)=handle.get_untracked() else{return};
                let Some(body)=el.closest(".inspector-body").ok().flatten() else{return};
                if body.client_height()==0 || el.set_pointer_capture(e.pointer_id()).is_err(){return;}
                e.prevent_default();
                let _=el.focus();
                let _=el.set_attribute("data-dragging","true");
                drag.set_value(Some((e.pointer_id(),e.client_y(),body.client_height())));
            }
            on:pointermove=move |e:web_sys::PointerEvent|{
                if let Some((id,origin,height))=drag.get_value(){
                    if id!=e.pointer_id(){return;}
                    if let Some(el)=handle.get_untracked(){
                        let offset=distance(e.client_y(),origin,height);
                        let _=web_sys::HtmlElement::style(&el).set_property("transform",&format!("translateY({offset}px)"));
                    }
                }
            }
            on:pointerup=move |e:web_sys::PointerEvent|{
                if let Some((id,origin,height))=drag.get_value(){
                    if id!=e.pointer_id(){return;}
                    let delta=distance(e.client_y(),origin,height);
                    reset();
                    save(panel.preview_percent.get_untracked()-(delta as f64*100.0/height as f64).round() as i32);
                }
            }
            on:lostpointercapture=move |_|reset() on:pointercancel=move |_|reset()></div>
    }
}

fn change_code(item: &Value) -> String {
    if item["index"] == "?" {
        return "?".into();
    }
    format!(
        "{}{}",
        txt(&item["index"]).trim(),
        txt(&item["worktree"]).trim()
    )
}

#[component]
fn ChangeRow(panel: Panel, item: Value, nested: bool) -> impl IntoView {
    let path = txt(&item["path"]).to_owned();
    let name = file_name(&path).to_owned();
    let folder = path
        .rsplit_once('/')
        .filter(|_| !nested)
        .map(|p| p.0.to_owned());
    let target = path.clone();
    let tooltip = path.clone();
    let review = path.clone();
    let code = change_code(&item);
    view! {
        <button class="change-row" title=move ||(panel.tab.get()=="changes").then(||tooltip.clone())
            aria-current=move ||aria(panel.tab.get()=="changes"&&panel.diff.with(|file|file.as_ref().is_some_and(|f|f.data["path"]==path)))
            on:click=move |_|panel.show(json!({"kind":"changes","path":target}),true)>
            {move ||icon(if panel.reviewed(&review){"check"}else{"file"})}
            <span><strong>{name}</strong>{folder.map(|p|view!{<small>{p}</small>})}</span>
            {item["added"].as_u64().map(|n|view!{<span class="line-add">{format!("+{n}")}</span>})}
            {item["removed"].as_u64().map(|n|view!{<span class="line-remove">{format!("−{n}")}</span>})}
            <ChangeBadge code/>
        </button>
    }
}

#[component]
fn ChangeBadge(code: String) -> impl IntoView {
    let status = if code == "?" {
        'A'
    } else {
        code.chars().last().unwrap_or('M')
    };
    view! {<span class=format!("change-badge status-{status}")>{code}</span>}
}

#[component]
fn FileTree(
    panel: Panel,
    statuses: Memo<HashMap<String, String>>,
    path: String,
    depth: usize,
) -> impl IntoView {
    let listing = RwSignal::new(Value::Null);
    let error = RwSignal::new(String::new());
    let path = StoredValue::new(path);
    let generation = StoredValue::new(0u64);
    let ui = panel.ui;
    Effect::new(move |_| {
        panel.revision.track();
        let workspace = ui.workspace.get();
        let path = path.get_value();
        let id = generation
            .try_update_value(|id| {
                *id += 1;
                *id
            })
            .unwrap_or_default();
        spawn_local(async move {
            let result = call(
                "workspace:files",
                json!({"workspace":workspace,"path":path}),
            )
            .await;
            if generation.try_get_value() != Some(id) {
                return;
            }
            match result {
                Ok(value) => {
                    listing.set(value);
                    error.set(String::new());
                }
                Err(problem) => error.set(problem),
            }
        });
    });
    view! {
        <Show when=move ||!error.with(String::is_empty)><div class="tree-error">{move ||ui.lang.t(&error.get())}</div></Show>
        <Show when=move ||listing.with(Value::is_null)&&error.with(String::is_empty)>
            <div class="tree-loading">{icon("spinner")}{move ||ui.lang.t("读取目录…")}</div>
        </Show>
        <div class="file-tree" style:--indent=format!("{}px",11+depth.saturating_sub(1)*13)>
            {move ||listing.with(|listing|items(&listing["entries"]).iter().map(|entry|{
                let row=txt(&entry["path"]).to_owned();let name=txt(&entry["name"]).to_owned();
                let folder=entry["kind"]=="directory";
                let path=StoredValue::new(row.clone());
                let open=move ||panel.folders.with(|values|path.with_value(|path|values.contains(path)));
                view!{
                    <div>
                        <button class="file-row" title=row.clone() aria-label=name.clone()
                            aria-expanded=move ||folder.then(||aria(open()))
                            aria-current=move ||(!folder&&panel.open.with(|preview|preview.as_ref().is_some_and(|file|file.kind=="file"&&file.data["path"]==row))).then_some("true")
                            style:padding-left=format!("{}px",5+depth*13)
                            on:click=move |_|{
                                if folder {panel.folders.update(|values|{let path=path.get_value();if !values.remove(&path){values.insert(path);}});}
                                else{panel.file(path.get_value());}
                            }>
                            {if folder{icon("chevron").into_any()}else{view!{<span class="tree-spacer"></span>}.into_any()}}
                            {move ||icon(if !folder{"file"}else if open(){"folder-open"}else{"folder"})}<span>{name.clone()}</span>
                            {move ||statuses.with(|map|path.with_value(|key|map.get(key).cloned())).map(|code|view!{<ChangeBadge code/>})}
                        </button>
                        {if folder&&depth<45{view!{<Show when=open><FileTree panel statuses path=path.get_value() depth=depth+1/></Show>}.into_any()}else{().into_any()}}
                    </div>
                }
            }).collect_view())}
            <Show when=move ||listing.with(|listing|!listing.is_null()&&items(&listing["entries"]).is_empty())>
                <p class="tree-empty">{move ||ui.lang.t("空目录")}</p>
            </Show>
            <Show when=move ||listing.with(|listing|listing["truncated"]==true)>
                <p class="tree-empty">{move ||ui.lang.t("目录项目较多，列表已截断。")}</p>
            </Show>
        </div>
    }
}

#[component]
fn Touched(panel: Panel) -> impl IntoView {
    let ui = panel.ui;
    let files = Memo::new(move |_| {
        ui.display.with(|rows| {
            let mut current = BTreeMap::new();
            for item in rows.iter().rev().take_while(|item| item["kind"] != "user") {
                for file in items(&item["files"]) {
                    if let Some(path) = maybe(&file["path"]) {
                        let action = if file["action"] == "read" {
                            "读取"
                        } else {
                            "写入"
                        };
                        current.entry(path.to_owned()).or_insert(action);
                    }
                }
            }
            current
        })
    });
    view! {
        <Show when=move ||!files.with(BTreeMap::is_empty)>
            <details class="turn-files"><summary>{move ||format!("{} · {}",ui.lang.t("本轮涉及的文件"),files.with(BTreeMap::len))}</summary>
                {move ||files.get().into_iter().map(|(path,kind)|{
                    let target=path.clone();
                    view!{<button on:click=move |_|panel.file(target.clone())>{path}<small>{move ||ui.lang.t(kind)}</small></button>}
                }).collect_view()}
            </details>
        </Show>
    }
}

fn selection(value: &Value, start: &str, end: &str) -> Option<(usize, usize)> {
    let a = usize::try_from(value[start].as_u64()?).ok()?.max(1);
    let b = value[end]
        .as_u64()
        .and_then(|end| usize::try_from(end).ok())
        .unwrap_or(a)
        .max(a);
    Some((a, b))
}

pub fn locate(content: &str, anchor: &Value, version: &str) -> Option<(usize, usize)> {
    let quote = txt(&anchor["quote"]).replace("\r\n", "\n");
    let quote = quote.trim_end_matches('\n');
    let (start, end) = selection(anchor, "line", "end")?;
    let lines: Vec<_> = content.lines().collect();
    if maybe(&anchor["version"]) == Some(version) && start <= lines.len() {
        return Some((start, end.min(lines.len())));
    }
    if quote.is_empty() {
        return None;
    }
    let wanted = quote.lines().collect::<Vec<_>>();
    let mut matches = lines
        .windows(wanted.len())
        .enumerate()
        .filter(|(_, lines)| *lines == wanted);
    let (index, _) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some((index + 1, index + wanted.len()))
}

fn resolve_diff(data: &Value, note: &Annotation) -> Option<(usize, usize)> {
    let stage = maybe(note.extra.get("stage").unwrap_or(&Value::Null)).unwrap_or("unstaged");
    let rows = diff_lines(txt(&data[stage]));
    let old = note.extra.get("side").is_some_and(|value| value == "old");
    let line = |row: &DiffLine| if old { row.old } else { row.next };
    if note.extra.get("version").filter(|v| v.is_string()) == Some(&data["version"]) {
        if let Some(start) = note.line {
            if rows.iter().any(|row| line(row) == Some(start)) {
                return Some((start, note.end.unwrap_or(start)));
            }
        }
    }
    let quote: Vec<_> = note.quote.lines().collect();
    if quote.is_empty() {
        return None;
    }
    let mut matching = rows.windows(quote.len()).filter(|rows| {
        rows.iter()
            .map(|row| row.text.as_str())
            .eq(quote.iter().copied())
    });
    let match_rows = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    let first = match_rows.iter().find_map(line)?;
    let last = match_rows.iter().rev().find_map(line).unwrap_or(first);
    Some((first, last))
}

pub async fn resolve_notes(workspace: &str, notes: &[Annotation]) -> Vec<Annotation> {
    let mut files = HashMap::new();
    let mut output = Vec::with_capacity(notes.len());
    for note in notes {
        let mut note = note.clone();
        if matches!(note.kind.as_str(), "file" | "diff") {
            let key = (note.kind.clone(), note.path.clone());
            if let std::collections::hash_map::Entry::Vacant(entry) = files.entry(key.clone()) {
                let method = if note.kind == "file" {
                    "workspace:read"
                } else {
                    "workspace:diff"
                };
                let data = call(method, json!({"workspace":workspace,"path":note.path}))
                    .await
                    .unwrap_or_default();
                entry.insert(data);
            }
            let data = &files[&key];
            let position = if note.kind == "file" {
                locate(txt(&data["text"]), &json!(note), txt(&data["version"]))
            } else {
                resolve_diff(data, &note)
            };
            if let Some((line, end)) = position {
                note.line = Some(line);
                note.end = Some(end);
                note.extra.remove("stale");
            } else {
                note.extra.insert("stale".into(), json!(true));
            }
        }
        output.push(note);
    }
    output
}

#[component]
fn Expanded(panel: Panel, file: ViewFile) -> impl IntoView {
    let dialog = NodeRef::<html::Dialog>::new();
    let ui = panel.ui;
    let name = if file.kind == "diff" {
        "更改预览"
    } else {
        "文件预览"
    };
    Effect::new(move |_| {
        if let Some(dialog) = dialog.get() {
            let _ = dialog.show_modal();
        }
    });
    view! {
        <dialog node_ref=dialog class="file-preview-dialog" aria-label=move ||ui.lang.t(name)
            on:cancel=move |e:web_sys::Event|{e.prevent_default();panel.expanded.set(false);}>
            <Viewer panel file inline=false/>
        </dialog>
    }
}

fn line_label(ui: Ui, start: usize, end: usize) -> String {
    let suffix = if end > start {
        format!("–{end}")
    } else {
        String::new()
    };
    ui.lang
        .format("第 {0}{1} 行", &[&start.to_string(), &suffix])
}

fn note_for_file(file: &ViewFile, range: (usize, usize)) -> Annotation {
    let (line, end) = range;
    let quote = txt(&file.data["text"])
        .lines()
        .skip(line - 1)
        .take(end - line + 1)
        .collect::<Vec<_>>()
        .join("\n");
    Annotation {
        id: uuid(),
        kind: "file".into(),
        path: txt(&file.data["path"]).into(),
        quote: quote.chars().take(8192).collect(),
        line: Some(line),
        end: Some(end),
        extra: BTreeMap::from([("version".into(), file.data["version"].clone())]),
        ..Default::default()
    }
}

#[component]
fn Viewer(
    panel: Panel,
    file: ViewFile,
    inline: bool,
    #[prop(optional)] wide: Option<RwSignal<bool>>,
) -> impl IntoView {
    let ui = panel.ui;
    let diff = file.kind == "diff";
    let version = file.data["version"].clone();
    let file = StoredValue::new(file);
    let title = if diff { "更改预览" } else { "文件预览" };
    let path = file.with_value(|f| txt(&f.data["path"]).to_owned());
    let label = file_name(&path).to_owned();
    let counterpart = move || {
        panel.git.with(|git| {
            file.with_value(|file| {
                items(&git["changes"]).iter().any(|item| {
                    item["path"] == file.data["path"]
                        && (!diff || (item["worktree"] != "D" && item["index"] != "D"))
                })
            })
        })
    };
    let parent = file.with_value(|f| f.data["parent"].clone());
    let content = NodeRef::<html::Div>::new();
    let excerpt = RwSignal::new(None::<(usize, usize)>);
    let original = file.with_value(|f| f.selection);
    let restore = file.with_value(|f| f.restore);
    let binary = file.with_value(|f| f.data["binary"] == true);
    let visible = file.with_value(|f| f.data["size"].as_u64().unwrap_or_default());
    let size = if diff {
        ui.lang.t("Git 差异")
    } else if visible < 1024 {
        format!("{visible} B")
    } else {
        format!("{:.1} KB", visible as f64 / 1024.)
    };
    let close = move || {
        if inline {
            panel.close();
        } else {
            panel.expanded.set(false);
        }
    };
    Effect::new(move |_| {
        if let Some(content) = content.get() {
            request_animation_frame(move || {
                if let Some((left, top)) = restore {
                    content.set_scroll_left(left);
                    content.set_scroll_top(top);
                    return;
                }
                if let Ok(Some(selected)) =
                    content.query_selector(".source-selection, [data-focused=true]")
                {
                    let y = selected.get_bounding_client_rect().top()
                        - content.get_bounding_client_rect().top();
                    content.set_scroll_top(
                        content.scroll_top() + y as i32 - content.client_height() / 4,
                    );
                }
            });
        }
    });
    let remember = move || {
        if diff {
            return;
        }
        let chosen = (|| {
            let root = content.get_untracked()?;
            let code = root.query_selector(".source-code").ok().flatten()?;
            let selected = window().get_selection().ok().flatten()?;
            let range = selected.get_range_at(0).ok()?;
            if range.collapsed() || !code.contains(Some(&range.common_ancestor_container().ok()?)) {
                return None;
            }
            let before = range.clone_range();
            before.select_node_contents(&code).ok()?;
            before
                .set_end(&range.start_container().ok()?, range.start_offset().ok()?)
                .ok()?;
            let start = before.to_string().as_string()?.split('\n').count();
            let end = start
                + range
                    .to_string()
                    .as_string()?
                    .trim_end_matches('\n')
                    .split('\n')
                    .count()
                - 1;
            Some((start, end))
        })();
        excerpt.set(chosen);
    };
    let note_buttons = move || {
        let current = file.get_value();
        ui.draft().notes.into_iter().filter(|note|note.path==current.data["path"]&&note.kind==current.kind).map(|note|{
            let comment=note.comment.clone();
            let coords=if diff{note.line.map(|line|(line,note.end.unwrap_or(line)))}
                else{locate(txt(&current.data["text"]),&json!(note),txt(&version))};
            let label=coords.map(|(start,end)|line_label(ui,start,end)).unwrap_or_else(||ui.lang.t("原位置已变化"));
            view!{<button class="inline-note" title=comment.clone() on:click=move |_|{panel.expanded.set(false);ui.note.set(Some(note.clone()));}>
                {format!("✎ {comment} · {label}")}
            </button>}
        }).collect_view()
    };
    view! {
        <section class=if inline{"file-viewer file-viewer-inline"}else{"file-viewer"} role=inline.then_some("region")
            aria-label=move ||ui.lang.t(title)>
            <header>
                <div>{icon(if diff{"git"}else{"file"})}<strong>{label}</strong></div>
                {inline.then(||view!{<button class="icon-button" title=move ||ui.lang.t(if panel.focused.get(){"显示列表"}else{"隐藏列表"})
                    aria-pressed=move ||aria(panel.focused.get()) on:click=move |_|panel.focused.update(|v|*v=!*v)>
                    {move ||icon(match (wide.is_some_and(|v|v.get()),panel.focused.get()){
                        (true,true)=>"right-open",(true,false)=>"right-close",
                        (false,true)=>"show-list",(false,false)=>"hide-list",
                    })}</button>})}
                {inline.then(||view!{<button class="icon-button" data-expand-preview="" title=move ||ui.lang.t("展开文件预览")
                    on:click=move |_|panel.expanded.set(true)>{icon("expand")}</button>})}
                <button class="icon-button" title=move ||ui.lang.t(if inline&&!diff{"返回文件列表"}else{"关闭文件预览"})
                    on:click=move |_|close()>{icon("x")}</button>
            </header>
            <div class="file-viewer-path">
                <span class="preview-crumb" title=path.clone()>
                    <b>{move ||ui.workspace.with(|path|file_name(path).to_owned())}</b>
                    {path.split('/').map(|part|view!{<i>"/"</i><span>{part.to_owned()}</span>}).collect_view()}
                </span>
                {original.map(|(start,end)|view!{<small>{move ||line_label(ui,start,end)}</small>})}
                <Show when=move ||inline&&counterpart()>
                    <button class="preview-switch" title=move ||ui.lang.t(if diff{"查看源文件"}else{"查看文件改动"})
                        on:click=move |_|{
                            let path=file.with_value(|file|file.data["path"].clone());
                            if diff {panel.file(txt(&path).to_owned());}
                            else {panel.show(json!({"kind":"changes","path":path}),true);}
                        }>{icon(if diff{"file"}else{"git"})}<span>{move ||ui.lang.t(if diff{"查看源文件"}else{"显示更改"})}</span></button>
                </Show>
                {(!diff&&!binary).then(||view!{
                    <button class="editor-open" title=move ||ui.lang.t("在编辑器中打开") on:click=move |_|{
                        let workspace=ui.workspace.get_untracked();
                        let path=file.with_value(|f|f.data["path"].clone());
                        ui.act(async move{call("workspace:editor",json!({"workspace":workspace,"path":path})).await?;Ok(())});
                    }>{icon("external")}<span>{move ||ui.lang.t("打开")}</span></button>
                })}
                <button title=move ||ui.lang.t("打开文件所在目录") aria-label=move ||ui.lang.t("打开文件所在目录")
                    on:click=move |_|{let path=parent.clone();ui.act(async move{call("path:open",json!({"path":path})).await?;Ok(())});}>{icon("folder-open")}</button>
            </div>
            {file.with_value(|f|f.data["truncated"]==true).then(||view!{<div class="file-truncated">{move ||ui.lang.t("内容较大，预览已截断。")}</div>})}
            <div class="file-viewer-content" node_ref=content on:pointerup=move |_|remember() on:keyup=move |_|remember()
                on:scroll=move |_|{
                    if inline&&!diff {
                        if let Some(el)=content.get_untracked(){
                            panel.files.write_untracked().iter_mut().find(|t|file.with_value(|f|f.data["path"]==t.path))
                                .map(|t|t.scroll=Some((el.scroll_left(),el.scroll_top())));
                        }
                    }
                }>
                <FileContent panel file=file.get_value()/>
            </div>
            <div class="preview-notes">{note_buttons}</div>
            <footer>
                <span>{size}" "{move ||ui.lang.t("· 只读")}</span>
                {(!diff&&!binary).then(||view!{<button class="discuss-file" on:click=move |_|{
                    let range=excerpt.get_untracked().or(original).unwrap_or((1,1));
                    let note=file.with_value(|file|note_for_file(file,range));
                    panel.expanded.set(false);ui.note.set(Some(note));
                }>{move ||ui.lang.t("批注")}</button>})}
                <button class="discuss-file" disabled=move ||ui.busy() on:click=move |_|{
                    let mut path=file.with_value(|file|txt(&file.data["path"]).to_owned());
                    if let Some((start,end))=excerpt.get_untracked().or(original){
                        path.push_str(&format!("#L{start}"));if end>start{path.push_str(&format!("-L{end}"));}
                    }
                    append(ui,&ui.lang.format(if diff{"请审阅「{0}」的 Git 改动。"}else{"关于「{0}」，"},&[&path]));
                    panel.expanded.set(false);
                }>{icon("edit")}{move ||{
                    if let Some((start,end))=excerpt.get(){
                        ui.lang.format("引用第 {0}{1} 行",&[&start.to_string(),&if start<end{format!("–{end}")}else{String::new()}])
                    }else{ui.lang.t("带入对话")}
                }}</button>
            </footer>
        </section>
    }
}

#[component]
fn FileContent(panel: Panel, file: ViewFile) -> impl IntoView {
    let ui = panel.ui;
    if file.kind == "diff" {
        let staged = maybe(&file.data["staged"]).is_some();
        let unstaged = maybe(&file.data["unstaged"]).is_some();
        return view!{
            {staged.then(||view!{<DiffBlock panel file=file.clone() stage="staged" label="已暂存的改动"/>})}
            {unstaged.then(||view!{<DiffBlock panel file=file.clone() stage="unstaged" label=if staged{"未暂存的改动"}else{"工作区改动"}/>})}
            {(!staged&&!unstaged).then(||view!{<div class="file-unsupported">{move ||ui.lang.t("没有可显示的文本差异")}</div>})}
        }.into_any();
    }
    if let (Some(mime), Some(data)) = (
        maybe(&file.data["image"]["mime"]),
        maybe(&file.data["image"]["base64"]),
    ) {
        let alt = file_name(txt(&file.data["path"])).to_owned();
        return view!{<div class="image-preview"><img src=format!("data:{mime};base64,{data}") alt=alt decoding="async" draggable="false"/></div>}.into_any();
    }
    if file.data["binary"] == true {
        return view!{<div class="file-unsupported">{icon("file")}<p>{move ||ui.lang.t("此文件无法显示为文本或图片")}</p></div>}.into_any();
    }
    let content = txt(&file.data["text"]);
    let lines: Vec<_> = content.split('\n').collect();
    let length = lines.len();
    if length <= 5000 && content.len() <= 192 * 1024 {
        let html = source::render(&lines, txt(&file.data["path"]), file.selection);
        return view!{
            <div class="source-lines code-reader">
                <pre class="source-code" inner_html=html on:click=move |event:web_sys::MouseEvent|{
                    let Some(element)=event.target().and_then(|v|v.dyn_into::<web_sys::Element>().ok()) else{return};
                    let Some(row)=element.closest(".source-row").ok().flatten() else{return};
                    if event.client_x() as f64-row.get_bounding_client_rect().left()>42. {return;}
                    let Some(line)=row.get_attribute("data-line").and_then(|s|s.parse::<usize>().ok()) else{return};
                    panel.expanded.set(false);
                    ui.note.set(Some(note_for_file(&file,(line,line))));
                }></pre>
            </div>
        }.into_any();
    }
    let gutter = (1..=length)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let body = if let Some((a, b)) = file.selection.filter(|(a, _)| *a <= length) {
        let b = b.min(length);
        let prefix = if a > 1 {
            format!("{}\n", lines[..a - 1].join("\n"))
        } else {
            String::new()
        };
        let mark = lines[a - 1..b].join("\n").replace('\r', "");
        let after = if b < length {
            format!("\n{}", lines[b..].join("\n"))
        } else {
            String::new()
        };
        view! {<> {prefix}<mark class="source-selection">{mark}</mark>{after}</>}.into_any()
    } else {
        content.to_owned().into_any()
    };
    let gutter_element = NodeRef::<html::Pre>::new();
    view!{
        <div class="source-lines">
            <pre class="source-gutter" node_ref=gutter_element title=move ||ui.lang.t("点击行号批注")
                on:click=move |event: web_sys::MouseEvent|{
                    if let Some(gutter)=gutter_element.get_untracked(){
                        let y=event.client_y()as f64-gutter.get_bounding_client_rect().top();
                        let line=(y/21.0).floor().max(0.0)as usize+1;
                        panel.expanded.set(false);ui.note.set(Some(note_for_file(&file,(line.min(length),line.min(length)))));
                    }
                }>{gutter}</pre>
            <pre class="source-code">{body}</pre>
        </div>
    }.into_any()
}

#[derive(Clone)]
struct DiffLine {
    text: String,
    style: &'static str,
    old: Option<usize>,
    next: Option<usize>,
    hunk: usize,
}

fn diff_lines(text: &str) -> Vec<DiffLine> {
    let mut line_old = 0usize;
    let mut line_new = 0usize;
    let mut hunk = 0usize;
    text.lines()
        .map(|text| {
            let mut row = DiffLine {
                text: text.into(),
                style: "diff-meta",
                old: None,
                next: None,
                hunk,
            };
            if let Some(rest) = text.strip_prefix("@@ -") {
                let mut parts = rest.split_whitespace();
                line_old = parts
                    .next()
                    .and_then(|part| part.split(',').next())
                    .and_then(|value| value.parse().ok())
                    .unwrap_or_default();
                line_new = parts
                    .next()
                    .and_then(|value| value.strip_prefix('+'))
                    .and_then(|part| part.split(',').next())
                    .and_then(|value| value.parse().ok())
                    .unwrap_or_default();
                hunk += 1;
                row.hunk = hunk;
                row.style = "diff-hunk";
            } else if hunk > 0 {
                if text.starts_with('+') {
                    row.style = "diff-add";
                    row.next = Some(line_new);
                    line_new += 1;
                } else if text.starts_with('-') {
                    row.style = "diff-remove";
                    row.old = Some(line_old);
                    line_old += 1;
                } else if text.starts_with(' ') {
                    row.style = "diff-context";
                    row.old = Some(line_old);
                    row.next = Some(line_new);
                    line_old += 1;
                    line_new += 1;
                }
            }
            row
        })
        .collect()
}

#[component]
fn DiffBlock(
    panel: Panel,
    file: ViewFile,
    stage: &'static str,
    label: &'static str,
) -> impl IntoView {
    let ui = panel.ui;
    let rows = StoredValue::new(diff_lines(txt(&file.data[stage])));
    let (header, added, removed) = rows.with_value(|lines| {
        // Keep binary and rename-only diffs visible even when they have no hunks.
        let header = lines
            .iter()
            .position(|line| line.style == "diff-hunk")
            .unwrap_or(0);
        let count = |style: &str| lines.iter().filter(|line| line.style == style).count();
        (header, count("diff-add"), count("diff-remove"))
    });
    let metadata = RwSignal::new(false);
    let file = StoredValue::new(file);
    let range = RwSignal::new(None::<(usize, usize)>);
    let focus = file.with_value(|file| {
        let note = &file.target["anchor"];
        if note["stage"] != stage {
            return None;
        }
        let quote = txt(&note["quote"]);
        let combined = rows.with_value(|rows| {
            rows.iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        });
        let value = json!({"line":1,"quote":quote});
        locate(&combined, &value, "").map(|(a, b)| (a - 1, b - 1))
    });
    view! {
        <section class="diff-block">
            <div class="diff-title">
                <h3>{move ||ui.lang.t(label)}</h3>
                {(added>0).then(||view!{<span class="diff-plus">{format!("+{added}")}</span>})}
                {(removed>0).then(||view!{<span class="diff-minus">{format!("−{removed}")}</span>})}
                {(header>0).then(||view!{
                    <button class="icon-button" aria-expanded=move ||aria(metadata.get())
                        title=move ||ui.lang.t("Git 差异文件头")
                        on:click=move |_|metadata.update(|open|*open=!*open)>{icon("down")}</button>
                })}
            </div>
            <div>{rows.get_value().into_iter().enumerate().map(|(i,row)|{
                let is_line=row.old.is_some()||row.next.is_some();
                let number=row.next.or(row.old).map(|line|line.to_string()).unwrap_or_else(||"·".into());
                view!{<div class=format!("diff-line {}",row.style)
                    hidden=move ||i<header&&!metadata.get()
                    data-focused=focus.is_some_and(|(a,b)|i>=a&&i<=b).to_string()
                    data-selected=move ||range.get().is_some_and(|(a,b)|i>=a.min(b)&&i<=a.max(b)).to_string()>
                    <button disabled=!is_line title=move ||ui.lang.t("选择差异行，Shift 扩选") on:click=move |event:web_sys::MouseEvent|{
                        let start=range.get_untracked().map(|(start,_)|start);
                        let first=start.filter(|start|event.shift_key()&&rows.with_value(|rows|rows[*start].hunk==row.hunk)).unwrap_or(i);
                        range.set(Some((first,i)));
                    }>{number}</button><code>{row.text}</code>
                </div>}
            }).collect_view()}</div>
            <Show when=move ||range.with(Option::is_some)>
                <button class="diff-question" on:click=move |_|{
                    let Some((a,b))=range.get_untracked()else{return};
                    let selected=rows.with_value(|rows|rows[a.min(b)..=a.max(b)].to_vec());
                    let old=selected[0].next.is_none();
                    let mut line=selected.iter().filter_map(|row|if old{row.old}else{row.next});
                    let first=line.next();let end=line.last().or(first);
                    let quote=selected.iter().map(|row|row.text.as_str()).collect::<Vec<_>>().join("\n");
                    let note=file.with_value(|file|Annotation{
                        id:uuid(),kind:"diff".into(),path:txt(&file.data["path"]).into(),quote:quote.chars().take(8192).collect(),line:first,end,
                        extra:BTreeMap::from([("oldPath".into(),file.data["oldPath"].clone()),("version".into(),file.data["version"].clone()),
                            ("stage".into(),json!(stage)),("side".into(),json!(if old{"old"}else{"new"}))]),..Default::default()
                    });
                    panel.expanded.set(false);ui.note.set(Some(note));
                }>{move ||ui.lang.t("问这段改动")}</button>
            </Show>
        </section>
    }
}

#[derive(Clone, Copy)]
struct Browser {
    ui: Ui,
    id: StoredValue<String>,
    created: RwSignal<bool>,
    error: RwSignal<String>,
    slot: NodeRef<html::Div>,
    status: Memo<Value>,
    address: RwSignal<String>,
    editing: StoredValue<bool>,
    active: Signal<bool>,
    bounds: StoredValue<Option<[i32; 4]>>,
    picking: RwSignal<bool>,
    pick_order: StoredValue<u64>,
}
impl Browser {
    async fn send(self, action: &str, mut args: Value) -> Result<Value, String> {
        args["id"] = json!(self.id.get_value());
        args["action"] = json!(action);
        call("browser:preview", args).await
    }
    fn run(self, action: &'static str) {
        self.editing.set_value(false);
        self.error.set(String::new());
        spawn_local(async move {
            if let Err(error) = self.send(action, json!({})).await {
                let _ = self.error.try_set(error);
            }
        });
    }
    fn navigate(self, input: String) {
        let Some(url) = normalize_url(&input, true) else {
            self.error.set("请输入有效的 HTTP 或 HTTPS 网址".into());
            return;
        };
        self.error.set(String::new());
        self.editing.set_value(false);
        self.address.set(url.clone());
        spawn_local(async move {
            match self.send("navigate", json!({"url":url})).await {
                Ok(_) => {
                    let _ = self.created.try_set(true);
                    self.place();
                }
                Err(error) => {
                    let _ = self.error.try_set(error);
                }
            }
        });
    }
    fn place(self) {
        if !self.created.get_untracked() {
            return;
        }
        let layout = self
            .slot
            .get_untracked()
            .and_then(|el| el.closest(".workspace-layout").ok().flatten());
        let dragging = layout.as_ref().is_some_and(|layout| {
            layout.get_attribute("data-resizing").as_deref() == Some("right")
        });
        let next = if self.active.get_untracked() && !document().hidden() && !dragging {
            self.slot.get_untracked().and_then(|slot| {
                let rect = slot.get_bounding_client_rect();
                let scale = window().device_pixel_ratio();
                if rect.width() < 10.0 || rect.height() < 10.0 {
                    return None;
                }
                let pane = slot
                    .closest(".project-pane")
                    .ok()
                    .flatten()?
                    .get_bounding_client_rect();
                if rect.left() < pane.left() - 0.5 || rect.right() > pane.right() + 0.5 {
                    return None;
                }
                let [x, y, right, bottom] = [rect.left(), rect.top(), rect.right(), rect.bottom()]
                    .map(|n| (scale * n).round() as i32);
                Some([x, y, right - x, bottom - y])
            })
        } else {
            None
        };
        if next == self.bounds.get_value() {
            return;
        }
        self.bounds.set_value(next);
        spawn_local(async move {
            if let Some([x, y, width, height]) = next {
                if let Err(error) = self
                    .send(
                        "bounds",
                        json!({"bounds":{"x":x,"y":y,"width":width,"height":height}}),
                    )
                    .await
                {
                    let _ = self.error.try_set(error);
                }
            } else {
                let _ = self.send("hide", json!({})).await;
            }
        });
    }
    fn pick(self) {
        if self.picking.get_untracked() {
            self.stop_pick();
            return;
        }
        let order = self
            .pick_order
            .try_update_value(|order| {
                *order += 1;
                *order
            })
            .unwrap_or_default();
        let url = txt(&self.status.get_untracked()["url"]).to_owned();
        self.picking.set(true);
        spawn_local(async move {
            if self.send("pick", json!({})).await.is_ok() {
                self.poll(order, url);
            } else {
                let _ = self.picking.try_set(false);
            }
        });
    }
    fn stop_pick(self) {
        self.pick_order.update_value(|order| *order += 1);
        self.picking.set(false);
        if self.created.get_untracked() {
            spawn_local(async move {
                let _ = self.send("pick-stop", json!({})).await;
            });
        }
    }
    fn poll(self, order: u64, url: String) {
        set_timeout(
            move || {
                if self.pick_order.get_value() != order || !self.picking.get_untracked() {
                    return;
                }
                spawn_local(async move {
                    let result = self.send("pick-read", json!({})).await.unwrap_or_default();
                    if self.pick_order.get_value() != order {
                        return;
                    }
                    if result["active"] == true {
                        self.poll(order, url);
                        return;
                    }
                    self.picking.set(false);
                    let anchor = &result["result"];
                    if anchor["path"] != url || maybe(&anchor["selector"]).is_none() {
                        return;
                    }
                    let mut extra = BTreeMap::new();
                    for (key, limit) in [("selector", 2048), ("role", 80)] {
                        extra.insert(
                            key.into(),
                            json!(txt(&anchor[key]).chars().take(limit).collect::<String>()),
                        );
                    }
                    self.ui.note.set(Some(Annotation {
                        id: uuid(),
                        kind: "web".into(),
                        path: url,
                        quote: txt(&anchor["quote"]).chars().take(256).collect(),
                        extra,
                        ..Default::default()
                    }));
                });
            },
            Duration::from_millis(150),
        );
    }
}

#[component]
fn WebPreview(panel: Panel, active: Signal<bool>) -> impl IntoView {
    let ui = panel.ui;
    let id = StoredValue::new(uuid());
    let status = Memo::new(move |_| {
        ui.browser.with(|status| {
            if status["id"] == id.get_value() {
                status.clone()
            } else {
                Value::Null
            }
        })
    });
    let browser = Browser {
        ui,
        id,
        created: RwSignal::new(false),
        error: RwSignal::new(String::new()),
        slot: NodeRef::new(),
        status,
        address: RwSignal::new(String::new()),
        editing: StoredValue::new(false),
        active,
        bounds: StoredValue::new(None),
        picking: RwSignal::new(false),
        pick_order: StoredValue::new(0),
    };
    let jump = StoredValue::new(Value::Null);
    Effect::new(move |_| {
        let route = panel.web_route.get();
        if let Some(url) = maybe(&route["url"]) {
            jump.set_value(route.clone());
            browser.navigate(url.into());
        } else if browser.created.get_untracked() {
            browser.created.set(false);
            browser.bounds.set_value(None);
            browser.address.set(String::new());
            spawn_local(async move {
                let _ = browser.send("close", json!({})).await;
            });
        }
    });
    Effect::new(move |_| {
        let status = status.get();
        let Some(url) = maybe(&status["url"]) else {
            return;
        };
        if !browser.editing.get_value() {
            browser.address.set(url.into());
        }
        if status["loading"] == true || maybe(&status["error"]).is_some() {
            return;
        }
        let target = jump.get_value();
        if target["url"] == url {
            jump.set_value(Value::Null);
            if maybe(&target["anchor"]["selector"]).is_some() {
                spawn_local(async move {
                    match browser
                        .send(
                            "reveal",
                            json!({"anchor":target["anchor"],"url":target["url"]}),
                        )
                        .await
                    {
                        Ok(result) if result != true => browser.error.set("原位置已变化".into()),
                        Err(error) => browser.error.set(error),
                        _ => {}
                    }
                });
            } else if let Some(y) = target["scroll"].as_u64().filter(|y| *y > 0) {
                spawn_local(async move {
                    let _ = browser.send("scroll", json!({"y":y})).await;
                });
            }
        }
        panel.record(json!({"kind":"web","url":url}));
    });
    let scroll = set_interval_with_handle(
        move || {
            let current = status.get_untracked();
            if !active.get_untracked() || current["loading"] == true {
                return;
            }
            let Some(url) = maybe(&current["url"]).map(str::to_owned) else {
                return;
            };
            let index = panel.cursor.get_untracked();
            spawn_local(async move {
                if let Ok(y) = browser.send("scroll-read", json!({})).await {
                    if let Some(y) = y.as_f64().filter(|y| y.is_finite() && *y >= 0.) {
                        if panel.cursor.try_get_untracked() == Some(index)
                            && status.try_get_untracked().is_some_and(|s| s["url"] == url)
                        {
                            panel.history.update_value(|items| {
                                if let Some(entry) = items
                                    .get_mut(index)
                                    .filter(|entry| entry["kind"] == "web" && entry["url"] == url)
                                {
                                    entry["scroll"] = json!(y.round() as u64);
                                }
                            });
                        }
                    }
                }
            });
        },
        Duration::from_millis(750),
    )
    .ok();
    Effect::new(move |_| {
        if !active.get() && browser.picking.get_untracked() {
            browser.stop_pick();
        }
        browser.created.track();
        request_animation_frame(move || browser.place());
    });
    Effect::new(move |_| {
        let Some(slot) = browser.slot.get() else {
            return;
        };
        let callback =
            Closure::<dyn FnMut()>::new(move || request_animation_frame(move || browser.place()));
        if let Ok(resize) = ResizeObserver::new(callback.as_ref().unchecked_ref()) {
            resize.observe(&slot);
            if let Some(pane) = slot.closest(".project-pane").ok().flatten() {
                resize.observe(&pane);
            }
            // The preview slot remains mounted while tabs and settings change.
            std::mem::forget(resize);
        }
        if let Some(layout) = slot.closest(".workspace-layout").ok().flatten() {
            if let Ok(observer) = MutationObserver::new(callback.as_ref().unchecked_ref()) {
                let options = MutationObserverInit::new();
                options.set_attributes(true);
                let filter = js_sys::Array::of1(&"data-resizing".into());
                options.set_attribute_filter(&filter);
                let _ = observer.observe_with_options(&layout, &options);
                std::mem::forget(observer);
            }
        }
        callback.forget();
    });
    let resize = window_event_listener(leptos::ev::resize, move |_| {
        request_animation_frame(move || browser.place())
    });
    let layout = window_event_listener(leptos::ev::transitionend, move |_| {
        request_animation_frame(move || browser.place())
    });
    on_cleanup(move || {
        if let Some(scroll) = scroll {
            scroll.clear();
        }
        resize.remove();
        layout.remove();
    });
    view! {
        <div class="web-preview" hidden=move ||panel.tab.get()!="web" role="tabpanel" aria-label=move ||ui.lang.t("网页预览")>
            <div class="web-preview-toolbar" role="toolbar" aria-label=move ||ui.lang.t("网页导航")>
                <button class="icon-button" title=move ||ui.lang.t("后退") aria-label=move ||ui.lang.t("后退")
                    disabled=move ||status.get()["back"]!=true on:click=move |_|browser.run("back")>{icon("back")}</button>
                <button class="icon-button" title=move ||ui.lang.t("前进") aria-label=move ||ui.lang.t("前进")
                    disabled=move ||status.get()["forward"]!=true on:click=move |_|browser.run("forward")>{icon("forward")}</button>
                <button class="icon-button" title=move ||ui.lang.t("重新加载网页") aria-label=move ||ui.lang.t("重新加载网页")
                    disabled=move ||!browser.created.get() on:click=move |_|browser.run("reload")>{move ||icon(if status.get()["loading"]==true{"spinner"}else{"refresh"})}</button>
                <button class="icon-button" title=move ||ui.lang.t("批注网页元素") aria-pressed=move ||aria(browser.picking.get())
                    disabled=move ||maybe(&status.get()["url"]).is_none() on:click=move |_|browser.pick()>{icon("edit")}</button>
                <form on:submit=move |event|{event.prevent_default();browser.navigate(browser.address.get_untracked());}>
                    <input type="text" inputmode="url" autocomplete="off" spellcheck="false"
                        aria-label=move ||ui.lang.t("网址") placeholder=move ||ui.lang.t("输入网址")
                        prop:value=move ||browser.address.get()
                        on:input=move |e|{browser.editing.set_value(true);browser.address.set(event_target_value(&e));}
                        on:keydown=move |e|if e.key()=="Escape"{browser.editing.set_value(false);browser.address.set(txt(&status.get_untracked()["url"]).into());}/>
                </form>
                <button class="icon-button" title=move ||ui.lang.t("在浏览器中打开") aria-label=move ||ui.lang.t("在浏览器中打开")
                    disabled=move ||maybe(&status.get()["url"]).is_none() on:click=move |_|{
                        let url=status.get_untracked()["url"].clone();ui.act(async move{call("link:open",json!({"url":url})).await?;Ok(())});
                    }>{icon("external")}</button>
            </div>
            <Show when=move ||!browser.error.with(String::is_empty)||maybe(&status.get()["error"]).is_some()>
                <div class="project-error" role="alert">{move ||{
                    let error=browser.error.get();let state=status.get();
                    ui.lang.t(if error.is_empty(){txt(&state["error"])}else{&error})
                }}</div>
            </Show>
            <div class="web-preview-surface" node_ref=browser.slot aria-busy=move ||aria(status.get()["loading"]==true)>
                <Show when=move ||!browser.created.get()>
                    <div class="project-empty">{icon("globe")}<p>{move ||ui.lang.t("打开网页")}</p><span>{move ||ui.lang.t("输入网址，或点击对话里的链接")}</span></div>
                </Show>
            </div>
        </div>
    }
}

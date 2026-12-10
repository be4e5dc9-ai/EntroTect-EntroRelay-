use crate::{
    bridge::call,
    drafts::{uuid, Drafts},
    Lang,
};
use entrotect_core::{Annotation, Listing, Preview};
use leptos::{prelude::*, task::spawn_local};
use serde_json::json;

#[derive(Copy, Clone)]
pub struct Explorer {
    pub workspace: RwSignal<String>,
    folder: RwSignal<String>,
    list: RwSignal<Option<Listing>>,
    file: RwSignal<Option<Preview>>,
    selection: RwSignal<Option<(usize, usize)>>,
    comment: RwSignal<String>,
    serial: StoredValue<u64>,
    error: RwSignal<String>,
}
impl Explorer {
    pub fn new() -> Self {
        Self {
            workspace: RwSignal::new(String::new()),
            folder: RwSignal::new(String::new()),
            list: RwSignal::new(None),
            file: RwSignal::new(None),
            selection: RwSignal::new(None),
            comment: RwSignal::new(String::new()),
            serial: StoredValue::new(0),
            error: RwSignal::new(String::new()),
        }
    }
    fn next(self) -> u64 {
        self.error.set(String::new());
        self.file.set(None);
        self.clear_selection();
        self.serial
            .try_update_value(|n| {
                *n += 1;
                *n
            })
            .unwrap()
    }
    pub fn clear_selection(self) {
        self.selection.set(None);
        self.comment.set(String::new());
    }
    pub fn directory(self, workspace: String, path: String) {
        let serial = self.next();
        self.workspace.set(workspace.clone());
        self.folder.set(path.clone());
        self.list.set(None);
        spawn_local(async move {
            let result = call("files", json!({"workspace":workspace,"path":path})).await;
            if self.serial.get_value() != serial {
                return;
            }
            match result {
                Ok(v) => self.list.set(Some(v)),
                Err(e) => self.error.set(e),
            }
        });
    }
    fn open(self, path: String) {
        let serial = self.next();
        let workspace = self.workspace.get_untracked();
        spawn_local(async move {
            let result = call("preview", json!({"workspace":workspace,"path":path})).await;
            if self.serial.get_value() != serial {
                return;
            }
            match result {
                Ok(v) => self.file.set(Some(v)),
                Err(e) => self.error.set(e),
            }
        });
    }
    fn back(self) {
        let folder = self.folder.get_untracked();
        let path = if self.file.with_untracked(Option::is_some) {
            folder
        } else {
            folder.rsplit_once('/').map_or("", |v| v.0).to_owned()
        };
        self.directory(self.workspace.get_untracked(), path);
    }
}

#[component]
pub fn Inspector(
    ex: Explorer,
    lang: Lang,
    scope: RwSignal<String>,
    drafts: Drafts,
) -> impl IntoView {
    let add = move |_| {
        let Some((a, b)) = ex.selection.get_untracked() else {
            return;
        };
        let (line, end) = (a.min(b), a.max(b));
        let comment = ex.comment.get_untracked();
        if comment.trim().is_empty() {
            return;
        }
        ex.file.with_untracked(|f| {
            if let Some(f) = f {
                let mut extra = std::collections::BTreeMap::new();
                if let Some(v) = &f.version {
                    extra.insert("version".into(), json!(v));
                }
                let note = Annotation {
                    id: uuid(),
                    kind: "file".into(),
                    path: f.path.clone(),
                    quote: f
                        .text
                        .split('\n')
                        .skip(line - 1)
                        .take(end - line + 1)
                        .collect::<Vec<_>>()
                        .join("\n"),
                    comment,
                    line: Some(line),
                    end: Some(end),
                    extra,
                };
                drafts.edit(scope.get_untracked(), |d| d.notes.push(note));
            }
        });
        ex.selection.set(None);
        ex.comment.set(String::new());
    };
    view! {
        <aside class="inspector">
            <header>
                <h2 class="crumb">
                    {move || {
                        ex
                            .file
                            .with(|f| f.as_ref().map(|f| f.path.clone()))
                            .unwrap_or_else(|| {
                                let dir = ex.folder.get();
                                if dir.is_empty() { lang.t("文件", "Files").into() } else { dir }
                            })
                    }}
                </h2>
                <button
                    hidden=move || ex.folder.get().is_empty() && ex.file.with(Option::is_none)
                    on:click=move |_| ex.back()
                >
                    {move || lang.t("返回目录", "Back")}
                </button>
            </header>
            {move || {
                let err = ex.error.get();
                (!err.is_empty())
                    .then(|| {
                        view! {
                            <p class="problem" role="alert">
                                {err}
                            </p>
                        }
                    })
            }}
            <Show when=move || ex.file.with(Option::is_none)>
                <div class="directory scroll">
                    {move || {
                        ex
                            .list
                            .get()
                            .map(|l| {
                                view! {
                                    {l
                                        .entries
                                        .is_empty()
                                        .then(|| {
                                            view! {
                                                <p class="empty">
                                                    {lang.t("目录为空", "Empty directory")}
                                                </p>
                                            }
                                        })}
                                    {l
                                        .entries
                                        .into_iter()
                                        .map(|e| {
                                            let folder = e.kind == "directory";
                                            let link = e.kind == "link";
                                            let path = e.path;
                                            view! {
                                                <button
                                                    disabled=link
                                                    on:click=move |_| {
                                                        if folder {
                                                            ex.directory(ex.workspace.get_untracked(), path.clone())
                                                        } else {
                                                            ex.open(path.clone())
                                                        }
                                                    }
                                                >
                                                    {if folder { "▸ " } else { "" }}
                                                    {e.name}
                                                </button>
                                            }
                                        })
                                        .collect_view()}
                                    {l
                                        .truncated
                                        .then(|| {
                                            view! {
                                                <p class="hint">
                                                    {lang
                                                        .t("仅显示前 500 项", "Showing the first 500 entries")}
                                                </p>
                                            }
                                        })}
                                }
                            })
                    }}
                </div>
            </Show>
            {move || {
                ex
                    .file
                    .get()
                    .map(|f| {
                        let hint = if f.binary {
                            lang.t("二进制文件", "Binary file")
                        } else {
                            lang.t(
                                "点击行号，按住 Shift 可选多行",
                                "Click a line. Shift-click to select a range.",
                            )
                        };
                        view! {
                            <p class="hint">{hint}</p>
                            <div class="source">
                                {f
                                    .image
                                    .map(|i| {
                                        view! {
                                            <img
                                                class="image"
                                                alt=f.path.clone()
                                                src=format!("data:{};base64,{}", i.mime, i.base64)
                                            />
                                        }
                                    })}
                                {(!f.binary)
                                    .then(|| {
                                        f
                                            .text
                                            .split('\n')
                                            .enumerate()
                                            .map(|(index, text)| {
                                                let n = index + 1;
                                                view! {
                                                    <button
                                                        class="line"
                                                        data-line=n
                                                        class:selected=move || {
                                                            ex
                                                                .selection
                                                                .get()
                                                                .is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&n))
                                                        }
                                                        on:click=move |ev| {
                                                            let first = if ev.shift_key() {
                                                                ex.selection.get_untracked().map_or(n, |v| v.0)
                                                            } else {
                                                                n
                                                            };
                                                            ex.selection.set(Some((first, n)));
                                                        }
                                                    >
                                                        <span class="num">{n}</span>
                                                        <span>{text.to_owned()}</span>
                                                    </button>
                                                }
                                            })
                                            .collect_view()
                                    })}
                                {f
                                    .truncated
                                    .then(|| {
                                        view! {
                                            <p class="hint">
                                                {lang.t("预览已截断", "Preview truncated")}
                                            </p>
                                        }
                                    })}
                            </div>
                        }
                    })
            }}
            <Show when=move || ex.selection.get().is_some()>
                <section class="note-editor">
                    <textarea
                        placeholder=move || lang.t("写下批注", "Write a comment")
                        prop:value=move || ex.comment.get()
                        on:input=move |ev| ex.comment.set(event_target_value(&ev))
                    ></textarea>
                    <footer>
                        <span>
                            {move || {
                                ex
                                    .selection
                                    .get()
                                    .map(|(a, b)| format!("L{}–L{}", a.min(b), a.max(b)))
                            }}
                        </span>
                        <button disabled=move || ex.comment.get().trim().is_empty() on:click=add>
                            {move || lang.t("加入草稿", "Add to draft")}
                        </button>
                    </footer>
                </section>
            </Show>
        </aside>
    }
}

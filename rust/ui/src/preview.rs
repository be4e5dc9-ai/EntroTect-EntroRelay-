use entrotect_core::{project_key, Catalog, Chat, Message};
use leptos::{prelude::*, task::spawn_local};
use serde_json::{json, Value};
use wasm_bindgen::{closure::Closure, JsCast};
#[cfg(not(feature = "desktop"))]
mod bridge;
#[cfg(not(feature = "desktop"))]
mod drafts;
#[cfg(not(feature = "desktop"))]
mod explorer;
#[cfg(not(feature = "desktop"))]
use bridge::call;
#[cfg(not(feature = "desktop"))]
use drafts::Drafts;
use explorer::{Explorer, Inspector};

#[derive(Clone, Copy)]
struct Lang(RwSignal<bool>);
impl Lang {
    fn t(self, zh: &'static str, en: &'static str) -> &'static str {
        if self.0.get() {
            en
        } else {
            zh
        }
    }
}
fn name(path: &str) -> String {
    path.trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .into()
}

#[derive(Clone, Copy)]
struct Workspace {
    projects: RwSignal<Vec<String>>,
    chats: RwSignal<Vec<Chat>>,
    archived: StoredValue<Vec<String>>,
    scope: RwSignal<String>,
    title: RwSignal<String>,
    items: RwSignal<Vec<Message>>,
    request: StoredValue<u64>,
    error: RwSignal<String>,
    explorer: Explorer,
}
impl Workspace {
    fn select(self, workspace: String, chat: Option<Chat>) {
        self.error.set(String::new());
        self.items.set(vec![]);
        self.explorer.clear_selection();
        let request = self
            .request
            .try_update_value(|n| {
                *n += 1;
                *n
            })
            .unwrap();
        if self.explorer.workspace.get_untracked() != workspace {
            self.explorer.directory(workspace.clone(), String::new());
        }
        let scope = chat
            .as_ref()
            .map(|c| c.id.clone())
            .unwrap_or_else(|| format!("project:{}", project_key(&workspace)));
        self.scope.set(scope.clone());
        self.title.set(
            chat.as_ref()
                .map_or_else(|| name(&workspace), |c| c.title.clone()),
        );
        if let Some(chat) = chat {
            spawn_local(async move {
                let result = call("messages", json!({"id":chat.id})).await;
                if self.request.get_value() != request {
                    return;
                }
                match result {
                    Ok(items) => self.items.set(items),
                    Err(e) => self.error.set(e),
                }
            });
        }
    }
}
#[component]
fn App() -> impl IntoView {
    let lang = Lang(RwSignal::new(false));
    let drafts = Drafts::new();
    let ws = Workspace {
        projects: RwSignal::new(vec![]),
        chats: RwSignal::new(vec![]),
        archived: StoredValue::new(vec![]),
        scope: RwSignal::new(String::new()),
        title: RwSignal::new(String::new()),
        items: RwSignal::new(vec![]),
        request: StoredValue::new(0),
        error: RwSignal::new(String::new()),
        explorer: Explorer::new(),
    };
    let window = web_sys::window().unwrap();
    let close = Closure::<dyn Fn()>::new(move || drafts.close());
    window
        .add_event_listener_with_callback("workbenchclose", close.as_ref().unchecked_ref())
        .unwrap();
    close.forget();
    let loaded = RwSignal::new(false);
    spawn_local(async move {
        match call::<Catalog>("catalog", json!({})).await {
            Err(e) => ws.error.set(e),
            Ok(c) => {
                let window = web_sys::window().unwrap();
                let english = match c.language.as_str() {
                    "en" => true,
                    "zh-CN" => false,
                    _ => !window
                        .navigator()
                        .language()
                        .unwrap_or_default()
                        .starts_with("zh"),
                };
                lang.0.set(english);
                let root = document().document_element().unwrap();
                let _ = root.set_attribute("lang", if english { "en" } else { "zh-CN" });
                let dark = c.theme == "dark"
                    || (c.theme == "system"
                        && window
                            .match_media("(prefers-color-scheme: dark)")
                            .ok()
                            .flatten()
                            .is_some_and(|v| v.matches()));
                let _ = root.set_attribute("data-theme", if dark { "dark" } else { "light" });
                drafts.values.set(c.board.drafts);
                ws.archived.set_value(c.board.archived);
                let first = c.projects.first().cloned();
                ws.projects.set(c.projects);
                ws.chats.set(c.chats);
                if let Some(p) = first {
                    ws.select(p, None);
                }
                loaded.set(true);
                if let Err(e) = call::<Value>("ready", json!({})).await {
                    ws.error.set(e);
                }
            }
        }
    });
    let open = move |_| {
        spawn_local(async move {
            match call::<Option<String>>("open_project", json!({})).await {
                Ok(Some(p)) => {
                    ws.projects.update(|v| {
                        if !v.iter().any(|v| project_key(v) == project_key(&p)) {
                            v.insert(0, p.clone())
                        }
                    });
                    ws.select(p, None);
                }
                Ok(None) => {}
                Err(e) => ws.error.set(e),
            }
        })
    };
    view! {
        <main class="shell">
            <aside class="rail">
                <header>
                    <h1>"EntroTect"</h1>
                    <button disabled=move || !loaded.get() on:click=open>
                        {move || lang.t("打开项目", "Open project")}
                    </button>
                </header>
                <nav class="tree scroll">
                    {move || {
                        let chats = ws.chats.get();
                        let archived = ws.archived.get_value();
                        ws.projects
                            .get()
                            .into_iter()
                            .map(|p| {
                                let key = project_key(&p);
                                let scope = format!("project:{key}");
                                let title = name(&p);
                                let path = p.clone();
                                let entries = chats
                                    .iter()
                                    .filter(|c| {
                                        project_key(&c.workspace) == key
                                            && !archived.contains(&c.id)
                                    })
                                    .cloned()
                                    .map(|c| {
                                        let id = c.id.clone();
                                        let title = c.title.clone();
                                        view! {
                                            <button
                                                class="chat"
                                                class:active=move || ws.scope.get() == id
                                                on:click=move |_| {
                                                    ws.select(c.workspace.clone(), Some(c.clone()))
                                                }
                                            >
                                                {title}
                                            </button>
                                        }
                                    })
                                    .collect_view();
                                view! {
                                    <button
                                        class="project"
                                        title=p
                                        class:active=move || ws.scope.get() == scope
                                        on:click=move |_| ws.select(path.clone(), None)
                                    >
                                        {title}
                                    </button>
                                    {entries}
                                }
                            })
                            .collect_view()
                    }}
                </nav>
            </aside>
            <section class="reader">
                <header>
                    <h2 class="title">
                        {move || {
                            let t = ws.title.get();
                            if t.is_empty() { lang.t("工作台", "Workspace").into() } else { t }
                        }}
                    </h2>
                </header>
                {move || {
                    let e = ws.error.get();
                    (!e.is_empty())
                        .then(|| {
                            view! {
                                <p class="problem" role="alert">
                                    {e}
                                </p>
                            }
                        })
                }}
                <div class="scroll transcript">
                    {move || {
                        let items = ws.items.get();
                        if items.is_empty() {
                            let s = if !loaded.get() {
                                lang.t("正在读取工作台…", "Loading workspace…")
                            } else if ws.scope.get().is_empty() {
                                lang.t(
                                    "打开项目以浏览文件和撰写草稿。",
                                    "Open a project to browse files and write a draft.",
                                )
                            } else {
                                lang.t(
                                    "此处显示对话历史。",
                                    "Conversation history appears here.",
                                )
                            };
                            view! { <p class="empty">{s}</p> }.into_any()
                        } else {
                            items
                                .into_iter()
                                .map(|i| {
                                    view! {
                                        <article class=format!("message {}", i.kind)>
                                            <small>
                                                {match i.kind.as_str() {
                                                    "user" => lang.t("你", "You"),
                                                    "assistant" => "Assistant",
                                                    "tool" => lang.t("工具", "Tool"),
                                                    "reasoning" => lang.t("思考", "Reasoning"),
                                                    _ => i.kind.as_str(),
                                                }
                                                    .to_owned()}
                                            </small>
                                            {i.text}
                                        </article>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }
                    }}
                </div>
                <Show when=move || !ws.scope.get().is_empty()>
                    <section class="composer">
                        {move || {
                            let key = ws.scope.get();
                            let notes = drafts
                                .values
                                .with(|v| v.get(&key).map(|d| d.notes.clone()).unwrap_or_default());
                            notes
                                .into_iter()
                                .map(|n| {
                                    let id = n.id;
                                    let label = format!(
                                        "{}{} · {}",
                                        n.path,
                                        n.line.map(|v| format!("#L{v}")).unwrap_or_default(),
                                        n.comment,
                                    );
                                    view! {
                                        <div class="note">
                                            <button
                                                class="close-note"
                                                aria-label=move || lang.t("移除批注", "Remove comment")
                                                on:click=move |_| {
                                                    drafts
                                                        .edit(
                                                            ws.scope.get_untracked(),
                                                            |d| d.notes.retain(|n| n.id != id),
                                                        )
                                                }
                                            >
                                                "×"
                                            </button>
                                            {label}
                                        </div>
                                    }
                                })
                                .collect_view()
                        }}
                        <textarea
                            aria-label=move || lang.t("草稿", "Draft")
                            placeholder=move || lang.t("写下草稿…", "Write a draft…")
                            prop:value=move || {
                                let k = ws.scope.get();
                                drafts
                                    .values
                                    .with(|v| v.get(&k).map(|d| d.text.clone()).unwrap_or_default())
                            }
                            on:input=move |ev| {
                                drafts
                                    .edit(
                                        ws.scope.get_untracked(),
                                        |d| d.text = event_target_value(&ev),
                                    )
                            }
                        ></textarea>
                        <footer aria-live="polite">
                            {move || {
                                if !drafts.failure.get().is_empty() {
                                    lang.t("草稿未保存", "Draft unsaved")
                                } else if drafts.saving.get() {
                                    lang.t("保存中…", "Saving…")
                                } else {
                                    lang.t("草稿自动保存", "Drafts save automatically")
                                }
                            }}
                        </footer>
                    </section>
                </Show>
                {move || {
                    let e = drafts.failure.get();
                    (!e.is_empty())
                        .then(|| {
                            view! {
                                <div class="problem" role="alert">
                                    {e}
                                    <button on:click=move |_| {
                                        drafts.flush()
                                    }>{lang.t("重试保存", "Retry save")}</button>
                                </div>
                            }
                        })
                }}
            </section>
            <Inspector ex=ws.explorer lang=lang scope=ws.scope drafts=drafts />
        </main>
    }
}

#[cfg(not(feature = "desktop"))]
fn main() {
    leptos::mount::mount_to_body(App);
}

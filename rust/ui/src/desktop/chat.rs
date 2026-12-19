use super::{
    aria, brand,
    bridge::call,
    choose_workspace, icon, logo, provider_brand,
    state::{
        engine_config, file_name, is_busy, items, maybe, model_label, name, txt, uuid, Ui, ENGINES,
    },
    status,
};
use entrotect_core::{api_selection, login_selection, project_key, Annotation};
use leptos::{html, prelude::*, task::spawn_local};
use pulldown_cmark::{html as markdown_html, CowStr, Event, Options, Parser, Tag, TagEnd};
use regex::Regex;
use serde_json::{json, Value};
use std::time::Duration;
use std::{collections::HashMap, sync::OnceLock};
use wasm_bindgen::JsCast;
use web_sys::{HtmlDetailsElement, MouseEvent, Url};

#[derive(Clone, PartialEq)]
struct Row {
    id: String,
    items: Vec<Value>,
    activity: bool,
}

fn activity_item(row: &Value) -> bool {
    matches!(txt(&row["kind"]), "reasoning" | "tool" | "command")
}

fn transcript_rows(source: &[Value]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    for item in source {
        let activity = activity_item(item);
        if activity {
            if let Some(prior) = rows.last_mut().filter(|row| {
                row.activity
                    && row.items[0]["runId"] == item["runId"]
                    && row.items[0]["harness"] == item["harness"]
            }) {
                prior.items.push(item.clone());
                continue;
            }
        }
        rows.push(Row {
            id: txt(&item["id"]).into(),
            items: vec![item.clone()],
            activity,
        });
    }
    rows
}

#[component]
pub fn Transcript(ui: Ui) -> impl IntoView {
    let bottom = NodeRef::<html::Div>::new();
    let scroll = NodeRef::<html::Div>::new();
    let rows = Memo::new(move |_| ui.display.with(|items| transcript_rows(items)));
    Effect::new(move |_| {
        ui.display.track();
        ui.selected.track();
        if ui.follow.get_untracked() {
            request_animation_frame(move || {
                if ui.follow.get_untracked() {
                    if let Some(bottom) = bottom.get_untracked() {
                        bottom.scroll_into_view();
                    }
                }
            });
        }
    });
    view! {
        <div class="chat-scroll" node_ref=scroll on:click=move |event| open_link(ui,event)
            on:auxclick=move |event| open_link(ui,event) on:scroll=move |_| {
                if let Some(scroll)=scroll.get_untracked(){
                    ui.follow.set(scroll.scroll_height()-scroll.scroll_top()-scroll.client_height()<130);
                }
            }>
            <Show when=move || rows.with(|rows| rows.is_empty())>
                <div class="welcome"><div class="welcome-sheet">
                    <div class="welcome-mark">{logo()}</div><h1>{move || ui.lang.t("想法，从这里展开。")}</h1>
                    <button class="welcome-workspace" title=move || ui.workspace.get()
                        disabled=move || !ui.ready.get() || ui.busy() on:click=move |_| choose_workspace(ui)>
                        {icon("folder-open")}<span>{move || {
                            let path = ui.workspace.get();
                            if path.is_empty(){ui.lang.t("打开或创建项目")}else{file_name(&path).into()}
                        }}</span>{icon("down")}
                    </button>
                </div></div>
            </Show>
            <div class="messages" hidden=move || rows.with(|rows| rows.is_empty())>
                <For each=move || rows.with(|rows|rows.iter().map(|row|row.id.clone()).collect::<Vec<_>>())
                    key=|id|id.clone() children=move |id| {
                        let row=Memo::new(move |_| rows.with(|rows|rows.iter().find(|row|row.id==id).cloned()));
                        let initial=row.get_untracked().or_else(||row.get());
                        if initial.as_ref().is_some_and(|row|row.activity) {
                            view!{<Activity ui row/>}.into_any()
                        }else{view!{<Message ui row/>}.into_any()}
                    }/>
                <Show when=move || is_busy(&ui.chat()) && ui.chat()["state"]!="syncing">
                    <div class="working">{icon("spinner")}{move || status(ui)}<span>{move || name(&ui.harness.get())}</span></div>
                </Show>
                <div node_ref=bottom></div>
            </div>
        </div>
    }
}

#[component]
fn Message(ui: Ui, row: Memo<Option<Row>>) -> impl IntoView {
    let item = move || {
        row.with(|row| {
            row.as_ref()
                .and_then(|row| row.items.first())
                .cloned()
                .unwrap_or_default()
        })
    };
    let kind = txt(&item()["kind"]).to_owned();
    let engine = txt(&item()["harness"]).to_owned();
    if kind == "notice" {
        return view!{<div class="notice">{icon("check")}{move || ui.lang.t(txt(&item()["text"]))}</div>}.into_any();
    }
    let user = kind == "user";
    let error = kind == "error";
    let title = name(&engine);
    let header_icon = if user {
        view! {<span class="user-avatar">{move || ui.lang.t("你")}</span>}.into_any()
    } else {
        brand(&engine).into_any()
    };
    let time = move || {
        let time = item()["time"].as_f64().unwrap_or_default();
        if time <= 0.0 {
            return String::new();
        }
        let date = js_sys::Date::new(&time.into());
        format!("{:02}:{:02}", date.get_hours(), date.get_minutes())
    };
    let html = Memo::new(move |_| {
        let item = item();
        let text = txt(&item["text"]);
        markdown(
            &if error {
                ui.lang.t(text)
            } else {
                text.to_owned()
            },
            &ui.lang.t("复制代码"),
        )
    });
    view! {
        <article class=format!("message {kind}")>
            <div class="message-heading">{header_icon}<strong>{move || if user{ui.lang.t("你")}else{title.to_owned()}}</strong>
                <time>{time}</time>
            </div>
            {move ||items(&item()["attachments"]).iter().map(|f|view!{<span class="relay-file">{icon("file")}{txt(&f["name"]).to_owned()}</span>}).collect_view()}
            <div class="message-body" inner_html=move ||html.get()></div>
        </article>
    }.into_any()
}

fn description(item: &Value) -> String {
    match txt(&item["kind"]) {
        "reasoning" => "思考过程".into(),
        "command" => format!("/{}", maybe(&item["commandName"]).unwrap_or("命令")),
        _ => maybe(&item["toolName"]).unwrap_or("工具执行").into(),
    }
}

fn group_title(steps: &[Value], ui: Ui) -> String {
    let mut labels = Vec::new();
    let mut add = |label| {
        if !labels.contains(&label) {
            labels.push(label);
        }
    };
    for step in steps {
        let tool = txt(&step["toolName"]).to_ascii_lowercase();
        if step["kind"] == "reasoning" {
            add("思考过程");
        } else if step["kind"] == "command"
            || [
                "bash",
                "shell",
                "terminal",
                "pwsh",
                "powershell",
                "cmd",
                "run_command",
                "exec_command",
                "commandexecution",
            ]
            .iter()
            .any(|name| {
                tool == *name
                    || tool
                        .strip_prefix(name)
                        .is_some_and(|suffix| suffix.starts_with('_'))
            })
        {
            add("运行命令");
        } else if items(&step["files"]).is_empty() {
            add("工具执行");
        } else {
            for file in items(&step["files"]) {
                add(if file["action"] == "read" {
                    "读取文件"
                } else {
                    "修改文件"
                });
            }
        }
    }
    labels
        .into_iter()
        .map(|name| ui.lang.t(name))
        .collect::<Vec<_>>()
        .join(" · ")
}

#[component]
fn Activity(ui: Ui, row: Memo<Option<Row>>) -> impl IntoView {
    let visited = RwSignal::new(false);
    let grouped = move || row.with(|row| row.as_ref().is_some_and(|row| row.items.len() > 1));
    let steps = move || {
        row.with(|row| {
            row.as_ref()
                .map(|row| row.items.clone())
                .unwrap_or_default()
        })
    };
    let first = move || {
        row.with(|row| {
            row.as_ref()
                .and_then(|row| row.items.first())
                .cloned()
                .unwrap_or_default()
        })
    };
    let title = move || {
        if grouped() {
            group_title(&steps(), ui)
        } else {
            ui.lang.t(&description(&first()))
        }
    };
    let state = move || {
        let steps = steps();
        if steps.iter().any(|item| item["status"] == "running")
            || (ui.busy()
                && steps
                    .last()
                    .is_some_and(|item| item["kind"] == "reasoning" && item["status"].is_null())
                && row.with(|row| {
                    row.as_ref().is_some_and(|row| {
                        ui.display.with(|source| {
                            source
                                .last()
                                .is_some_and(|last| row.items.last() == Some(last))
                        })
                    })
                }))
        {
            "running"
        } else if steps.iter().any(|item| item["status"] == "error") {
            "error"
        } else {
            "done"
        }
    };
    view! {
        <details class=move || if grouped(){"activity-group".to_owned()}else{format!("tool-message {}",txt(&first()["kind"]))}
            on:toggle=move |event: web_sys::Event| {
                if event.target().and_then(|target|target.dyn_into::<HtmlDetailsElement>().ok()).is_some_and(|node|node.open()) {
                    visited.set(true);
                }
            }>
            <summary>
                {move || icon(if grouped(){"layers"}else if first()["kind"]=="reasoning"{"activity"}else{"terminal"})}
                <span class="activity-title">{title}</span>
                <Show when=move ||!grouped()><ActivityFiles ui item=Signal::derive(first)/></Show>
                <Show when=grouped><span class="activity-count">{move || {
                    let count=row.with(|row|row.as_ref().map_or(0,|row|row.items.len()));
                    ui.lang.format("{0} 个步骤",&[&count.to_string()])
                }}</span></Show>
                <ActivityStatus ui state=Signal::derive(state)/><span class="activity-chevron">{icon("chevron")}</span>
            </summary>
            <Show when=move ||visited.get()>
                <Show when=grouped fallback=move ||view!{<ActivityPayload item=Signal::derive(first)/>}>
                    <div class="activity-steps">
                        <For each=move ||{steps().into_iter().map(|step|txt(&step["id"]).to_owned()).collect::<Vec<_>>()}
                            key=|id|id.clone() children=move |id|{
                                let item=Signal::derive(move ||row.with(|row|row.as_ref()
                                    .and_then(|row|row.items.iter().find(|step|step["id"]==id)).cloned().unwrap_or_default()));
                                view!{<ActivityStep ui item/>}
                            }/>
                    </div>
                </Show>
            </Show>
        </details>
    }
}

#[component]
fn ActivityStatus(ui: Ui, state: Signal<&'static str>) -> impl IntoView {
    view! {
        <span class=move ||format!("activity-status {}",state.get()) role="img"
            aria-label=move || ui.lang.t(match state.get(){"running"=>"执行中","error"=>"执行失败",_=>"已完成"})>
            {move ||icon(match state.get(){"running"=>"spinner","error"=>"x",_=>"check"})}
        </span>
    }
}

#[component]
fn ActivityStep(ui: Ui, item: Signal<Value>) -> impl IntoView {
    let visited = RwSignal::new(false);
    let state = Signal::derive(move || match txt(&item.get()["status"]) {
        "running" => "running",
        "error" => "error",
        _ => "done",
    });
    view! {
        <details class=move ||format!("tool-message {}",txt(&item.get()["kind"]))
            on:toggle=move |event: web_sys::Event|{
                if event.target().and_then(|target|target.dyn_into::<HtmlDetailsElement>().ok()).is_some_and(|node|node.open()) {visited.set(true);}
            }>
            <summary>{move ||icon(if item.get()["kind"]=="reasoning"{"activity"}else{"terminal"})}
                <span class="activity-title">{move ||ui.lang.t(&description(&item.get()))}</span>
                <ActivityFiles ui item/>
                <ActivityStatus ui state/><span class="activity-chevron">{icon("chevron")}</span>
            </summary>
            <Show when=move ||visited.get()><ActivityPayload item/></Show>
        </details>
    }
}

#[component]
fn ActivityPayload(item: Signal<Value>) -> impl IntoView {
    view! {<div class="activity-payload">
        <Show when=move ||item.with(|item|maybe(&item["input"]).is_some())><pre>{move ||txt(&item.get()["input"]).to_owned()}</pre></Show>
        <Show when=move ||item.with(|item|maybe(&item["text"]).is_some())><pre>{move ||txt(&item.get()["text"]).to_owned()}</pre></Show>
    </div>}
}

#[component]
fn ActivityFiles(ui: Ui, item: Signal<Value>) -> impl IntoView {
    let paths = Memo::new(move |_| {
        item.with(|step| {
            items(&step["files"])
                .iter()
                .filter_map(|f| maybe(&f["path"]).map(str::to_owned))
                .collect::<Vec<_>>()
        })
    });
    view! {
        {move ||paths.get().into_iter().map(|path|{
            let label=file_name(&path).to_owned();
            let title=path.clone();
            view!{<button class="activity-file" title=title on:click=move |event|{
                event.prevent_default();
                event.stop_propagation();
                ui.open_preview(json!({"kind":"file","reference":{"path":path}}));
            }>{label}</button>}
        }).collect_view()}
    }
}

pub(super) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn markdown(source: &str, copy: &str) -> String {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut linked = 0;
    let events = Parser::new_ext(source, options).map(|event| match event {
        Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => {
            linked += 1;
            let url = if reference(&dest_url, false).is_some() {
                CowStr::from(format!(
                    "#entrotect-link/{}",
                    js_sys::encode_uri_component(&dest_url)
                        .as_string()
                        .unwrap_or_default()
                ))
            } else {
                CowStr::Borrowed("#")
            };
            Event::Start(Tag::Link {
                link_type,
                dest_url: url,
                title,
                id,
            })
        }
        Event::End(TagEnd::Link) => {
            linked -= 1;
            Event::End(TagEnd::Link)
        }
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => {
            let url = normalize_url(&dest_url, false).unwrap_or_default();
            Event::Start(Tag::Image {
                link_type,
                dest_url: CowStr::from(url),
                title,
                id,
            })
        }
        Event::Code(value) if linked == 0 && reference(&value, true).is_some() => {
            let target = js_sys::encode_uri_component(&value)
                .as_string()
                .unwrap_or_default();
            Event::InlineHtml(CowStr::from(format!(
                "<a href=\"#entrotect-link/{}\"><code>{}</code></a>",
                escape(&target),
                escape(&value)
            )))
        }
        event => event,
    });
    let mut html = String::new();
    markdown_html::push_html(&mut html, events);
    // Generated HTML contains escaped user input. Enhance only fenced code blocks.
    static CODE: OnceLock<Regex> = OnceLock::new();
    CODE.get_or_init(||Regex::new(r#"(?s)<pre><code(?: class="language-([^"]*)")?>(.*?)</code></pre>"#).unwrap())
        .replace_all(&html,|caps:&regex::Captures<'_>|format!(
            "<div class=\"chat-code\"><div class=\"chat-code-bar\"><span>{}</span><button type=\"button\" data-copy-code>{}</button></div><pre><code>{}</code></pre></div>",
            caps.get(1).map(|m|m.as_str()).unwrap_or(""),escape(copy),&caps[2])).into_owned()
}

pub fn normalize_url(input: &str, allow_bare: bool) -> Option<String> {
    let input = input.trim();
    let bare = if allow_bare && !input.contains("://") {
        let host = input.split(['/', '?', '#']).next().unwrap_or_default();
        let local = host == "localhost"
            || host.starts_with("localhost:")
            || host.starts_with("127.")
            || host.starts_with("[::1]");
        if !host.contains([' ', '\\', '@']) && (local || host.contains('.')) {
            Some(format!(
                "{}://{input}",
                if local { "http" } else { "https" }
            ))
        } else {
            None
        }
    } else {
        None
    };
    let url = Url::new(bare.as_deref().unwrap_or(input)).ok()?;
    (matches!(url.protocol().as_str(), "http:" | "https:")
        && !url.hostname().is_empty()
        && url.username().is_empty()
        && url.password().is_empty())
    .then(|| url.href())
}

pub fn reference(input: &str, inline: bool) -> Option<Value> {
    static LINE: OnceLock<Regex> = OnceLock::new();
    static SUFFIX: OnceLock<Regex> = OnceLock::new();
    static EXT: OnceLock<Regex> = OnceLock::new();
    let input = input.trim();
    if input.is_empty() || input.starts_with('#') {
        return None;
    }
    let url_prefix = input.to_ascii_lowercase();
    let bare_loopback = url_prefix.starts_with("localhost:")
        || url_prefix.starts_with("127.")
        || url_prefix.starts_with("[::1]:");
    if url_prefix.starts_with("http:") || url_prefix.starts_with("https:") || bare_loopback {
        return normalize_url(input, bare_loopback).map(|url| json!({"kind":"web","url":url}));
    }
    let (path, fragment) = if url_prefix.starts_with("file://") {
        let url = Url::new(input).ok()?;
        let host = url.hostname();
        let path = if host.is_empty() || host == "localhost" {
            url.pathname()
        } else {
            format!("//{host}{}", url.pathname())
        };
        (path, url.hash())
    } else {
        input
            .split_once('#')
            .map(|(path, hash)| (path.into(), format!("#{hash}")))
            .unwrap_or_else(|| (input.into(), String::new()))
    };
    let path = js_sys::decode_uri_component(&path).ok()?.as_string()?;
    let windows = |path: &str| {
        path.as_bytes().get(1) == Some(&b':')
            && path.starts_with(|ch: char| ch.is_ascii_alphabetic())
    };
    let path = if path.strip_prefix('/').is_some_and(windows) {
        &path[1..]
    } else {
        &path
    };
    let suffix = SUFFIX
        .get_or_init(|| Regex::new(r":(\d+)(?::\d+)?$").unwrap())
        .captures(path);
    let line = if fragment.is_empty() {
        None
    } else {
        Some(
            LINE.get_or_init(|| Regex::new(r"(?i)^#L?(\d+)(?:-L?(\d+))?$").unwrap())
                .captures(&fragment)?,
        )
    };
    let start = line
        .as_ref()
        .and_then(|line| line.get(1))
        .or_else(|| suffix.as_ref().and_then(|suffix| suffix.get(1)))
        .and_then(|value| value.as_str().parse::<u32>().ok())
        .filter(|n| *n > 0);
    let end = line
        .as_ref()
        .and_then(|line| line.get(2))
        .and_then(|value| value.as_str().parse::<u32>().ok())
        .filter(|n| start.is_some_and(|start| *n >= start));
    let path = suffix
        .as_ref()
        .and_then(|suffix| suffix.get(0))
        .map_or(path, |suffix| &path[..suffix.start()]);
    if path.is_empty()
        || path.contains(['\0', '\r', '\n', '?'])
        || path[if windows(path) { 2 } else { 0 }..].contains(':')
    {
        return None;
    }
    if inline
        && start.is_none()
        && !EXT
            .get_or_init(|| {
                Regex::new(
                    r"(?i)([\\/]|\A)(?:Dockerfile|Makefile|README|LICENSE)(?:$|\.)|(?:\.[\w-]+)$",
                )
                .unwrap()
            })
            .is_match(path)
    {
        return None;
    }
    Some(json!({"kind":"file","reference":{"path":path,"line":start,"endLine":end}}))
}

pub fn open_link(ui: Ui, event: MouseEvent) {
    let Some(target) = event
        .target()
        .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
    else {
        return;
    };
    if let Ok(Some(button)) = target.closest("button[data-copy-code]") {
        if let Ok(Some(container)) = button.closest(".chat-code") {
            if let Ok(Some(code)) = container.query_selector("pre") {
                let text = code.text_content().unwrap_or_default();
                spawn_local(async move {
                    let result = wasm_bindgen_futures::JsFuture::from(
                        window().navigator().clipboard().write_text(&text),
                    )
                    .await;
                    button.set_text_content(Some(&ui.lang.t(if result.is_ok() {
                        "已复制"
                    } else {
                        "复制失败，重试"
                    })));
                });
            }
        }
        return;
    }
    let Some(href) = target
        .closest("a")
        .ok()
        .flatten()
        .and_then(|link| link.get_attribute("href"))
    else {
        return;
    };
    let Some(encoded) = href.strip_prefix("#entrotect-link/") else {
        return;
    };
    event.prevent_default();
    let Ok(decoded) = js_sys::decode_uri_component(encoded) else {
        return;
    };
    let Some(target) = decoded
        .as_string()
        .and_then(|decoded| reference(&decoded, false))
    else {
        return;
    };
    if target["kind"] == "web"
        && (event.ctrl_key()
            || event.meta_key()
            || event.button() == 1
            || !ui.modal.get_untracked().is_empty())
    {
        ui.act(async move {
            call("link:open", json!({"url":target["url"]})).await?;
            Ok(())
        });
    } else if ui.modal.get_untracked().is_empty() {
        ui.open_preview(target);
    }
}

#[component]
pub fn Composer(ui: Ui) -> impl IntoView {
    let browse = RwSignal::new(false);
    let providers = Memo::new(move |_| {
        ui.boot
            .with(|boot| items(&boot["settings"]["apiProviders"]).to_vec())
    });
    Effect::new(move |_| {
        if !ui.ready.get() || ui.busy() {
            return;
        }
        let engine = ui.harness.get();
        let workspace = ui.workspace.get();
        let model = ui.model();
        if workspace.is_empty() || !matches!(engine.as_str(), "codex" | "kimi" | "opencode") {
            return;
        }
        request_models(ui, &engine, &workspace, model.clone());
        if browse.get() && !login_selection(&model).is_some_and(|(id, _)| id == engine) {
            request_models(ui, &engine, &workspace, format!("login:{engine}:"));
        }
    });
    let options = Memo::new(move |_| {
        let engine = ui.harness.get();
        let model = ui.model();
        let workspace = ui.workspace.get();
        let account_default = format!("login:{engine}:");
        let mut options = vec![(
            account_default.clone(),
            model_label(&account_default, ui.lang),
            ACCOUNT_SECTION.into(),
        )];
        if engine == "deepseek" {
            for id in ["deepseek-flash", "deepseek-v4-pro"] {
                options.push((
                    format!("login:{engine}:{id}"),
                    id.into(),
                    ACCOUNT_SECTION.into(),
                ));
            }
        }
        ui.native_models.with(|catalogs| {
            let catalog = catalogs
                .get(&catalog_key(&engine, &workspace, &account_default))
                .filter(|catalog| !catalog.is_null())
                .or_else(|| {
                    login_selection(&model)?;
                    catalogs.get(&catalog_key(&engine, &workspace, &model))
                });
            if let Some(catalog) = catalog {
                for option in items(&catalog["models"]) {
                    if let Some(id) = maybe(&option["id"]) {
                        options.push((
                            format!("login:{engine}:{id}"),
                            maybe(&option["label"]).unwrap_or(id).into(),
                            ACCOUNT_SECTION.into(),
                        ));
                    }
                }
            }
        });
        providers.with(|rows| {
            for provider in rows {
                let id = txt(&provider["id"]);
                for model in items(&provider["models"]).iter().filter_map(maybe) {
                    options.push((format!("api:{id}:{model}"), model.into(), id.into()));
                }
            }
        });
        options
    });
    let error = move || {
        let error = ui.error.get();
        if !error.is_empty() {
            error
        } else {
            txt(&ui.chat()["error"]).to_owned()
        }
    };
    view! {
        <div class="composer-area">
            <Show when=move ||!error().is_empty()>
                <div class="error-banner composer-error" role="alert">
                    <span>{move ||ui.lang.t(&error())}</span>
                    <Show when=move ||error()==entrotect_core::ZCODE_CONNECTION_REQUIRED
                        || error().contains("API 供应商")>
                        <button class="secondary-button" on:click=move |_|ui.settings.set("api-providers".into())>
                            {move ||ui.lang.t("管理 API 供应商")}
                        </button>
                    </Show>
                </div>
            </Show>
            <div class="composer-meta">
                <span class="conversation-state" role="status" aria-label=move ||ui.lang.t("运行状态")>
                    <span class="live-dot" class:busy=move ||ui.busy()></span>{move ||status(ui)}
                </span><Usage ui/>
            </div>
            <Notes ui/>
            <super::timeline::Files ui/>
            <div class="composer-light"><div class="composer">
                <CommandInput ui/>
                <div class="composer-controls">
                    <div class="composer-route">
                        <button class="relay-add" title=move ||ui.lang.t("添加附件") aria-label=move ||ui.lang.t("添加附件") on:click=move |_|super::timeline::pick(ui)>{icon("plus")}</button>
                        <ModelPicker ui options providers browse/>
                        <div class="control-select harness-select">
                            {move ||brand(&ui.harness.get())}
                            <select aria-label=move ||ui.lang.t("选择 Harness") disabled=move ||ui.busy() || !ui.ready.get()
                                prop:value=move ||ui.harness.get() on:change=move |event|{
                                    let select=event_target::<web_sys::HtmlSelectElement>(&event);
                                    let target=select.value();
                                    select.set_value(&ui.harness.get_untracked());
                                    ui.switch(target);
                                }>
                                {ENGINES.into_iter().map(|(id,title)|view!{<option value=id selected=move ||ui.harness.get()==id>{title}</option>}).collect_view()}
                            </select>{icon("down")}
                        </div>
                        <PermissionPicker ui/>
                    </div>
                    <div class="composer-actions">
                        <Reasoning ui/>
                        <Show when=move ||is_busy(&ui.chat())&&ui.chat()["state"]!="syncing" fallback=move ||view!{
                            <button class="send-button" title=move ||ui.lang.t("发送任务（Enter）")
                                aria-label=move ||ui.lang.t("发送任务")
                                disabled=move || {
                                    let draft=ui.draft();
                                    !ui.ready.get()||ui.workspace.get().is_empty()||ui.chat()["workspaceMissing"]==true||
                                        ui.busy()||(draft.text.trim().is_empty()&&draft.notes.is_empty()&&!draft.extra.contains_key("attachments"))||draft.text.trim()=="/"
                                } on:click=move |_|ui.send()>{move ||icon(if ui.pending.get(){"spinner"}else{"up"})}</button>
                        }>
                            <button class="send-button" title=move ||ui.lang.t("暂停任务") aria-label=move ||ui.lang.t("暂停任务")
                                disabled=move ||ui.chat()["state"]=="stopping"
                                on:click=move |_|{
                                    let id=ui.selected.get_untracked();
                                    ui.act(async move {call("conversation:stop",json!({"id":id})).await?;Ok(())});
                                }>{icon("square")}</button>
                        </Show>
                    </div>
                </div>
            </div></div>
            <Show when=move ||ui.display.with(|items|items.is_empty()) && !ui.workspace.get().is_empty()>
                <div class="welcome-actions">
                    <button disabled=move ||ui.busy() on:click=move |_|append(ui,&ui.lang.t("请梳理这个项目的入口、主要模块和运行方式，并列出相关文件。"))>
                        {icon("file")}<span>{move ||ui.lang.t("梳理项目")}</span>{icon("external")}
                    </button>
                    <button on:click=move |_|ui.open_preview(json!({"kind":"changes"}))>
                        {icon("git")}<span>{move ||ui.lang.t("查看工作区改动")}</span>{icon("chevron")}
                    </button>
                </div>
            </Show>
        </div>
    }
}

const ACCOUNT_SECTION: &str = ":login";
type ModelOptions = Vec<(String, String, String)>;

fn permission_icon(mode: &str, full: bool) -> &'static str {
    match mode {
        _ if full => "permission-full",
        "ask" | "default" | "build" | "workspace-write" | "read-only" => "permission-ask",
        "review" | "guarded" | "auto" | "edit" => "permission-auto",
        "plan" => "permission-plan",
        _ => "shield",
    }
}

#[component]
fn PermissionPicker(ui: Ui) -> impl IntoView {
    let open = RwSignal::new(false);
    let trigger = NodeRef::<html::Button>::new();
    let catalogs = RwSignal::new(HashMap::<String, Result<Value, String>>::new());
    let loading = RwSignal::new(None::<String>);
    let scope = Memo::new(
        move |_| json!({"harness":ui.harness.get(),"workspace":ui.workspace.get(),"modelId":ui.model()}),
    );
    let selected = move || {
        let engine = ui.harness.get();
        if ui.selected.get().is_empty() {
            ui.draft_permissions
                .with(|modes| modes.get(&engine).cloned().unwrap_or_default())
        } else {
            txt(&ui.chat()["permissionByHarness"][&engine]).to_owned()
        }
    };
    let catalog =
        Memo::new(move |_| catalogs.with(|items| items.get(&scope.get().to_string()).cloned()));
    let current = Memo::new(move |_| {
        let choice = selected();
        let full = matches!(
            (ui.harness.get().as_str(), choice.as_str()),
            ("codex", "full") | ("zcode" | "kimi", "yolo") | ("deepseek", "danger-full-access")
        );
        let known = if full {
            json!({"id":choice,"label":"完全访问","fullAccess":true})
        } else {
            json!({"id":choice})
        };
        let Some(Ok(catalog)) = catalog.get() else {
            return known;
        };
        let mode = if choice.is_empty() {
            txt(&catalog["current"])
        } else {
            &choice
        };
        items(&catalog["options"])
            .iter()
            .find(|option| option["id"] == mode)
            .cloned()
            .map(|mut option| {
                if full {
                    option["fullAccess"] = json!(true);
                }
                option
            })
            .unwrap_or(known)
    });
    let outside = window_event_listener(leptos::ev::pointerdown, move |event| {
        if open.get_untracked()
            && event
                .target()
                .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                .is_some_and(|target| {
                    target
                        .closest(".permission-control")
                        .ok()
                        .flatten()
                        .is_none()
                })
        {
            open.set(false);
        }
    });
    let key = window_event_listener(leptos::ev::keydown, move |event| {
        if event.key() == "Escape" && open.get_untracked() {
            open.set(false);
            if let Some(trigger) = trigger.get_untracked() {
                let _ = trigger.focus();
            }
        }
    });
    on_cleanup(move || {
        outside.remove();
        key.remove();
    });
    Effect::new(move |_| {
        scope.track();
        ui.selected.track();
        open.set(false);
    });
    view! {
        <div class="permission-control">
            <button class="control-button permission-trigger" node_ref=trigger
                class:full-access=move ||current.with(|row|row["fullAccess"]==true)
                aria-label=move ||ui.lang.t("选择权限模式") title=move ||ui.lang.t("选择权限模式")
                aria-expanded=move ||aria(open.get())
                disabled=move ||ui.busy() || !ui.ready.get() || ui.workspace.get().is_empty()
                on:click=move |_|{
                    let show = !open.get_untracked();
                    open.set(show);
                    if !show { return; }
                    let params = scope.get_untracked();
                    let key = params.to_string();
                    if catalogs.with_untracked(|rows|matches!(rows.get(&key),Some(Ok(_))))
                        || loading.with_untracked(|value|value.as_ref()==Some(&key)) { return; }
                    loading.set(Some(key.clone()));
                    spawn_local(async move {
                        let result = call("permissions:list", params).await;
                        let _ = catalogs.try_update(|rows|{rows.insert(key.clone(),result);});
                        let _ = loading.try_update(|value|if value.as_ref()==Some(&key){*value=None});
                    });
                }>{move ||current.with(|row|icon(permission_icon(txt(&row["id"]),row["fullAccess"]==true)))}
                <span>{move ||current.with(|row|ui.lang.t(maybe(&row["label"]).unwrap_or("权限")))}</span>{icon("down")}</button>
            <Show when=move ||open.get()>
                <section class="popover permission-popover" role="dialog" aria-label=move ||ui.lang.t("权限模式")>
                    <header><strong>{move ||ui.lang.t("权限模式")}</strong><span>{move ||name(&ui.harness.get())}</span></header>
                    {move ||match catalog.get(){
                        Some(Ok(rows)) if !items(&rows["options"]).is_empty() => {
                            items(&rows["options"]).iter().map(|option|{
                                let id = txt(&option["id"]).to_owned();
                                let mode = StoredValue::new(id.clone());
                                let checked = move ||current.with(|row|mode.with_value(|id|row["id"]==*id));
                                let label = ui.lang.t(txt(&option["label"]));
                                let full = option["fullAccess"] == true || ui.harness.get_untracked()=="kimi" && id=="yolo";
                                let description = maybe(&option["description"]).map(|text|ui.lang.t(text));
                                view!{
                                    <button class="permission-option" class:full-access=full
                                        aria-pressed=move ||aria(checked())
                                        disabled=move ||ui.busy()
                                        on:click=move |_|{ui.permission(id.clone());open.set(false);
                                            if let Some(trigger)=trigger.get_untracked(){let _=trigger.focus();}
                                        }>
                                        {icon(permission_icon(txt(&option["id"]),full))}
                                        <span><strong>{label}</strong>{description.map(|text|view!{<small>{text}</small>})}</span>
                                        <Show when=checked>{icon("check")}</Show>
                                    </button>
                                }
                            }).collect_view().into_any()
                        }
                        Some(Ok(_)) => view!{<p role="status">{ui.lang.t("此 Harness 由原生配置管理权限。")}</p>}.into_any(),
                        Some(Err(error)) if !loading.with(|loading|loading.as_ref()==Some(&scope.get().to_string())) =>
                            view!{<p role="status">{ui.lang.t(&error)}</p>}.into_any(),
                        _ => view!{<p role="status">{ui.lang.t("正在读取权限模式…")}</p>}.into_any(),
                    }}
                </section>
            </Show>
        </div>
    }
}

fn favorite_matches(saved: &str, selection: &str) -> bool {
    if saved == selection {
        return true;
    }
    if api_selection(saved).is_some() || login_selection(saved).is_some() {
        return false;
    }
    if let Some((engine, model)) = login_selection(selection) {
        if let Some((owner, id)) = saved.split_once(":model:") {
            return owner == engine && model == id;
        }
        if let Some(owner) = saved.strip_suffix(":default") {
            return owner == engine && model.is_empty();
        }
        return saved == model;
    }
    api_selection(selection).is_some_and(|(_, model)| saved == model)
}

fn request_models(ui: Ui, engine: &str, workspace: &str, model: String) {
    let key = catalog_key(engine, workspace, &model);
    if ui
        .native_models
        .with_untracked(|rows| rows.contains_key(&key))
    {
        return;
    }
    ui.native_models.update(|rows| {
        rows.insert(key.clone(), Value::Null);
    });
    let engine = engine.to_owned();
    let workspace = workspace.to_owned();
    spawn_local(async move {
        let catalog = call(
            "models:native",
            json!({"harness":engine,"workspace":workspace,"modelId":model}),
        )
        .await;
        ui.native_models.update(|rows| {
            rows.insert(key, catalog.unwrap_or_default());
        });
    });
}

#[component]
fn ModelPicker(
    ui: Ui,
    options: Memo<ModelOptions>,
    providers: Memo<Vec<Value>>,
    browse: RwSignal<bool>,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let section = RwSignal::new(String::new());
    let query = RwSignal::new(String::new());
    let input = NodeRef::<html::Input>::new();
    let trigger = NodeRef::<html::Button>::new();
    let root = NodeRef::<html::Div>::new();
    let current = Memo::new(move |_| {
        let model = ui.model();
        let engine = ui.harness.get();
        let id = if api_selection(&model).is_some() || login_selection(&model).is_some() {
            model.clone()
        } else {
            let native = model_label(&model, ui.lang);
            let config = ui
                .boot
                .with(|b| engine_config(&b["settings"], &engine).clone());
            let legacy = format!("legacy-{engine}");
            let supplier = maybe(&config["apiProviderId"])
                .map(str::to_owned)
                .or_else(|| {
                    providers
                        .with(|rows| rows.iter().any(|row| row["id"] == legacy))
                        .then_some(legacy)
                });
            if let Some(provider) = supplier.filter(|_| config["authMode"] == "api") {
                format!("api:{provider}:{native}")
            } else if model.ends_with(":default") {
                format!("login:{engine}:")
            } else {
                format!("login:{engine}:{native}")
            }
        };
        options
            .with(|rows| rows.iter().find(|row| row.0 == id).cloned())
            .unwrap_or_else(|| {
                let group = api_selection(&id)
                    .map_or(ACCOUNT_SECTION, |(provider, _)| provider)
                    .into();
                (id, model_label(&model, ui.lang), group)
            })
    });
    let group_title = move |group: &str| {
        if group == ACCOUNT_SECTION {
            name(&ui.harness.get()).to_owned()
        } else {
            providers.with(|rows| {
                rows.iter()
                    .find(|row| row["id"] == group)
                    .map(|row| ui.lang.t(txt(&row["name"])))
                    .unwrap_or_default()
            })
        }
    };
    let group_icon = move |group: &str| {
        if group == ACCOUNT_SECTION {
            let engine = ui.harness.get();
            brand(match engine.as_str() {
                "deepseek" => "deepseek-model",
                "zcode" => "zai",
                _ => &engine,
            })
            .into_any()
        } else {
            providers.with(|rows| {
                if let Some(row) = rows.iter().find(|row| row["id"] == group) {
                    provider_brand(txt(&row["preset"]), txt(&row["name"])).into_any()
                } else {
                    icon("globe").into_any()
                }
            })
        }
    };
    let favorites = Memo::new(move |_| ui.board.with(|b| b.favorite_models.clone()));
    let matches = Memo::new(move |_| {
        let q = query.get().trim().to_lowercase();
        let section = section.get();
        options.with(|rows| {
            rows.iter()
                .filter(|(id, label, group)| {
                    if !q.is_empty() {
                        return [id, label, &group_title(group)]
                            .iter()
                            .any(|value| value.to_lowercase().contains(&q));
                    }
                    if section == "*" {
                        favorites.with(|saved| saved.iter().any(|key| favorite_matches(key, id)))
                    } else {
                        section == *group
                    }
                })
                .cloned()
                .collect::<ModelOptions>()
        })
    });
    let close = move || {
        open.set(false);
        if let Some(button) = trigger.get_untracked() {
            let _ = button.focus();
        }
    };
    let choose = move |id: String| {
        if !ui.busy() {
            ui.set_model(id);
        }
        close();
    };
    let toggle = move || {
        if open.get_untracked() {
            close();
            return;
        }
        let group = current.with_untracked(|(_, _, group)| group.clone());
        if group != ACCOUNT_SECTION
            && !providers.with_untracked(|rows| rows.iter().any(|row| row["id"] == group))
        {
            section.set(ACCOUNT_SECTION.into());
        } else {
            section.set(group);
        }
        query.set(String::new());
        browse.set(true);
        open.set(true);
        request_animation_frame(move || {
            if let Some(el) = input.get_untracked() {
                let _ = el.focus();
            }
        });
    };
    let outside = window_event_listener(leptos::ev::pointerdown, move |event| {
        if open.get_untracked()
            && event
                .target()
                .and_then(|v| v.dyn_into::<web_sys::Element>().ok())
                .is_some_and(|el| el.closest(".model-picker").ok().flatten().is_none())
        {
            open.set(false);
        }
    });
    let escape = window_event_listener(leptos::ev::keydown, move |event| {
        if event.key() == "Escape" && !event.is_composing() && open.get_untracked() {
            event.prevent_default();
            close();
        }
    });
    on_cleanup(move || {
        outside.remove();
        escape.remove();
    });
    Effect::new(move |_| {
        if ui.busy() {
            open.set(false);
        }
    });
    view! {
        <div class="model-picker" node_ref=root on:focusout=move |event|{
            if let Some(next)=event.related_target().and_then(|v|v.dyn_into::<web_sys::Node>().ok()){
                if root.get_untracked().is_some_and(|el|!el.contains(Some(&next))){open.set(false);}
            }
        } on:keydown=move |event|{
            if event.is_composing() || !open.get_untracked(){return;}
            match event.key().as_str(){
                "ArrowDown"|"ArrowUp"=>{
                    let Some(el)=root.get_untracked()else{return;};
                    let Ok(rows)=el.query_selector_all(".model-choice")else{return;};
                    let n=rows.length() as i32;
                    if n==0{return;}
                    event.prevent_default();
                    let active=document().active_element();
                    let index=(0..n).find(|i|rows.item(*i as u32).is_some_and(|v|active.as_ref().is_some_and(|a|a.is_same_node(Some(&v)))));
                    let next=if event.key()=="ArrowDown"{index.map_or(0,|i|(i+1)%n)}else{index.map_or(n-1,|i|(i+n-1)%n)};
                    if let Some(el)=rows.item(next as u32).and_then(|v|v.dyn_into::<web_sys::HtmlElement>().ok()){let _=el.focus();}
                },
                _=>()
            }
        }>
            <button class="control-button model-trigger" node_ref=trigger aria-haspopup="dialog"
                aria-label=move ||ui.lang.t("选择模型") aria-expanded=move ||aria(open.get())
                data-model=move ||ui.model() disabled=move ||ui.busy() || !ui.ready.get()
                on:click=move |_|toggle()
                on:keydown=move |event|{
                    if !event.is_composing() && matches!(event.key().as_str()," "|"Enter") {
                        event.prevent_default();
                        if !event.repeat(){toggle();}
                    }
                }>
                {move ||current.with(|(_,_,group)|group_icon(group))}
                <span>{move ||current.with(|r|r.1.clone())}</span>{icon("down")}
            </button>
            <Show when=move ||open.get()>
                <section class="popover model-menu" role="dialog" aria-label=move ||ui.lang.t("选择模型")>
                    <div class="model-menu-head"><label class="model-search">{icon("search")}
                        <input node_ref=input placeholder=move ||ui.lang.t("搜索模型") aria-label=move ||ui.lang.t("搜索模型")
                            prop:value=move ||query.get() on:input=move |e|query.set(event_target_value(&e))
                            on:keydown=move |e|if !e.is_composing() && e.key()=="Enter"{
                                if let Some(row)=matches.with_untracked(|v|v.first().cloned()){e.prevent_default();choose(row.0);}
                            }/>
                    </label>
                        <button class="model-login-tab" aria-pressed=move ||aria(query.get().is_empty() && section.get()==ACCOUNT_SECTION)
                            on:click=move |_|{query.set(String::new());section.set(ACCOUNT_SECTION.into());}>
                            {move ||ui.lang.t("账号登录")}
                        </button>
                    </div>
                    <div class="model-columns">
                        <nav class="provider-rail" aria-label=move ||ui.lang.t("模型供应商")>
                            <button aria-label=move ||ui.lang.t("收藏") title=move ||ui.lang.t("收藏")
                                aria-pressed=move ||aria(query.get().is_empty()&&section.get()=="*")
                                on:click=move |_|{query.set(String::new());section.set("*".into());}>{icon("star")}</button>
                            {move ||providers.get().into_iter().map(|row|{
                                let title=ui.lang.t(txt(&row["name"]));
                                let icon=provider_brand(txt(&row["preset"]),&title);
                                let group=StoredValue::new(txt(&row["id"]).to_owned());
                                view!{<button title=title.clone() aria-label=title
                                    aria-pressed=move ||aria(query.get().is_empty()&&section.get()==group.get_value())
                                    on:click=move |_|{query.set(String::new());section.set(group.get_value());}>{icon}</button>}
                            }).collect_view()}
                        </nav>
                        <div class="model-results">
                            <h3>{move ||{let group=section.get();if !query.get().trim().is_empty(){ui.lang.t("搜索结果")}else if group=="*"{ui.lang.t("收藏")}else{group_title(&group)}}}</h3>
                            <For each=move ||matches.get() key=|row|row.clone() children=move |(id,label,group)|{
                                let title=group_title(&group);
                                let glyph=group_icon(&group);
                                let id=StoredValue::new(id);
                                let saved=move ||favorites.with(|v|v.iter().any(|key|favorite_matches(key,&id.get_value())));
                                view!{<div class="model-row" class:chosen=move ||current.with(|row|row.0==id.get_value())>
                                    <button class="model-choice" title=move ||id.get_value() data-model=move ||id.get_value()
                                        aria-pressed=move ||aria(current.with(|row|row.0==id.get_value())) on:click=move |_|choose(id.get_value())>
                                        {glyph}<span>{label}</span>
                                        <Show when=move ||section.get()=="*" || !query.get().trim().is_empty()>
                                            <small class="model-choice-source">{title.clone()}</small>
                                        </Show>
                                        <Show when=move ||current.with(|row|row.0==id.get_value())>{icon("check")}</Show>
                                    </button>
                                    <button class="model-favorite" aria-label=move ||ui.lang.t(if saved(){"取消收藏"}else{"收藏模型"})
                                        title=move ||ui.lang.t(if saved(){"取消收藏"}else{"收藏模型"}) aria-pressed=move ||aria(saved())
                                        on:click=move |_|{
                                            if saved() && section.get_untracked()=="*" {
                                                if let Some(el)=input.get_untracked(){let _=el.focus();}
                                            }
                                            ui.update_board(|b|{
                                                let key=id.get_value();
                                                if b.favorite_models.iter().any(|saved|favorite_matches(saved,&key)){
                                                    b.favorite_models.retain(|saved|!favorite_matches(saved,&key));
                                                }else{
                                                    b.favorite_models.push(key);
                                                }
                                            });
                                        }>{icon("star")}</button>
                                </div>}
                            }/>
                            <Show when=move ||matches.with(Vec::is_empty)>
                                <p class="model-empty">{move ||ui.lang.t(if query.get().trim().is_empty()&&section.get()=="*"{"暂无收藏模型"}else{"没有匹配的模型"})}</p>
                            </Show>
                        </div>
                    </div>
                    <div class="model-menu-footer">
                        <button on:click=move |_|{close();ui.settings.set("api-providers".into());}>
                            {icon("plus")}{move ||ui.lang.t("管理 API 供应商")}
                        </button>
                    </div>
                </section>
            </Show>
        </div>
    }
}
fn catalog_key(harness: &str, workspace: &str, model: &str) -> String {
    format!("{harness}\n{}\n{model}", project_key(workspace))
}

pub fn append(ui: Ui, text: &str) {
    ui.edit_draft(|draft| {
        if !draft.text.trim().is_empty() {
            draft.text.push_str("\n\n");
        }
        draft.text.push_str(text);
    });
    request_animation_frame(move || {
        if let Ok(Some(input)) = document().query_selector(".composer textarea") {
            if let Some(input) = input.dyn_ref::<web_sys::HtmlElement>() {
                let _ = input.focus();
            }
        }
    });
}

pub fn note_target(note: &Annotation) -> Value {
    match note.kind.as_str() {
        "web" => json!({"kind":"web","url":note.path,"anchor":note,"nonce":uuid()}),
        "diff" => json!({"kind":"changes","path":note.path,"anchor":note,"nonce":uuid()}),
        _ => {
            json!({"kind":"file","reference":{"path":note.path,"line":note.line,"endLine":note.end},"anchor":note,"nonce":uuid()})
        }
    }
}

#[component]
fn Notes(ui: Ui) -> impl IntoView {
    view! {
        <Show when=move ||!ui.draft().notes.is_empty()>
            <div class="note-chips" aria-label=move ||ui.lang.t("待发批注")>
                {move ||ui.draft().notes.into_iter().enumerate().map(|(index,note)|{
                    let edit=note.clone();let target=note_target(&note);
                    let id=note.id.clone();
                    let title=if note.kind=="web"{note.path.clone()}else{file_name(&note.path).into()};
                    let anchor=note.line.map_or(title.clone(),|line|format!("{title}:{line}"));
                    view!{
                        <div>
                            {icon(if note.kind=="web"{"globe"}else{"file"})}
                            <button title=note.comment on:click=move |_|ui.note.set(Some(edit.clone()))>{format!("{} · {anchor}",index+1)}</button>
                            <button title=move ||ui.lang.t("定位批注") on:click=move |_|ui.open_preview(target.clone())>"↗"</button>
                            <button title=move ||ui.lang.t("移除批注") on:click=move |_|ui.edit_draft(|draft|draft.notes.retain(|note|note.id!=id))>"×"</button>
                        </div>
                    }
                }).collect_view()}
            </div>
        </Show>
    }
}

fn level_capability(ui: Ui) -> Value {
    let model = ui.model();
    let engine = ui.harness.get();
    if let Some(catalog) = ui.native_models.with(|catalogs| {
        catalogs
            .get(&catalog_key(&engine, &ui.workspace.get(), &model))
            .cloned()
    }) {
        if !catalog.is_null() {
            return catalog["reasoning"].clone();
        }
    }
    ui.boot.with(|boot| {
        let native = if engine == "deepseek"
            && login_selection(&model).is_some_and(|(_, id)| id.is_empty())
        {
            maybe(&boot["settings"]["deepseek"]["model"])
                .unwrap_or("deepseek-flash")
                .to_owned()
        } else {
            model_label(&model, ui.lang)
        };
        items(&boot["reasoning"])
            .iter()
            .find(|row| {
                row["harness"] == engine && (row["modelId"] == model || row["modelId"] == native)
            })
            .cloned()
            .unwrap_or_default()
    })
}

#[component]
fn Reasoning(ui: Ui) -> impl IntoView {
    let capability = Memo::new(move |_| level_capability(ui));
    let open = RwSignal::new(false);
    let root = NodeRef::<html::Div>::new();
    let preview = RwSignal::new(None::<usize>);
    let stops = Memo::new(move |_| {
        capability.with(|value| {
            std::iter::once(json!({"id":"","label":"auto"}))
                .chain(items(&value["levels"]).iter().cloned())
                .collect::<Vec<_>>()
        })
    });
    let selected = move || {
        let id = if ui.selected.get().is_empty() {
            ui.draft_level.get()
        } else {
            let key = format!("{}:{}", ui.harness.get(), ui.model().to_ascii_lowercase());
            txt(&ui.chat()["reasoningByModel"][&key]).to_owned()
        };
        stops
            .with(|values| values.iter().position(|stop| stop["id"] == id))
            .unwrap_or_default()
    };
    let index = move || preview.get().unwrap_or_else(selected);
    let displayed = move || {
        stops.with(|stops| {
            let stop = &stops[index().min(stops.len() - 1)];
            let label = maybe(&stop["label"]).unwrap_or("auto");
            if ui.harness.get() == "codex" {
                ui.lang.effort(txt(&stop["id"]), label)
            } else {
                label.to_owned()
            }
        })
    };
    let outside = window_event_listener(leptos::ev::pointerdown, move |event| {
        if open.get_untracked()
            && event
                .target()
                .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                .is_some_and(|target| {
                    target
                        .closest(".reasoning-control")
                        .ok()
                        .flatten()
                        .is_none()
                })
        {
            open.set(false);
        }
    });
    let key = window_event_listener(leptos::ev::keydown, move |event| {
        if event.key() == "Escape" && open.get_untracked() {
            open.set(false);
        }
    });
    on_cleanup(move || {
        outside.remove();
        key.remove();
    });
    Effect::new(move |_| {
        capability.track();
        preview.set(None);
        open.set(false);
    });
    let commit = move |index: usize| {
        if let Some(value) =
            stops.with_untracked(|stops| stops.get(index).map(|value| txt(&value["id"]).to_owned()))
        {
            ui.level(value);
        }
        preview.set(None);
    };
    view! {
        <Show when=move ||stops.with(|stops|stops.len()>1)>
            <div class="reasoning-control" node_ref=root>
                <button class="control-button reasoning-trigger" title=move ||ui.lang.t("选择思考强度")
                    aria-label=move ||ui.lang.format("选择思考强度 · {0}",&[&displayed()])
                    disabled=move ||ui.busy() aria-expanded=move ||aria(open.get())
                    on:click=move |_|open.update(|open|*open=!*open)>
                    <span>{move ||ui.lang.t("思考强度")}</span><strong>{displayed}</strong>{icon("down")}
                </button>
                <section class="popover reasoning-popover" class:extended=move ||stops.with(|v|v.len()>6) aria-label=move ||ui.lang.t("思考强度选项") inert=move ||!open.get()>
                    <div class="reasoning-slider">
                        <header><span>{move ||ui.lang.t("思考强度")}</span><strong>{displayed}</strong></header>
                        <div class="reasoning-track" data-dragging=move ||preview.get().is_some().to_string()
                            style:--reasoning-progress=move ||
                                (index() as f64/stops.with(|stops|(stops.len()-1).max(1)) as f64).to_string()>
                            <span class="reasoning-fill" aria-hidden="true"></span>
                            <div class="reasoning-dots" aria-hidden="true">{move ||(0..stops.with(|stops|stops.len()))
                                .map(|position|view!{<i data-filled=move ||(position<index()).to_string()></i>}).collect_view()}</div>
                            <input type="range" min="0" max=move ||stops.with(|stops|stops.len()-1) step="1"
                                prop:value=move ||index().to_string()
                                aria-label=move ||ui.lang.t("思考强度") aria-valuetext=displayed
                                aria-description=move ||{
                                    let labels=stops.with(|stops|stops.iter().map(|v|if ui.harness.get()=="codex" {
                                        ui.lang.effort(txt(&v["id"]),txt(&v["label"]))
                                    }else{txt(&v["label"]).to_owned()}).collect::<Vec<_>>().join(if ui.lang.0.get(){", "}else{"、"}));
                                    ui.lang.format("可选档位 {0}。auto 使用连接设置或 Harness 默认值。",&[&labels])
                                }
                                disabled=move ||ui.busy()
                                on:input=move |e|preview.set(event_target_value(&e).parse().ok())
                                on:change=move |e|if let Ok(index)=event_target_value(&e).parse(){commit(index);}
                                on:pointercancel=move |_|preview.set(None)/>
                        </div>
                        <div class="reasoning-stops">{move ||stops.with(|values|values.iter().enumerate().map(|(i,v)|{
                            let label=ui.lang.effort(txt(&v["id"]),txt(&v["label"]));
                            let hint=match (ui.harness.get().as_str(),txt(&v["id"])) {
                                ("codex","ultra")=>ui.lang.t("自动分派子任务，适合复杂工作"),
                                ("codex","persistent")=>ui.lang.t("持续推进需要长时间执行的任务"),
                                _=>label.clone(),
                            };
                            view!{<button title=hint aria-pressed=move ||aria(index()==i) disabled=move ||ui.busy() on:click=move |_|commit(i)>{label}</button>}
                        }).collect_view())}</div>
                    </div>
                </section>
            </div>
        </Show>
    }
}

#[derive(Clone, Default)]
struct Commands {
    values: Option<Vec<Value>>,
    loading: bool,
    error: String,
    loaded_at: f64,
}

fn prefix(text: &str) -> Option<&str> {
    let value = text.strip_prefix('/')?;
    value
        .chars()
        .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | ':' | '.' | '-'))
        .then_some(value)
}

#[component]
fn CommandInput(ui: Ui) -> impl IntoView {
    let input = NodeRef::<html::Textarea>::new();
    let focused = RwSignal::new(false);
    let dismissed = RwSignal::new(false);
    let active = RwSignal::new(0usize);
    let cache = RwSignal::new(HashMap::<String, Commands>::new());
    let scope = move || {
        let harness = ui.harness.get();
        let workspace = ui.workspace.get();
        let model = ui.model();
        let id = ui.selected.get();
        let binding = ui.chat()["bindings"][&harness]["sessionId"].clone();
        let config = ui
            .boot
            .with(|boot| engine_config(&boot["settings"], &harness).clone());
        let key = json!([harness, project_key(&workspace), model, binding, config]).to_string();
        (
            key,
            json!({"harness":harness,"workspace":workspace,"modelId":model,"id":id}),
        )
    };
    let opened = move || {
        focused.get()
            && !dismissed.get()
            && ui.ready.get()
            && !ui.busy()
            && prefix(&ui.draft().text).is_some()
    };
    let entry = move || {
        let key = scope().0;
        cache.with(|cache| cache.get(&key).cloned().unwrap_or_default())
    };
    let fetch = move || {
        let (key, params) = scope();
        if cache.with_untracked(|cache| cache.get(&key).is_some_and(|entry| entry.loading)) {
            return;
        }
        cache.update(|cache| {
            if cache.len() >= 24 {
                if let Some(old) = cache
                    .iter()
                    .filter(|(_, row)| !row.loading)
                    .min_by(|a, b| a.1.loaded_at.total_cmp(&b.1.loaded_at))
                    .map(|(key, _)| key.clone())
                {
                    cache.remove(&old);
                }
            }
            cache.entry(key.clone()).or_default().loading = true;
        });
        spawn_local(async move {
            let result = super::bridge::action("listCommands", params).await;
            cache.update(|cache| {
                let row = cache.entry(key).or_default();
                row.loading = false;
                row.loaded_at = js_sys::Date::now();
                match result {
                    Ok(rows) => {
                        row.values = Some(items(&rows).to_vec());
                        row.error.clear();
                    }
                    Err(error) => row.error = error,
                }
            });
        });
    };
    Effect::new(move |_| {
        if opened() {
            scope();
            let loaded = untrack(entry);
            if !loaded.loading && js_sys::Date::now() - loaded.loaded_at > 300_000.0 {
                untrack(fetch);
            }
        }
    });
    let matches = move || {
        let draft = ui.draft();
        let prefix = prefix(&draft.text).unwrap_or_default().to_lowercase();
        entry()
            .values
            .unwrap_or_default()
            .into_iter()
            .filter(|row| txt(&row["name"]).to_lowercase().starts_with(&prefix))
            .collect::<Vec<_>>()
    };
    let choose = move |row: Value| {
        let value = format!(
            "/{}{}",
            txt(&row["name"]),
            if maybe(&row["inputHint"]).is_some() {
                " "
            } else {
                ""
            }
        );
        ui.edit_draft(|draft| draft.text = value);
        dismissed.set(true);
        if let Some(node) = input.get_untracked() {
            let _ = node.focus();
        }
    };
    view! {
        <Show when=opened>
            <div class="slash-menu">
                <header>{move ||brand(&ui.harness.get())}<strong>{move ||name(&ui.harness.get())}</strong>
                    <span>{move ||ui.lang.t("斜杠命令")}</span>
                    <button class="icon-button" aria-label=move ||ui.lang.t("刷新斜杠命令") title=move ||ui.lang.t("刷新斜杠命令")
                        disabled=move ||entry().loading on:mousedown=move |e|e.prevent_default() on:click=move |_|fetch()>{icon("refresh")}</button>
                </header>
                {move ||{
                    let catalog=entry();
                    let options=matches();
                    if !options.is_empty(){
                        return view!{<div id="slash-options" role="listbox" aria-label=move ||ui.lang.t("斜杠命令")>
                            {options.into_iter().enumerate().map(|(index,row)|{
                                let label=format!("/{}",txt(&row["name"]));
                                let hint=txt(&row["inputHint"]).to_owned();
                                let detail=txt(&row["description"]).to_owned();
                                view!{<div role="option" aria-selected=move ||aria(active.get()==index)
                                    on:mousemove=move |_|active.set(index) on:mousedown=move |e|e.prevent_default()
                                    on:click=move |_|choose(row.clone())>
                                    <span><strong>{label}</strong><code>{hint}</code></span><small>{move ||ui.lang.t(&detail)}</small>
                                </div>}
                            }).collect_view()}
                        </div>}.into_any();
                    }
                    let label=if !catalog.error.is_empty(){catalog.error}else if catalog.loading||catalog.values.is_none(){"正在读取命令…".to_owned()}
                        else{"没有匹配的命令".to_owned()};
                    view!{<p role="status">{ui.lang.t(&label)}</p>}.into_any()
                }}
            </div>
        </Show>
        <textarea node_ref=input rows="1" on:paste=move |event|super::timeline::paste(ui,event) readonly=move ||!ui.ready.get()
            aria-label=move ||ui.lang.t("任务输入") placeholder=move ||ui.lang.t("和 EntroTect 一起工作")
            title=move ||ui.lang.t("Enter 发送 · Shift + Enter 换行 · 输入 / 查看命令")
            prop:value=move ||ui.draft().text
            on:focus=move |_|{focused.set(true);dismissed.set(false);}
            on:blur=move |_|focused.set(false)
            on:input=move |event|{
                let value=event_target_value(&event);
                // Prepare only on the first keystroke. No draft text crosses the bridge.
                if ui.harness.get_untracked()=="deepseek" && !value.is_empty()
                    && !value.starts_with('/') && untrack(||ui.draft().text.is_empty() && !ui.busy()) {
                    let model=untrack(||ui.model());
                    if api_selection(&model).is_some() {
                        let params=json!({"id":ui.selected.get_untracked(),"workspace":ui.workspace.get_untracked(),
                            "modelId":model,"level":ui.draft_level.get_untracked()});
                        spawn_local(async move {let _=call("runtime:prepareDeepSeek",params).await;});
                    }
                }
                ui.edit_draft(|draft|draft.text=value);dismissed.set(false);active.set(0);
            }
            on:keydown=move |event|{
                if event.is_composing(){return;}
                let key=event.key();
                if opened() {
                    if key=="Escape"{event.prevent_default();dismissed.set(true);return;}
                    let options=matches();
                    if !options.is_empty() && matches!(key.as_str(),"ArrowUp"|"ArrowDown"){
                        event.prevent_default();
                        active.update(|index|*index=(*index+if key=="ArrowUp"{options.len()-1}else{1})%options.len());
                        return;
                    }
                    if let Some(option)=options.get(active.get_untracked()).or_else(|| options.first()) {
                        let command=txt(&option["name"]);
                        let draft=ui.draft().text;
                        if !event.shift_key()&&(key=="Tab" || key=="Enter"&&prefix(&draft)!=Some(command)){
                            event.prevent_default();choose(option.clone());return;
                        }
                    }
                }
                if key=="Enter"&&!event.shift_key(){event.prevent_default();ui.send();}
            }></textarea>
    }
}

pub fn money(value: &Value) -> String {
    let amount = txt(&value["amount"]);
    let sign = if amount.starts_with('-') { "-" } else { "" };
    let unsigned = amount.trim_start_matches(['-', '+']);
    let (whole, frac) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if !frac.bytes().all(|ch| ch.is_ascii_digit()) || !whole.bytes().all(|ch| ch.is_ascii_digit()) {
        return amount.into();
    }
    let hundredths = frac
        .bytes()
        .take(2)
        .chain(std::iter::repeat(b'0'))
        .take(2)
        .fold(0u32, |value, ch| value * 10 + u32::from(ch - b'0'));
    let hundredths =
        hundredths + u32::from(frac.as_bytes().get(2).is_some_and(|digit| *digit >= b'5'));
    if let Ok(base) = whole.parse::<u128>() {
        if let Some(base) = base.checked_add((hundredths / 100).into()) {
            return format!(
                "{} {sign}{base}.{:02}",
                txt(&value["currency"]),
                hundredths % 100
            );
        }
    }
    format!("{} {amount}", txt(&value["currency"]))
}

pub fn request_usage(ui: Ui, refresh: bool) {
    let harness = ui.harness.get_untracked();
    let model = untrack(move || ui.model());
    spawn_local(async move {
        if let Ok(value) = call(
            "account:usage",
            json!({"harness":harness,"modelId":model,"refresh":refresh}),
        )
        .await
        {
            if ui.harness.get_untracked() == harness && untrack(move || ui.model()) == model {
                ui.usage.set(value);
            }
        }
    });
}

fn tokens(value: u64) -> String {
    let text = value.to_string();
    let mut formatted = String::new();
    for (i, digit) in text.chars().enumerate() {
        if i > 0 && (text.len() - i) % 3 == 0 {
            formatted.push(',');
        }
        formatted.push(digit);
    }
    formatted
}

#[component]
fn Usage(ui: Ui) -> impl IntoView {
    let dialog=NodeRef::<html::Dialog>::new();
    let points=RwSignal::new(Value::Null);
    let open = RwSignal::new("");
    let refresh_visible = move || {
        if ui.ready.get_untracked() && !document().hidden() {
            request_usage(ui, false);
        }
    };
    let periodic = set_interval_with_handle(refresh_visible, Duration::from_secs(180)).ok();
    let focused = window_event_listener(leptos::ev::focus, move |_| refresh_visible());
    on_cleanup(move || {
        if let Some(periodic) = periodic {
            periodic.clear();
        }
        focused.remove();
    });
    let selection = Memo::new(move |_| (ui.harness.get(), ui.model()));
    Effect::new(move |_| {
        let (harness, model) = selection.get();
        let ready = ui.ready.get();
        ui.boot.track();
        if ready {
            if ui
                .usage
                .with_untracked(|value| value["harness"] != harness || value["modelId"] != model)
            {
                ui.usage.set(Value::Null);
            }
            request_usage(ui, false);
        }
    });
    let context = move || ui.chat()["contextUsage"].clone();
    let remaining = move || {
        let context = context();
        let used = context["usedTokens"].as_f64()?;
        let total = context["windowTokens"].as_f64()?.max(1.);
        Some((100.0 * (1.0 - used / total)).clamp(0., 100.).floor() as u32)
    };
    let outside = window_event_listener(leptos::ev::pointerdown, move |event| {
        if event
            .target()
            .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
            .is_some_and(|target| target.closest(".composer-usage").ok().flatten().is_none())
        {
            open.set("");
        }
    });
    on_cleanup(move || outside.remove());
    view! {
        <super::timeline::Timeline ui dialog points/>
        <div class="composer-usage">
            {[("showTokenSpeed","tokensPerSecond","输出速度","activity"),("showCacheHitRate","cacheHitPercent","缓存命中率","layers")].into_iter().map(|(key,field,label,symbol)|view!{
                <Show when=move ||ui.boot.with(|b|b["settings"][key]!=false)>
                    <span class="turn-metric" aria-label=move ||ui.lang.t(label)
                        title=move ||ui.lang.t(if field=="tokensPerSecond" {"本轮输出 token 数除以执行耗时。"}else{"本轮从缓存读取的输入 token 占全部输入的比例。"})>
                        {icon(symbol)}{move ||{
                            match ui.chat()["turnMetrics"][field].as_f64(){
                                Some(value) if field=="tokensPerSecond"=>format!("{value:.1} tok/s"),
                                Some(value)=>format!("{value:.1}%"),
                                None=>"—".into()
                            }
                        }}
                    </span>
                </Show>
            }).collect_view()}
            <button class="usage-chip context-usage-trigger" aria-label=move ||ui.lang.t("剩余上下文")
                aria-expanded=move ||aria(open.get()=="context") on:click=move |_|open.update(|value|*value=if *value=="context"{""}else{"context"})>
                <svg class="context-ring" viewBox="0 0 18 18" width="15" height="15" aria-hidden="true">
                    <circle cx="9" cy="9" r="6.4" fill="none" stroke="currentColor" stroke-width="2" pathLength="100"
                        stroke-dasharray=move ||remaining().map(|remaining|format!("{remaining} 100")).unwrap_or_else(||"10 6".into())/>
                </svg>
                <span>{move ||remaining().map(|value|ui.lang.format("上下文剩余 {0}",&[&format!("{value}%")]))
                    .unwrap_or_else(||ui.lang.t("上下文"))}</span>
            </button>
            <button class="usage-chip" title=move ||ui.lang.t("账户用量") aria-label=move ||ui.lang.t("套餐与 API 余额")
                aria-expanded=move ||aria(open.get()=="usage") on:click=move |_|{
                    open.update(|value|*value=if *value=="usage"{""}else{"usage"});
                    if open.get_untracked()=="usage"{request_usage(ui,false);}
                }>
                {icon("balance")}<span>{move ||ui.usage.with(|data| {
                    let plan=items(&data["plan"]["rows"]);
                    if let Some(row)=plan.iter().find(|row|row["name"]=="5 小时额度").or_else(||plan.first()){
                        if let Some(percent)=row["remainingPercent"].as_f64(){return format!("{} {}%",ui.lang.t(txt(&row["name"])),percent.floor());}
                    }
                    if let Some(row)=items(&data["balance"]["rows"]).first(){return money(row);}
                    ui.lang.t("用量")
                })}</span>
            </button>
            <Show when=move ||open.get()=="context">
                <section class="popover context-popover" aria-label=move ||ui.lang.t("上下文用量详情")>
                    <header><strong>{move ||ui.lang.t("上下文窗口")}</strong></header>
                    {move ||{
                        let value=context();
                        if let (Some(used),Some(window))=(value["usedTokens"].as_u64(),value["windowTokens"].as_u64()){
                            let remaining=window.saturating_sub(used);
                            view!{
                                <div class="context-remaining"><strong>{tokens(remaining)}</strong><span>" "{ui.lang.t("tokens 剩余")}</span></div>
                                <progress value=remaining max=window aria-label=ui.lang.t("剩余上下文比例")></progress>
                                <p>{format!("{} {} / {} tokens",ui.lang.t("已用"),tokens(used),tokens(window))}</p>
                            }.into_any()
                        }else{view!{<p>{ui.lang.t("当前模型还没有可用的会话用量。收到 Harness 报告后会显示剩余上下文。")}</p>}.into_any()}
                    }}
                    <super::timeline::Details ui open dialog points/>
                </section>
            </Show>
            <Show when=move ||open.get()=="usage">
                <section class="popover usage-popover" aria-label=move ||ui.lang.t("套餐与余额详情")>
                    <UsageDetails ui data=Signal::derive(move ||ui.usage.get())
                    refresh=Callback::new(move |_|request_usage(ui,true))/>
                    <button class="usage-settings-link" on:click=move |_|{open.set("");ui.settings.set("usage".into());}>
                        {move ||ui.lang.t("用量设置")}{icon("external")}
                    </button>
                </section>
            </Show>
        </div>
    }
}

#[component]
pub fn UsageDetails(ui: Ui, data: Signal<Value>, refresh: Callback<()>) -> impl IntoView {
    view! {
        <div class="usage-details">
            <header><strong>{move ||format!("{} {}",name(txt(&data.get()["harness"])),ui.lang.t("用量"))}</strong>
                <button class="icon-button" title=move ||ui.lang.t("刷新用量") on:click=move |_|refresh.run(())>{icon("refresh")}</button>
            </header>
            <section class="usage-group" aria-label=move ||ui.lang.t("套餐用量")>
                <h3>{move ||ui.lang.t("套餐用量")}</h3>
                {move ||{
                    let data=data.get();let rows=items(&data["plan"]["rows"]);
                    if rows.is_empty(){return view!{<p>{ui.lang.t(maybe(&data["plan"]["detail"]).unwrap_or("点击刷新读取账户用量。"))}</p>}.into_any();}
                    rows.iter().map(|row|{
                        let title=ui.lang.t(txt(&row["name"]));
                        let percent=row["remainingPercent"].as_f64().unwrap_or_default().clamp(0.,100.);
                        let reset=row["resetAt"].as_f64().filter(|value|*value>0.0);
                        view!{<div class="quota-row"><div><span>{title.clone()}</span><strong>{format!("{} {}%",ui.lang.t("剩余"),percent.floor())}</strong></div>
                            <progress value=percent max="100" aria-label=ui.lang.format("{0}剩余比例",&[&title])></progress>
                            {reset.map(|time|{
                                let date=js_sys::Date::new(&time.into());
                                view!{<small>{format!("{}/{} {:02}:{:02} {}",date.get_month()+1,date.get_date(),date.get_hours(),date.get_minutes(),ui.lang.t("重置"))}</small>}
                            })}
                        </div>}
                    }).collect_view().into_any()
                }}
            </section>
            <section class="usage-group" aria-label=move ||ui.lang.t("账户余额")>
                <h3>{move ||ui.lang.t("API 余额")}</h3>
                {move ||{
                    let data=data.get();let rows=items(&data["balance"]["rows"]);
                    if rows.is_empty(){return view!{<p>{ui.lang.t(txt(&data["balance"]["detail"]))}</p>}.into_any();}
                    rows.iter().map(|row|view!{<div class="wallet-row"><span>{ui.lang.t(txt(&row["name"]))}</span><strong>{money(row)}</strong></div>})
                        .collect_view().into_any()
                }}
            </section>
            <Show when=move ||maybe(&data.get()["consoleUrl"]).is_some()>
                <button class="usage-settings-link" on:click=move |_|{
                    let url=data.get_untracked()["consoleUrl"].clone();
                    ui.act(async move{call("link:open",json!({"url":url})).await?;Ok(())});
                }>{move ||ui.lang.t("供应商控制台")}{icon("external")}</button>
            </Show>
        </div>
    }
}

mod bridge;
mod chat;
mod timeline;
mod dialogs;
mod i18n;
mod inspector;
mod layout;
mod projects;
mod settings;
mod state;

use bridge::{call, subscribe};
use i18n::Language;
use leptos::{prelude::*, task::spawn_local};
use serde_json::json;
use state::{name, txt, Ui};
use wasm_bindgen::JsCast;
use web_sys::{Event, KeyboardEvent};

pub fn mount() {
    bridge::expose();
    leptos::mount::mount_to_body(|| {
        let ui = Ui::new();
        Effect::new(move |_| ui.sync_appearance());
        let keyboard = window_event_listener(leptos::ev::keydown, move |event: KeyboardEvent| {
            let key = event.key().to_ascii_lowercase();
            if key == "escape" && !ui.modal.get_untracked().is_empty() {
                event.prevent_default();
                event.stop_immediate_propagation();
                ui.modal.set(String::new());
                return;
            }
            if !event.ctrl_key()
                || !ui.settings.get_untracked().is_empty()
                || !ui.modal.get_untracked().is_empty()
                || ui.pending.get_untracked()
            {
                return;
            }
            match key.as_str() {
                "n" => {
                    event.prevent_default();
                    ui.new_chat(None, None);
                }
                "k" => {
                    event.prevent_default();
                    ui.modal.set("jump".into());
                }
                _ => {}
            }
        });
        on_cleanup(move || keyboard.remove());
        let resize = window_event_listener(leptos::ev::resize, move |_| {
            spawn_local(async move {
                if let Ok(value) = call("window:isMaximized", json!({})).await {
                    ui.maximized.set(value == true);
                }
            });
        });
        on_cleanup(move || resize.remove());
        if let Ok(Some(media)) = window().match_media("(prefers-color-scheme: dark)") {
            let listener = wasm_bindgen::closure::Closure::<dyn Fn(Event)>::new(move |_| {
                let colors = ui.colors.get_untracked();
                if colors.0 == "system" {
                    ui.colors.set(colors);
                }
            });
            if media
                .add_event_listener_with_callback("change", listener.as_ref().unchecked_ref())
                .is_ok()
            {
                // The desktop root and its system theme listener share the window lifetime.
                listener.forget();
            }
        }
        spawn_local(async move {
            if let Ok(locale) = call("language:system", json!({})).await {
                ui.system_language.set(txt(&locale).to_owned());
            }
            match subscribe("entrotect:event", move |event| ui.event(event)).await {
                Ok(events) => std::mem::forget(events),
                Err(error) => ui.error.set(error),
            }
            if let Ok(events) =
                subscribe("entrotect:browser", move |event| ui.browser.set(event)).await
            {
                std::mem::forget(events);
            }
            if let Err(error) = ui.load(true).await {
                ui.error.set(error);
            }
            if let Ok(status) = call("app:updateStatus", json!({})).await {
                ui.app_update.set(status);
            }
        });
        view! {
            <div class="app rust-desktop">
                <TitleBar ui/>
                <div class="desktop-shell">
                    <nav class="app-rail" aria-label=move || ui.lang.t("桌面导航")>
                        <button class="rail-button" class:selected=move || ui.settings.get().is_empty()
                            title=move || ui.lang.t("工作区") on:click=move |_| {ui.settings.set(String::new());ui.left.set(true);}>
                            {icon("home")}
                        </button>
                        <button class="rail-button" title=move || ui.lang.t("新建或打开项目")
                            disabled=move || !ui.ready.get() || !ui.settings.get().is_empty()
                            on:click=move |_| ui.modal.set("project".into())>{icon("folder-plus")}</button>
                        <div class="rail-spacer"></div>
                        <Show when=move || !ui.left.get() || !ui.settings.get().is_empty()>
                            <UpdateReminder ui compact=true/>
                        </Show>
                        <button class="rail-button" class:selected=move || !ui.settings.get().is_empty()
                            title=move || ui.lang.t("设置与连接") disabled=move || !ui.ready.get()
                            on:click=move |_| ui.settings.set("general".into())>{icon("settings")}</button>
                    </nav>
                    <div class="desktop-stage">
                        <layout::Workspace ui/>
                        <Show when=move || !ui.settings.get().is_empty() && ui.ready.get()>
                            <settings::Settings ui/>
                        </Show>
                    </div>
                </div>
                <dialogs::Dialogs ui/>
            </div>
        }
    });
}

fn window_call(ui: Ui, method: &'static str) {
    ui.act(async move {
        if method == "window:close" {
            let _ = ui.flush_latest_board().await;
        }
        let value = call(method, json!({})).await?;
        if let Some(value) = value.as_bool() {
            ui.maximized.set(value);
        }
        Ok(())
    });
}

#[component]
fn TitleBar(ui: Ui) -> impl IntoView {
    let label = move || {
        ui.lang.t(if ui.maximized.get() {
            "还原窗口"
        } else {
            "最大化"
        })
    };
    view! {
        <div class="titlebar" data-tauri-drag-region=""
            on:dblclick=move |event| {
                if event.target().and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                    .is_some_and(|target| target.closest(".window-controls").ok().flatten().is_none()) {
                    window_call(ui, "window:toggleMaximize");
                }
            }>
            <div class="brand" data-tauri-drag-region="">
                <span class="brand-icon" data-tauri-drag-region="">{logo()}</span><strong data-tauri-drag-region="">"EntroTect"</strong>
            </div>
            <div class="window-controls">
                <button class="window-control" aria-label=move || ui.lang.t("最小化")
                    title=move || ui.lang.t("最小化") on:click=move |_| window_call(ui,"window:minimize")>{icon("minimize")}</button>
                <button class="window-control" aria-label=label title=label aria-pressed=move ||aria(ui.maximized.get())
                    on:click=move |_| window_call(ui,"window:toggleMaximize")>
                    {move || icon(if ui.maximized.get() { "restore" } else { "maximize" })}
                </button>
                <button class="window-control window-close" aria-label=move || ui.lang.t("关闭窗口")
                    title=move || ui.lang.t("关闭窗口") on:click=move |_| window_call(ui,"window:close")>{icon("x")}</button>
            </div>
        </div>
    }
}

#[component]
pub fn UpdateReminder(ui: Ui, compact: bool) -> impl IntoView {
    let title = move || {
        ui.app_update.with(|status| {
            ui.lang.t(match txt(&status["state"]) {
                "ready" => "更新已就绪",
                "installing" => "正在安装更新",
                "error" => "更新暂未完成",
                _ => "正在下载更新",
            })
        })
    };
    let progress = move || {
        ui.app_update.with(|status| {
            let total = status["total"].as_f64()?;
            (status["state"] == "downloading" && total > 0.0).then(|| {
                (100.0 * status["downloaded"].as_f64().unwrap_or_default() / total)
                    .round()
                    .clamp(0., 100.) as u32
            })
        })
    };
    let detail = move || {
        let version = ui
            .app_update
            .with(|status| txt(&status["available"]).to_owned());
        if let Some(progress) = progress() {
            format!("v{version} · {progress}%")
        } else {
            format!("v{version}")
        }
    };
    view! {
        <Show when=move || ui.app_update.with(app_update_ready)>
            <button class=if compact {"rail-button update-rail-button"}else{"app-update-reminder"}
                title=move ||format!("{} · {}",title(),detail())
                aria-label=move ||ui.lang.format("{0}，{1}，查看更新日志",&[&title(),&detail()])
                on:click=move |_| ui.modal.set("updates".into())>
                {icon("download")}
                {(!compact).then(||view!{
                    <span class="update-reminder-copy"><strong>{title}</strong><small>{detail}</small>
                        {move ||progress().map(|percent|view!{<span class="update-reminder-track" aria-hidden="true">
                            <span style:width=format!("{percent}%")></span>
                        </span>})}
                    </span>{icon("chevron")}
                })}
            </button>
        </Show>
    }
}

fn choose_workspace(ui: Ui) {
    let id = ui.selected.get_untracked();
    if id.is_empty() {
        ui.modal.set("project".into());
        return;
    }
    if ui.busy() {
        return;
    }
    ui.pending.set(true);
    spawn_local(async move {
        let result = async {
            let path = bridge::action("chooseDirectory", json!({})).await?;
            if path.is_string() {
                let chat =
                    call("conversation:workspace", json!({"id":id,"workspace":path})).await?;
                ui.workspace.set(txt(&chat["workspace"]).into());
                ui.preview.set(serde_json::Value::Null);
                ui.upsert(chat);
            }
            Ok::<(), String>(())
        }
        .await;
        if let Err(error) = result {
            ui.error.set(error);
        }
        ui.pending.set(false);
    });
}

fn app_update_ready(status: &serde_json::Value) -> bool {
    !txt(&status["available"]).is_empty()
        && matches!(
            txt(&status["state"]),
            "ready" | "downloading" | "installing" | "error"
        )
}

fn aria(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}

fn engine_brand(engine: &str) -> (&'static str, &'static str) {
    match engine {
        "deepseek" => ("deepseek-harness", "deepseek-harness.svg"),
        "zcode" => ("zcode", "zcode.png"),
        "kimi" => ("kimi", "kimi.png"),
        "opencode" => ("opencode", "opencode.svg"),
        "codex" => ("codex", "codex.png"),
        "deepseek-model" => ("deepseek", "deepseek.ico"),
        "zai" => ("glm", "zai.svg"),
        _ => ("", ""),
    }
}

fn brand(engine: &str) -> impl IntoView + use<> {
    let (id, image) = engine_brand(engine);
    if image.is_empty() {
        return icon("layers").into_any();
    }
    view! {<span class="engine-icon"><img data-brand=id src=format!("/brands/{image}") alt="" draggable="false"/></span>}.into_any()
}

fn provider_brand(preset: &str, label: &str) -> impl IntoView + use<> {
    let engine = match preset {
        "deepseek" => "deepseek-model",
        "openai" => "codex",
        "moonshot" => "kimi",
        value if value.starts_with("zai") || value.starts_with("bigmodel") => "zai",
        _ => "",
    };
    if engine.is_empty() {
        let initial = label
            .chars()
            .next()
            .map(|character| character.to_uppercase().to_string());
        view! {<span class="provider-initial">{initial}</span>}.into_any()
    } else {
        brand(engine).into_any()
    }
}

fn logo() -> impl IntoView {
    view! {
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true">
            <path d="M5 5h14v3H8v3h8v3H8v2h11v3H5z" fill="currentColor"/>
        </svg>
    }
}

fn icon(kind: &'static str) -> impl IntoView {
    // These match the outline icons already used in the desktop action buttons.
    let path = match kind {
        "x" => "M6 6l12 12M18 6 6 18", "minimize" => "M5 12h14",
        "maximize" => "M5 5h14v14H5z", "restore" => "M8 8h11v11H8zM15 5H5v10",
        "left-open" => "M3 4h18v16H3zM9 4v16m4-11 3 3-3 3",
        "left-close" => "M3 4h18v16H3zM9 4v16m7-11-3 3 3 3",
        "right-open" => "M3 4h18v16H3zM15 4v16m-4-11-3 3 3 3",
        "right-close" => "M3 4h18v16H3zM15 4v16m-7-11 3 3-3 3",
        "home" => "m3 11 9-8 9 8v9h-6v-6H9v6H3z",
        "folder" => "M3 5h6l2 2h10v12H3z",
        "folder-open" => "M3 18V5h6l2 2h9v4m-17 7h16l3-8H6z",
        "forward" => "M5 12h14m-6-6 6 6-6 6",
        "fold-all" => "M4 14V4h10M8 8h12v12H8zm3 6h6",
        "hide-list" => "M3 4h18v16H3zM3 10h18m-12 6 3-3 3 3",
        "show-list" => "M3 4h18v16H3zM3 10h18m-12 3 3 3 3-3",
        "expand" => "M4 10V4h6m4 0h6v6m0 4v6h-6m-4 0H4v-6",
        "folder-plus" => "M3 5h6l2 2h10v12H3zM12 10v6m-3-3h6",
        "settings" => "M4 7h3m4 0h9M4 17h9m4 0h3M7 7a2 2 0 1 0 4 0 2 2 0 1 0-4 0m6 10a2 2 0 1 0 4 0 2 2 0 1 0-4 0",
        "edit" => "M3 17v4h4L20 8l-4-4zM13 7l4 4", "dot" => "M12 12h.01",
        "chevron" => "m9 6 6 6-6 6", "down" => "m6 9 6 6 6-6", "up" => "M12 20V4m-6 6 6-6 6 6",
        "back" => "M19 12H5m6-6-6 6 6 6", "plus" => "M12 5v14M5 12h14",
        "square" => "M7 7h10v10H7z", "terminal" => "m4 6 6 6-6 6m8 0h8",
        "activity" => "M2 12h4l3-8 4 16 3-8h6", "check" => "m5 12 5 5L20 7",
        "shield" => "M12 22s7-3.4 7-9V5l-7-3-7 3v8c0 5.6 7 9 7 9z",
        "permission-ask" => "M7 10V7a5 5 0 0 1 10 0v3M5 10h14v11H5zM12 14v3",
        "permission-auto" => "M12 22s7-3.4 7-9V5l-7-3-7 3v8c0 5.6 7 9 7 9zm-3-10 2 2 4-4",
        "permission-full" => "M7 10V7a5 5 0 0 1 9.6-2M5 10h14v11H5zM12 14v3",
        "permission-plan" => "M8 5H5v16h14V5h-3M8 3h8v4H8zm0 9h8m-8 4h5",
        "chart" => "M4 4v16h16M8 16v-4m4 4V7m4 9v-6m4 6V5",
        "search" => "M16 10a6 6 0 1 1-12 0 6 6 0 0 1 12 0zm-1 5 5 5",
        "file" => "M6 3h8l4 4v14H6zm8 0v5h4",
        "layers" => "m3 8 9-5 9 5-9 5zm0 4 9 5 9-5M3 16l9 5 9-5",
        "more" => "M5 12h.01M12 12h.01M19 12h.01",
        "globe" => "M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0zM3 12h18m-9-9c5 5 5 13 0 18-5-5-5-13 0-18",
        "external" => "M14 3h7v7m0-7L10 14m0-9H4v15h15v-6",
        "star" => "m12 3 2.75 5.7 6.25.9-4.5 4.4 1.05 6.2L12 17.25l-5.55 2.95 1.05-6.2L3 9.6l6.25-.9z",
        "pin" => "m15 4 5 5-4 2-2 4-5-5 4-2zM9 15l-5 5",
        "archive" => "M4 8h16v12H4zM3 4h18v4H3zm6 8h6",
        "git" => "M6 4v15m0-5c8 0 11-4 11-9M6 3h.01m11 0h.01M6 21h.01",
        "refresh" => "M20 8a8 8 0 0 0-14-2L3 9m0-5v5h5m-4 7a8 8 0 0 0 14 2l3-3m0 5v-5h-5",
        "download" => "M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4",
        "balance" => "M3 6h16v4M3 6v13h16v-5h-7v-4h9v4m-7-2h.01",
        "bolt" => "m13 2-9 12h7l-1 8 10-12h-7z",
        "spinner" => "M12 3a9 9 0 1 1-9 9",
        _ => "M4 5h16v12H9l-5 4z",
    };
    let class = match kind {
        "left-open" => "lucide lucide-panel-left-open",
        "right-open" => "lucide lucide-panel-right-open",
        "left-close" => "lucide lucide-panel-left-close",
        "right-close" => "lucide lucide-panel-right-close",
        "maximize" => "lucide lucide-square",
        "restore" => "lucide lucide-copy",
        "spinner" => "lucide spin",
        _ => "lucide",
    };
    view! {<svg class=class width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d=path/></svg>}
}

fn status(ui: Ui) -> String {
    let target = ui.switch_target.get();
    if !target.is_empty() {
        return ui.lang.format("正在切换到 {0}", &[name(&target)]);
    }
    let state = ui.chat();
    let label = match txt(&state["state"]) {
        "starting" => "正在启动",
        "running" => "正在工作",
        "waiting" => "等待你的回复",
        "stopping" => "正在暂停",
        "syncing" => "正在保存上下文",
        "error" => "需要处理",
        _ if ui.pending.get() => "正在准备",
        _ => "就绪",
    };
    ui.lang.t(label)
}

fn engine_title(engine: String, lang: Language) -> String {
    lang.format("配置 {0}", &[name(&engine)])
}

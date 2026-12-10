use super::{
    aria,
    bridge::{action, call},
    chat::markdown,
    icon,
    projects::{open_chat, project_chat},
    state::{file_name, items, maybe, name, txt, Ui, ENGINES},
};
use entrotect_core::project_key;
use leptos::{html, prelude::*, task::spawn_local};
use serde_json::{json, Value};
use std::collections::HashSet;
use wasm_bindgen::JsCast;

#[component]
pub fn Dialogs(ui: Ui) -> impl IntoView {
    let active_approval = Memo::new(move |_| {
        let id = ui.selected.get();
        ui.approvals
            .with(|rows| rows.iter().find(|row| row["conversationId"] == id).cloned())
    });
    view! {
        <Show when=move ||ui.modal.get()=="project"><ProjectDialog ui/></Show>
        <Show when=move ||ui.modal.get()=="context"><ContextDialog ui/></Show>
        <Show when=move ||ui.modal.get()=="logs">
            <div class="modal-backdrop" on:click=move |_|ui.modal.set(String::new())>
                <section class="context-modal logs-modal" role="dialog" aria-label=move ||ui.lang.t("执行器日志") on:click=move |e|e.stop_propagation()>
                    <header><div>{icon("terminal")}<strong>{move ||ui.lang.t("执行器日志")}</strong></div>
                        <button class="icon-button" title=move ||ui.lang.t("关闭日志") on:click=move |_|ui.modal.set(String::new())>{icon("x")}</button>
                    </header><pre>{move ||ui.logs.with(|rows|if rows.is_empty(){ui.lang.t("当前会话暂无诊断日志。")}else{rows.join("\n")})}</pre>
                </section>
            </div>
        </Show>
        <Show when=move ||ui.modal.get()=="updates"><UpdateLog ui/></Show>
        <Show when=move ||ui.modal.get()=="jump"><QuickJump ui/></Show>
        <Show when=move ||ui.note.with(Option::is_some)><NoteEditor ui/></Show>
        {move ||active_approval.get().map(|approval|view!{<Approval ui approval/>})}
    }
}

#[component]
pub fn WorkDialog(
    ui: Ui,
    title: &'static str,
    close: Callback<()>,
    children: Children,
) -> impl IntoView {
    let node = NodeRef::<html::Dialog>::new();
    Effect::new(move |_| {
        if let Some(node) = node.get() {
            let _ = node.show_modal();
        }
    });
    view! {
        <dialog class="work-dialog" node_ref=node aria-label=move ||ui.lang.t(title)
            on:cancel=move |event: web_sys::Event|{event.prevent_default();close.run(());}
            on:keydown=move |event: web_sys::KeyboardEvent|if event.key()=="Escape"{event.stop_propagation();}
            on:click=move |event|{
                if let (Some(el),Some(target))=(node.get_untracked(),event.target()){
                    if target.dyn_ref::<web_sys::Node>().is_some_and(|target|el.is_same_node(Some(target))){close.run(());}
                }
            }>
            <section><header><strong>{move ||ui.lang.t(title)}</strong>
                <button class="icon-button" aria-label="Esc" on:click=move |_|close.run(())>{icon("x")}</button></header>
                {children()}
            </section>
        </dialog>
    }
}

#[component]
fn ProjectDialog(ui: Ui) -> impl IntoView {
    let create = RwSignal::new(false);
    let open_folder = RwSignal::new(String::new());
    let parent_folder = RwSignal::new(String::new());
    let title = RwSignal::new(String::new());
    let engine = RwSignal::new(ui.harness.get_untracked());
    let pending = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let path = move || {
        if create.get() {
            parent_folder.get()
        } else {
            open_folder.get()
        }
    };
    let existing = move || {
        if create.get() {
            return None;
        }
        let key = project_key(&path());
        ui.boot
            .with(|boot| maybe(&boot["projectOrigins"][&key]).map(str::to_owned))
    };
    let chosen = move || existing().unwrap_or_else(|| engine.get());
    let valid = move || !path().is_empty() && (!create.get() || !title.get().trim().is_empty());
    let close = move || {
        if !pending.get_untracked() {
            ui.modal.set(String::new());
        }
    };
    let choose = move || {
        if pending.get_untracked() {
            return;
        }
        let target = if create.get_untracked() {
            parent_folder
        } else {
            open_folder
        };
        pending.set(true);
        error.set(String::new());
        spawn_local(async move {
            match action("chooseDirectory", json!({})).await {
                Ok(value) => {
                    if let Some(path) = value.as_str() {
                        target.set(path.into());
                    }
                }
                Err(problem) => error.set(problem),
            }
            pending.set(false);
        });
    };
    let submit = move || {
        if !valid() || pending.get_untracked() {
            return;
        }
        pending.set(true);
        error.set(String::new());
        let selected = chosen();
        let directory = path();
        let new = create.get_untracked();
        let title = title.get_untracked();
        spawn_local(async move {
            let result = async {
                let result = if new {
                    call(
                        "project:create",
                        json!({"parent":directory,"name":title,"preferredHarness":selected}),
                    )
                    .await?
                } else {
                    call(
                        "project:add",
                        json!({"workspace":directory,"preferredHarness":selected}),
                    )
                    .await?
                };
                let added = maybe(&result).ok_or("项目目录不可用")?.to_owned();
                ui.load(false).await?;
                ui.new_chat(Some(added), Some(selected));
                ui.left.set(true);
                ui.modal.set(String::new());
                Ok::<(), String>(())
            }
            .await;
            if let Err(problem) = result {
                let _ = error.try_set(problem);
            }
            let _ = pending.try_set(false);
        });
    };
    view! {
        <div class="modal-backdrop" on:click=move |_|close()>
            <section class="project-dialog" role="dialog" aria-modal="true" aria-labelledby="project-dialog-title"
                on:click=move |event|event.stop_propagation()>
                <header class="dialog-header">
                    <div>{icon("folder-plus")}<h2 id="project-dialog-title">{move ||ui.lang.t("添加项目")}</h2></div>
                    <button class="icon-button" title=move ||ui.lang.t("关闭项目窗口") disabled=move ||pending.get()
                        on:click=move |_|close()>{icon("x")}</button>
                </header>
                <form on:submit=move |event|{event.prevent_default();submit();}>
                    <div class="project-dialog-body">
                        <div class="segmented" aria-label=move ||ui.lang.t("项目类型")>
                            <button type="button" aria-pressed=move ||aria(!create.get()) disabled=move ||pending.get()
                                on:click=move |_|{create.set(false);error.set(String::new());}>{icon("folder-open")}{move ||ui.lang.t("打开目录")}</button>
                            <button type="button" aria-pressed=move ||aria(create.get()) disabled=move ||pending.get()
                                on:click=move |_|{create.set(true);error.set(String::new());}>{icon("folder-plus")}{move ||ui.lang.t("新建目录")}</button>
                        </div>
                        <Show when=move ||create.get()>
                            <label class="form-field">{move ||ui.lang.t("项目名称")}
                                <input autofocus prop:value=move ||title.get() disabled=move ||pending.get()
                                    placeholder=move ||ui.lang.t("例如 my-project") on:input=move |e|title.set(event_target_value(&e))/>
                            </label>
                        </Show>
                        <label class="form-field">{move ||ui.lang.t(if create.get(){"父目录"}else{"项目目录"})}
                            <div class="path-input">
                                <input readonly prop:value=path title=path placeholder=move ||ui.lang.t("从本机选择目录")/>
                                <button type="button" class="secondary-button" disabled=move ||pending.get()
                                    on:click=move |_|choose()>{icon("folder-open")}{move ||ui.lang.t("选择目录")}</button>
                            </div>
                        </label>
                        <label class="form-field">{move ||ui.lang.t("项目默认 Harness")}
                            <select prop:value=chosen disabled=move ||pending.get()||existing().is_some() on:change=move |e|engine.set(event_target_value(&e))>
                                {ENGINES.into_iter().map(|(id,name)|view!{<option value=id selected=move ||chosen()==id>{name}</option>}).collect_view()}
                            </select>
                        </label>
                        <Show when=move ||!error.get().is_empty()><div class="form-error" role="alert">{move ||ui.lang.t(&error.get())}</div></Show>
                    </div>
                    <footer class="dialog-footer">
                        <button type="button" class="secondary-button" disabled=move ||pending.get()
                            on:click=move |_|close()>{move ||ui.lang.t("取消")}</button>
                        <button class="primary-button" disabled=move ||!valid()||pending.get()>
                            {move ||ui.lang.t(if create.get(){"创建项目"}else{"打开项目"})}
                        </button>
                    </footer>
                </form>
            </section>
        </div>
    }
}

#[component]
fn ContextDialog(ui: Ui) -> impl IntoView {
    let content = RwSignal::new(Value::Null);
    let error = RwSignal::new(String::new());
    let id = ui.selected.get_untracked();
    spawn_local(async move {
        match call("conversation:context", json!({"id":id})).await {
            Ok(context) => {
                let _ = content.try_set(context);
            }
            Err(problem) => {
                let _ = error.try_set(problem);
            }
        }
    });
    view! {
        <div class="modal-backdrop" on:click=move |_|ui.modal.set(String::new())>
            <section class="context-modal" role="dialog" aria-label=move ||ui.lang.t("统一上下文") on:click=move |e|e.stop_propagation()>
                <header><div>{icon("file")}<strong>{move ||ui.lang.t("统一上下文")}</strong>
                    <span>{move ||ui.lang.format("修订 {0}",&[&ui.chat()["revision"].to_string()])}</span></div>
                    <button class="icon-button" title=move ||ui.lang.t("关闭上下文") on:click=move |_|ui.modal.set(String::new())>{icon("x")}</button>
                </header>
                <Show when=move ||!error.get().is_empty()><p role="alert">{move ||ui.lang.t(&error.get())}</p></Show>
                <Show when=move ||!content.with(Value::is_null)>
                    <p>{move ||content.with(|value|txt(&value["path"]).to_owned())}</p>
                    <pre>{move ||content.with(|value|serde_json::to_string_pretty(&value["canonical"]).unwrap_or_default())}</pre>
                </Show>
                <Show when=move ||content.with(Value::is_null)&&error.get().is_empty()><p role="status">{move ||ui.lang.t("正在读取上下文…")}</p></Show>
                <footer><span>{move ||ui.lang.t("完整归档与有效恢复上下文")}</span></footer>
            </section>
        </div>
    }
}

#[derive(Clone)]
enum Jump {
    New,
    Add,
    Settings,
    Project(String),
    Chat(String),
}

#[component]
fn QuickJump(ui: Ui) -> impl IntoView {
    let query = RwSignal::new(String::new());
    let index = RwSignal::new(0usize);
    let options = move || {
        let mut entries: Vec<(String, String, Jump)> = vec![
            (ui.lang.t("新对话"), ui.lang.t("操作"), Jump::New),
            (ui.lang.t("添加项目"), ui.lang.t("操作"), Jump::Add),
            (ui.lang.t("设置与连接"), ui.lang.t("操作"), Jump::Settings),
        ];
        let chats = ui.chats.get();
        let mut seen = HashSet::new();
        let base = ui.boot.with(|boot| items(&boot["projects"]).to_vec());
        for path in base
            .iter()
            .chain(chats.iter().map(|chat| &chat["workspace"]))
        {
            let path = txt(path);
            if !path.is_empty() && seen.insert(project_key(path)) {
                entries.push((
                    file_name(path).into(),
                    path.into(),
                    Jump::Project(path.into()),
                ));
            }
        }
        ui.board.with(|board| {
            for chat in &chats {
                let id = txt(&chat["id"]);
                let archived = board.archived.iter().any(|saved| saved == id);
                let detail = format!(
                    "{} · {}{}",
                    file_name(txt(&chat["workspace"])),
                    name(txt(&chat["harness"])),
                    if archived {
                        format!(" · {}", ui.lang.t("已归档"))
                    } else {
                        String::new()
                    }
                );
                entries.push((txt(&chat["title"]).into(), detail, Jump::Chat(id.into())));
            }
        });
        let query = query.get().trim().to_lowercase();
        entries
            .into_iter()
            .filter(|(name, detail, _)| format!("{name} {detail}").to_lowercase().contains(&query))
            .take(100)
            .collect::<Vec<_>>()
    };
    let select = move |jump: Jump| {
        ui.modal.set(String::new());
        match jump {
            Jump::New => ui.new_chat(None, None),
            Jump::Add => ui.modal.set("project".into()),
            Jump::Settings => ui.settings.set("general".into()),
            Jump::Project(path) => project_chat(ui, path),
            Jump::Chat(id) => open_chat(ui, id),
        }
    };
    view! {
        <WorkDialog ui title="快速跳转" close=Callback::new(move |_|ui.modal.set(String::new()))>
            <label class="jump-query">{icon("search")}
                <input autofocus aria-label=move ||ui.lang.t("快速跳转") prop:value=move ||query.get()
                    on:input=move |e|{query.set(event_target_value(&e));index.set(0);}
                    on:keydown=move |e|{
                        if e.is_composing(){return;}
                        let rows=options();
                        match e.key().as_str(){
                            "Enter"=>{e.prevent_default();if let Some((_,_,entry))=rows.get(index.get_untracked()){ select(entry.clone()); }}
                            "ArrowUp"=>{e.prevent_default();index.update(|index|*index=index.saturating_sub(1));}
                            "ArrowDown"=>{e.prevent_default();index.update(|index|*index=(*index+1).min(rows.len().saturating_sub(1)));}
                            _=>{}
                        }
                    }/>
            </label>
            <div class="jump-results">
                {move ||{
                    let rows=options();
                    if rows.is_empty(){return view!{<p>{ui.lang.t("没有匹配的项目或对话")}</p>}.into_any();}
                    rows.into_iter().enumerate().map(|(position,(title,detail,entry))|view!{
                        <button data-active=move ||(index.get()==position).to_string() on:click=move |_|select(entry.clone())>
                            <span>{title}<small>{detail}</small></span>{icon("chevron")}
                        </button>
                    }).collect_view().into_any()
                }}
            </div>
        </WorkDialog>
    }
}

#[component]
fn NoteEditor(ui: Ui) -> impl IntoView {
    let note = StoredValue::new(ui.note.get_untracked().unwrap_or_default());
    let text = RwSignal::new(note.with_value(|note| note.comment.clone()));
    let scope = ui.scope();
    let save = StoredValue::new(scope);
    let submit = move || {
        let comment = text.get_untracked().trim().to_owned();
        if comment.is_empty() {
            return;
        }
        let mut note = note.get_value();
        note.comment = comment;
        ui.update_board(|board| {
            let draft = board.drafts.entry(save.get_value()).or_default();
            if let Some(existing) = draft.notes.iter_mut().find(|entry| entry.id == note.id) {
                *existing = note;
            } else {
                draft.notes.push(note);
            }
            draft.submission = super::state::uuid();
        });
        ui.note.set(None);
    };
    view! {
        <WorkDialog ui title="批注" close=Callback::new(move |_|ui.note.set(None))>
            <small>{note.with_value(|note|if note.kind=="web"{note.path.clone()}else{file_name(&note.path).to_owned()})}</small>
            <pre>{note.with_value(|note|note.quote.clone())}</pre>
            <textarea autofocus aria-label=move ||ui.lang.t("批注意见") placeholder=move ||ui.lang.t("批注意见")
                prop:value=move ||text.get() on:input=move |e|text.set(event_target_value(&e))
                on:keydown=move |e|if e.ctrl_key()&&e.key()=="Enter"&&!e.is_composing(){submit();}></textarea>
            <footer><button class="primary-button" disabled=move ||text.get().trim().is_empty()
                on:click=move |_|submit()>{move ||ui.lang.t("保存到草稿")}</button></footer>
        </WorkDialog>
    }
}

#[component]
fn Approval(ui: Ui, approval: Value) -> impl IntoView {
    let body = txt(&approval["detail"]).to_owned();
    let title = txt(&approval["title"]).to_owned();
    let question = approval["kind"] == "question";
    let id = StoredValue::new(txt(&approval["id"]).to_owned());
    let answer = RwSignal::new(String::new());
    let pending = RwSignal::new(false);
    let respond = move |allow: bool| {
        pending.set(true);
        spawn_local(async move {
            let result = call(
                "approval:answer",
                json!({"id":id.get_value(),"allow":allow,"answer":answer.get_untracked()}),
            )
            .await;
            if let Err(error) = result {
                ui.error.set(error);
            }
            let _ = pending.try_set(false);
        });
    };
    view! {
        <div class="modal-backdrop">
            <section class="approval-modal" role="dialog" aria-modal="true" aria-label=move ||ui.lang.t(&title)>
                <h2>{move ||ui.lang.t(txt(&approval["title"]))}</h2><pre>{move ||ui.lang.t(&body)}</pre>
                {question.then(||view!{<textarea autofocus aria-label=move ||ui.lang.t("输入你的回答")
                    placeholder=move ||ui.lang.t("输入你的回答") prop:value=move ||answer.get()
                    on:input=move |e|answer.set(event_target_value(&e))></textarea>})}
                <footer>
                    <button class="secondary-button" disabled=move ||pending.get() on:click=move |_|respond(false)>{move ||ui.lang.t("拒绝 / 取消")}</button>
                    <button class="primary-button" disabled=move ||pending.get()||question&&answer.with(|s|s.trim().is_empty())
                        on:click=move |_|respond(true)>{move ||ui.lang.t(if question{"提交回答"}else{"仅允许本次"})}</button>
                </footer>
            </section>
        </div>
    }
}

#[component]
fn UpdateLog(ui: Ui) -> impl IntoView {
    let error = RwSignal::new(String::new());
    let check = move || {
        spawn_local(async move {
            match call("app:checkUpdate", json!({})).await {
                Ok(status) => ui.app_update.set(status),
                Err(problem) => {
                    let _ = error.try_set(problem);
                }
            }
        })
    };
    let install = move || {
        ui.act(async move {
            call("app:installUpdate", json!({})).await?;
            Ok(())
        })
    };
    let historical = move || {
        let source = if ui.lang.0.get() {
            include_str!("../../../../CHANGELOG.en.md")
        } else {
            include_str!("../../../../CHANGELOG.md")
        };
        markdown(source, &ui.lang.t("复制代码"))
    };
    let notes = move || {
        ui.app_update.with(|status| {
            let notes = txt(&status["notes"]);
            let (zh, en) = notes
                .split_once("<!-- entrotect:en -->")
                .unwrap_or((notes, ""));
            let content = if ui.lang.0.get() && !en.trim().is_empty() {
                en
            } else {
                zh
            };
            if content.trim().is_empty() {
                ui.lang.t("此版本暂无发布说明。")
            } else {
                markdown(content, &ui.lang.t("复制代码"))
            }
        })
    };
    view! {
        <WorkDialog ui title="更新日志" close=Callback::new(move |_|ui.modal.set(String::new()))>
            <div class="update-notes" on:click=move |event|super::chat::open_link(ui,event)>
                <p>{move ||ui.app_update.with(|s|ui.lang.format("当前版本 {0}",&[txt(&s["version"])]))}</p>
                <Show when=move ||ui.app_update.with(super::app_update_ready)
                    fallback=move ||view!{<div class="message-body" inner_html=historical></div>}>
                    <h3>{move ||ui.app_update.with(|s|format!("{}{}",ui.lang.t("新版 v"),txt(&s["available"])))}</h3>
                    <div class="message-body" inner_html=notes></div>
                    <details class="app-update-past"><summary>{move ||ui.lang.t("本地版本记录")}</summary>
                        <div class="message-body" inner_html=historical></div>
                    </details>
                </Show>
                <p>{move ||ui.app_update.with(|s|ui.lang.t(txt(&s["detail"])))}</p>
                <Show when=move ||!error.get().is_empty()><p role="alert">{move ||ui.lang.t(&error.get())}</p></Show>
            </div>
            <footer>
                <button class="secondary-button" disabled=move ||ui.app_update.get()["state"]=="checking" on:click=move |_|check()>{move ||ui.lang.t("检查更新")}</button>
                <Show when=move ||ui.app_update.get()["state"]=="ready">
                    <button class="primary-button" on:click=move |_|install()>{move ||ui.lang.t("安装更新并重启")}</button>
                </Show>
            </footer>
        </WorkDialog>
    }
}

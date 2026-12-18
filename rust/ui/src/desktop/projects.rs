use super::{
    aria, brand, icon,
    state::{file_name, is_busy, items, maybe, txt, Ui},
};
use entrotect_core::project_key;
use leptos::prelude::*;
use serde_json::Value;
use std::collections::HashSet;

pub fn project_harness(ui: Ui, workspace: &str) -> Option<String> {
    let key = project_key(workspace);
    ui.boot
        .with_untracked(|boot| maybe(&boot["projectOrigins"][&key]).map(str::to_owned))
}

pub fn project_chat(ui: Ui, workspace: String) {
    let harness = project_harness(ui, &workspace);
    ui.new_chat(Some(workspace), harness);
}

pub fn open_chat(ui: Ui, id: String) {
    if ui.pending.get_untracked() {
        return;
    }
    ui.pending.set(true);
    leptos::task::spawn_local(async move {
        if let Err(error) = ui.open_chat(id).await {
            ui.error.set(error);
        }
        ui.pending.set(false);
    });
}

#[derive(Clone, PartialEq)]
struct Group {
    key: String,
    path: String,
    ids: Vec<String>,
}

fn groups(ui: Ui) -> Vec<Group> {
    let mut groups = Vec::<Group>::new();
    let mut index = std::collections::HashMap::new();
    for path in ui.boot.with(|boot| {
        items(&boot["projects"])
            .iter()
            .filter_map(|path| path.as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    }) {
        let key = project_key(&path);
        if !index.contains_key(&key) {
            index.insert(key.clone(), groups.len());
            groups.push(Group {
                key,
                path,
                ids: vec![],
            });
        }
    }
    ui.board.with(|board| {
        ui.chats.with(|chats| {
            for chat in chats {
                let path = txt(&chat["workspace"]);
                let key = project_key(path);
                let group = *index.entry(key.clone()).or_insert_with(|| {
                    let position = groups.len();
                    groups.push(Group {
                        key,
                        path: path.into(),
                        ids: vec![],
                    });
                    position
                });
                let id = txt(&chat["id"]);
                if !board.archived.iter().any(|saved| saved == id) {
                    groups[group].ids.push(id.into());
                }
            }
        })
    });
    groups
}

#[component]
pub fn Projects(ui: Ui) -> impl IntoView {
    let query = RwSignal::new(String::new());
    let collapsed = RwSignal::new(HashSet::<String>::new());
    let archive = RwSignal::new(false);
    let menu = RwSignal::new(String::new());
    let waiting = RwSignal::new(true);
    let project_groups = Memo::new(move |_| groups(ui));
    let visible = Memo::new(move |_| {
        let query = query.get().trim().to_lowercase();
        if query.is_empty() {
            return project_groups.get();
        }
        let mut groups = project_groups.get();
        ui.chats.with(|chats| {
            groups.retain_mut(|group| {
                if group.path.to_lowercase().contains(&query) {
                    return true;
                }
                group.ids.retain(|id| {
                    chats.iter().any(|chat| {
                        chat["id"] == *id && txt(&chat["title"]).to_lowercase().contains(&query)
                    })
                });
                !group.ids.is_empty()
            })
        });
        groups
    });
    let flat = Memo::new(move |_| {
        let query = query.get().trim().to_lowercase();
        let archive = archive.get();
        ui.board.with(|board| {
            ui.chats.with(|chats| {
                chats
                    .iter()
                    .filter_map(|chat| {
                        let id = txt(&chat["id"]);
                        let archived = board.archived.iter().any(|value| value == id);
                        (archived == archive
                            && (query.is_empty()
                                || format!("{} {}", txt(&chat["title"]), txt(&chat["workspace"]))
                                    .to_lowercase()
                                    .contains(&query)))
                        .then(|| id.to_owned())
                    })
                    .collect::<Vec<_>>()
            })
        })
    });
    let management = move || !menu.get().is_empty();
    view! {
        <Show when=move ||!ui.approvals.with(Vec::is_empty)>
            <div class="pending-tasks">
                <button aria-expanded=move ||aria(waiting.get()) on:click=move |_|waiting.update(|open|*open=!*open)>
                    {move ||format!("{} · {}",ui.lang.t("待处理"),ui.approvals.with(Vec::len))}
                </button>
                <Show when=move ||waiting.get()>
                    {move ||ui.approvals.get().into_iter().filter_map(|approval|{
                        let id=txt(&approval["conversationId"]).to_owned();
                        let chat=ui.chats.with(|chats|chats.iter().find(|chat|chat["id"]==id).cloned())?;
                        let title=txt(&chat["title"]).to_owned();
                        let path=file_name(txt(&chat["workspace"])).to_owned();
                        let detail=txt(&approval["title"]).to_owned();
                        Some(view!{<button disabled=move ||ui.pending.get() on:click=move |_|open_chat(ui,id.clone())>
                            {brand(txt(&chat["harness"]))}<span>{title}<small>{move ||format!("{path} · {}",ui.lang.t(&detail))}</small></span>
                        </button>})
                    }).collect_view()}
                </Show>
            </div>
        </Show>
        <label class="search project-search">{icon("search")}
            <input placeholder=move ||ui.lang.t("搜索项目或对话") prop:value=move ||query.get() on:input=move |e|query.set(event_target_value(&e))/>
            <button type="button" title=move ||ui.lang.t("快速跳转") on:click=move |_|ui.modal.set("jump".into())>"Ctrl K"</button>
        </label>
        <div class="project-list-heading">
            <button aria-pressed=move ||aria(!archive.get()&&ui.board.with(|board|board.view=="projects"))
                on:click=move |_|{archive.set(false);ui.update_board(|board|board.view="projects".into());}>
                <strong>{move ||ui.lang.t("项目")}" "<span>{move ||project_groups.with(Vec::len)}</span></strong>
            </button>
            <button aria-pressed=move ||aria(!archive.get()&&ui.board.with(|board|board.view=="recent"))
                on:click=move |_|{archive.set(false);ui.update_board(|board|board.view="recent".into());}>{move ||ui.lang.t("最近")}</button>
            <button title=move ||ui.lang.t("已归档") aria-label=move ||ui.lang.t("已归档") aria-pressed=move ||aria(archive.get())
                on:click=move |_|archive.update(|archive|*archive=!*archive)>{icon("archive")}</button>
            <button class="icon-button" title=move ||ui.lang.t("添加项目") aria-label=move ||ui.lang.t("添加项目")
                disabled=move ||!ui.ready.get()||ui.pending.get() on:click=move |_|ui.modal.set("project".into())>{icon("folder-plus")}</button>
        </div>
        <div class="conversation-list project-list" aria-label=move ||ui.lang.t("项目列表")>
            <Show when=move ||!archive.get()&&query.get().is_empty()&&ui.board.with(|board|!board.pins.is_empty())>
                <section class="pinned-list"><h3>{icon("pin")}{move ||ui.lang.t("置顶")}</h3>
                    <For each=move ||ui.board.with(|board|board.pins.clone()) key=|pin|pin.clone()
                        children=move |pin|{
                            let from=pin.clone();let to=pin.clone();
                            let key=pin.clone();
                            let row=pin.clone();
                            let context=pin.clone();
                            view!{
                                <div draggable="true"
                                    on:dragstart=move |e: web_sys::DragEvent|if let Some(data)=e.data_transfer(){let _=data.set_data("application/entrotect-pin",&from);}
                                    on:dragover=move |e: web_sys::DragEvent|e.prevent_default()
                                    on:drop=move |e: web_sys::DragEvent|{
                                        e.prevent_default();
                                        if let Some(source)=e.data_transfer().and_then(|data|data.get_data("application/entrotect-pin").ok()){
                                            ui.update_board(|board|{
                                                let index=board.pins.iter().position(|pin|*pin==to).unwrap_or_default();
                                                if board.pins.iter().any(|pin|pin==&source){
                                                    board.pins.retain(|pin|pin!=&source);board.pins.insert(index.min(board.pins.len()),source);
                                                }
                                            });
                                        }
                                    }>
                                    {move ||{
                                        if let Some(project)=key.strip_prefix("project:"){
                                            let group=project_groups.with(|groups|groups.iter().find(|group|group.key==project).cloned());
                                            if let Some(group)=group {
                                                let title=file_name(&group.path).to_owned();
                                                let key=key.clone();let toggle=key.clone();let context=context.clone();
                                                return view!{
                                                    <button class="pinned-project" on:click=move |_|toggle_group(collapsed,&toggle)
                                                        on:contextmenu=move |e|{e.prevent_default();menu.set(context.clone());}>{icon("folder")}{title}</button>
                                                    <Show when=move ||!collapsed.with(|rows|rows.contains(&key))>
                                                        {group.ids.clone().into_iter().map(|id|view!{<ChatRow ui id menu/>}).collect_view()}
                                                    </Show>
                                                }.into_any();
                                            }
                                        }
                                        if ui.board.with(|board|board.archived.contains(&row)){return ().into_any();}
                                        view!{<ChatRow ui id=row.clone() menu/>}.into_any()
                                    }}
                                </div>
                            }
                        }/>
                </section>
            </Show>
            <Show when=move ||archive.get()||ui.board.with(|board|board.view=="recent") fallback=move ||view!{
                <For each=move ||visible.with(|rows|rows.iter().map(|row|row.key.clone()).collect::<Vec<_>>())
                    key=|key|key.clone() children=move |key|{
                        let group=Memo::new(move |_|visible.with(|groups|groups.iter().find(|group|group.key==key).cloned()));
                        view!{<ProjectGroup ui group query collapsed menu/>}
                    }/>
                <Show when=move ||visible.with(Vec::is_empty)>
                    <div class="empty-list project-list-empty">{icon("folder")}
                        <p>{move ||ui.lang.t(if query.get().is_empty(){"添加一个项目"}else{"没有匹配的项目或对话"})}</p>
                        <Show when=move ||query.get().is_empty()><span>{move ||ui.lang.t("按工作目录组织对话")}</span></Show>
                    </div>
                </Show>
            }>
                <For each=move ||flat.get() key=|id|id.clone() children=move |id|view!{<ChatRow ui id menu/>}/>
                <Show when=move ||flat.with(Vec::is_empty)>
                    <p class="project-no-conversations">{move ||ui.lang.t(if archive.get(){"没有已归档对话"}else{"还没有对话"})}</p>
                </Show>
            </Show>
        </div>
        <Show when=management><Management ui menu/></Show>
    }
}

fn toggle_group(collapsed: RwSignal<HashSet<String>>, key: &str) {
    collapsed.update(|rows| {
        if !rows.remove(key) {
            rows.insert(key.into());
        }
    });
}

#[component]
fn ProjectGroup(
    ui: Ui,
    group: Memo<Option<Group>>,
    query: RwSignal<String>,
    collapsed: RwSignal<HashSet<String>>,
    menu: RwSignal<String>,
) -> impl IntoView {
    let initial = group.get_untracked().unwrap_or(Group {
        key: String::new(),
        path: String::new(),
        ids: vec![],
    });
    let path = StoredValue::new(initial.path);
    let key = StoredValue::new(initial.key);
    let name = move || path.with_value(|path| file_name(path).to_owned());
    let opened =
        move || !query.get().is_empty() || !collapsed.with(|rows| rows.contains(&key.get_value()));
    let scope = move || format!("project:{}", key.get_value());
    let is_active = move || project_key(&ui.workspace.get()) == key.get_value();
    view! {
        <section class="project-group" aria-label=name>
            <div class="project-group-header" data-active=move ||is_active().to_string()
                on:contextmenu=move |e|{e.prevent_default();menu.set(scope());}>
                <button class="project-group-toggle" aria-label=move ||ui.lang.format("{0}项目 {1}",
                    &[&ui.lang.t(if opened(){"收起"}else{"展开"}),&name()])
                    aria-expanded=move ||aria(opened()) disabled=move ||!query.get().is_empty()
                    on:click=move |_|toggle_group(collapsed,&key.get_value())>{icon("chevron")}</button>
                <button class="project-group-name" title=move ||path.get_value()
                    aria-current=move ||is_active().then_some("location") disabled=move ||ui.pending.get()
                    on:click=move |_|{
                        collapsed.update(|set|{set.remove(&key.get_value());});
                        if !is_active()||ui.chat()["workspaceMissing"]==true{project_chat(ui,path.get_value());}
                    }>{icon("folder")}<span>{name}</span></button>
                <span class="project-group-count">{move ||group.with(|group|group.as_ref().map_or(0,|group|group.ids.len()))}</span>
                <button class="project-group-new" title=move ||ui.lang.t("在此项目开启对话")
                    aria-label=move ||ui.lang.format("在 {0} 中开启对话",&[&name()]) disabled=move ||ui.pending.get()
                    on:click=move |_|{
                        collapsed.update(|set|{set.remove(&key.get_value());});
                        project_chat(ui,path.get_value());
                    }>{icon("plus")}</button>
            </div>
            <Show when=opened>
                <div class="project-conversations">
                    <Show when=move ||ui.board.with(|board|board.drafts.contains_key(&scope()))>
                        <button class="recent-row" disabled=move ||ui.pending.get() on:click=move |_|project_chat(ui,path.get_value())>
                            {icon("edit")}{move ||ui.lang.t("新对话草稿")}
                        </button>
                    </Show>
                    <For each=move ||group.with(|group|group.as_ref().map(|group|group.ids.clone()).unwrap_or_default())
                        key=|id|id.clone() children=move |id|view!{<ChatRow ui id menu/>}/>
                    <Show when=move ||group.with(|group|group.as_ref().is_none_or(|group|group.ids.is_empty()))>
                        <p class="project-no-conversations">{move ||ui.lang.t("还没有对话")}</p>
                    </Show>
                </div>
            </Show>
        </section>
    }
}

#[component]
fn ChatRow(ui: Ui, id: String, menu: RwSignal<String>) -> impl IntoView {
    let id = StoredValue::new(id);
    let chat = Memo::new(move |_| {
        ui.chats.with(|chats| {
            chats
                .iter()
                .find(|chat| chat["id"] == id.get_value())
                .cloned()
                .unwrap_or(Value::Null)
        })
    });
    let title = move || chat.with(|chat| txt(&chat["title"]).to_owned());
    let selected = move || ui.selected.get() == id.get_value();
    view! {
        <Show when=move ||chat.with(|chat|!chat.is_null())>
            <button class="conversation-row" class:selected=selected title=title aria-label=title
                disabled=move ||ui.pending.get() aria-current=move ||selected().then_some("true")
                on:click=move |_|open_chat(ui,id.get_value())
                on:contextmenu=move |e|{e.prevent_default();menu.set(id.get_value());}
                on:keydown=move |e|if e.key()=="ContextMenu"||e.shift_key()&&e.key()=="F10"{e.prevent_default();menu.set(id.get_value());}>
                {move ||icon(if ui.board.with(|board|board.drafts.contains_key(&id.get_value())){"edit"}else{""})}
                <span>{title}</span>
                {move ||chat.with(|chat|if is_busy(chat){icon("spinner").into_any()}else{brand(txt(&chat["harness"])).into_any()})}
            </button>
        </Show>
    }
}

#[component]
fn Management(ui: Ui, menu: RwSignal<String>) -> impl IntoView {
    let menu_id = menu.get_untracked();
    let project = menu_id.starts_with("project:");
    let id = StoredValue::new(menu_id);
    let pinned = move || ui.board.with(|board| board.pins.contains(&id.get_value()));
    let archived = move || {
        ui.board
            .with(|board| board.archived.contains(&id.get_value()))
    };
    view! {
        <super::dialogs::WorkDialog ui title="管理项目或对话" close=Callback::new(move |_|menu.set(String::new()))>
            <div class="jump-results">
                {project.then(||view!{<button on:click=move |_|{
                    let target=id.get_value();
                    let key=target.trim_start_matches("project:");
                    let path=ui.boot.with_untracked(|boot|items(&boot["projects"]).iter().map(txt).find(|p|project_key(p)==key).map(str::to_owned))
                        .or_else(||ui.chats.with_untracked(|list|list.iter().map(|v|txt(&v["workspace"])).find(|p|project_key(p)==key).map(str::to_owned)));
                    if let Some(path)=path{ui.extension_project.set(path);menu.set(String::new());ui.settings.set("skills".into());}
                }>{icon("layers")}{move ||ui.lang.t("管理项目扩展")}</button>})}
                <button on:click=move |_|{
                    let id=id.get_value();
                    ui.update_board(|board|if board.pins.contains(&id){board.pins.retain(|pin|pin!=&id);}else{board.pins.push(id);});
                    menu.set(String::new());
                }>{move ||ui.lang.t(if pinned(){"取消置顶"}else{"置顶"})}</button>
                <Show when=pinned>
                    {[-1i32,1].into_iter().map(|delta|view!{<button on:click=move |_|{
                        let id=id.get_value();
                        ui.update_board(|board|if let Some(index)=board.pins.iter().position(|saved|saved==&id){
                            if let Some(target)=index.checked_add_signed(delta as isize).filter(|i|*i<board.pins.len()){board.pins.swap(index,target);}
                        });
                        menu.set(String::new());
                    }>{move ||ui.lang.t(if delta<0{"上移"}else{"下移"})}</button>}).collect_view()}
                </Show>
                {(!project).then(||view!{<button on:click=move |_|{
                    let id=id.get_value();
                    ui.update_board(|board|if board.archived.contains(&id){board.archived.retain(|saved|saved!=&id);}else{board.archived.push(id);});
                    menu.set(String::new());
                }>{move ||ui.lang.t(if archived(){"恢复对话"}else{"归档对话"})}</button>})}
            </div>
        </super::dialogs::WorkDialog>
    }
}

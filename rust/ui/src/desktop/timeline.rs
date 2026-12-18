use super::{
    bridge::call,
    icon,
    state::{items, txt, Ui},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use leptos::{html, prelude::*};
use serde_json::{json, Value};
use wasm_bindgen_futures::JsFuture;
use web_sys::ClipboardEvent;

async fn attach(ui: Ui, scope: String, method: &str, p: Value) -> Result<(), String> {
    let values = call(method, p).await?;
    if scope != ui.scope() || items(&values).is_empty() {
        return Ok(());
    }
    ui.edit_draft(|d| {
        let list = d
            .extra
            .entry("attachments".into())
            .or_insert_with(|| json!([]));
        for row in items(&values) {
            if !items(list).iter().any(|f| f["hash"] == row["hash"]) {
                list.as_array_mut().unwrap().push(row.clone());
            }
        }
    });
    Ok(())
}
pub fn pick(ui: Ui) {
    let scope = ui.scope();
    ui.act(async move { attach(ui, scope, "attachment:pick", json!({})).await })
}
pub fn paste(ui: Ui, event: ClipboardEvent) {
    let Some(files) = event.clipboard_data().and_then(|d| d.files()) else {
        return;
    };
    let scope = ui.scope();
    let images: Vec<_> = (0..files.length())
        .filter_map(|i| files.get(i))
        .filter(|f| f.type_().starts_with("image/"))
        .collect();
    if images.is_empty() {
        return;
    }
    event.prevent_default();
    ui.act(async move {
        for f in images {
            if f.size() > 12582912. {
                return Err("单个附件最大 12 MB".into());
            }
            let buf = JsFuture::from(f.array_buffer())
                .await
                .map_err(|_| "无法读取剪贴板图片".to_owned())?;
            let data = STANDARD.encode(js_sys::Uint8Array::new(&buf).to_vec());
            attach(
                ui,
                scope.clone(),
                "attachment:add",
                json!({"name":f.name(),"data":data}),
            )
            .await?;
        }
        Ok(())
    });
}

#[component]
pub fn Files(ui: Ui) -> impl IntoView {
    view! {
        {move ||ui.draft().extra.get("attachments").map(|v|view!{
            <div class="relay-files">{items(v).iter().map(|row|{
                let key=row["hash"].clone();
                view!{<button class="relay-file" title=ui.lang.t("移除附件") on:click=move |_|ui.edit_draft(|draft|{
                    if let Some(v)=draft.extra.get_mut("attachments").and_then(Value::as_array_mut){
                        v.retain(|f|f["hash"]!=key);
                        if v.is_empty(){draft.extra.remove("attachments");}
                    }
                })>{icon("file")}{txt(&row["name"]).to_owned()}" ×"</button>}
            }).collect_view()}</div>
        })}
        {move ||(!items(&ui.chat()["attachmentWarnings"]).is_empty()).then(||view!{
            <details class="relay-warning"><summary>{ui.lang.t("部分附件已跳过")}" · "{items(&ui.chat()["attachmentWarnings"]).len()}</summary>
                {items(&ui.chat()["attachmentWarnings"]).iter().map(|f|view!{<p>{txt(&f["name"]).to_owned()}" · "{ui.lang.t(txt(&f["reason"]))}</p>}).collect_view()}
            </details>
        })}
    }
}

#[component]
pub fn Details(
    ui: Ui,
    open: RwSignal<&'static str>,
    dialog: NodeRef<html::Dialog>,
    points: RwSignal<Value>,
) -> impl IntoView {
    view! {
        {move ||{
            let chat=ui.chat();
            let h=&chat["handoff"];
            let mode=match txt(&h["mode"]){"resume"=>"原生恢复","delta"=>"增量补发","rebuild"=>"重建上下文","recovery"=>"从有效历史恢复",_=>return ().into_any()};
            let summary=match txt(&h["summary"]){"ai"=>"窗口不足，已生成 AI 摘要","local"=>"窗口不足，摘要不可用，已在本地精简",_=>""};
            view!{<div class="relay-report"><strong>{ui.lang.t(mode)}</strong>
                {h["kept"].as_u64().map(|n|view!{
                    <p>{ui.lang.t("保留")}" "{n}" · "{ui.lang.t("传递")}" "{h["sent"].to_string()}" · "{ui.lang.t("省略")}" "{h["omitted"].to_string()}</p>
                    <small>{ui.lang.t("历史估算")}" "{h["estimated"].to_string()}" / "{h["budget"].to_string()}" tokens"</small>
                })}
                <p>{ui.lang.t(summary)}</p>
                {(h["opaque"]==true).then(||view!{<small>{ui.lang.t("加密摘要无法转移，已保留可读内容。")}</small>})}
                {(h["omitted"].as_u64().unwrap_or_default()>0||summary!="").then(||view!{<small>{ui.lang.t("完整记录仍在工作台。需要原文时，可让模型检索本项目历史。")}</small>})}
            </div>}.into_any()
        }}
        <Show when=move ||!ui.selected.get().is_empty()>
        <button class="relay-link" disabled=move ||ui.busy() on:click=move |_|{
            let id=ui.selected.get_untracked();
            ui.act(async move{
                if ui.chat()["uncertain"]==true{
                    ui.upsert(call("conversation:acknowledge",json!({"id":id})).await?);
                }else{
                    let result=call("conversation:timeline",json!({"id":id})).await?;
                    if ui.selected.get_untracked()!=id{return Ok(())}
                    points.set(result);
                    if let Some(el)=dialog.get_untracked(){let _=el.show_modal();}
                }
                open.set("");
                Ok(())
            })
        }>{move ||ui.lang.t(if ui.chat()["uncertain"]==true{"已核对中断任务，允许继续"}else{"分支、回退与合并"})}{icon("right")}</button>
        </Show>
    }
}

#[component]
pub fn Timeline(ui: Ui, dialog: NodeRef<html::Dialog>, points: RwSignal<Value>) -> impl IntoView {
    let rev = RwSignal::new(0_u64);
    let mode = RwSignal::new("branch");
    let files = RwSignal::new(false);
    let confirm = RwSignal::new(false);
    let checked = RwSignal::new(Vec::<String>::new());
    let preview = RwSignal::new(Value::Null);
    let error = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let clear = move || {
        preview.set(Value::Null);
        error.set(String::new());
        checked.set(vec![]);
        confirm.set(false);
    };
    Effect::new(move || {
        let v = points.get();
        rev.set(
            items(&v["points"])
                .last()
                .and_then(|r| r["revision"].as_u64())
                .unwrap_or_default(),
        );
        clear();
        files.set(false);
        mode.set("branch");
    });
    let close = move || {
        if let Some(el) = dialog.get_untracked() {
            el.close();
        }
    };
    let action = move |_| {
        if busy.get_untracked() {
            return;
        }
        let token = preview.with_untracked(|v| v["token"].clone());
        let apply = token.is_string();
        let params = json!({"id":ui.selected.get_untracked(),"mode":mode.get_untracked(),"revision":rev.get_untracked(),
            "withFiles":files.get_untracked(),"files":checked.get_untracked(),"confirmConflict":confirm.get_untracked(),"token":token});
        busy.set(true);
        error.set(String::new());
        ui.act(async move {
            let result = call(
                if apply {
                    "conversation:apply"
                } else {
                    "conversation:preview"
                },
                params,
            )
            .await;
            busy.set(false);
            match result {
                Ok(value) if apply => {
                    close();
                    ui.load(false).await?;
                    ui.open_chat(txt(&value["id"]).to_owned()).await?;
                }
                Ok(value) => preview.set(value),
                Err(reason) => {
                    clear();
                    error.set(reason);
                }
            }
            Ok(())
        });
    };
    view! {
        <dialog class="relay-dialog" node_ref=dialog on:cancel=move |e:web_sys::Event|if busy.get_untracked(){e.prevent_default()}>
          <header><strong>{move ||ui.lang.t("分支、回退与合并")}</strong><button disabled=move ||busy.get() on:click=move |_|close()>{icon("close")}</button></header>
          <fieldset disabled=move ||busy.get()>
            <div class="segmented">{[("branch","新建分支"),("rewind","回退"),("merge","合并至上级")].into_iter().map(|(k,label)|view!{
                <button class:active=move ||mode.get()==k disabled=move ||k=="merge"&&!points.with(|v|v["parent"].is_string()) on:click=move |_|{clear();mode.set(k);}>{move ||ui.lang.t(label)}</button>
            }).collect_view()}</div>
            <p>{move ||ui.lang.t(match mode.get(){"merge"=>"只带回所选轮次的结论，保留双方原记录。","rewind"=>"从所选轮次继续，回退前的记录仍可打开。",_=>"复制到所选轮次，原对话将保留。"})}</p>
            <div class="relay-turns">{move ||points.with(|v|items(&v["points"]).iter().rev().map(|pt|{
                let n=pt["revision"].as_u64().unwrap_or_default();
                view!{<button class:active=move ||rev.get()==n on:click=move |_|{clear();rev.set(n);}><small>{format!("#{n}")}</small><span>{txt(&pt["label"]).to_owned()}</span></button>}
            }).collect_view())}</div>
            <Show when=move ||rev.get()==0><p>{move ||ui.lang.t("暂无可恢复的轮次")}</p></Show>
            <label><input type="checkbox" prop:checked=move ||files.get() on:change=move |e|{clear();files.set(event_target_checked(&e));}/>{move ||ui.lang.t("同时预览项目文件差异")}</label>
            {move ||preview.with(|v|{
                let list=items(&v["files"]);
                view!{
                    {v["conclusion"].as_str().map(|s|view!{<pre>{s.to_owned()}</pre>})}
                    {(v["token"].is_string()&&files.get()&&list.is_empty()).then(||view!{<p>{ui.lang.t("没有可恢复的文件差异或该轮缺少可靠版本。")}</p>})}
                    {list.iter().map(|f|{
                        let path=txt(&f["path"]).to_owned();let label=path.clone();let key=path.clone();
                        view!{<details><summary>
                            <input type="checkbox" prop:checked=move ||checked.with(|c|c.contains(&path)) on:change=move |e|{
                                checked.update(|c|{c.retain(|s|s!=&key);if event_target_checked(&e){c.push(key.clone());}});confirm.set(false);
                            }/>{label}{(f["conflict"]==true).then(||ui.lang.t(" · 文件冲突"))}
                        </summary><pre>{txt(&f["diff"]).to_owned()}</pre></details>}
                    }).collect_view()}
                    {list.iter().any(|v|v["conflict"]==true&&checked.with(|c|c.iter().any(|s|s==&v["path"]))).then(||view!{
                        <label><input type="checkbox" prop:checked=move ||confirm.get() on:change=move |e|confirm.set(event_target_checked(&e))/>{ui.lang.t("确认覆盖所选文件中的手动修改")}</label>
                    })}
                }
            })}
            <Show when=move ||preview.with(|v|v["token"].is_string())><p>{move ||if checked.with(|c|c.is_empty()){ui.lang.t("保留磁盘上的全部文件")}else{format!("{} {}",ui.lang.t("将恢复文件"),checked.with(|c|c.len()))}}</p></Show>
            <span role="alert">{move ||ui.lang.t(&error.get())}</span>
          </fieldset>
          <footer><button class="secondary-button" disabled=move ||busy.get() on:click=move |_|close()>{move ||ui.lang.t("取消")}</button>
          <button class="primary-button" disabled=move ||busy.get()||rev.get()==0 on:click=action>{move ||ui.lang.t(if preview.with(|v|v["token"].is_string()){"确认并继续"}else{"预览"})}</button></footer>
        </dialog>
    }
}

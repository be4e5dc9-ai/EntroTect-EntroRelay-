use super::*;
use crate::desktop::state::file_name;
use std::time::Duration;

#[derive(Clone, Copy)]
struct Panel {
    ui: Ui,
    kind: &'static str,
    data: RwSignal<Value>,
    busy: RwSignal<bool>,
    notice: RwSignal<String>,
    error: RwSignal<String>,
    tab: RwSignal<&'static str>,
    query: RwSignal<String>,
    input: RwSignal<String>,
    name: RwSignal<String>,
    body: RwSignal<String>,
    edit: RwSignal<String>,
    preview: RwSignal<Vec<Value>>,
    modes: RwSignal<Vec<Value>>,
    targets: RwSignal<Vec<String>>,
    scope: RwSignal<String>,
    results: RwSignal<Vec<Value>>,
    expanded: RwSignal<String>,
}
impl Panel {
    fn t(self, key: &str) -> String {
        self.ui.lang.t(key)
    }
    fn project(self) -> String {
        self.ui.extension_project.get_untracked()
    }
    fn request(self, mut p: Value, done: impl FnOnce(Value) + 'static) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        self.error.set(String::new());
        self.notice.set(String::new());
        p["kind"] = json!(self.kind);
        if p.get("project").is_none() {
            p["project"] = json!(self.project());
        }
        p["revision"] = self.data.with_untracked(|v| v["revision"].clone());
        spawn_local(async move {
            let result = call("extensions", p).await;
            if self.busy.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(v) => done(v),
                Err(e) => self.error.set(e),
            }
        });
    }
    fn load(self) {
        self.request(json!({"op":"list"}), move |v| self.data.set(v))
    }
    fn background(self) {
        if self.busy.try_get_untracked() != Some(false) || self.tab.get_untracked() != "installed" {
            return;
        }
        let scope = self.project();
        spawn_local(async move {
            if let Ok(v) = call(
                "extensions",
                json!({"op":"list","kind":self.kind,"project":scope}),
            )
            .await
            {
                if self.busy.try_get_untracked() == Some(false)
                    && scope == self.project()
                    && self.data.with_untracked(|old| {
                        v["revision"].as_u64() >= old["revision"].as_u64() && v != *old
                    })
                {
                    self.data.set(v);
                }
            }
        })
    }
    fn change(self, p: Value) {
        self.request(p, move |_| {
            self.change_tab("installed");
            self.load();
            set_timeout(move || self.background(), Duration::from_secs(2));
        })
    }
    fn discard(self) {
        let Some(tokens) = self.preview.try_with_untracked(|rows| {
            rows.iter()
                .filter_map(|v| v.get("token").cloned())
                .collect::<Vec<_>>()
        }) else {
            return;
        };
        if tokens.is_empty() {
            return;
        }
        self.preview.set(vec![]);
        spawn_local(async move {
            let _ = call("extensions", json!({"op":"discard","tokens":tokens})).await;
        });
    }
    fn change_tab(self, tab: &'static str) {
        self.tab.set(tab);
        self.error.set(String::new());
        self.notice.set(String::new());
        self.discard();
        self.results.set(vec![]);
        self.input.set(String::new());
        self.name.set(String::new());
        self.edit.set(String::new());
        self.body.set(if self.kind=="skill"{"---\nname: my-skill\ndescription: Describe when to use this skill\n---\n\n"}else{"{\n  \"command\": \"npx\",\n  \"args\": [\"-y\", \"@modelcontextprotocol/server-memory\"]\n}"}.into());
    }
    fn inspect(self, p: Value) {
        self.discard();
        self.request(p,move|v|{
        let all=items(&v).to_vec();
        if all.is_empty(){self.notice.set(self.t("没有找到可导入的扩展"));return}
        let single=all.len()==1;
        self.modes.set(all.iter().map(|v|json!({"token":v["token"],"name":v["name"],"mode":
            if !self.edit.get_untracked().is_empty()&&v["status"]=="different"{"replace"}else if !txt(&v["error"]).is_empty()||v["disabled"]==true||v["status"]=="different"||!single{"skip"}else{"add"}
        })).collect());
        self.scope.set("all".into());self.targets.set(ENGINES.iter().map(|(h,_)|h.to_string()).collect());
        self.preview.set(all)
    })
    }
    fn local(self, zip: bool) {
        spawn_local(async move {
            match call(
                if zip {
                    "dialog:zip"
                } else {
                    "dialog:directory"
                },
                json!({}),
            )
            .await
            {
                Ok(v) if v.is_string() && self.busy.try_get_untracked().is_some() => {
                    self.inspect(json!({"op":"preview","source":"local","path":v}))
                }
                Err(e) => {
                    let _ = self.error.try_set(e);
                }
                _ => {}
            }
        });
    }
    fn repo(self, repo: String) {
        self.inspect(json!({"op":"preview","source":"github","repo":repo}))
    }
    fn commit(self) {
        let selected = self.modes.with_untracked(|rows| {
            rows.iter()
                .filter(|r| r["mode"] != "skip")
                .cloned()
                .collect::<Vec<_>>()
        });
        let scope = self.scope.get_untracked();
        self.change(json!({"op":"commit","items":selected,"targets":if scope=="none"{vec![]}else{self.targets.get_untracked()},"project":if scope=="project"{self.project()}else{String::new()}}));
    }
}
#[component]
pub(super) fn Extensions(ui: Ui, kind: &'static str) -> impl IntoView {
    let a = Panel {
        ui,
        kind,
        data: RwSignal::new(Value::Null),
        busy: RwSignal::new(false),
        notice: RwSignal::default(),
        error: RwSignal::default(),
        tab: RwSignal::new("installed"),
        query: RwSignal::default(),
        input: RwSignal::default(),
        name: RwSignal::default(),
        body: RwSignal::default(),
        edit: RwSignal::default(),
        preview: RwSignal::default(),
        modes: RwSignal::default(),
        targets: RwSignal::default(),
        scope: RwSignal::default(),
        results: RwSignal::default(),
        expanded: RwSignal::default(),
    };
    let skill = kind == "skill";
    let mut projects = ui.boot.with_untracked(|b| {
        items(&b["projects"])
            .iter()
            .map(|v| txt(v).to_owned())
            .collect::<Vec<_>>()
    });
    for p in [ui.workspace.get_untracked(), a.project()] {
        if !p.is_empty() && !projects.contains(&p) {
            projects.push(p)
        }
    }
    let tabs = if skill {
        vec![
            ("installed", "已安装"),
            ("native", "本机导入"),
            ("discover", "发现技能"),
            ("local", "本地安装"),
            ("editor", "新建技能"),
        ]
    } else {
        vec![
            ("installed", "已配置"),
            ("native", "本机导入"),
            ("editor", "添加服务"),
        ]
    };
    a.load();
    let refresh = set_interval_with_handle(move || a.background(), Duration::from_secs(30)).ok();
    on_cleanup(move || {
        a.discard();
        if let Some(h) = refresh {
            h.clear()
        }
    });
    view! {<section class="ext-page" data-kind=kind>
       <div class="ext-heading">
           <h2>{if skill{"Skills"}else{"MCP"}}</h2>
           <select aria-label=move||a.t("配置范围") disabled=move||a.busy.get() prop:value=move||ui.extension_project.get()
             on:change=move|e|{ui.extension_project.set(event_target_value(&e));a.change_tab("installed");a.data.set(Value::Null);a.load()}>
             <option value="">{a.t("全局配置")}</option>
             {projects.into_iter().map(|path|{let name=file_name(&path).to_string();view!{<option value=path.clone() title=path.clone() selected=path==a.project()>{name}</option>}}).collect_view()}
           </select>
       </div>
       <p class="settings-description">{move||if ui.extension_project.get().is_empty(){a.t("选择哪些 Harness 默认使用这些扩展。项目可以单独覆盖。")}else{format!("{} · {}",a.t("仅修改当前项目"),ui.extension_project.get())}}</p>
       <div class="ext-tabs">{tabs.into_iter().map(|(id,title)|view!{
           <button disabled=move||a.busy.get() class:active=move||a.tab.get()==id on:click=move |_|{a.change_tab(id);if id=="installed"{a.load()}else if id=="native"{a.inspect(json!({"op":"preview","source":"native"}))}}>{a.t(title)}</button>
       }).collect_view()}</div>
       <Show when=move||!a.notice.get().is_empty()><div class="ext-note" role="status">{move||a.notice.get()}</div></Show>
       <Show when=move||!a.error.get().is_empty()><div class="ext-note bad" role="alert">{move||a.error.get()}</div></Show>
       <Show when=move||a.busy.get()><div class="ext-progress" role="progressbar"></div></Show>
       {move||match a.tab.get(){
           "installed"=>view!{<Installed a/>}.into_any(),
           "editor"=>view!{<Editor a/>}.into_any(),
           "discover"=>view!{<Discover a/>}.into_any(),
           "local"=>view!{<div class="ext-toolbar">
               <button class="secondary-button" on:click=move |_|a.local(false)>{icon("folder")}{a.t("选择技能目录")}</button>
               <button class="secondary-button" on:click=move |_|a.local(true)>{icon("archive")}{a.t("从 ZIP 安装")}</button>
           </div><small>{a.t("目录或压缩包中应包含 SKILL.md。确认前不会执行脚本。")}</small>}.into_any(),
           _=>view!{<div class="ext-toolbar">{ENGINES.map(|(h,title)|view!{<button class="secondary-button" on:click=move |_|a.inspect(json!({"op":"preview","source":"native","harness":h}))>{brand(h)}{title}</button>}).collect_view()}</div>}.into_any()
       }}
       <Show when=move||!a.preview.with(Vec::is_empty)><Preview a/></Show>
    </section>}
}
#[component]
fn Installed(a: Panel) -> impl IntoView {
    let ui = a.ui;
    let filter = RwSignal::new(String::new());
    let filtered = move || {
        let state = filter.get();
        let q = a.query.get().trim().to_lowercase();
        a.data.with(|d| {
            items(&d["entries"])
                .iter()
                .filter(|e| match state.as_str() {
                    "updated" => !items(&e["updates"]).is_empty() || e["missing"] == true,
                    "conflict" => ENGINES
                        .iter()
                        .any(|(h, _)| e["cells"][*h]["conflict"].is_object()),
                    "enabled" => ENGINES.iter().any(|(h, _)| {
                        e["cells"][*h]["enabled"] == true && e["cells"][*h]["available"] == true
                    }),
                    _ => true,
                })
                .filter(|e| {
                    format!("{} {}", txt(&e["name"]), txt(&e["description"]))
                        .to_lowercase()
                        .contains(&q)
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    view! {
    <div class="ext-toolbar">
       <label class="ext-find">{icon("search")}<input placeholder=a.t("搜索名称或描述") prop:value=move||a.query.get() on:input=move|e|a.query.set(event_target_value(&e))/></label>
       <select aria-label=a.t("筛选状态") on:change=move|e|filter.set(event_target_value(&e))>
          <option value="">{a.t("全部状态")}</option><option value="enabled">{a.t("开启")}</option>
          <option value="updated">{a.t("来源变动")}</option><option value="conflict">{a.t("来源选择")}</option>
       </select>
       <button class="icon-button" title=a.t("刷新") on:click=move |_|a.load()>{icon("refresh")}</button>
       <button class="primary-button" on:click=move |_|a.change_tab("editor")>{if a.kind=="skill"{a.t("新建技能")}else{a.t("添加服务")}}</button>
    </div>
    {move||{
       let entries=filtered();
       if entries.is_empty(){return view!{<div class="ext-empty">{icon("layers")}<strong>{if a.query.get().is_empty()&&filter.get().is_empty(){a.t("还没有受管扩展")}else{a.t("无匹配结果")}}</strong>
           <button class="secondary-button" on:click=move |_|{a.change_tab("native");a.inspect(json!({"op":"preview","source":"native"}))}>{icon("download")}{a.t("从本机导入")}</button></div>}.into_any()}
       view!{<div class="ext-scroll"><section class="ext-matrix">
        <div class="ext-grid ext-label"><span>{a.t("扩展")} " · " {entries.len()}</span>
         {ENGINES.map(|(h,title)|view!{<div title=title>{brand(h)}<small>{if h=="deepseek"{"DeepSeek"}else if h=="kimi"{"Kimi"}else{title}}</small></div>}).collect_view()}
        </div>
        {entries.into_iter().map(|entry|view!{<Row a entry/>}).collect_view()}
       </section></div>}.into_any()
    }}
    <p class="ext-hint">{move||if ui.extension_project.get().is_empty(){a.t("开关仅控制应用内配置。原生扩展仍可由对应 Harness 加载。")}else{a.t("点击切换继承、开启或关闭。继承时显示全局状态。")}}</p>
    <details class="ext-native"><summary>{a.t("原生配置")} " · " {move||a.data.with(|v|items(&v["native"]).len())}</summary>
       <small>{a.t("来自独立端或共享目录。检测到配置不代表已成功加载。")}</small>
       {move||a.data.with(|d|items(&d["native"]).iter().map(|r|view!{<div class="ext-origin">{brand(txt(&r["harness"]))}<strong>{txt(&r["name"]).to_string()}</strong><small>{txt(&r["source"]).to_string()}</small>{(r["disabled"]==true).then(||a.t("已停用"))}</div>}).collect_view())}
    </details>
    }
}
#[component]
fn Row(a: Panel, entry: Value) -> impl IntoView {
    let id = StoredValue::new(entry["id"].clone());
    let ident = move || id.get_value();
    let label = StoredValue::new(txt(&entry["name"]).to_owned());
    let opened = move || a.expanded.get() == label.get_value();
    let mut conflicts = vec![];
    let project = !a.project().is_empty();
    let remove = RwSignal::new(false);
    let cells=ENGINES.into_iter().map(|(h,title)|{
    let cell=&entry["cells"][h];
    let enabled=cell["enabled"]==true;
    let inherited=project&&cell["override"].is_null();
    let native=cell["native"]==true;
    let available=cell["available"]==true;
    let pending=cell["conflict"].is_object()&&cell["conflict"]["choice"].is_null();
    if cell["conflict"].is_object(){conflicts.push((h,title,cell["conflict"].clone()));}
    let next=if !project||inherited{json!(!enabled)}else if enabled==(cell["default"]==true){Value::Null}else{json!(!enabled)};
    let caption=if !available{"不兼容"}else if pending{"选择来源"}else if inherited{"继承"}else if enabled{"开启"}else{"关闭"};
    let status=match txt(&cell["state"]){"failed"=>"刷新失败","pending"=>"任务结束后刷新","refreshed"=>"已刷新",_=>""};
    view!{<div class="ext-cell">
        <button class="ext-switch" class:inherited=inherited class:pending=pending aria-label=format!("{} · {} · {}",label.get_value(),title,a.t(caption)) aria-pressed=aria(enabled&&available)
         disabled=move||!available||a.busy.get() title=format!("{} · {} {}",title,a.t(caption),a.t(status))
         on:click=move |_|a.change(json!({"op":"toggle","id":ident(),"harness":h,"enabled":next}))><span></span></button>
        <small>{if !available||pending{a.t(caption)}else if native&&!enabled{a.t("原生")}else if !status.is_empty(){a.t(status)}else if inherited{a.t("继承")}else{String::new()}}</small>
    </div>}
 }).collect_view();
    let has_conflict = !conflicts.is_empty();
    let failed = ENGINES
        .iter()
        .any(|(h, _)| entry["cells"][*h]["state"] == "failed");
    let updates = items(&entry["updates"]).to_vec();
    let sources = items(&entry["sources"])
        .iter()
        .map(txt)
        .collect::<Vec<_>>()
        .join("\n");
    let desc = txt(&entry["description"]).to_owned();
    let info = entry["config"].clone();
    view! {<article class="ext-item">
       <div class="ext-grid">
           <button class="ext-title" aria-expanded=move||aria(opened()) on:click=move |_|a.expanded.set(if opened(){String::new()}else{label.get_value()})>
               <strong>{label.get_value()}{icon("chevron")}</strong><small title=desc.clone()>{desc.clone()}</small>
               {has_conflict.then(||view!{<em>{a.t("来源选择")}</em>})}
               {(!updates.is_empty()).then(||view!{<em>{a.t("来源已更新")}</em>})}
               {(entry["missing"]==true).then(||view!{<em>{a.t("来源不可用")}</em>})}
           </button>
           {cells}
       </div>
       <div class="ext-detail" hidden=move||!opened()>
           <small>{sources}</small>
           {info.is_object().then(||view!{<pre>{pretty(&info)}</pre>})}
           {conflicts.into_iter().map(|(h,title,c)|{
               let v=StoredValue::new(c["version"].clone());
               let choice=c["choice"].as_bool();
               view!{<div class="ext-conflict"><strong>{title}" · "{a.t("同名配置存在差异")}</strong>
                   <small>{txt(&c["source"]).to_string()}" · "{txt(&c["description"]).to_string()}</small>
                   <small>{format!("Δ {}",items(&c["changes"]).iter().map(txt).collect::<Vec<_>>().join(", "))}</small>
                   {c["config"].is_object().then(||view!{<pre>{pretty(&c["config"])}</pre>})}
                   <div class="ext-toolbar">{[true,false].map(|native|view!{
                       <button class="secondary-button" class:chosen=choice==Some(native) on:click=move |_|a.change(json!({"op":"choice","id":ident(),"version":v.get_value(),"harness":h,"native":native}))>{a.t(if native{"使用原生配置"}else{"使用应用内配置"})}</button>
                   }).collect_view()}</div></div>}
           }).collect_view()}
           <div class="ext-toolbar">
           {failed.then(||view!{<button class="secondary-button" on:click=move |_|a.change(json!({"op":"retry"}))>{a.t("重新刷新")}</button>})}
           {updates.into_iter().map(|h|view!{<button class="secondary-button" on:click=move |_|{a.change_tab("native");a.inspect(json!({"op":"preview","source":"native","harness":h}))}>{a.t("查看更新")}</button>}).collect_view()}
           {(a.kind=="mcp").then(||view!{<button class="secondary-button" on:click=move |_|a.request(json!({"op":"test","id":ident()}),move|v|a.notice.set(format!("{} · {} {}",a.t("连接成功"),items(&v).len(),items(&v).iter().map(txt).collect::<Vec<_>>().join(", "))))>{a.t("测试连接")}</button>})}
           <button class="secondary-button" on:click=move |_|a.request(json!({"op":"read","id":ident()}),move|v|{
               a.change_tab("editor");a.edit.set(txt(&ident()).into());a.name.set(label.get_value());
               a.body.set(if a.kind=="skill"{txt(&v["body"]).to_owned()}else{pretty(&v["config"])});
           })>{icon("edit")}{a.t("编辑")}</button>
           <button class="secondary-button danger" on:click=move |_|if remove.get_untracked(){a.change(json!({"op":"delete","id":ident()}))}else{remove.set(true)}>{move||a.t(if remove.get(){"确认从应用移除"}else{"移除"})}</button>
           </div>
       </div>
    </article>}
}
fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

#[component]
fn Editor(a: Panel) -> impl IntoView {
    let skill = a.kind == "skill";
    let endpoint = RwSignal::new(String::new());
    let args = RwSignal::new(String::new());
    let transport = RwSignal::new("stdio".to_owned());
    let environment = RwSignal::new(String::new());
    let form = RwSignal::new(false);
    view! {<section class="settings-card ext-editor">
    {(!skill).then(||view!{
       <div class="ext-toolbar">
         {["Memory","Context7","Fetch","Time","Sequential Thinking"].into_iter().map(|preset|{
           let (name,cmd,args)=match preset{
               "Fetch"=>("fetch","uvx",json!(["mcp-server-fetch"])),
               "Time"=>("time","uvx",json!(["mcp-server-time"])),
               "Context7"=>("context7","npx",json!(["-y","@upstash/context7-mcp"])),
               "Memory"=>("memory","npx",json!(["-y","@modelcontextprotocol/server-memory"])),
               _=>("sequential-thinking","npx",json!(["-y","@modelcontextprotocol/server-sequential-thinking"])),
           };
           view!{<button class="secondary-button" on:click=move |_|{
               a.edit.set(String::new());a.name.set(name.into());a.body.set(pretty(&json!({"command":cmd,"args":args})));a.discard();form.set(false)
           }>{preset}</button>}
         }).collect_view()}
       </div>
       <div class="ext-toolbar">
           <input placeholder=a.t("服务名称（批量粘贴可留空）") prop:value=move||a.name.get() on:input=move|e|{a.name.set(event_target_value(&e));a.discard();}/>
           <button class="secondary-button" on:click=move |_|{form.update(|v|*v=!*v);a.discard()}>{move||a.t(if form.get(){"JSON / TOML"}else{"填写表单"})}</button>
       </div>
       <Show when=move||form.get()>
           <div class="ext-toolbar">
               <select on:change=move|e|{transport.set(event_target_value(&e));a.discard()}><option value="stdio">"stdio"</option><option value="http">"HTTP"</option><option value="sse">"SSE"</option></select>
               <input placeholder=move||if transport.get()!="stdio"{"https://…/mcp".to_owned()}else{a.t("启动命令")} prop:value=move||endpoint.get() on:input=move|e|{endpoint.set(event_target_value(&e));a.discard()}/>
           </div>
           <textarea rows="4" placeholder=move||a.t(if transport.get()!="stdio"{"请求头（JSON 对象）"}else{"启动参数，每行一个"}) prop:value=move||args.get() on:input=move|e|{args.set(event_target_value(&e));a.discard()}/>
           <Show when=move||transport.get()=="stdio"><textarea rows="3" placeholder=a.t("环境变量（JSON 对象）") prop:value=move||environment.get() on:input=move|e|{environment.set(event_target_value(&e));a.discard();}/></Show>
       </Show>
    })}
    <div hidden=move||form.get()>
       <small>{if skill{"SKILL.md".to_owned()}else{a.t("可粘贴单项或多项 JSON、TOML 配置。编辑时保留掩码即可沿用原值。")}}</small>
       <textarea spellcheck="false" rows="10" aria-label=if skill{"SKILL.md"}else{"JSON / TOML"} prop:value=move||a.body.get() on:input=move|e|{a.body.set(event_target_value(&e));a.discard();}/>
    </div>
    <button class="secondary-button" disabled=move||a.busy.get() on:click=move |_|{
       let body=if !form.get_untracked(){a.body.get_untracked()}else if transport.get_untracked()!="stdio"{
           let headers=args.get_untracked();
           let Ok(headers)=serde_json::from_str::<Value>(if headers.trim().is_empty(){"{}"}else{&headers})else{a.error.set(a.t("请求头需要 JSON 对象"));return};
           json!({"type":transport.get_untracked(),"url":endpoint.get_untracked(),"headers":headers}).to_string()
       }else{
           let env=environment.get_untracked();
           let Ok(Value::Object(env))=serde_json::from_str::<Value>(if env.trim().is_empty(){"{}"}else{&env})else{a.error.set(a.t("环境变量需要 JSON 对象"));return};
           json!({"command":endpoint.get_untracked(),"args":args.get_untracked().lines().collect::<Vec<_>>(),"env":env}).to_string()};
       a.inspect(json!({"op":"preview","source":"editor","edit":a.edit.get_untracked(),"body":body,"name":a.name.get_untracked()}))
    }>{a.t("预览配置")}</button>
    </section>}
}
#[component]
fn Discover(a: Panel) -> impl IntoView {
    view! {<section class="settings-card">
       <small>{a.t("输入 GitHub 仓库地址或在 skills.sh 搜索。")}</small>
       <div class="ext-toolbar">
           <input placeholder="owner/repo · skills.sh" prop:value=move||a.input.get() on:input=move|e|a.input.set(event_target_value(&e))/>
           <button class="secondary-button" on:click=move |_|a.request(json!({"op":"search","query":a.input.get_untracked()}),move|v|a.results.set(items(&v).to_vec()))>{icon("search")}"skills.sh"</button>
           <button class="secondary-button" on:click=move |_|a.repo(a.input.get_untracked())>{a.t("查看仓库")}</button>
           <button class="secondary-button" on:click=move |_|a.request(json!({"op":"repo","repo":a.input.get_untracked()}),move|_|a.load())>{a.t("订阅")}</button>
       </div>
       {move||a.data.with(|d|items(&d["repos"]).iter().map(|repo|{
           let r=StoredValue::new(txt(repo).to_owned());
           view!{<div class="ext-origin"><button on:click=move |_|a.repo(r.get_value())>{icon("git")}{r.get_value()}</button><button class="icon-button" title=a.t("取消订阅") on:click=move |_|a.request(json!({"op":"repo","remove":true,"repo":r.get_value()}),move|_|a.load())>{icon("x")}</button></div>}
       }).collect_view())}
       {move||a.results.get().into_iter().map(|v|{
           let repo=txt(&v["repo"]).to_owned();
           let name=txt(&v["name"]).to_owned();
           view!{<div class="ext-origin"><button on:click=move |_|a.inspect(json!({"op":"preview","source":"github","repo":repo,"skill":name}))>{txt(&v["name"]).to_string()}</button><small>{txt(&v["repo"]).to_string()}</small></div>}
       }).collect_view()}
    </section>}
}
#[component]
fn Preview(a: Panel) -> impl IntoView {
    let single = a.preview.with_untracked(|rows| rows.len() == 1);
    let editing = !a.edit.get_untracked().is_empty();
    let count = move || {
        a.modes
            .with(|rows| rows.iter().filter(|m| m["mode"] != "skip").count())
    };
    view! {<section class="ext-preview settings-card">
       <div class="ext-heading"><h3>{a.t("确认内容与启用范围")}</h3><button class="icon-button" title=a.t("取消") on:click=move |_|a.discard()>{icon("x")}</button></div>
       {(!single).then(||view!{<div class="ext-toolbar">
           <button class="secondary-button" on:click=move |_|a.preview.with_untracked(|items|a.modes.update(|modes|for (i,v) in items.iter().enumerate(){
               if v["token"].is_string()&&v["status"]!="different"&&v["disabled"]!=true{modes[i]["mode"]=json!("add")}
           }))>{a.t("选择无冲突项")}</button>
           <button class="secondary-button" on:click=move |_|a.modes.update(|m|for v in m{v["mode"]=json!("skip")})>{a.t("清空选择")}</button>
       </div>})}
       <div class="ext-candidates">
       {move||a.preview.get().into_iter().enumerate().map(|(i,v)|{
           let mode=move||a.modes.with(|m|m.get(i).map(|v|txt(&v["mode"]).to_owned()).unwrap_or_default());
           let error=!v["token"].is_string();
           let diff=v["status"]=="different";
           let info=if v["kind"]=="mcp"{pretty(&v["config"])}else{format!("{}\n\n{}",items(&v["files"]).iter().map(txt).collect::<Vec<_>>().join(" · "),txt(&v["body"]))};
           view!{<div class="ext-candidate">
               <div class="ext-heading"><strong>{txt(&v["name"]).to_owned()}</strong>
                 {if error{view!{<small>{txt(&v["error"]).to_owned()}</small>}.into_any()}else{view!{
                    <select prop:value=mode on:change=move|e|a.modes.update(|m|m[i]["mode"]=json!(event_target_value(&e)))>
                       <option value="skip">{a.t("跳过")}</option>
                       {if diff{view!{<option value="replace">{a.t("替换")}</option>}.into_any()}else{view!{<option value="add">{a.t(if v["status"]=="same"{"合并来源"}else{"添加"})}</option>}.into_any()}}
                       {(!editing).then(||view!{<option value="rename">{a.t("重命名后添加")}</option>})}
                    </select>
                 }.into_any()}}
               </div>
               <small>{txt(&v["source"]).to_owned()}</small>
               <Show when=move||mode()=="rename"><input placeholder=a.t("新名称") on:input=move|e|a.modes.update(|m|m[i]["name"]=json!(event_target_value(&e)))/></Show>
               {diff.then(||view!{<em>{a.t("同名配置存在差异")}</em><small>{txt(&v["old"]).to_string()}</small>})}
               <details open=single><summary>{txt(&v["description"]).to_owned()}</summary>
                   {v["previousBody"].is_string().then(||view!{<small>{format!("Δ {}",items(&v["changedFiles"]).iter().map(txt).collect::<Vec<_>>().join(", "))}</small><small>{a.t("已保存")}</small><pre>{txt(&v["previousBody"]).to_string()}</pre>})}
                   {v["previous"].is_object().then(||view!{<small>{a.t("已保存")}</small><pre>{pretty(&v["previous"])}</pre>})}
                   <pre>{info}</pre>
               </details>
           </div>}
       }).collect_view()}
       </div>
       <div hidden=editing>
       <div class="ext-toolbar">
          <select aria-label=a.t("启用范围") prop:value=move||a.scope.get() on:change=move|e|a.scope.set(event_target_value(&e))>
             <option value="all">{a.t("全局启用")}</option>
             {(!a.project().is_empty()).then(||view!{<option value="project">{a.t("仅当前项目")}</option>})}
             <option value="none">{a.t("仅保存")}</option>
          </select>
          {ENGINES.map(|(h,title)|view!{<button class="secondary-button" disabled=move||a.scope.get()=="none"
               class:chosen=move||a.targets.with(|v|v.iter().any(|s|s==h)) aria-pressed=move||aria(a.targets.with(|v|v.iter().any(|s|s==h)))
               on:click=move |_|a.targets.update(|v|if v.iter().any(|s|s==h){v.retain(|s|s!=h)}else{v.push(h.into())})>{brand(h)}{title}</button>}).collect_view()}
       </div>
       </div>
       <div class="ext-heading"><small>{a.t("替换与合并保留原分配。仅添加可信来源。")}</small>
           <button class="primary-button" disabled=move||count()==0||a.busy.get() on:click=move |_|a.commit()>{a.t("确认保存")}" · "{count}</button>
       </div>
    </section>}
}

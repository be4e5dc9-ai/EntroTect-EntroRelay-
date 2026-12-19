mod providers;
mod extensions;
mod usage_dashboard;

use super::{
    aria, brand,
    bridge::{action, call},
    chat::UsageDetails,
    i18n::Language,
    icon,
    state::{default_model, engine_config, is_busy, items, maybe, name, txt, Ui, ENGINES},
};
use leptos::{prelude::*, task::spawn_local};
use serde_json::{json, Value};

const ROUTES: [(&str, &str); 2] = [("login", "账号登录"), ("api", "API Key")];
const PROTOCOLS: [(&str, &str); 3] = [
    ("chat-completions", "OpenAI Chat Completions"),
    ("responses", "OpenAI Responses"),
    ("messages", "Anthropic Messages"),
];

#[derive(Clone, Copy)]
struct Preferences {
    ui: Ui,
    value: RwSignal<Value>,
    keys: RwSignal<Value>,
    args: RwSignal<[String; 5]>,
    saving: RwSignal<bool>,
    error: RwSignal<String>,
}

fn path_get<'a>(value: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(value, |value, key| &value[*key])
}
fn path_set(value: &mut Value, path: &[&str], content: Value) {
    if let Some((last, parents)) = path.split_last() {
        let parent = parents.iter().fold(value, |value, key| &mut value[*key]);
        parent[*last] = content;
    }
}
fn cfg_mut<'a>(value: &'a mut Value, engine: &str) -> &'a mut Value {
    if matches!(engine, "deepseek" | "zcode") {
        &mut value[engine]
    } else {
        &mut value["agents"][engine]
    }
}
fn nav_name(engine: &str) -> &'static str {
    match engine {
        "deepseek" => "DeepSeek",
        "zcode" => "GLM / ZCode",
        _ => name(engine),
    }
}
impl Preferences {
    fn new(ui: Ui) -> Self {
        let value = ui.boot.with_untracked(|boot| boot["settings"].clone());
        let args = std::array::from_fn(|i| {
            json!(items(&engine_config(&value, ENGINES[i].0)["args"])).to_string()
        });
        Self {
            ui,
            value: RwSignal::new(value),
            keys: RwSignal::new(json!({})),
            args: RwSignal::new(args),
            saving: RwSignal::new(false),
            error: RwSignal::new(String::new()),
        }
    }
    fn get(self, path: &[&str]) -> String {
        self.value.with(|value| txt(path_get(value, path)).into())
    }
    fn set(self, path: &[&str], value: Value) {
        self.value
            .update(|settings| path_set(settings, path, value));
    }
    fn cfg(self, engine: &str, key: &str) -> String {
        self.value
            .with(|value| txt(&engine_config(value, engine)[key]).into())
    }
    fn field(self, engine: &str, key: &str, value: Value) {
        self.value
            .update(|settings| cfg_mut(settings, engine)[key] = value);
    }
    fn close(self) {
        if self.saving.get_untracked() {
            return;
        }
        self.ui
            .boot
            .with_untracked(|boot| self.ui.apply_settings(&boot["settings"]));
        self.ui.extension_project.set(String::new());
        self.ui.settings.set(String::new());
    }
    fn save(self) {
        self.persist(true, Value::Null, None);
    }

    fn persist(self, close: bool, import: Value, completed: Option<Callback<()>>) {
        if self.saving.get_untracked() {
            return;
        }
        self.error.set(String::new());
        let mut value = self.value.get_untracked();
        for (index, (engine, title)) in ENGINES.into_iter().enumerate() {
            let args = self
                .args
                .with_untracked(|args| serde_json::from_str::<Vec<String>>(&args[index]));
            let Ok(args) = args else {
                self.error.set(
                    self.ui
                        .lang
                        .format("{0} 的启动参数必须是字符串组成的 JSON 数组", &[title]),
                );
                return;
            };
            cfg_mut(&mut value, engine)["args"] = json!(args);
        }
        self.saving.set(true);
        let keys = self.keys.get_untracked();
        spawn_local(async move {
            let result = async {
                let settings = call(
                    "settings:save",
                    json!({"settings":value,"keys":keys,"importProvider":import}),
                )
                .await?;
                self.ui.native_models.set(Default::default());
                self.ui.apply_settings(&settings);
                self.ui.load(false).await?;
                self.value.set(settings);
                self.keys.set(json!({}));
                let _ = self.saving.try_set(false);
                if close {
                    self.ui.settings.set(String::new());
                } else if let Some(completed) = completed {
                    completed.run(());
                }
                Ok::<(), String>(())
            }
            .await;
            if let Err(error) = result {
                let _ = self.error.try_set(error);
                let _ = self.saving.try_set(false);
            }
        });
    }
    fn choose(self, method: &'static str, save: impl FnOnce(String) + 'static) {
        spawn_local(async move {
            match action(method, json!({})).await {
                Ok(value) => {
                    if let Some(path) = maybe(&value) {
                        save(path.into());
                    }
                }
                Err(error) => {
                    let _ = self.error.try_set(error);
                }
            }
        });
    }
}

#[component]
pub fn Settings(ui: Ui) -> impl IntoView {
    let p = Preferences::new(ui);
    let escape = window_event_listener(leptos::ev::keydown, move |event| {
        if event.key() == "Escape"
            && !event.default_prevented()
            && ui.modal.get_untracked().is_empty()
            && document()
                .query_selector(".settings-modal select:open")
                .ok()
                .flatten()
                .is_none()
        {
            p.close();
        }
    });
    on_cleanup(move || escape.remove());
    spawn_local(async move {
        if let Ok(value) = call("runtime:updateStatus", json!({})).await {
            ui.harness_updates.set(value);
        }
    });
    let tab = ui.settings;
    view! {
        <section class="settings-modal" role="dialog" aria-modal="true" aria-label=move ||ui.lang.t("设置与连接")>
            <aside class="settings-rail">
                <button class="settings-back" title=move ||ui.lang.t("关闭设置") disabled=move ||p.saving.get()
                    on:click=move |_|p.close()>{icon("back")}{move ||ui.lang.t("返回工作区")}</button>
                <h1>{move ||ui.lang.t("设置")}</h1>
                <nav aria-label=move ||ui.lang.t("设置导航")>
                    {[("general","通用","settings"),("appearance","外观","maximize"),("usage","用量","balance"),("api-providers","API 供应商","layers"),("skills","Skills","file"),("mcp","MCP","activity")]
                        .into_iter().map(|(id,label,glyph)|view!{
                            <button disabled=move ||p.saving.get() class:selected=move ||tab.get()==id aria-current=move ||(tab.get()==id).then_some("page")
                                on:click=move |_|{tab.set(id.into());p.error.set(String::new());}>{icon(glyph)}{move ||ui.lang.t(label)}</button>
                        }).collect_view()}
                    <span class="section-label">{move ||ui.lang.t("Harness 连接")}</span>
                    {ENGINES.into_iter().map(|(id,_)|view!{
                        <button disabled=move ||p.saving.get() class:selected=move ||tab.get()==id aria-current=move ||(tab.get()==id).then_some("page")
                          on:click=move |_|{tab.set(id.into());p.error.set(String::new());}>{brand(id)}{nav_name(id)}</button>
                    }).collect_view()}
                </nav>
            </aside>
            <div class="settings-main">
                {move ||{
                    let tab=tab.get();
                    let contents=match tab.as_str(){
                        "general"=>view!{<General p/>}.into_any(),
                        "appearance"=>view!{<Appearance p/>}.into_any(),
                        "api-providers"=>view!{<providers::Providers p/>}.into_any(),
                        "usage"=>view!{<UsageSettings p/>}.into_any(),
                        "skills"=>view!{<extensions::Extensions ui kind="skill"/>}.into_any(),
                        "mcp"=>view!{<extensions::Extensions ui kind="mcp"/>}.into_any(),
                        engine=>if let Some((id,_))=ENGINES.into_iter().find(|(id,_)|*id==engine){view!{<Connection p engine=id/>}.into_any()}else{().into_any()},
                    };
                    view!{<div class="settings-scroll"><div class="settings-fields">{contents}</div></div>}
                }}
                <footer class="settings-footer" hidden=move ||matches!(tab.get().as_str(),"skills"|"mcp")>
                    <Show when=move ||!p.error.get().is_empty()><div class="form-error" role="alert">{move ||ui.lang.t(&p.error.get())}</div></Show>
                    <button class="secondary-button" disabled=move ||p.saving.get() on:click=move |_|p.close()>{move ||ui.lang.t("取消")}</button>
                    <button class="primary-button" disabled=move ||p.saving.get() on:click=move |_|p.save()>
                        {move ||ui.lang.t(if p.saving.get(){"正在保存…"}else if ENGINES.iter().any(|(id,_)|*id==tab.get()){"保存连接"}else{"保存设置"})}
                    </button>
                </footer>
            </div>
        </section>
    }
}

#[component]
fn General(p: Preferences) -> impl IntoView {
    let ui = p.ui;
    let manual_updates = move || {
        spawn_local(async move {
            match call("runtime:checkUpdates", json!({})).await {
                Ok(status) => ui.harness_updates.set(status),
                Err(error) => {
                    let _ = p.error.try_set(error);
                }
            }
        });
    };
    view! {
        <h2>{move ||ui.lang.t("通用")}</h2>
        <p class="settings-description">{move ||ui.lang.t("管理界面语言、新对话的工作目录和常用快捷键。")}</p>
        <section class="settings-card">
            <label class="form-field">{move ||ui.lang.t("默认工作目录")}<div class="path-input">
                <input prop:value=move ||p.get(&["defaultWorkspace"]) on:input=move |e|p.set(&["defaultWorkspace"],json!(event_target_value(&e)))/>
                <button class="secondary-button" on:click=move |_|p.choose("chooseDirectory",move |path|p.set(&["defaultWorkspace"],json!(path)))>
                    {icon("folder-open")}{move ||ui.lang.t("选择")}
                </button>
            </div></label>
        </section>
        <h3 class="settings-section-title">{move ||ui.lang.t("界面语言")}</h3>
        <section class="settings-card">
            <label class="form-field">{move ||ui.lang.t("显示语言")}
                <select aria-label=move ||ui.lang.t("显示语言") prop:value=move ||p.get(&["language"])
                    on:change=move |e|p.set(&["language"],json!(event_target_value(&e)))>
                    <option value="system" selected=move ||matches!(p.get(&["language"]).as_str(),""|"system")>{move ||ui.lang.t("跟随系统")}</option>
                    <option value="zh-CN" selected=move ||p.get(&["language"])=="zh-CN">"简体中文"</option>
                    <option value="en" selected=move ||p.get(&["language"])=="en">"English"</option>
                </select>
            </label>
        </section>
        <h3 class="settings-section-title">{move ||ui.lang.t("上下文转换")}</h3>
        <section class="settings-card">
            <label class="form-field">{move ||ui.lang.t("摘要模型")}
                <select prop:value=move ||p.get(&["summaryModel"]) on:change=move |e|p.set(&["summaryModel"],json!(event_target_value(&e)))>
                    <option value="" selected=move ||p.get(&["summaryModel"]).is_empty()>{move ||ui.lang.t("跟随来源模型")}</option>
                    {move ||p.value.with(|s|items(&s["apiProviders"]).iter().flat_map(|provider|{
                        let mut options=items(&provider["models"]).to_vec();
                        if !options.contains(&provider["model"]){options.insert(0,provider["model"].clone());}
                        options.iter().filter_map(|v|{
                            let model=v.as_str().filter(|s|!s.is_empty())?;
                            let key=format!("api:{}:{}",txt(&provider["id"]),model);
                            let label=format!("{} · {}",txt(&provider["name"]),model);
                            Some(view!{<option selected=p.get(&["summaryModel"])==key value=key>{label}</option>})
                        }).collect::<Vec<_>>()
                    }).collect_view())}
                </select>
            </label>
            <p class="settings-description">{move ||ui.lang.t("历史超限时将有效内容发送给所选模型生成摘要，可能产生费用。无法独立调用时在本地精简。")}</p>
            <label class="form-field">{move ||format!("{} · {}",ui.lang.t("模型窗口覆盖"),ui.model())}
                <input type="number" min="512" max="4000000" placeholder=move ||ui.lang.t("自动检测")
                  prop:value=move ||p.value.with(|v|v["contextWindows"][ui.model()].as_u64().map(|n|n.to_string()).unwrap_or_default())
                  on:change=move |e|{let key=ui.model();let n=event_target_value(&e).parse::<u64>().ok();p.value.update(|v|{
                      if let Some(n)=n{v["contextWindows"][&key]=json!(n.clamp(512,4000000));}
                      else if let Some(m)=v["contextWindows"].as_object_mut(){m.remove(&key);}
                  });}/>
            </label>
        </section>
        <h3 class="settings-section-title">{move ||ui.lang.t("EntroTect 更新")}</h3>
        <section class="settings-card">
            <Switch lang=ui.lang label="自动更新 EntroTect" detail="启动后在后台检查和下载，退出应用时安装已验证的更新。"
                checked=Signal::derive(move ||p.value.with(|s|s["autoAppUpdate"]!=false))
                toggle=Callback::new(move |_|p.value.update(|s|s["autoAppUpdate"]=json!(s["autoAppUpdate"]==false)))/>
            <div class="preference-switch-row">
                <div role="status" aria-label=move ||ui.lang.t("应用更新状态")>
                    <strong>{move ||ui.app_update.with(|v|ui.lang.format("当前版本 {0}",&[maybe(&v["version"]).unwrap_or("…")]))}</strong>
                    <p>{move ||ui.app_update.with(|v|ui.lang.t(maybe(&v["detail"]).unwrap_or_else(||match txt(&v["state"]){
                        "portable"=>"当前为解压版，请从发布页下载最新版。","unconfigured"=>"尚未绑定 GitHub 发布源。","ready"=>"新版已下载，退出时自动安装。",_=>"检查应用更新"
                    })))}</p>
                </div>
                <div class="app-update-settings-actions">
                    <button class="secondary-button" on:click=move |_|ui.modal.set("updates".into())>{icon("file")}{move ||ui.lang.t("查看更新日志")}</button>
                    <Show when=move ||ui.app_update.get()["state"]=="ready" fallback=move ||view!{
                        <button class="secondary-button" disabled=move ||ui.app_update.with(|v|matches!(txt(&v["state"]),"portable"|"unconfigured"|"checking"|"downloading"))
                            on:click=move |_|ui.act(async move{ui.app_update.set(call("app:checkUpdate",json!({})).await?);Ok(())})>
                            {icon("refresh")}{move ||ui.lang.t("检查应用更新")}
                        </button>
                    }>
                        <button class="secondary-button" disabled=move ||ui.chats.with(|chats|chats.iter().any(is_busy))
                            on:click=move |_|ui.act(async move{call("app:installUpdate",json!({})).await?;Ok(())})>
                            {icon("refresh")}{move ||ui.lang.t("重启并更新")}
                        </button>
                    </Show>
                </div>
            </div>
        </section>
        <h3 class="settings-section-title">{move ||ui.lang.t("Harness 启动")}</h3>
        <section class="settings-card">
            <Switch lang=ui.lang label="启动上次使用的 Harness" detail="打开应用时，在后台预热上次使用的执行器，并恢复上次打开的对话。"
                checked=Signal::derive(move ||p.value.with(|s|s["startup"]["followLast"]!=false))
                toggle=Callback::new(move |_|p.value.update(|s|s["startup"]["followLast"]=json!(s["startup"]["followLast"]==false)))/>
            {ENGINES.into_iter().map(|(id,title)|{
                let checked=move ||p.value.with(|s|items(&s["startup"]["additional"]).iter().any(|row|row==id));
                let unavailable=move ||id=="zcode"&&p.value.with(|s|{
                    let auth=txt(&s["zcode"]["authMode"]);
                    auth!="api"&&!(auth=="native-api"&&s["sharedApi"]["standalone"].is_object())
                });
                let label=move ||format!("{} {title}",ui.lang.t("随应用启动"));
                view!{<div class="preference-switch-row">
                    <div><strong>{label}</strong><p>{move ||ui.lang.t(if unavailable(){
                        "ZCode 账号登录按轮启动。使用 API Key 时支持后台预热。"
                    }else{"每次打开应用都在后台预热此执行器。"})}</p></div>
                    <button class="preference-switch" role="switch" aria-label=label aria-checked=move ||aria(checked())
                        disabled=move ||unavailable()&&!checked() on:click=move |_|p.value.update(|s|{
                            let mut rows=items(&s["startup"]["additional"]).to_vec();
                            if rows.iter().any(|row|row==id){rows.retain(|row|row!=id);}else{rows.push(json!(id));}
                            s["startup"]["additional"]=json!(rows);
                        })><span></span></button>
                </div>}
            }).collect_view()}
        </section>
        <h3 class="settings-section-title">{move ||ui.lang.t("Harness 更新")}</h3>
        <section class="settings-card">
            {ENGINES.into_iter().map(|(id,title)|{
                let label=move ||format!("{} {title}",ui.lang.t("自动更新"));
                view!{<div class="preference-switch-row">
                    <div><strong>{label}</strong><p>{move ||ui.harness_updates.with(|status|{
                        let row=&status[id];
                        let current=maybe(&row["version"]).map(|version|ui.lang.format("当前版本 {0}。",&[version])).unwrap_or_default();
                        let detail=maybe(&row["detail"]).map(|detail|ui.lang.t(detail)).unwrap_or_else(||ui.lang.t(match txt(&row["state"]){
                            "checking"=>"正在检查更新…","preparing"=>"正在准备新版…","ready"=>"新版已准备好",
                            "external"=>"使用自定义程序","current"=>"已是最新版本",_=>"新版准备好后将在下次启动时启用。",
                        }));
                        format!("{current}{detail}")
                    })}</p></div>
                    <button class="preference-switch" role="switch" aria-label=label
                        aria-checked=move ||aria(p.value.with(|s|s["harnessUpdates"][id]!=false))
                        disabled=move ||ui.harness_updates.with(|status|status[id]["state"]=="external")
                        on:click=move |_|p.value.update(|s|s["harnessUpdates"][id]=json!(s["harnessUpdates"][id]==false))><span></span></button>
                </div>}
            }).collect_view()}
            <div class="preference-switch-row">
                <div><strong>{move ||ui.lang.t("检查更新")}</strong><p>{move ||ui.lang.t("使用已保存的自动更新设置。")}</p></div>
                <button class="secondary-button" on:click=move |_|manual_updates()>{icon("refresh")}{move ||ui.lang.t("立即检查")}</button>
            </div>
        </section>
        <h3 class="settings-section-title">{move ||ui.lang.t("键盘快捷键")}</h3>
        <div class="settings-card shortcut-list">
            {[("新对话","Ctrl + N"),("快速跳转","Ctrl + K"),("发送任务","Enter"),("输入换行","Shift + Enter"),("浏览 Harness 命令","/")]
                .into_iter().map(|(label,key)|view!{<div><span>{move ||ui.lang.t(label)}</span><kbd>{key}</kbd></div>}).collect_view()}
        </div>
    }
}

#[component]
fn Switch(
    lang: Language,
    label: &'static str,
    detail: &'static str,
    checked: Signal<bool>,
    toggle: Callback<()>,
) -> impl IntoView {
    view! {<div class="preference-switch-row">
        <div><strong>{move ||lang.t(label)}</strong><p>{move ||lang.t(detail)}</p></div>
        <button class="preference-switch" role="switch" aria-label=move ||lang.t(label) aria-checked=move ||aria(checked.get())
            on:click=move |_|toggle.run(())><span></span></button>
    </div>}
}

#[component]
fn Appearance(p: Preferences) -> impl IntoView {
    let ui = p.ui;
    view! {
        <h2>{move ||ui.lang.t("外观")}</h2><p class="settings-description">{move ||ui.lang.t("主题和强调色即时预览，保存后应用。")}</p>
        <div class="theme-options" role="group" aria-label=move ||ui.lang.t("主题")>
            {[("system","跟随系统","与系统外观同步"),("light","月之亮面","浅色界面"),("dark","月之暗面","深色界面")]
                .into_iter().map(|(id,label,detail)|{
                    let selected=move ||p.get(&["theme"])==id;
                    view!{<button class="theme-option" aria-pressed=move ||aria(selected()) on:click=move |_|{
                        p.set(&["theme"],json!(id));ui.colors.update(|colors|colors.0=id.into());
                    }>
                        <div class=format!("theme-sample sample-{id}") aria-hidden="true"><i></i><div><i></i><i></i><b></b></div></div>
                        <div><strong>{move ||ui.lang.t(label)}</strong><small>{move ||ui.lang.t(detail)}</small></div>
                        <Show when=selected><span class="theme-check">{icon("check")}</span></Show>
                    </button>}
                }).collect_view()}
        </div>
        <section class="settings-card accent-settings" aria-labelledby="accent-title">
            <h3 id="accent-title">{move ||ui.lang.t("强调色")}</h3>
            <div class="accent-options" role="group" aria-label=move ||ui.lang.t("强调色")>
                {[("pink","粉色","#FAEEF4"),("blue","蓝色","#EBF2FE"),("violet","紫色","#F2EDFA"),("teal","青色","#E8F6F3"),
                    ("amber","琥珀色","#FFF2E3"),("graphite","石墨灰","#EEEFF2")].into_iter().map(|(id,label,color)|{
                    let selected=move ||p.get(&["accentColor"])==id;
                    view!{<button class="accent-option" aria-pressed=move ||aria(selected()) on:click=move |_|{
                        p.set(&["accentColor"],json!(id));ui.colors.update(|colors|colors.1=id.into());
                    }>
                        <span class="accent-swatch" style:background-color=color aria-hidden="true"></span>
                        {move ||ui.lang.t(label)}
                    </button>}
                }).collect_view()}
            </div>
        </section>
    }
}

#[component]
fn Connection(p: Preferences, engine: &'static str) -> impl IntoView {
    let ui = p.ui;
    let position = ENGINES
        .iter()
        .position(|(id, _)| *id == engine)
        .unwrap_or_default();
    let route = move || {
        if matches!(p.cfg(engine, "authMode").as_str(), "api" | "native-api") {
            "api"
        } else {
            "login"
        }
    };
    let providers =
        Memo::new(move |_| p.value.with(|value| items(&value["apiProviders"]).to_vec()));
    let default_provider = move || {
        let id = p.cfg(engine, "apiProviderId");
        if !id.is_empty() {
            return id;
        }
        let legacy = format!("legacy-{engine}");
        providers.with(|rows| {
            rows.iter()
                .find(|row| row["id"] == legacy)
                .or_else(|| rows.first())
                .map(|row| txt(&row["id"]).to_owned())
                .unwrap_or_default()
        })
    };

    let isolated = move || {
        p.value
            .with(|v| engine_config(v, engine)["isolatedNative"] == true)
    };
    let login_started = RwSignal::new(false);
    let saved_isolated = move || {
        ui.boot
            .with(|boot| engine_config(&boot["settings"], engine)["isolatedNative"] == true)
    };
    let connection_model = move || p.value.with(|value| default_model(value, engine));
    let capabilities = move || {
        let model = connection_model();
        let workspace = p.get(&["defaultWorkspace"]);
        let key = format!(
            "{engine}\n{}\n{model}",
            entrotect_core::project_key(&workspace)
        );
        if let Some(value) = ui
            .native_models
            .with(|catalogs| catalogs.get(&key).cloned())
        {
            if !value.is_null() {
                return value["reasoning"].clone();
            }
        }
        ui.boot.with(|boot| {
            items(&boot["reasoning"])
                .iter()
                .find(|row| row["harness"] == engine && row["modelId"] == model)
                .cloned()
                .unwrap_or_default()
        })
    };
    view! {
        <h2>{brand(engine)}{name(engine)}</h2>
        <p class="settings-description">{move ||ui.lang.t("设置新对话的默认连接方式。")}</p>
        <section class="settings-card connection-form">
            <h3>{move ||ui.lang.t("连接方式")}</h3>
            <div class="segmented" role="group" aria-label=move ||ui.lang.t("连接方式")>
                {ROUTES.into_iter().map(|(key,label)|view!{
                    <button aria-pressed=move ||aria(route()==key)
                        disabled=move ||key=="api" && providers.with(Vec::is_empty)
                        on:click=move |_|{
                            p.field(engine,"authMode",json!(key));
                            if key=="api" && p.cfg(engine,"apiProviderId").is_empty() {
                                p.field(engine,"apiProviderId",json!(default_provider()));
                            }
                        }>{move ||ui.lang.t(label)}</button>
                }).collect_view()}
            </div>
            <Show when=move ||route()=="api" && !providers.with(Vec::is_empty)>
                <label class="form-field">{move ||ui.lang.t("默认供应商")}
                    <select aria-label=move ||ui.lang.t("默认供应商")
                        prop:value=default_provider
                        on:change=move |event|p.field(engine,"apiProviderId",json!(event_target_value(&event)))>
                        {move ||providers.get().into_iter().map(|row| {
                            let id=txt(&row["id"]).to_owned();
                            let selected=id.clone();
                            view!{<option value=id selected=move ||default_provider()==selected>
                                {ui.lang.t(txt(&row["name"]))}
                            </option>}
                        }).collect_view()}
                    </select>
                </label>
            </Show>
            <div class="settings-card-title">
                <small>{move ||ui.lang.t(if route()=="login" {
                    "使用此 Harness 的账号登录。"
                } else { "主界面也可以直接选择其他已保存供应商的模型。" })}</small>
                <button class="secondary-button" on:click=move |_|ui.settings.set("api-providers".into())>
                    {move ||ui.lang.t("管理 API 供应商")}
                </button>
            </div>
            {matches!(engine,"codex"|"kimi").then(||view!{
                <Show when=move ||route()=="login">
                    <div class="isolated-login">
                        <Switch lang=ui.lang label="在 EntroTect 中独立登录" detail="在 EntroTect 的运行目录中保存登录。"
                            checked=Signal::derive(isolated) toggle=Callback::new(move |_|p.field(engine,"isolatedNative",json!(!isolated())))/>
                        <Show when=isolated>
                            <div class="isolated-login-actions">
                                <button class="secondary-button" disabled=move ||p.saving.get()||!saved_isolated()
                                    on:click=move |_|spawn_local(async move{
                                        match call("agent:login",json!({"harness":engine})).await{
                                            Ok(_)=>{let _=login_started.try_set(true);}
                                            Err(error)=>{let _=p.error.try_set(error);}
                                        }
                                    })>{move ||ui.lang.t("打开登录")}</button>
                            </div>
                            <Show when=move ||login_started.get()><p>{move ||ui.lang.t("请在登录窗口完成操作。")}</p></Show>
                        </Show>
                    </div>
                </Show>
            })}
            <Show when=move ||route()=="login"&&engine=="deepseek">
                <label class="form-field">{move ||ui.lang.t("默认模型")}
                    <input prop:value=move ||p.cfg(engine,"model") on:input=move |e|p.field(engine,"model",json!(event_target_value(&e)))/>
                </label>
            </Show>
            <Show when=move ||!items(&capabilities()["levels"]).is_empty()>
                <label class="form-field">{move ||ui.lang.t("默认思考强度")}
                    <select prop:value=move ||p.cfg(engine,"reasoning") on:change=move |e|p.field(engine,"reasoning",json!(event_target_value(&e)))>
                        <option value="">"auto"</option>
                        {move ||items(&capabilities()["levels"]).iter().map(|level|{
                            let id=txt(&level["id"]).to_owned();let title=ui.lang.effort(&id,txt(&level["label"]));
                            view!{<option value=id.clone() selected=move ||p.cfg(engine,"reasoning")==id>{title}</option>}
                        }).collect_view()}
                    </select>
                </label>
            </Show>
        </section>
        <section class="settings-card connection-form">
            <h3>{move ||ui.lang.t("执行器设置")}</h3>
            <label class="form-field">{move ||ui.lang.t("程序路径")}<div class="path-input">
                <input prop:value=move ||p.cfg(engine,"executable") on:input=move |e|p.field(engine,"executable",json!(event_target_value(&e)))/>
                <button class="secondary-button" on:click=move |_|p.choose("chooseExecutable",move|path|p.field(engine,"executable",json!(path)))>
                    {icon("folder-open")}{move ||ui.lang.t("选择")}
                </button>
            </div></label>
            <label class="form-field">{move ||ui.lang.t("数据目录")}<div class="path-input">
                <input prop:value=move ||p.cfg(engine,"home") on:input=move |e|p.field(engine,"home",json!(event_target_value(&e)))/>
                <button class="secondary-button" on:click=move |_|p.choose("chooseDirectory",move|path|p.field(engine,"home",json!(path)))>
                    {icon("folder-open")}{move ||ui.lang.t("选择")}
                </button>
            </div></label>
            <label class="form-field">{move ||ui.lang.t("启动参数")}
                <input prop:value=move ||p.args.with(|values|values[position].clone())
                    on:input=move |e|p.args.update(|values|values[position]=event_target_value(&e))/>
            </label>
        </section>
    }
}

#[component]
fn UsageSettings(p: Preferences) -> impl IntoView {
    let ui = p.ui;
    let engine = RwSignal::new(ui.harness.get_untracked());
    let data = RwSignal::new(Value::Null);
    let error = RwSignal::new(String::new());
    let refresh = move |force: bool| {
        let selected = engine.get_untracked();
        spawn_local(async move {
            match call("account:usage", json!({"harness":selected,"refresh":force})).await {
                Ok(value) => {
                    if engine
                        .try_get_untracked()
                        .is_some_and(|current| current == selected)
                    {
                        data.set(value);
                    }
                }
                Err(problem) => {
                    let _ = error.try_set(problem);
                }
            }
        });
    };
    Effect::new(move |_| {
        engine.track();
        data.set(Value::Null);
        refresh(false);
    });
    let region = move || {
        p.value
            .with(|s| maybe(&s["quotaRegion"]).unwrap_or("auto").to_owned())
    };
    view! {
        <h2>{move ||ui.lang.t("用量")}</h2>
        <usage_dashboard::Dashboard ui/>
        <h3 class="settings-section-title">{move ||ui.lang.t("账户额度与余额")}</h3>
        <div class="segmented usage-tabs" aria-label=move ||ui.lang.t("用量来源")>
            {ENGINES.into_iter().map(|(id,_)|view!{
                <button aria-pressed=move ||aria(engine.get()==id) on:click=move |_|engine.set(id.into())>{brand(id)}{nav_name(id)}</button>
            }).collect_view()}
        </div>
        <section class="settings-card usage-settings">
            <Show when=move ||engine.get()=="zcode">
                <label class="form-field">{move ||ui.lang.t("查询区域")}
                    <select aria-label=move ||ui.lang.t("查询区域") prop:value=region on:change=move |e|p.set(&["quotaRegion"],json!(event_target_value(&e)))>
                        {[("auto","自动"),("zai","Z.ai 国际版"),("bigmodel","智谱开放平台")].into_iter().map(|(id,label)|view!{
                            <option value=id selected=move ||region()==id>{move ||ui.lang.t(label)}</option>
                        }).collect_view()}
                    </select>
                </label>
                <label class="form-field">{move ||ui.lang.t("Coding Plan 用量 Key")}
                    <input type="password" autocomplete="off"
                        placeholder=move ||ui.lang.t(if p.value.with(|s|s["hasZcodeUsageKey"]==true){"已保存 · 留空保持现有 Key"}else{"输入 API Key"})
                        prop:value=move ||p.keys.with(|keys|txt(&keys["zcodeUsage"]).to_owned())
                        on:input=move |e|p.keys.update(|keys|{
                            let value=event_target_value(&e);if value.trim().is_empty(){keys.as_object_mut().unwrap().remove("zcodeUsage");}
                            else{keys["zcodeUsage"]=json!(value);}
                        })/>
                </label>
                <button class="secondary-button" on:click=move |_|p.keys.update(|keys|keys["zcodeUsage"]=Value::Null)>
                    {move ||ui.lang.t("清除用量 Key")}
                </button>
            </Show>
            <UsageDetails ui data=Signal::derive(move ||data.get()) refresh=Callback::new(move |_|refresh(true))/>
            <Show when=move ||!error.get().is_empty()><p role="alert">{move ||ui.lang.t(&error.get())}</p></Show>
        </section>
        <section class="settings-card" aria-label=move ||ui.lang.t("对话指标")>
            <h3>{move ||ui.lang.t("对话指标")}</h3>
            {[("showTokenSpeed","输出速度","本轮输出 token 数除以执行耗时。"),("showCacheHitRate","缓存命中率","本轮从缓存读取的输入 token 占全部输入的比例。")].into_iter().map(|(key,label,detail)| {
                let checked=move ||p.value.with(|s|s[key]!=false);
                view!{<Switch lang=ui.lang label detail checked=Signal::derive(checked)
                    toggle=Callback::new(move |_|p.set(&[key],json!(!checked())))/>}
            }).collect_view()}
        </section>
    }
}

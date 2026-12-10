use super::*;
use crate::desktop::provider_brand;
use entrotect_core::api_presets;

fn provider(preset: &str, id: &str) -> Value {
    match api_presets().iter().find(|entry| entry.id == preset) {
        Some(entry) => json!({
            "id":id, "preset":entry.id, "name":entry.name, "baseUrl":entry.base_url,
            "protocol":entry.protocol, "model":entry.models.first().cloned().unwrap_or_default(), "models":entry.models
        }),
        None => {
            json!({"id":id, "preset":"", "name":"", "baseUrl":"", "protocol":"chat-completions", "model":"", "models":[]})
        }
    }
}

#[component]
pub(super) fn Providers(p: Preferences) -> impl IntoView {
    let ui = p.ui;
    let edit = RwSignal::new(Value::Null);
    let secret = RwSignal::new(String::new());
    let import = RwSignal::new(false);
    let source = RwSignal::new("deepseek".to_owned());
    let imported_model = RwSignal::new(String::new());
    let rows = Memo::new(move |_| p.value.with(|value| items(&value["apiProviders"]).to_vec()));
    let existing = move || {
        let id = edit.with(|value| txt(&value["id"]).to_owned());
        ui.boot.with(|boot| {
            items(&boot["settings"]["apiProviders"])
                .iter()
                .any(|row| row["id"] == id)
        })
    };
    let set = move |key: &'static str, value: Value| edit.update(|draft| draft[key] = value);
    let save = move || {
        let row = edit.get_untracked();
        let id = txt(&row["id"]).to_owned();
        p.value.update(|settings| {
            let mut providers = items(&settings["apiProviders"]).to_vec();
            if let Some(previous) = providers.iter_mut().find(|provider| provider["id"] == id) {
                *previous = row;
            } else {
                providers.push(row);
            }
            settings["apiProviders"] = json!(providers);
        });
        if let Some(key) =
            secret.with_untracked(|secret| (!secret.trim().is_empty()).then(|| secret.clone()))
        {
            p.keys.update(|keys| keys["providerKeys"][&id] = json!(key));
        }
        p.persist(
            false,
            Value::Null,
            Some(Callback::new(move |_| {
                edit.set(Value::Null);
                secret.set(String::new());
            })),
        );
    };
    let remove = move || {
        let id = edit.with_untracked(|row| txt(&row["id"]).to_owned());
        p.value.update(|settings| {
            settings["apiProviders"] = json!(items(&settings["apiProviders"])
                .iter()
                .filter(|row| row["id"] != id)
                .collect::<Vec<_>>());
        });
        edit.set(Value::Null);
        secret.set(String::new());
        // Deletion remains a draft until the settings footer is saved.
    };
    let clear_key = move || secret.set(String::new());
    view! {
        <div class="provider-heading">
            <div>
                <h2>{move ||ui.lang.t("API 供应商")}</h2>
                <p class="settings-description">{move ||ui.lang.t("添加后，直接在主界面选择供应商的模型。")}</p>
            </div>
            <div class="provider-actions">
                <button class="secondary-button" disabled=move ||p.saving.get()
                    on:click=move |_|{edit.set(Value::Null);clear_key();import.update(|value|*value=!*value);}>
                    {icon("download")}{move ||ui.lang.t("从独立 Harness 导入")}
                </button>
                <button class="primary-button" disabled=move ||p.saving.get()
                    on:click=move |_|{import.set(false);clear_key();edit.set(provider("deepseek",&super::super::state::uuid()));}>
                    {icon("plus")}{move ||ui.lang.t("添加供应商")}
                </button>
            </div>
        </div>
        <Show when=move ||import.get()>
            <section class="settings-card connection-form" aria-label=move ||ui.lang.t("从独立 Harness 导入")>
                <label class="form-field">{move ||ui.lang.t("独立 Harness")}
                    <select prop:value=move ||source.get() on:change=move |event|source.set(event_target_value(&event))>
                        {ENGINES.into_iter().map(|(id,title)|view!{
                            <option value=id selected=move ||source.get()==id>{title}</option>
                        }).collect_view()}
                    </select>
                </label>
                <label class="form-field">{move ||ui.lang.t("默认模型")}
                    <input prop:value=move ||imported_model.get() placeholder=move ||ui.lang.t("留空沿用独立端默认模型")
                        on:input=move |event|imported_model.set(event_target_value(&event))/>
                </label>
                <button class="primary-button provider-submit" disabled=move ||p.saving.get()
                    on:click=move |_|p.persist(false,json!({"harness":source.get_untracked(),"model":imported_model.get_untracked().trim()}),
                        Some(Callback::new(move |_|{import.set(false);imported_model.set(String::new());})))>
                    {move ||ui.lang.t("导入 API Key")}
                </button>
            </section>
        </Show>
        <Show when=move ||edit.with(|value|!value.is_null())>
            <section class="settings-card connection-form provider-editor" aria-label=move ||ui.lang.t("供应商设置")>
                <Show when=move ||!existing()>
                    <label class="form-field">{move ||ui.lang.t("供应商预设")}
                        <select prop:value=move ||edit.with(|value|txt(&value["preset"]).to_owned())
                            on:change=move |event|{
                                let id=edit.with_untracked(|row|txt(&row["id"]).to_owned());
                                clear_key();
                                edit.set(provider(&event_target_value(&event),&id));
                            }>
                            {api_presets().iter().map(|preset|view!{
                                <option value=&preset.id selected=move ||edit.with(|row|row["preset"]==preset.id)>{move ||ui.lang.t(&preset.name)}</option>
                            }).collect_view()}
                            <option value="" selected=move ||edit.with(|row|row["preset"]=="")>{move ||ui.lang.t("自定义供应商")}</option>
                        </select>
                    </label>
                </Show>
                <label class="form-field">"API Key"
                    <input type="password" autocomplete="off" prop:value=move ||secret.get()
                        placeholder=move ||ui.lang.t(if existing(){"已保存 · 留空保持现有 Key"}else{"输入 API Key"})
                        on:input=move |event|secret.set(event_target_value(&event))/>
                </label>
                <details class="advanced-settings provider-advanced" open=move ||edit.with(|row|row["preset"]=="")>
                    <summary>{move ||ui.lang.t("地址、协议与模型")}</summary>
                    {[
                        ("name","供应商名称",""),
                        ("baseUrl","API 地址","https://api.example.com/v1"),
                        ("model","默认模型",""),
                    ].into_iter().map(|(key,label,hint)| view!{
                        <label class="form-field">{move ||ui.lang.t(label)}
                            <input placeholder=hint prop:value=move ||edit.with(|row|txt(&row[key]).to_owned())
                                on:input=move |event|set(key,json!(event_target_value(&event)))/>
                        </label>
                    }).collect_view()}
                    <label class="form-field">{move ||ui.lang.t("上游协议")}
                        <select prop:value=move ||edit.with(|row|txt(&row["protocol"]).to_owned())
                            on:change=move |event|set("protocol",json!(event_target_value(&event)))>
                            {PROTOCOLS.into_iter().map(|(id,title)|view!{
                                <option value=id selected=move ||edit.with(|row|row["protocol"]==id)>{title}</option>
                            }).collect_view()}
                        </select>
                    </label>
                    <label class="form-field">{move ||ui.lang.t("其他模型 ID")}
                        <textarea rows="3" placeholder=move ||ui.lang.t("每行一个模型 ID")
                            prop:value=move ||edit.with(|row|items(&row["models"]).iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"))
                            on:change=move |event|set("models",json!(event_target_value(&event).lines().collect::<Vec<_>>()))>
                        </textarea>
                    </label>
                </details>
                <div class="provider-actions">
                    <Show when=existing>
                        <button class="secondary-button" disabled=move ||p.saving.get() on:click=move |_|remove()>
                            {move ||ui.lang.t("移除供应商")}
                        </button>
                    </Show>
                    <button class="primary-button" disabled=move ||p.saving.get()
                        || (!existing() && secret.with(|key|key.trim().is_empty()))
                        || edit.with(|row|["name","baseUrl","model"].into_iter().any(|key|maybe(&row[key]).is_none()))
                        on:click=move |_|save()>{move ||ui.lang.t("保存供应商")}</button>
                </div>
            </section>
        </Show>
        <section class="settings-card provider-list" aria-label=move ||ui.lang.t("已保存供应商")>
            <Show when=move ||rows.with(Vec::is_empty)>
                <p class="settings-info">{move ||ui.lang.t("还没有保存 API Key。")}</p>
            </Show>
            <For each=move ||rows.get() key=|row|row.to_string() children=move |row| {
                let title = ui.lang.t(txt(&row["name"]));
                let location = txt(&row["baseUrl"]).to_owned();
                view!{
                    <button class="provider-list-row" disabled=move ||p.saving.get() on:click=move |_|{
                        import.set(false);clear_key();edit.set(row.clone());
                    }>
                        {provider_brand(txt(&row["preset"]), &title)}
                        <span><strong>{title}</strong><small>{location}</small></span>{icon("chevron")}
                    </button>
                }
            }/>
        </section>
    }
}

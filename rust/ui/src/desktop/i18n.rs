use leptos::prelude::*;
use std::{collections::HashMap, sync::OnceLock};
use wasm_bindgen::JsCast;

static ENGLISH: OnceLock<HashMap<String, String>> = OnceLock::new();

#[derive(Clone, Copy)]
pub struct Language(pub RwSignal<bool>);

impl Language {
    pub fn t(self, value: &str) -> String {
        if self.0.get() {
            let table = ENGLISH.get_or_init(|| {
                serde_json::from_str(include_str!("english.json")).unwrap_or_default()
            });
            if let Some(translation) = table.get(value) {
                return translation.clone();
            }
        }
        value.to_owned()
    }
    pub fn effort(self, id: &str, fallback: &str) -> String {
        self.t(match id {
            "" => "自动",
            "none" | "off" => "关闭",
            "minimal" => "最低",
            "low" => "低",
            "medium" => "中",
            "high" => "高",
            "xhigh" => "极高",
            "max" => "最高",
            "ultra" => "Ultra",
            "persistent" => "持续",
            _ => fallback,
        })
    }
    pub fn format(self, value: &str, args: &[&str]) -> String {
        let mut value = self.t(value);
        for (index, arg) in args.iter().enumerate() {
            value = value.replace(&format!("{{{index}}}"), arg);
        }
        value
    }
}

pub fn appearance(theme: &str, accent: &str, english: bool) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(root) = window
        .document()
        .and_then(|document| document.document_element())
    else {
        return;
    };
    let dark = theme == "dark"
        || (theme == "system"
            && window
                .match_media("(prefers-color-scheme: dark)")
                .ok()
                .flatten()
                .is_some_and(|media| media.matches()));
    let next = if dark { "dark" } else { "light" };
    let changed = root.get_attribute("data-theme").as_deref() != Some(next)
        || root.get_attribute("data-accent").as_deref() != Some(accent);
    if changed {
        let _ = root.set_attribute("data-theme-switching", "");
    }
    let _ = root.set_attribute("data-theme", next);
    let _ = root.set_attribute("data-accent", accent);
    let _ = root.set_attribute("lang", if english { "en" } else { "zh-CN" });
    let palette = match accent {
        "blue" => ["#EBF2FE", "#245596", "#B8D3FF", "#79A7F1", "#295FA6"],
        "violet" => ["#F2EDFA", "#614292", "#D9C5FB", "#AD90E2", "#6A489D"],
        "teal" => ["#E8F6F3", "#216657", "#A9E2D4", "#63BAA6", "#246A5B"],
        "amber" => ["#FFF2E3", "#81501D", "#F4CE9B", "#DCA26A", "#86521C"],
        "graphite" => ["#EEEFF2", "#4A5061", "#CFD4E1", "#A1A8BA", "#4C5364"],
        _ => ["#FAEEF4", "#873553", "#F2C5DC", "#E17EAD", "#A9396B"],
    };
    if let Some(root) = root.dyn_ref::<web_sys::HtmlElement>() {
        for (key, value) in [
            "--accent",
            "--accent-light-ink",
            "--accent-dark-ink",
            "--accent-fill",
            "--accent-title",
        ]
        .into_iter()
        .zip(palette)
        {
            let _ = root.style().set_property(key, value);
        }
    }
    if changed {
        leptos::prelude::request_animation_frame(move || {
            leptos::prelude::request_animation_frame(move || {
                let _ = root.remove_attribute("data-theme-switching");
            })
        });
    }
}

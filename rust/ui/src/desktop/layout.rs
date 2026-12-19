use super::{
    aria, brand,
    chat::{Composer, Transcript},
    choose_workspace, engine_title, icon,
    inspector::Inspector,
    projects::Projects,
    state::{file_name, Ui},
    UpdateReminder,
};
use leptos::{html, prelude::*};
use serde_json::{json, Value};
use std::cell::Cell;
use wasm_bindgen::{closure::Closure, JsCast};
use web_sys::{HtmlElement, KeyboardEvent, PointerEvent, ResizeObserver};

const SIDES: [&str; 2] = ["left", "right"];
const LABELS: [&str; 2] = ["调整左侧栏宽度", "调整右侧栏宽度"];
const MIN: [i32; 2] = [180, 220];
const MAX: [i32; 2] = [440, 1920];
const DEFAULT: [i32; 2] = [246, 306];
const WIDTH_KEY: &str = "entrotect.workspacePaneWidths";

#[derive(Clone, Copy)]
struct Drag {
    side: usize,
    pointer: i32,
    origin: i32,
    width: i32,
    next: i32,
    drawn: i32,
    limit: i32,
}

#[derive(Clone, Copy)]
struct Resize {
    ui: Ui,
    root: NodeRef<html::Div>,
    scheduled: StoredValue<bool>,
    handles: [NodeRef<html::Div>; 2],
    widths: StoredValue<[i32; 2]>,
    preferences: StoredValue<[Option<i32>; 2]>,
    reading: RwSignal<bool>,
    wide: RwSignal<bool>,
    reader_width: StoredValue<Option<i32>>,
    drag: StoredValue<Option<Drag>>,
}

impl Resize {
    fn new(ui: Ui) -> Self {
        let saved = window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|storage| storage.get_item(WIDTH_KEY).ok().flatten())
            .and_then(|value| serde_json::from_str::<Value>(&value).ok())
            .unwrap_or_default();
        let preferences = std::array::from_fn(|side| {
            saved[SIDES[side]]
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .map(|width| width.clamp(MIN[side], MAX[side]))
        });
        Self {
            ui,
            root: NodeRef::new(),
            scheduled: StoredValue::new(false),
            handles: [NodeRef::new(), NodeRef::new()],
            widths: StoredValue::new(DEFAULT),
            preferences: StoredValue::new(preferences),
            reading: RwSignal::new(false),
            wide: RwSignal::new(false),
            reader_width: StoredValue::new(
                saved["reader"]
                    .as_i64()
                    .and_then(|v| i32::try_from(v).ok())
                    .map(|v| v.clamp(MIN[1], MAX[1])),
            ),
            drag: StoredValue::new(None),
        }
    }
    fn shown(self) -> [bool; 2] {
        [self.ui.left.get_untracked(), self.ui.right.get_untracked()]
    }
    fn limit(self, side: usize, total: i32, widths: [i32; 2]) -> i32 {
        let other = if self.shown()[1 - side] {
            widths[1 - side]
        } else {
            0
        };
        (total - 440 - other).clamp(MIN[side], MAX[side])
    }
    fn fit(self) {
        let Some(root) = self.root.get_untracked() else {
            return;
        };
        let size = root.client_width();
        if size == 0 {
            return;
        }
        self.finish(None);
        let prefs = self.preferences.get_value();
        let shown = self.shown();
        let mut widths: [i32; 2] = std::array::from_fn(|side| prefs[side].unwrap_or(DEFAULT[side]));
        if self.reading.get_untracked() && shown[1] {
            let available = size - if shown[0] { widths[0] } else { 0 };
            let auto = (available * 56 / 100).clamp(620, MAX[1]);
            widths[1] = self
                .reader_width
                .get_value()
                .unwrap_or(auto)
                .min((available - 440).max(MIN[1]));
        }
        let minimum: i32 = MIN
            .into_iter()
            .zip(shown)
            .filter_map(|(width, shown)| shown.then_some(width))
            .sum();
        let desired: i32 = widths
            .into_iter()
            .zip(shown)
            .filter_map(|(width, shown)| shown.then_some(width))
            .sum();
        let budget = minimum.max(size - 440);
        if desired > budget {
            for side in 0..2 {
                if shown[side] {
                    widths[side] = MIN[side]
                        + (widths[side] - MIN[side]) * (budget - minimum) / (desired - minimum);
                }
            }
        }
        self.apply(widths);
    }
    fn apply(self, widths: [i32; 2]) {
        let Some(root) = self.root.get_untracked() else {
            return;
        };
        let size = root.client_width();
        self.widths.set_value(widths);
        let wide = widths[1] >= 570;
        if self.wide.get_untracked() != wide {
            self.wide.set(wide);
        }
        for side in 0..2 {
            let value = format!("{}px", widths[side]);
            let style = HtmlElement::style(&root);
            let _ = style.set_property(&format!("--{}-width", SIDES[side]), &value);
            // Keep the inner content at its resting size while the pane slides closed.
            let _ = style.set_property(&format!("--{}-rest", SIDES[side]), &value);
            if let Some(handle) = self.handles[side].get_untracked() {
                let _ = handle.set_attribute("aria-valuenow", &widths[side].to_string());
                let _ = handle
                    .set_attribute("aria-valuemax", &self.limit(side, size, widths).to_string());
            }
        }
    }
    fn set_width(self, side: usize, width: Option<i32>) {
        if side == 1 && self.reading.get_untracked() {
            self.reader_width.set_value(width);
        } else {
            self.preferences.update_value(|prefs| prefs[side] = width);
        }
        let [left, right] = self.preferences.get_value();
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = storage.set_item(
                WIDTH_KEY,
                &json!({"left":left,"right":right,"reader":self.reader_width.get_value()})
                    .to_string(),
            );
        }
        if width.is_none() {
            self.fit();
            return;
        }
        let mut widths = self.widths.get_value();
        if let Some(root) = self.root.get_untracked() {
            widths[side] = width
                .unwrap_or(DEFAULT[side])
                .clamp(MIN[side], self.limit(side, root.client_width(), widths));
            self.apply(widths);
        }
    }
    fn start(self, side: usize, event: PointerEvent) {
        let Some(root) = self.root.get_untracked() else {
            return;
        };
        if event.button() != 0 || !event.is_primary() || self.drag.get_value().is_some() {
            return;
        }
        let Some(handle) = self.handles[side].get_untracked() else {
            return;
        };
        event.prevent_default();
        let _ = handle.focus();
        let _ = handle.set_pointer_capture(event.pointer_id());
        let widths = self.widths.get_value();
        let width = widths[side];
        self.drag.set_value(Some(Drag {
            side,
            pointer: event.pointer_id(),
            origin: event.client_x(),
            width,
            next: width,
            drawn: width,
            limit: self.limit(side, root.client_width(), widths),
        }));
        let _ = root.set_attribute("data-resizing", SIDES[side]);
    }
    fn draw(self, position: i32) {
        let changed = self.drag.try_update_value(|drag| {
            let Some(drag) = drag else { return false };
            drag.next = drag_width(*drag, position);
            drag.next != drag.drawn
        });
        if changed != Some(true) || self.scheduled.get_value() {
            return;
        }
        self.scheduled.set_value(true);
        request_animation_frame(move || {
            if self.scheduled.try_set_value(false).is_some() {
                return;
            }
            let Some(mut drag) = self.drag.get_value() else {
                return;
            };
            if drag.next != drag.drawn {
                drag.drawn = drag.next;
                self.drag.set_value(Some(drag));
                self.paint(drag.side, drag.drawn);
            }
        });
    }
    // The registered width is local to the grid. Avoid layout reads, reactive
    // breakpoints, storage, and resizing the embedded browser until pointerup.
    fn paint(self, side: usize, width: i32) {
        if let Some(root) = self.root.get_untracked() {
            let _ = HtmlElement::style(&root)
                .set_property(&format!("--{}-width", SIDES[side]), &format!("{width}px"));
            if let Some(handle) = self.handles[side].get_untracked() {
                let _ = handle.set_attribute("aria-valuenow", &width.to_string());
            }
        }
    }
    fn finish(self, position: Option<i32>) {
        let Some(drag) = self.drag.try_update_value(Option::take).flatten() else {
            return;
        };
        if let Some(handle) = self.handles[drag.side].get_untracked() {
            if handle.has_pointer_capture(drag.pointer) {
                let _ = handle.release_pointer_capture(drag.pointer);
            }
        }
        let width = position.map_or(drag.width, |x| drag_width(drag, x));
        if width != drag.width {
            self.set_width(drag.side, Some(width));
        } else if drag.drawn != width {
            self.paint(drag.side, width);
        }
        if let Some(root) = self.root.get_untracked() {
            let _ = root.remove_attribute("data-resizing");
        }
    }

    fn key(self, side: usize, event: KeyboardEvent) {
        let Some(root) = self.root.get_untracked() else {
            return;
        };
        if self.drag.get_value().is_some() {
            if event.key() == "Escape" {
                self.finish(None);
            }
            return;
        }
        let widths = self.widths.get_value();
        let step = if event.shift_key() { 32 } else { 12 } * direction(side);
        let limit = self.limit(side, root.client_width(), widths);
        let width = match event.key().as_str() {
            "ArrowLeft" => widths[side] - step,
            "ArrowRight" => widths[side] + step,
            "Home" => MIN[side],
            "End" => limit,
            _ => return,
        };
        event.prevent_default();
        self.set_width(side, Some(width.clamp(MIN[side], limit)));
    }
}

fn direction(side: usize) -> i32 {
    if side == 0 {
        1
    } else {
        -1
    }
}
fn drag_width(drag: Drag, position: i32) -> i32 {
    (drag.width + (position - drag.origin) * direction(drag.side)).clamp(MIN[drag.side], drag.limit)
}

#[component]
fn Handle(resize: Resize, side: usize) -> impl IntoView {
    let ui = resize.ui;
    view! {
        <div node_ref=resize.handles[side] class=format!("pane-handle pane-handle-{}", SIDES[side])
            role="separator" tabindex="0" aria-orientation="vertical" aria-controls=format!("workspace-{}",SIDES[side])
            aria-valuemin=MIN[side] aria-label=move || ui.lang.t(LABELS[side])
            title=move || ui.lang.format("{0} · 双击恢复默认",&[&ui.lang.t(LABELS[side])])
            on:pointerdown=move |event| resize.start(side,event)
            on:keydown=move |event| resize.key(side,event)
            on:dblclick=move |_| resize.set_width(side,None)></div>
    }
}

#[component]
pub fn Workspace(ui: Ui) -> impl IntoView {
    let resize = Resize::new(ui);
    Effect::new(move |_| {
        ui.left.track();
        ui.right.track();
        resize.reading.track();
        ui.settings.track();
        resize.fit();
    });
    Effect::new(move |_| {
        if let Some(root) = resize.root.get() {
            let width = Cell::new(0);
            let observed = root.clone();
            let callback = Closure::<dyn FnMut()>::new(move || {
                let current = observed.client_width();
                if width.replace(current) != current {
                    resize.fit();
                }
            });
            if let Ok(observer) = ResizeObserver::new(callback.as_ref().unchecked_ref()) {
                observer.observe(&root);
                // This layout stays mounted until the desktop window closes.
                std::mem::forget(observer);
                callback.forget();
            }
            resize.fit();
        }
    });
    let pointer = window_event_listener(leptos::ev::pointermove, move |event| {
        if resize
            .drag
            .get_value()
            .is_some_and(|drag| drag.pointer == event.pointer_id())
        {
            if event.pointer_type() == "mouse" && event.buttons() & 1 == 0 {
                resize.finish(None);
            } else {
                resize.draw(event.client_x());
            }
        }
    });
    let release = window_event_listener(leptos::ev::pointerup, move |event| {
        if resize
            .drag
            .get_value()
            .is_some_and(|drag| drag.pointer == event.pointer_id())
        {
            resize.finish(Some(event.client_x()));
        }
    });
    let cancel = window_event_listener(leptos::ev::pointercancel, move |event| {
        if resize
            .drag
            .get_value()
            .is_some_and(|d| d.pointer == event.pointer_id())
        {
            resize.finish(None);
        }
    });
    let blur = window_event_listener(leptos::ev::blur, move |_| resize.finish(None));
    on_cleanup(move || {
        pointer.remove();
        release.remove();
        cancel.remove();
        blur.remove();
    });
    view! {
        <div node_ref=resize.root class="workspace-layout"
            class:sidebar-hidden=move || !ui.left.get() class:inspector-hidden=move || !ui.right.get()
            hidden=move || !ui.settings.get().is_empty()>
            <div id="workspace-left" class="workspace-pane" inert=move || !ui.left.get()>
                <aside class="sidebar" aria-label=move || ui.lang.t("项目与对话")>
                    <div class="sidebar-head">
                        <strong>{move || ui.lang.t("工作区")}</strong>
                        <button class="icon-button sidebar-toggle" title=move || ui.lang.t("收起侧边栏")
                            aria-label=move || ui.lang.t("收起侧边栏") aria-expanded="true"
                            on:click=move |_| ui.left.set(false)>{icon("left-close")}</button>
                    </div>
                    <button class="new-chat" disabled=move || ui.pending.get() on:click=move |_| ui.new_chat(None,None)>
                        {icon("edit")}{move || ui.lang.t("新对话")}<kbd>"Ctrl N"</kbd>
                    </button>
                    <Projects ui/>
                    <UpdateReminder ui compact=false/>
                </aside>
                <Handle resize side=0/>
            </div>
            <main class="main"><Header ui/><Transcript ui/><Composer ui/></main>
            <div id="workspace-right" class="workspace-pane project-pane" inert=move || !ui.right.get()>
                <Inspector ui reading=resize.reading wide=resize.wide/>
                <Handle resize side=1/>
            </div>
        </div>
    }
}

#[component]
fn Header(ui: Ui) -> impl IntoView {
    let menu = RwSignal::new(false);
    let right = move || {
        ui.lang.t(if ui.right.get() {
            "收起项目侧栏"
        } else {
            "展开项目侧栏"
        })
    };
    view! {
        <header class="main-header">
            <div class="breadcrumbs">
                <Show when=move || !ui.left.get()>
                    <button class="icon-button sidebar-toggle" title=move || ui.lang.t("展开侧边栏")
                        aria-label=move || ui.lang.t("展开侧边栏") aria-expanded="false" on:click=move |_| ui.left.set(true)>
                        {icon("left-open")}
                    </button>
                </Show>
                <button class="project-crumb" title=move || ui.workspace.get()
                    disabled=move || ui.busy() || !ui.ready.get() on:click=move |_| choose_workspace(ui)>
                    {icon("folder-open")}<span>{move || {
                        let workspace = ui.workspace.get();
                        if workspace.is_empty() || ui.chat()["workspaceMissing"] == true { ui.lang.t("选择工作目录") }
                        else { file_name(&workspace).to_owned() }
                    }}</span>
                </button>
                {icon("chevron")}
                <strong>{move || {let chat=ui.chat();chat["title"].as_str().filter(|s|!s.is_empty())
                    .map(str::to_owned).unwrap_or_else(||ui.lang.t("新对话"))}}</strong>
            </div>
            <div class="header-actions">
                <button class="active-harness" aria-label=move || engine_title(ui.harness.get(),ui.lang)
                    title=move || engine_title(ui.harness.get(),ui.lang)
                    on:click=move |_| ui.settings.set(ui.harness.get_untracked())>
                    {move || brand(&ui.harness.get())}<span>{move || super::name(&ui.harness.get())}</span>
                </button>
                <div class="session-menu-wrap">
                    <button class="icon-button" title=move || ui.lang.t("会话菜单") aria-expanded=move ||aria(menu.get())
                        disabled=move || ui.selected.get().is_empty() on:click=move |_| menu.update(|open|*open=!*open)>{icon("more")}</button>
                    <Show when=move || menu.get()>
                        <div class="popover session-menu" role="menu">
                            <button role="menuitem" disabled=move || ui.busy() || ui.chat()["canonicalPath"].is_null()
                                on:click=move |_| {menu.set(false);ui.modal.set("context".into());}>{icon("file")}{move || ui.lang.t("查看统一上下文")}</button>
                            <button role="menuitem" on:click=move |_| {menu.set(false);ui.modal.set("logs".into());}>
                                {icon("terminal")}{move || ui.lang.t("执行器日志")}
                            </button>
                        </div>
                    </Show>
                </div>
                <button class="icon-button sidebar-toggle" class:active=move || ui.right.get() title=right aria-label=right
                    aria-expanded=move ||aria(ui.right.get()) on:click=move |_| ui.right.update(|open|*open=!*open)>
                    {move || icon(if ui.right.get() {"right-close"}else{"right-open"})}
                </button>
            </div>
        </header>
    }
}

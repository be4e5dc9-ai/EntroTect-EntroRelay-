use super::*;
use js_sys::Date;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
const PAGE: usize = 15;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    harness: String,
    time: i64,
    provider: Option<String>,
    model: Option<String>,
    tokens: u64,
    input: Option<u64>,
    output: Option<u64>,
    cached: Option<u64>,
    duration_ms: Option<u64>,
    first_content_ms: Option<u64>,
}

#[derive(Clone, Default, PartialEq)]
struct Totals {
    requests: usize,
    tokens: u64,
    output: Option<u64>,
    cached_input: u64,
    cache_hit: Option<u64>,
}

impl Totals {
    fn add(&mut self, row: &Request) {
        self.requests += 1;
        self.tokens += row.tokens;
        if let Some(output) = row.output {
            *self.output.get_or_insert(0) += output;
        }
        if let (Some(input), Some(hit)) = (row.input, row.cached) {
            if input > 0 && hit <= input {
                self.cached_input += input;
                *self.cache_hit.get_or_insert(0) += hit;
            }
        }
    }

    fn value(&self, metric: &str) -> Option<f64> {
        match metric {
            "requests" => Some(self.requests as f64),
            "output" => self.output.map(|value| value as f64),
            "cache" => self
                .cache_hit
                .map(|hit| hit as f64 * 100.0 / self.cached_input as f64),
            _ => Some(self.tokens as f64),
        }
    }

    fn display(&self, metric: &str) -> String {
        self.value(metric).map_or("—".into(), |value| {
            if metric == "cache" {
                format!("{value:.1}%")
            } else {
                number(value as u64)
            }
        })
    }
}

fn number(value: u64) -> String {
    let digits = value.to_string();
    let mut formatted = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 {
            formatted.push(',');
        }
        formatted.push(ch);
    }
    formatted
}

fn optional(value: Option<u64>) -> String {
    value.map(number).unwrap_or_else(|| "—".into())
}

fn clock(time: i64, seconds: bool) -> String {
    let date = Date::new(&(time as f64).into());
    if seconds {
        format!(
            "{:02}:{:02}:{:02}",
            date.get_hours(),
            date.get_minutes(),
            date.get_seconds()
        )
    } else {
        format!("{:02}:00", date.get_hours())
    }
}

fn date(time: i64) -> String {
    let date = Date::new(&(time as f64).into());
    format!(
        "{:04}-{:02}-{:02}",
        date.get_full_year(),
        date.get_month() + 1,
        date.get_date()
    )
}

fn midnight(now: i64, days_ago: u32) -> i64 {
    let day = Date::new(&(now as f64).into());
    Date::new_with_year_month_day(
        day.get_full_year(),
        day.get_month() as i32,
        day.get_date() as i32 - days_ago as i32,
    )
    .get_time() as i64
}

fn scope(range: &str, now: i64, begin: &str, until: &str) -> Option<(i64, i64)> {
    let start = match range {
        "all" => return Some((i64::MIN, now)),
        "24h" => now - DAY,
        "7" => midnight(now, 6),
        "14" => midnight(now, 13),
        "30" => midnight(now, 29),
        "custom" => {
            let (begin, until) = (Date::parse(begin), Date::parse(until));
            return (begin.is_finite() && until.is_finite() && begin <= until)
                .then_some((begin as i64, until as i64 + 59_999));
        }
        _ => midnight(now, 0),
    };
    Some((start, now))
}

fn metric_label(metric: &str) -> &'static str {
    match metric {
        "requests" => "请求数",
        "output" => "输出 Token",
        "cache" => "缓存命中率",
        _ => "总 Token",
    }
}

#[component]
pub(super) fn Dashboard(ui: Ui) -> impl IntoView {
    let rows = RwSignal::new(Vec::<Request>::new());
    let now = RwSignal::new(Date::now() as i64);
    let loading = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let reload = move || {
        if loading.get_untracked() {
            return;
        }
        loading.set(true);
        error.set(String::new());
        spawn_local(async move {
            match call("account:usage-report", json!({})).await {
                Ok(value) => match serde_json::from_value(value) {
                    Ok(data) => {
                        let _ = rows.try_set(data);
                    }
                    Err(_) => {
                        let _ = error.try_set("无法读取用量记录。".into());
                    }
                },
                Err(problem) => {
                    let _ = error.try_set(problem);
                }
            }
            let _ = now.try_set(Date::now() as i64);
            let _ = loading.try_set(false);
        });
    };
    reload();
    let range = RwSignal::new("today".to_owned());
    let begin = RwSignal::new(format!("{}T00:00", date(now.get_untracked())));
    let until = RwSignal::new(format!("{}T23:59", date(now.get_untracked())));
    let engine = RwSignal::new(String::new());
    let provider = RwSignal::new(String::new());
    let model = RwSignal::new(String::new());
    let metric = RwSignal::new("tokens");
    let tab = RwSignal::new("requests");
    let page = RwSignal::new(0usize);
    let window = Memo::new(move |_| scope(&range.get(), now.get(), &begin.get(), &until.get()));
    let options = |values: &Vec<Request>, key: &str| {
        values
            .iter()
            .filter_map(|row| {
                if key == "provider" {
                    row.provider.as_ref()
                } else {
                    row.model.as_ref()
                }
            })
            .cloned()
            .collect::<BTreeSet<_>>()
    };
    let providers = Memo::new(move |_| rows.with(|rows| options(rows, "provider")));
    let models = Memo::new(move |_| rows.with(|rows| options(rows, "model")));
    let filtered = Memo::new(move |_| {
        let Some((start, end)) = window.get() else {
            return Vec::new();
        };
        let (engine, provider, model) = (engine.get(), provider.get(), model.get());
        rows.with(|rows| {
            rows.iter()
                .filter(|row| {
                    (start..=end).contains(&row.time)
                        && (engine.is_empty() || row.harness == engine)
                        && (provider.is_empty() || row.provider.as_ref() == Some(&provider))
                        && (model.is_empty() || row.model.as_ref() == Some(&model))
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    Effect::new(move |_| {
        filtered.track();
        page.set(0);
    });
    let totals = Memo::new(move |_| {
        filtered.with(|rows| {
            let mut totals = Totals::default();
            for row in rows {
                totals.add(row);
            }
            totals
        })
    });
    let pages = move || filtered.with(|rows| rows.len().div_ceil(PAGE).max(1));
    view! {
        <section class="usage-dashboard" aria-label=move ||ui.lang.t("用量统计")>
            <div class="usage-toolbar">
                <label>
                    <span>{move ||ui.lang.t("时间范围")}</span>
                    <select aria-label=move ||ui.lang.t("时间范围") on:change=move |e|range.set(event_target_value(&e))>
                        {[
                            ("today","当天"),("24h","近 24 小时"),("7","近 7 天"),("14","近 14 天"),
                            ("30","近 30 天"),("all","全部时间"),("custom","自定义"),
                        ].into_iter().map(|(id,label)|view!{<option value=id>{ui.lang.t(label)}</option>}).collect_view()}
                    </select>
                </label>
                <label>
                    <span>"Harness"</span>
                    <select aria-label="Harness" on:change=move |e|engine.set(event_target_value(&e))>
                        <option value="">{move ||ui.lang.t("全部 Harness")}</option>
                        {ENGINES.into_iter().map(|(id,label)|view!{<option value=id>{label}</option>}).collect_view()}
                    </select>
                </label>
                <label>
                    <span>{move ||ui.lang.t("供应商")}</span>
                    <select aria-label=move ||ui.lang.t("供应商") on:change=move |e|provider.set(event_target_value(&e))>
                        <option value="">{move ||ui.lang.t("全部供应商")}</option>
                        {move ||providers.get().into_iter().map(|id| {
                            let label = id.clone();
                            let selected = id.clone();
                            view!{<option value=id selected=move ||provider.with(|id|*id==selected)>{label}</option>}
                        }).collect_view()}
                    </select>
                </label>
                <label>
                    <span>{move ||ui.lang.t("模型")}</span>
                    <select aria-label=move ||ui.lang.t("模型") on:change=move |e|model.set(event_target_value(&e))>
                        <option value="">{move ||ui.lang.t("全部模型")}</option>
                        {move ||models.get().into_iter().map(|id| {
                            let label = id.clone();
                            let selected = id.clone();
                            view!{<option value=id selected=move ||model.with(|id|*id==selected)>{label}</option>}
                        }).collect_view()}
                    </select>
                </label>
                <button class="icon-button usage-refresh" disabled=move ||loading.get()
                    aria-label=move ||ui.lang.t("刷新统计") title=move ||ui.lang.t("刷新统计") on:click=move |_|reload()>
                    {move ||icon(if loading.get() {"spinner"} else {"refresh"})}
                </button>
            </div>
            <Show when=move ||range.get()=="custom">
                <div class="usage-dates">
                    <label>{move ||ui.lang.t("开始时间")}
                        <input type="datetime-local" prop:value=move ||begin.get() on:change=move |e|begin.set(event_target_value(&e))/>
                    </label>
                    <label>{move ||ui.lang.t("结束时间")}
                        <input type="datetime-local" prop:value=move ||until.get() on:change=move |e|until.set(event_target_value(&e))/>
                    </label>
                    <Show when=move ||window.get().is_none()>
                        <span role="status">{move ||ui.lang.t("请选择有效的时间范围。")}</span>
                    </Show>
                </div>
            </Show>
            <Show when=move ||!error.get().is_empty()>
                <p class="settings-info" role="alert">{move ||ui.lang.t(&error.get())}</p>
            </Show>
            <section class="usage-overview settings-card" aria-label=move ||ui.lang.t("用量概览")>
                <div class="usage-metrics">
                    {["tokens","requests","output","cache"].into_iter().map(|id|view!{
                        <button class="usage-metric" aria-pressed=move ||aria(metric.get()==id) on:click=move |_|metric.set(id)>
                            <span>{move ||ui.lang.t(metric_label(id))}</span>
                            <strong>{move ||totals.with(|row|row.display(id))}</strong>
                        </button>
                    }).collect_view()}
                </div>
                {move ||{
                    let selected = metric.get();
                    let (start,end) = window.get().unwrap_or((0,0));
                    filtered.with(|rows| {
                        if rows.is_empty() {
                            return view!{<p class="usage-empty" role="status">{ui.lang.t(if loading.get() {"正在读取用量…"} else {"此范围内没有用量记录。"})}</p>}.into_any();
                        }
                        trend(ui,rows,start,end,selected).into_any()
                    })
                }}
            </section>
            <section class="usage-breakdown settings-card" aria-label=move ||ui.lang.t("用量明细")>
                <div class="usage-detail-tabs">
                    {["requests","provider","model"].into_iter().zip(["请求明细","供应商汇总","模型汇总"]).map(|(id,label)|view!{
                        <button aria-pressed=move ||aria(tab.get()==id) on:click=move |_| {tab.set(id);page.set(0);}>
                            {move ||ui.lang.t(label)}
                        </button>
                    }).collect_view()}
                </div>
                {move ||filtered.with(|rows| {
                    let index = page.get().min(pages()-1);
                    match tab.get() {
                        "requests" => request_table(ui, &rows[(index*PAGE).min(rows.len())..((index+1)*PAGE).min(rows.len())]).into_any(),
                        key => group_table(ui, rows, key).into_any(),
                    }
                })}
                <Show when=move ||tab.get()=="requests" && (pages()>1)>
                    <div class="usage-pagination">
                        <button class="secondary-button" disabled=move ||page.get()==0
                            on:click=move |_|page.update(|page|*page=page.saturating_sub(1))>{move ||ui.lang.t("上一页")}</button>
                        <span>{move ||format!("{} / {}",page.get()+1,pages())}</span>
                        <button class="secondary-button" disabled=move ||(page.get()+1>=pages())
                            on:click=move |_|page.update(|page|*page+=1)>{move ||ui.lang.t("下一页")}</button>
                    </div>
                </Show>
            </section>
        </section>
    }
}

fn trend(ui: Ui, rows: &[Request], start: i64, end: i64, metric: &str) -> impl IntoView {
    let start = if start == i64::MIN {
        midnight(rows.last().unwrap().time, 0)
    } else {
        start
    };
    let span = end.saturating_sub(start);
    let hour = span <= DAY + HOUR;
    let unit = if hour {
        HOUR
    } else {
        DAY * ((span / DAY + 27) / 28).max(1)
    };
    let day = Date::new(&(start as f64).into());
    let start = if hour {
        start
            - i64::from(day.get_minutes() * 60 + day.get_seconds()) * 1000
            - i64::from(day.get_milliseconds())
    } else {
        start
    };
    // Include the future hourly slots for today's local calendar view.
    let count = if hour && span < DAY && start == midnight(end, 0) {
        24
    } else {
        ((end - start) / unit + 1) as usize
    };
    let mut buckets = vec![Totals::default(); count.max(1)];
    for row in rows {
        let index = (row.time.saturating_sub(start) / unit) as usize;
        if let Some(bucket) = buckets.get_mut(index) {
            bucket.add(row);
        }
    }
    let maximum = if metric == "cache" {
        100.
    } else {
        let peak = buckets
            .iter()
            .filter_map(|bucket| bucket.value(metric))
            .fold(1., f64::max);
        let step = 10f64.powf(peak.log10().floor());
        ((peak / step).ceil() * step).max(2.)
    };
    let chart_kind = if hour {
        "按小时"
    } else if unit == DAY {
        "按天"
    } else {
        "按多日区间"
    };
    let title = format!(
        "{} · {}",
        ui.lang.t(metric_label(metric)),
        ui.lang.t(chart_kind)
    );
    let label_every = count.div_ceil(6).max(1);
    let axis = [maximum, maximum / 2., 0.].map(|value| {
        if metric == "cache" {
            format!("{value:.0}%")
        } else {
            number(value as u64)
        }
    });
    view! {
        <div class="usage-trend">
            <h3>{title.clone()}</h3>
            <div class="usage-chart" role="img" aria-label=title>
                <div class="usage-axis" aria-hidden="true">{axis.into_iter().map(|label|view!{<span>{label}</span>}).collect_view()}</div>
                <div class="usage-plot" style:grid-template-columns=format!("repeat({count},minmax(0,1fr))")>
                {buckets.iter().enumerate().map(|(i,bucket)|{
                    let at = start + i as i64 * unit;
                    let label = if hour {clock(at,false)}else{date(at)[5..].to_owned()};
                    let value = bucket.value(metric).unwrap_or_default();
                    let height = if value>0. { (value*100./maximum).max(3.) }else{0.};
                    let tooltip = format!("{label} · {} {}",bucket.display(metric),ui.lang.t(metric_label(metric)));
                    view!{<div class="usage-plot-slot" title=tooltip>
                        <i style:height=format!("{height:.2}%")></i>
                        {((i % label_every == 0) || (i == count-1 && i % label_every > 1)).then_some(view!{<span>{label}</span>})}
                    </div>}
                }).collect_view()}
                </div>
            </div>
        </div>
    }
}

fn request_table(ui: Ui, rows: &[Request]) -> impl IntoView {
    view! {
        <div class="usage-table-scroll">
            <table class="usage-table">
                <thead><tr>{["时间","Harness","供应商","模型","新增输入","输出","缓存命中","速度","首段"].into_iter()
                    .map(|label|view!{<th scope="col">{ui.lang.t(label)}</th>}).collect_view()}</tr></thead>
                <tbody>
                    {rows.iter().map(|row| {
                        let time = format!("{} {}",date(row.time),clock(row.time,true));
                        let engine = row.harness.clone();
                        let provider = row.provider.clone().unwrap_or_else(||"—".into());
                        let model = row.model.clone().unwrap_or_else(||"—".into());
                        let input = row.input.zip(row.cached).and_then(|(input,hit)|input.checked_sub(hit));
                        let speed = row.output.zip(row.duration_ms).filter(|(_,ms)|*ms>0)
                            .map(|(output,ms)|format!("{:.1} tok/s",output as f64 * 1000. / ms as f64)).unwrap_or_else(||"—".into());
                        let latency = row.first_content_ms.map(|ms|format!("{:.2} s",ms as f64/1000.)).unwrap_or_else(||"—".into());
                        let provider_title = provider.clone();
                        let model_title = model.clone();
                        view!{<tr>
                            <td title=time.clone()>{time[5..].to_owned()}</td>
                            <td><span class="usage-engine">{brand(&engine)}{name(&engine)}</span></td>
                            <td title=provider_title>{provider}</td><td class="usage-model" title=model_title>{model}</td>
                            <td>{optional(input)}</td><td>{optional(row.output)}</td><td>{optional(row.cached)}</td><td>{speed}</td><td>{latency}</td>
                        </tr>}
                    }).collect_view()}
                </tbody>
            </table>
        </div>
    }
}

fn group_table(ui: Ui, rows: &[Request], field: &str) -> impl IntoView {
    let mut grouped = BTreeMap::<_, Totals>::new();
    for row in rows {
        let label = if field == "provider" {
            &row.provider
        } else {
            &row.model
        };
        grouped
            .entry(label.as_deref().unwrap_or("—"))
            .or_default()
            .add(row);
    }
    let mut groups: Vec<_> = grouped.into_iter().collect();
    groups.sort_by_key(|(_, row)| std::cmp::Reverse(row.tokens));
    view! {
        <div class="usage-table-scroll">
            <table class="usage-table">
                <thead><tr>{[if field=="provider" {"供应商"} else {"模型"},"请求数","总 Token","输出 Token","缓存命中率"].into_iter()
                    .map(|label|view!{<th scope="col">{ui.lang.t(label)}</th>}).collect_view()}</tr></thead>
                <tbody>
                    {groups.into_iter().map(|(label,row)|view!{<tr><td>{label.to_owned()}</td>
                        {["requests","tokens","output","cache"].into_iter().map(|metric|view!{<td>{row.display(metric)}</td>}).collect_view()}
                    </tr>}).collect_view()}
                </tbody>
            </table>
        </div>
    }
}

//! Settings → General → Performance diagnostics: the attributed table that
//! `ui/src/perf.js` collects, shown so a slow window can say where it is slow.
use crate::app_support::copy_text;
use crate::bindings::{perf_report, perf_reset};
use crate::dto::UiPerfHotspot;
use crate::i18n::{t, tf, Locale};
use leptos::*;
use serde::Deserialize;

/// Entries read for the panel and the copied report.
const ROWS: u32 = 40;

/// What `perf_report` in `ui/src/perf.js` returns.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct PerfReport {
    pub(crate) sampled_frames: u32,
    pub(crate) slow_frames: u32,
    pub(crate) entries: Vec<UiPerfHotspot>,
}

pub(crate) fn parse_report(json: &str) -> PerfReport {
    serde_json::from_str(json).unwrap_or_default()
}

fn kind_key(kind: &str) -> &'static str {
    match kind {
        "block" => "perf.kind.block",
        "ipc" => "perf.kind.ipc",
        "input" => "perf.kind.input",
        "stall" => "perf.kind.stall",
        _ => "perf.kind.other",
    }
}

/// Tab-separated report for pasting into an issue. It is not localized, so
/// reports from different users line up.
pub(crate) fn report_text(report: &PerfReport) -> String {
    let mut text = format!(
        "Wisp Science v{} renderer performance\nframes sampled {}, slow {}\nkind\tlabel\tcount\tslow\tmax_ms\tslow_ms\ttotal_ms\n",
        env!("CARGO_PKG_VERSION"),
        report.sampled_frames,
        report.slow_frames,
    );
    for entry in &report.entries {
        text.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            entry.kind,
            entry.label,
            entry.count,
            entry.slow,
            entry.max_ms,
            entry.slow_ms,
            entry.total_ms,
        ));
    }
    text
}

#[component]
pub(crate) fn PerformanceDiagnosticsPanel(locale: RwSignal<Locale>) -> impl IntoView {
    let report = create_rw_signal(parse_report(&perf_report(ROWS)));
    let refresh = move || report.set(parse_report(&perf_report(ROWS)));
    view! {
        <section class="perf-diagnostics" data-testid="perf-diagnostics" aria-labelledby="perf-diagnostics-heading">
            <div class="perf-head">
                <h3 id="perf-diagnostics-heading">{move || t(locale.get(), "perf.title")}</h3>
                <div class="perf-actions">
                    <button type="button" class="btn-ghost" data-testid="perf-refresh"
                        on:click=move |_| refresh()>{move || t(locale.get(), "perf.refresh")}</button>
                    <button type="button" class="btn-ghost" data-testid="perf-reset"
                        on:click=move |_| {
                            perf_reset();
                            refresh();
                        }>{move || t(locale.get(), "perf.reset")}</button>
                    <button type="button" class="btn-ghost" data-testid="perf-copy"
                        on:click=move |_| copy_text(report_text(&report.get_untracked()))>{move || t(locale.get(), "perf.copy")}</button>
                </div>
            </div>
            <p class="hint">{move || t(locale.get(), "perf.hint")}</p>
            <p class="perf-frames" data-testid="perf-frames">{move || {
                let report = report.get();
                tf(locale.get(), "perf.frames", &[
                    ("frames", &report.sampled_frames.to_string()),
                    ("slow", &report.slow_frames.to_string()),
                ])
            }}</p>
            {move || {
                let entries = report.get().entries;
                if entries.is_empty() {
                    return view! {
                        <p class="perf-empty" data-testid="perf-empty">{move || t(locale.get(), "perf.empty")}</p>
                    }.into_view();
                }
                view! {
                    <div class="perf-table-wrap">
                        <table data-testid="perf-table">
                            <thead>
                                <tr>
                                    <th>{move || t(locale.get(), "perf.col.kind")}</th>
                                    <th>{move || t(locale.get(), "perf.col.label")}</th>
                                    <th class="num">{move || t(locale.get(), "perf.col.count")}</th>
                                    <th class="num">{move || t(locale.get(), "perf.col.slow")}</th>
                                    <th class="num">{move || t(locale.get(), "perf.col.max")}</th>
                                    <th class="num">{move || t(locale.get(), "perf.col.slow_time")}</th>
                                    <th class="num">{move || t(locale.get(), "perf.col.total")}</th>
                                </tr>
                            </thead>
                            <tbody>
                                {entries.into_iter().map(|entry| {
                                    let kind = kind_key(&entry.kind);
                                    let kind_name = entry.kind.clone();
                                    let slow = entry.slow > 0;
                                    view! {
                                        <tr class:slow=slow data-kind=kind_name>
                                            <td>{move || t(locale.get(), kind)}</td>
                                            <td class="perf-label">{entry.label.clone()}</td>
                                            <td class="num">{entry.count}</td>
                                            <td class="num">{entry.slow}</td>
                                            <td class="num">{entry.max_ms}</td>
                                            <td class="num">{entry.slow_ms}</td>
                                            <td class="num">{entry.total_ms}</td>
                                        </tr>
                                    }
                                }).collect_view()}
                            </tbody>
                        </table>
                    </div>
                }.into_view()
            }}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::{kind_key, parse_report, report_text, PerfReport};

    #[test]
    fn report_parses_the_table_and_tolerates_missing_or_broken_json() {
        let report = parse_report(
            r#"{"sampledFrames":900,"slowFrames":7,"entries":[
                {"kind":"stall","label":"event:agent.ToolResult","count":4,"slow":4,"totalMs":610,"slowMs":610,"maxMs":240},
                {"kind":"ipc","label":"load_session"}]}"#,
        );
        assert_eq!(report.sampled_frames, 900);
        assert_eq!(report.slow_frames, 7);
        assert_eq!(report.entries.len(), 2);
        assert_eq!(report.entries[0].max_ms, 240);
        assert_eq!(report.entries[1].count, 0);
        assert_eq!(parse_report("not json"), PerfReport::default());
        assert_eq!(parse_report("{}"), PerfReport::default());
    }

    #[test]
    fn copied_report_is_one_tab_separated_line_per_entry() {
        let report = parse_report(
            r#"{"sampledFrames":12,"slowFrames":1,"entries":[
                {"kind":"block","label":"transcript.project","count":3,"slow":1,"totalMs":95,"slowMs":80,"maxMs":80}]}"#,
        );
        let text = report_text(&report);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].ends_with("renderer performance"));
        assert_eq!(lines[1], "frames sampled 12, slow 1");
        assert_eq!(
            lines[2],
            "kind\tlabel\tcount\tslow\tmax_ms\tslow_ms\ttotal_ms"
        );
        assert_eq!(lines[3], "block\ttranscript.project\t3\t1\t80\t80\t95");
    }

    #[test]
    fn every_recorded_kind_has_its_own_caption() {
        for kind in ["block", "ipc", "input", "stall"] {
            assert_eq!(kind_key(kind), format!("perf.kind.{kind}"));
        }
        assert_eq!(kind_key("later"), "perf.kind.other");
    }
}

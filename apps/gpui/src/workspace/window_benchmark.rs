//! Opt-in measurements in a native window using an isolated conversation.
use super::Workspace;
use gpui::{prelude::*, *};
use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

const PROJECT: &str = "window-benchmark";
const FRAME: &str = "long-conversation";

fn turns() -> usize {
    if std::env::args().any(|arg| arg == "--short-control") {
        100
    } else {
        1000
    }
}

pub(crate) fn requested() -> bool {
    std::env::args().nth(1).as_deref() == Some("--measure-long-chat")
}

fn data() -> anyhow::Result<PathBuf> {
    let data = PathBuf::from(
        std::env::var_os("WISP_GPUI_DATA")
            .ok_or_else(|| anyhow::anyhow!("Set WISP_GPUI_DATA to a fresh temporary directory"))?,
    );
    anyhow::ensure!(
        data.is_absolute() && !data.exists(),
        "The measurement needs a new data directory"
    );
    Ok(data)
}

pub(crate) async fn seed() -> anyhow::Result<()> {
    let data = data()?;
    let workspace = PathBuf::from(std::env::var_os("WISP_GPUI_WORKSPACE").ok_or_else(|| {
        anyhow::anyhow!("Set WISP_GPUI_WORKSPACE to a fresh temporary directory")
    })?);
    anyhow::ensure!(
        workspace.is_absolute() && !workspace.exists() && workspace != data,
        "The measurement needs a new workspace"
    );
    std::fs::create_dir_all(&data)?;
    std::fs::create_dir_all(&workspace)?;
    let project = workspace.join("fixture");
    std::fs::create_dir(&project)?;
    let store = wisp_store::Store::open_application(&data.join("wisp.sqlite")).await?;
    store
        .create_project(
            PROJECT,
            "Windows long conversation",
            project
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("Invalid path"))?,
        )
        .await?;
    store
        .create_frame(FRAME, PROJECT, "OPERON", "offline")
        .await?;
    for turn in 1..=turns() {
        let question = format!("第 {turn} 次测量。检查不同样本的读数。");
        let answer = format!(
            "Sample **{turn}**\n\n| Sample | Reads |\n|---|---:|\n| Control | {} |\n| Replicate | {} |\n\n`counts.tsv` 记录了本次结果。",
            turn * 3,
            turn * 5
        );
        store
            .append_message(
                FRAME,
                2 * turn as i64 - 1,
                &wisp_llm::Message::user(question),
            )
            .await?;
        store
            .append_message(
                FRAME,
                2 * turn as i64,
                &wisp_llm::Message::assistant(answer),
            )
            .await?;
    }
    Ok(())
}

#[derive(Clone, Default)]
pub(super) struct PaintSample {
    start: Rc<Cell<Option<Instant>>>,
    render: Rc<Cell<Option<Instant>>>,
    elapsed: Rc<Cell<Option<(Duration, Duration)>>>,
}

impl PaintSample {
    pub(super) fn begin_render(&self) {
        if self.start.get().is_some() && self.render.get().is_none() {
            self.render.set(Some(Instant::now()));
        }
    }

    pub(super) fn marker(&self) -> impl IntoElement {
        let sample = self.clone();
        canvas(
            |_, _, _| (),
            move |_, _, _, _| {
                if let (Some(start), Some(render)) = (sample.start.get(), sample.render.take()) {
                    sample.start.set(None);
                    sample.elapsed.set(Some((render - start, render.elapsed())));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w(px(1.))
        .h(px(1.))
    }
}

fn distribution(mut ms: Vec<f64>) -> serde_json::Value {
    ms.sort_by(f64::total_cmp);
    let percentile = |p: usize| ms[(p * ms.len()).div_ceil(100).saturating_sub(1)];
    serde_json::json!({"samples":ms.len(), "median_ms":percentile(50), "p95_ms":percentile(95), "max_ms":ms.last()})
}

#[cfg(windows)]
fn post_wheel(window: &Window, position: Point<Pixels>) -> anyhow::Result<()> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::ClientToScreen,
        UI::WindowsAndMessaging::{PostMessageW, WM_MOUSEWHEEL},
    };
    let handle = HasWindowHandle::window_handle(window).map_err(|err| anyhow::anyhow!("{err}"))?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        anyhow::bail!("Expected a Win32 window")
    };
    let hwnd = handle.hwnd.get() as _;
    let scale = window.scale_factor();
    let mut point = POINT {
        x: (f32::from(position.x) * scale).round() as i32,
        y: (f32::from(position.y) * scale).round() as i32,
    };
    // WM_MOUSEWHEEL takes signed screen coordinates of the target in device pixels.
    // Both calls target only this benchmark window and copy their arguments.
    unsafe {
        anyhow::ensure!(
            ClientToScreen(hwnd, &mut point) != 0,
            "Could not locate the transcript"
        );
        let coords = (point.x as u16 as u32) | ((point.y as u16 as u32) << 16);
        anyhow::ensure!(
            PostMessageW(hwnd, WM_MOUSEWHEEL, 120 << 16, coords as isize) != 0,
            "Could not post a wheel event"
        );
    }
    Ok(())
}

impl Workspace {
    pub(crate) fn measure_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let report = PathBuf::from(std::env::var_os("WISP_GPUI_DATA").unwrap())
            .join("window-benchmark.json");
        let rows = 2 * turns();
        cx.spawn_in(window, async move |this, cx| {
            let mut selected = false;
            let deadline = Instant::now() + Duration::from_secs(180);
            loop {
                let ready = this
                    .update_in(cx, |workspace, window, cx| {
                        if !workspace.ready {
                            return false;
                        }
                        if workspace.layers.contains(crate::layers::Layer::Onboarding) {
                            workspace.finish_onboarding(cx);
                        }
                        // A fresh profile opens Settings asynchronously when it has no model.
                        // Wait for that check and leave the page before timing the conversation.
                        if workspace.settings.current().is_none() {
                            return false;
                        }
                        if workspace.layers.contains(crate::layers::Layer::Settings) {
                            workspace.close_settings(window, cx);
                        }
                        if !selected {
                            workspace.open_session(PROJECT.into(), FRAME.into(), window, cx);
                            selected = true;
                        }
                        if workspace.rows.len() < rows {
                            workspace.load_whole_history(window, cx);
                            return false;
                        }
                        let viewport = workspace.list.viewport_bounds();
                        if viewport.size.width <= px(0.) || viewport.size.height <= px(0.) {
                            return false;
                        }
                        // Replay output in the same latest-page row as a real stream.
                        // Stop the host's idle poll from replacing this synthetic tail.
                        workspace.poll.take();
                        true
                    })
                    .unwrap_or(false);
                if ready {
                    break;
                }
                if Instant::now() > deadline {
                    let _ =
                        std::fs::write(&report, r#"{"error":"Could not display the conversation and its transcript viewport"}"#);
                    cx.update(|_, cx| cx.quit()).ok();
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
            }
            let mut groups = serde_json::Map::new();
            let wheel_only = std::env::args().any(|arg| arg == "--wheel-only");
            let modes = ["ime", "scroll", "stream_and_ime", "window_wheel"];
            for mode in modes {
                if mode == "window_wheel" && !cfg!(windows) { continue; }
                if wheel_only && mode != "window_wheel" { continue; }
                if mode == "window_wheel" {
                    let _ = this.update_in(cx, |ws, _, cx| {
                        ws.list.scroll_to(ListOffset { item_ix: rows / 2, offset_in_item: px(0.) });
                        cx.notify();
                    });
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                }
                let mut times = Vec::new();
                let mut before_render = Vec::new();
                let mut render_to_marker = Vec::new();
                let mut dispatch = Vec::new();
                let mut active_samples = 0;
                let mut wheel_moves = 0;
                let mut positions = Vec::new();
                let mut updates = Vec::new();
                for step in 0..80 {
                    let sample = this.update_in(cx, |ws, window, cx| -> anyhow::Result<_> {
                        let sample = ws.frame_sample.clone();
                        sample.elapsed.set(None);
                        let start = Instant::now();
                        sample.start.set(Some(start));
                        #[cfg(windows)]
                        if mode == "window_wheel" {
                            let before = ws.list.logical_scroll_top();
                            post_wheel(window, ws.list.viewport_bounds().center())?;
                            return Ok((sample, None, start.elapsed(), window.is_window_active(), Some((ws.list.clone(), before))));
                        }
                        let update = if mode == "stream_and_ime" && step % 4 == 0 {
                            let start = Instant::now();
                            ws.state
                                .snapshot
                                .as_mut()
                                .unwrap()
                                .items
                                .last_mut()
                                .unwrap()
                                .text
                                .push_str(" 新的读数。");
                            ws.update_rows();
                            Some(start.elapsed().as_secs_f64() * 1000.)
                        } else {
                            None
                        };
                        let scroll = if mode == "scroll" {
                            let before = ws.list.logical_scroll_top();
                            ws.list
                                .scroll_to_reveal_item(rows - 1 - ((step + 1) * 12 % rows));
                            Some((ws.list.clone(), before))
                        } else {
                            if step == 0 {
                                ws.list.scroll_to_reveal_item(rows - 1);
                            }
                            ws.composer.update(cx, |input, cx| {
                                if step % 2 == 0 {
                                    input.replace_and_mark_text_in_range(
                                        None,
                                        "yanjiu",
                                        Some(6..6),
                                        window,
                                        cx,
                                    );
                                } else {
                                    input.replace_text_in_range(None, "研究", window, cx);
                                }
                            });
                            None
                        };
                        cx.notify();
                        Ok((sample, update, start.elapsed(), window.is_window_active(), scroll))
                    }).and_then(|result| result);
                    let (sample, update, handling, active, wheel) = match sample {
                        Ok(sample) => sample,
                        Err(error) => {
                            let _ = std::fs::write(&report, serde_json::json!({"error":error.to_string()}).to_string());
                            cx.update(|_, cx| cx.quit()).ok();
                            return;
                        }
                    };
                    active_samples += usize::from(active);
                    dispatch.push(handling.as_secs_f64() * 1000.);
                    if let Some(update) = update {
                        updates.push(update);
                    }
                    let started = Instant::now();
                    loop {
                        if let Some((wait, render)) = sample.elapsed.take() {
                            if let Some((list, before)) = &wheel {
                                let after = list.logical_scroll_top();
                                let moved = before.item_ix != after.item_ix || before.offset_in_item != after.offset_in_item;
                                wheel_moves += usize::from(moved);
                                if step < 3 {
                                    let bounds = list.viewport_bounds();
                                    positions.push(serde_json::json!({"before":[before.item_ix,f32::from(before.offset_in_item)],
                                        "after":[after.item_ix,f32::from(after.offset_in_item)],"list_bounds":[f32::from(bounds.origin.x),
                                        f32::from(bounds.origin.y), f32::from(bounds.size.width), f32::from(bounds.size.height)]}));
                                }
                                if !moved { break; }
                            }
                            times.push((wait + render).as_secs_f64() * 1000.);
                            before_render.push(wait.as_secs_f64() * 1000.);
                            render_to_marker.push(render.as_secs_f64() * 1000.);
                            break;
                        }
                        if started.elapsed() > Duration::from_secs(10) {
                            let _ = std::fs::write(
                                &report,
                                r#"{"error":"Native window did not paint"}"#,
                            );
                            cx.update(|_, cx| cx.quit()).ok();
                            return;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(2))
                            .await;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                }
                let mut result = if times.is_empty() { serde_json::json!({"samples":0}) } else { distribution(times) };
                result["active_samples"] = active_samples.into();
                if matches!(mode, "window_wheel" | "scroll") {
                    result["events_that_moved_list"] = wheel_moves.into();
                    result["first_positions"] = positions.into();
                }
                result[if mode == "window_wheel" { "post_message" } else { "dispatch_handler" }] = distribution(dispatch);
                if !before_render.is_empty() {
                    result["dispatch_to_root_render"] = distribution(before_render);
                    result["root_render_to_marker"] = distribution(render_to_marker);
                }
                groups.insert(mode.into(), result);
                if !updates.is_empty() {
                    groups.insert("apply_stream_snapshot".into(), distribution(updates));
                }
            }
            let window_info = this.update_in(cx, |_, window, _| {
                let size = window.viewport_size();
                serde_json::json!({"width": f32::from(size.width), "height": f32::from(size.height),
                    "scale_factor": window.scale_factor()})
            }).ok();
            let result = serde_json::json!({"rows": rows, "os":std::env::consts::OS, "window":window_info,
                "metric":"input dispatch to GPUI paint callback", "results":groups});
            let _ = std::fs::write(report, serde_json::to_vec_pretty(&result).unwrap());
            cx.update(|_, cx| cx.quit()).ok();
        })
        .detach();
    }
}

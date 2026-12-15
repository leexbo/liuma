//! ['Overview 时间线与台账表:三轨道时间线、台账行容器、浮动回顶 / 回底钮、摘要行']

use super::*;
// ── Overview 时间线────────────────────

pub(super) fn timeline(
    store: &Entity<AppStore>,
    cx: &App,
    spans: Vec<TlSpan>,
    bands: Vec<FoldBand>,
) -> impl IntoElement {
    let st = store.read(cx);
    let s = snap(st);
    let (spans, bands) = (spans.as_slice(), bands.as_slice());
    let labels = [
        t!("trajectory.legend_input"),
        t!("trajectory.legend_model"),
        t!("trajectory.legend_tools"),
    ];
    let labels_col = div().w(px(44.)).flex_shrink_0().relative().children(
        labels
            .iter()
            .enumerate()
            .map(|(lane, l)| {
                div()
                    .absolute()
                    .left_0()
                    .right(px(6.))
                    .top(px(6. + lane as f32 * 14.))
                    .text_right()
                    .text_size(px(10.))
                    .text_color(theme::caption(cx))
                    .child(l.to_string())
            })
            .collect::<Vec<_>>(),
    );

    // 视口映射:域分数 → track 分数
    let (v0, v1) = s.viewport.unwrap_or((0., 1.));
    let vspan = (v1 - v0).max(1e-6);
    let to_track = |x: f64| ((x - v0) / vspan).clamp(0., 1.7);

    let selected_record = match s.inspector {
        Some(InspectTarget::Record(ix)) => Some(ix),
        _ => None,
    };
    let mut bars: Vec<gpui_kit::AnyElement> = Vec::new();
    for (i, sp) in spans.iter().enumerate() {
        let x0 = to_track(sp.x0);
        let x1 = to_track(sp.x1);
        if x1 <= 0. || x0 >= 1. {
            continue;
        }
        let lane = lane_of(&sp.kind) as f32;
        let top = px(7. + lane * 14.);
        let left_pct = x0.clamp(0., 1.);
        let right_pct = x1.clamp(0., 1.);
        let width = right_pct - left_pct;
        let is_current = selected_record == Some(sp.record_index);
        let store2 = store.clone();
        let ix = sp.record_index;
        // 条构造闭包(TTFT 分色需建两次;Stateful 不可 Clone)
        let make = |left: f32, w: f32| {
            let s3 = store2.clone();
            div()
                .id(("tl-span", i))
                .debug_selector(move || format!("tl-span-{ix}"))
                .absolute()
                .top(top)
                .h(px(8.))
                .rounded(px(1.))
                .left(gpui_kit::relative(left))
                .w(gpui_kit::relative(w))
                .when(is_current, |el| {
                    el.border_1().border_color(theme::brand(cx))
                })
                .hover(|st| st.border_1().border_color(theme::label_3(cx)))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    s3.update(cx, |st, cx| st.select_trajectory_record(ix, cx));
                })
        };
        if let Some(split) = sp.ttft_split {
            // TTFT/解码分色:左段弱紫 + 右段解码紫(渐变分界的离散近似)
            let total = width.max(1e-4) as f32;
            let left_w = (total * split as f32).max(0.002);
            bars.push(
                make(left_pct as f32, left_w)
                    .bg(TTFT_VIOLET(cx))
                    .into_any_element(),
            );
            bars.push(
                make(
                    (left_pct + left_w as f64) as f32,
                    (total - left_w).max(0.002),
                )
                .bg(ASSISTANT_VIOLET(theme::is_dark(cx)))
                .into_any_element(),
            );
        } else {
            bars.push(
                make(left_pct as f32, width.max(0.004) as f32)
                    .bg(span_color(sp, cx))
                    .into_any_element(),
            );
        }
    }

    // turn 边界竖线(turn_start 记录的条形位置)。
    // span 定位用预建映射:此前每条 turn 线对 spans 线性 find,
    // O(轮数 × 记录数)——2000 记录 × 40 轮 = 每帧 8 万次比较,
    // 轨迹面板开着时随每次重绘跑(渲染风暴期 ×140 帧)
    let span_by_record: std::collections::HashMap<u64, &TlSpan> =
        spans.iter().map(|sp| (sp.record_index, sp)).collect();
    let mut turn_lines: Vec<gpui_kit::AnyElement> = Vec::new();
    for r in s.view.records.iter().filter(|r| r.turn_start) {
        if let Some(sp) = span_by_record.get(&r.index) {
            let sp = *sp;
            let x = to_track(sp.x0).clamp(0., 1.);
            if x <= 0. {
                continue;
            }
            turn_lines.push(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(gpui_kit::relative(x as f32))
                    .w(px(1.))
                    .bg(theme::border(cx))
                    .into_any_element(),
            );
        }
    }

    // 折叠带(画在条形**之下**:它是背景事实,不抢条形的可点性;
    // 点击 = 选中那一次折叠的台账行)
    let mut fold_bands: Vec<gpui_kit::AnyElement> = Vec::new();
    for (i, band) in bands.iter().enumerate() {
        let x0 = to_track(band.x0).clamp(0., 1.);
        let x1 = to_track(band.x1).clamp(0., 1.);
        if x1 <= 0. || x0 >= 1. {
            continue;
        }
        let w = (x1 - x0).max(0.006);
        let s2 = store.clone();
        let ix = band.record_index;
        let line = Rgba {
            a: 0.28,
            ..theme::label_3(cx)
        };
        fold_bands.push(
            div()
                .id(("fold-band", i))
                .debug_selector(move || format!("fold-band-{i}"))
                .absolute()
                .top_0()
                .bottom_0()
                .left(gpui_kit::relative(x0 as f32))
                .w(gpui_kit::relative(w as f32))
                .bg(Rgba {
                    a: 0.10,
                    ..theme::label_3(cx)
                })
                .border_l_1()
                .border_r_1()
                .border_color(line)
                .cursor_pointer()
                .hover(|st| {
                    st.bg(Rgba {
                        a: 0.18,
                        ..theme::label_3(cx)
                    })
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    s2.update(cx, |st, cx| st.select_trajectory_record(ix, cx));
                })
                // 起点早于已载窗口:左缘标「更早」,不假装区间完整
                .when(band.clipped, |el| {
                    el.child(
                        div()
                            .debug_selector(move || format!("fold-band-clip-{i}"))
                            .absolute()
                            .left(px(1.))
                            .top(px(2.))
                            .text_size(px(8.))
                            .text_color(theme::caption(cx))
                            .child(t!("trajectory.fold_band_clip").to_string()),
                    )
                })
                .into_any_element(),
        );
    }

    // 选区/草稿视觉:填充 + 两侧边线 + 选区外遮罩
    let sel = s.draft.or(s.selection);
    let mut overlays: Vec<gpui_kit::AnyElement> = Vec::new();
    if let Some((a, b)) = sel {
        let a = to_track(a).clamp(0., 1.);
        let b = to_track(b).clamp(0., 1.);
        if b > a {
            overlays.push(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(gpui_kit::relative(a as f32))
                    .w(gpui_kit::relative((b - a) as f32))
                    .bg(Rgba {
                        a: 0.12,
                        ..theme::brand(cx)
                    })
                    .into_any_element(),
            );
            for x in [a, b] {
                overlays.push(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(gpui_kit::relative(x as f32))
                        .w(px(2.))
                        .bg(theme::brand(cx))
                        .into_any_element(),
                );
            }
            if a > 0. {
                overlays.push(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(gpui_kit::relative(a as f32))
                        .bg(Rgba {
                            a: 0.58,
                            ..theme::INK
                        })
                        .into_any_element(),
                );
            }
            if b < 1. {
                overlays.push(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(gpui_kit::relative(b as f32))
                        .right_0()
                        .bg(Rgba {
                            a: 0.58,
                            ..theme::INK
                        })
                        .into_any_element(),
                );
            }
        }
    }

    // 空计时数据文案
    let empty = spans.is_empty().then(|| {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right_0()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.))
            .text_color(theme::caption(cx))
            .child(t!("trajectory.no_timing_data"))
    });

    let bounds = track_bounds_cell();
    let down_store = store.clone();
    let left_store = down_store.clone();
    let down_bounds = bounds.clone();
    let wheel_store = store.clone();
    let wheel_bounds = bounds.clone();
    let wheel_n = spans.len().max(1);

    // 「…」加载更早(左缘,仅 has_older)
    let load_earlier = s.view.has_older.then(|| {
        let s2 = store.clone();
        div()
            .id("tl-load-earlier")
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(11.))
            .text_color(theme::label_3(cx))
            .bg(theme::dock(cx))
            .rounded_r(px(6.))
            .opacity(0.85)
            .hover(|st| st.opacity(1.))
            .cursor_pointer()
            .child("…")
            .on_click(move |_, _, cx| {
                s2.update(cx, |st, cx| st.load_earlier_trajectory(cx));
            })
    });

    let track = div()
        .id("timeline-track")
        .relative()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_hidden()
        .cursor(CursorStyle::Crosshair)
        .debug_selector(|| "timeline-track".to_string())
        // 渲染期写入 bounds。canvas 自带 Styled,给足尺寸铺满轨道:包在
        // 块容器里不给尺寸时它只拿到宽、高恒为 0(gpui-fast 实测 385×0)——
        // 按轨道高折算的整页滚轮增量会被折成 0
        .child(
            gpui_kit::canvas(
                move |b, _, _| {
                    bounds.set(Some(b));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .children(fold_bands)
        .children(turn_lines)
        .children(bars)
        .children(overlays)
        .children(load_earlier)
        .children(empty)
        .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
            // 双击清选区;按下开启拖拽(track 原始分数由 store 折算成域分数存)
            if ev.click_count == 2 {
                left_store.update(cx, |st, cx| st.set_timeline_selection(None, cx));
                return;
            }
            let Some(frac) = local_frac(&down_bounds, ev.position.x) else {
                return;
            };
            cx.stop_propagation();
            left_store.update(cx, |st, cx| st.begin_timeline_drag(frac, cx));
        })
        .on_mouse_down(MouseButton::Right, {
            let right_store = down_store.clone();
            move |_, _, cx| {
                cx.stop_propagation();
                right_store.update(cx, |st, cx| st.set_timeline_selection(None, cx));
            }
        })
        .on_scroll(move |ev: &ScrollEvent, _, cx| {
            // 滚轮缩放:光标锚定,跨度 × exp(−ΔY×0.0015),下限 4 个操作宽。
            // 上滚(ΔY > 0)放大,与 Mermaid 查看器同一手势同一方向(那边是
            // 倍数 × exp(+ΔY×0.0015))
            let Some(b) = wheel_bounds.get() else { return };
            let w = f32::from(b.size.width).max(1.) as f64;
            let local = f32::from(ev.position.x - b.origin.x) as f64 / w;
            if !(0. ..=1.).contains(&local) {
                return;
            }
            let dy = match ev.delta {
                gpui_kit::ScrollDelta::Lines(l) => l.y as f64 * 40.,
                gpui_kit::ScrollDelta::Pixels(p) => f32::from(p.y) as f64,
                // 整页步进(gpui-fast 0.1.23 起):竖向页数按轨道高折算
                gpui_kit::ScrollDelta::Pages(p) => p.y as f64 * f32::from(b.size.height) as f64,
            };
            // 条数 ≤ 4 时「4 个操作宽」不小于全览:下限封顶在 1,否则
            // clamp 以下限大于上限触发 panic
            let min_span = (4. / wheel_n as f64).min(1.);
            wheel_store.update(cx, |st, cx| {
                let (a0, b0) = st.trajectory.timeline_viewport.unwrap_or((0., 1.));
                let span = b0 - a0;
                let new_span = (span * (-dy * 0.0015).exp()).clamp(min_span, 1.);
                if new_span == span {
                    // 跨度不变:已全览再缩小 / 已到下限再放大 / ΔY 为 0
                    return;
                }
                if new_span >= 1. {
                    // 缩回全览:视口归位为 None
                    st.set_timeline_viewport(None, cx);
                    return;
                }
                let anchor = st.track_to_domain(local);
                let na = (anchor - local * new_span).clamp(0., 1. - new_span);
                st.set_timeline_viewport(Some((na, na + new_span)), cx);
            });
        });

    div()
        .flex()
        .flex_shrink_0()
        .h(px(50.))
        .bg(theme::card(cx))
        .border_b_1()
        .border_color(theme::border(cx))
        .child(labels_col)
        .child(track)
        .child(
            div()
                .flex()
                .items_center()
                .px(px(6.))
                .text_size(px(9.))
                .text_color(theme::caption(cx))
                .child(t!("trajectory.drag_hint")),
        )
}

// ── 台账表────────────────────────────────

/// 台账表:内建 `list()` 虚拟化——只有可视 + overdraw 行被构建。
///
/// 行槽由 [`LedgerCache`] 按签名预计算,item 闭包按 index 直读(与消息列
/// 同款)。此前每帧构建全部行、且 `snap()` 深拷贝整份台账(含 payload /
/// thinking / system_prompt):大会话滚动是 MB 级分配 + O(n²) 逐行全表扫
pub(super) fn ledger(store: &Entity<AppStore>, cx: &App) -> impl IntoElement {
    let st = store.read(cx);
    let list_state = st.trajectory.trajectory_list.clone();
    let loading_initial =
        st.trajectory.trajectory.loading && st.trajectory.trajectory.records.is_empty();
    let empty_table = !loading_initial && st.trajectory.trajectory.records.is_empty();
    let row_count = st
        .trajectory
        .view_cache
        .as_ref()
        .map(|c| c.rows.len())
        .unwrap_or(0);
    // 空态/首拉态不入列表:整面占位(与定高数据行不同型,单独渲染)
    if empty_table || loading_initial || row_count == 0 {
        return div()
            .id("trajectory-scroll")
            .debug_selector(|| "trajectory-scroll".to_string())
            .v_flex()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .items_center()
            .justify_center()
            .gap(px(8.))
            .py(px(40.))
            .text_size(px(12.))
            .text_color(theme::caption(cx))
            .when(loading_initial, |el| {
                el.child(Spinner::new().xsmall())
                    .child(t!("trajectory.folding"))
            })
            .when(empty_table, |el| {
                el.child(fixed(IconName::Inbox, 16.))
                    .child(t!("trajectory.empty"))
            })
            .when(empty_table, |el| {
                el.debug_selector(|| "trajectory-empty".to_string())
            })
            .when(loading_initial, |el| {
                el.debug_selector(|| "trajectory-loading".to_string())
            })
            .into_any_element();
    }

    // 逐项闭包持 store 实体:虚拟化下只有可视(+overdraw)项被构建,
    // 每项单次 read 借用
    let item_store = store.clone();
    let list = gpui_kit::list(list_state, move |ix, _window, cx| {
        let st = item_store.read(cx);
        let s = snap(st);
        let Some(cache) = st.trajectory.view_cache.as_ref() else {
            return div().into_any_element();
        };
        let Some(row) = cache.rows.get(ix) else {
            return div().into_any_element();
        };
        match row {
            LedgerRow::LoadEarlier => load_earlier_row(st, &item_store, cx).into_any_element(),
            LedgerRow::TurnSummary { turn, steps, tools } => {
                turn_summary_row(&item_store, *turn, *steps, *tools, cx).into_any_element()
            }
            LedgerRow::CallSummary {
                message_index,
                count,
                names,
            } => {
                call_summary_row(&item_store, *message_index, *count, names, cx).into_any_element()
            }
            LedgerRow::Record { rec_ix, turn_start } => match s.view.records.get(*rec_ix) {
                Some(rec) => record_row(&item_store, &s, rec, *turn_start, cx).into_any_element(),
                None => div().into_any_element(),
            },
        }
    });

    // 点表空白:关检查器 + 清时间线选区(行内点击已 stop_propagation,
    // 到达此处的必是背景点击,一并清空选中态)
    let s2 = store.clone();
    // 悬浮回顶/回底钮(顶/底水平居中,内容区回底钮同形态):可见性读
    // 渲染期权威滚动位(`trajectory_at_top/bottom`);滚动跟手 notify 见
    // `on_trajectory_scroll`
    let (at_top, at_bottom) = {
        let st = store.read(cx);
        (st.trajectory_at_top(), st.trajectory_at_bottom())
    };
    let top_store = store.clone();
    let bottom_store = store.clone();
    div()
        .id("trajectory-scroll")
        .debug_selector(|| "trajectory-scroll".to_string())
        .v_flex()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        // 悬浮钮定位锚(相对此容器,只覆盖台账列不含检查器)
        .relative()
        .on_click(move |_, _, cx| {
            s2.update(cx, |st, cx| {
                st.close_inspector(cx);
                st.set_timeline_selection(None, cx);
            });
        })
        // 列表须显式占满包裹层(taffy 下 auto 尺寸会塌成 0 高 → 零行)
        .child(list.h_full().w_full())
        // 回顶钮:不在顶部时出现(惰性 wrapper 无 id 不接命中,点击
        // 穿透到行;仅钮本体接事件)
        .when(!at_top, |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(10.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(float_jump_button(
                        "traj-jump-top",
                        IconName::ArrowUp,
                        t!("trajectory.jump_top").to_string(),
                        move |_, _, cx| {
                            top_store.update(cx, |st, cx| st.jump_trajectory_top(cx));
                        },
                        cx,
                    )),
            )
        })
        // 回底钮:不在底部时出现
        .when(!at_bottom, |el| {
            el.child(
                div()
                    .absolute()
                    .bottom(px(10.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(float_jump_button(
                        "traj-jump-bottom",
                        IconName::ArrowDown,
                        t!("trajectory.jump_bottom").to_string(),
                        move |_, _, cx| {
                            bottom_store.update(cx, |st, cx| st.jump_trajectory_bottom(cx));
                        },
                        cx,
                    )),
            )
        })
        .into_any_element()
}

/// 台账悬浮跳转钮(28px 圆形药丸;内容区回底钮同款形态与尺寸)。挡
/// 点击不挡滚轮(悬浮于滚动区上);stop_propagation 免触发「点表空白
/// 清选中」
pub(super) fn float_jump_button(
    id: &'static str,
    icon: IconName,
    tip_text: String,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let sel = id.to_string();
    div()
        .id(id)
        .debug_selector(move || sel.clone())
        .flex()
        .size(px(28.))
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme::dock(cx))
        .border_1()
        .border_color(theme::border_2(cx))
        .shadow_sm()
        .cursor_pointer()
        .block_mouse_except_scroll()
        .hover(|s| s.opacity(0.85))
        .tooltip(crate::shell::tip(tip_text))
        .child(fixed(icon, 12.).text_color(theme::label(cx)))
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            on_click(ev, window, cx);
        })
}

/// 「加载更早」行(30px;has_older 时置行首)
pub(super) fn load_earlier_row(
    st: &AppStore,
    store: &Entity<AppStore>,
    cx: &App,
) -> impl IntoElement {
    let loading = st.trajectory.trajectory.loading_older;
    let remaining = st
        .trajectory
        .trajectory
        .total
        .saturating_sub(st.trajectory.trajectory.records.len() as u64);
    let s2 = store.clone();
    div()
        .id("load-earlier")
        .flex()
        .h(px(30.))
        .flex_shrink_0()
        // 行宽锚定(同 record_row 的 w_full 注释:防 MaxContent 单行外溢)
        .w_full()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(theme::label_3(cx))
        .hover(|st| st.bg(theme::layer(cx)).text_color(theme::label_2(cx)))
        .debug_selector(|| "load-earlier".to_string())
        .when(loading, |el| {
            el.child(Spinner::new().xsmall())
                .child(t!("trajectory.loading_older").to_string())
        })
        .when(!loading, |el| {
            el.child(t!("trajectory.load_older", n = remaining))
        })
        .on_click(move |_, _, cx| {
            s2.update(cx, |st, cx| st.load_earlier_trajectory(cx));
        })
}

/// Turn 折叠摘要行(20px)
pub(super) fn turn_summary_row(
    store: &Entity<AppStore>,
    turn: u64,
    steps: usize,
    tools: usize,
    cx: &App,
) -> impl IntoElement {
    let s = store.clone();
    div()
        .id(("turn-summary", turn as usize))
        .flex()
        .h(px(20.))
        .flex_shrink_0()
        // 行宽锚定(同 record_row 的 w_full 注释:防 MaxContent 单行外溢)
        .w_full()
        .min_w(px(0.))
        .items_center()
        .pl(px(40.))
        .cursor_pointer()
        .text_size(px(11.))
        .text_color(theme::caption(cx))
        .hover(|st| st.text_color(theme::label_3(cx)))
        .debug_selector(move || format!("turn-summary-{turn}"))
        .child(
            // 长文本截断(record_row 正文列同款):窄面板下不让行内容
            // 溢出右缘
            div().min_w(px(0.)).flex_1().truncate().child(t!(
                "trajectory.folded_steps",
                steps = steps,
                tools = tools
            )),
        )
        .on_click(move |_, _, cx| {
            s.update(cx, |st, cx| st.toggle_turn(turn, cx));
        })
}

/// Calls 折叠摘要行(20px)
pub(super) fn call_summary_row(
    store: &Entity<AppStore>,
    message_index: u64,
    count: usize,
    names: &[String],
    cx: &App,
) -> impl IntoElement {
    let s = store.clone();
    div()
        .id(("call-summary", message_index as usize))
        .flex()
        .h(px(20.))
        .flex_shrink_0()
        // 行宽锚定(同 record_row 的 w_full 注释:防 MaxContent 单行外溢)
        .w_full()
        .min_w(px(0.))
        .items_center()
        .pl(px(40.))
        .cursor_pointer()
        .text_size(px(11.))
        .text_color(theme::caption(cx))
        .hover(|st| st.text_color(theme::label_3(cx)))
        .debug_selector(move || format!("call-summary-{message_index}"))
        .child(
            // 长文本截断(record_row 正文列同款):窄面板下不让行内容
            // 溢出右缘(工具名串可任意长)
            div().min_w(px(0.)).flex_1().truncate().child(t!(
                "trajectory.folded_tools",
                count = count,
                names = names.join(", ")
            )),
        )
        .on_click(move |_, _, cx| {
            s.update(cx, |st, cx| st.toggle_call(message_index, cx));
        })
}

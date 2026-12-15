//! ['渲染入口与外壳:render、窗口级监听、工具栏与按钮族']

use super::*;
// ── 主渲染 ────────────────────────────────────────────────────

/// 轨迹视图根:工具栏 + 时间线 + (台账表 | 检查器)
pub fn render(store: &Entity<AppStore>, window: &mut Window, cx: &mut App) -> impl IntoElement {
    // 行槽/投影行按签名缓存:命中即免本帧全部 O(n) 预计算;台账滚动由
    // ListState 托管(回调只装一次)
    store.update(cx, |st, cx| {
        refresh_view_cache(st, cx);
        refresh_inspector_cache(st);
        st.install_trajectory_scroll_handler(cx);
    });
    // 小状态一次取净(借用即刻结束):长借 `&AppStore` 会与下方各段所需的
    // `&mut App` 冲突,故快照在各段内按需构建
    let (resizing, drag_active, spans, bands) = {
        let st = store.read(cx);
        let (spans, bands) = match st.trajectory.view_cache.as_ref() {
            Some(c) => (c.spans.clone(), c.bands.clone()),
            None => (Vec::new(), Vec::new()),
        };
        (
            st.trajectory.inspector_resize_anchor.is_some(),
            st.trajectory.timeline_drag.is_some(),
            spans,
            bands,
        )
    };
    // 拖拽监听需要 spans 的自持副本(下方 timeline 取走所有权)
    let listeners_spans = spans.clone();

    div()
        .id("trajectory-view")
        .v_flex()
        .size_full()
        .min_h(px(0.))
        .overflow_hidden()
        .debug_selector(|| "trajectory-view".to_string())
        .child(toolbar(store, cx))
        .child(timeline(store, cx, spans, bands))
        .child(
            div()
                .flex()
                .flex_1()
                .min_h(px(0.))
                // 行区水平收缩许可:台账(flex_1)先缩、检查器(flex_shrink_0)
                // 由渲染期钳制让位,无 min_w(0) 时二者以内容最小宽参与协商
                .min_w(px(0.))
                .child(ledger(store, cx))
                .children(inspector(store, window, cx)),
        )
        // 拖宽/时间线拖拽进行中:窗口级 move/up 经 canvas.paint(Paint
        // 相位)注册——render 在 Prepaint 相位跑,直接 on_mouse_event
        // 会 panic(与 sessions::drag_overlay 同款惯例)
        .when(resizing || drag_active, |el| {
            el.child(window_listeners(store, listeners_spans))
        })
}

/// 拖宽/时间线拖拽进行中的窗口级 move/up 注册(Paint 相位):
/// canvas.paint 每帧重跑,指针移出面板仍收拖动事件(无指针捕获的
/// GPUI 惯例);拖拽态清空后内层早退,结束即自然消失
pub(super) fn window_listeners(store: &Entity<AppStore>, spans: Vec<TlSpan>) -> impl IntoElement {
    let m = store.clone();
    let u = store.clone();
    gpui_kit::canvas(
        // prepaint:无自定义绘制
        |_, _, _| (),
        move |_, _, window, cx| {
            let resizing = m.read(cx).trajectory.inspector_resize_anchor.is_some();
            let dragging = m.read(cx).trajectory.timeline_drag.is_some();
            if resizing {
                let m2 = m.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, _, _, cx| {
                    m2.update(cx, |st, cx| {
                        st.inspector_resize_move(f32::from(ev.position.x), cx)
                    });
                });
                let u2 = u.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                    u2.update(cx, |st, cx| st.inspector_resize_end(cx));
                });
            }
            if dragging {
                let bounds = track_bounds_cell();
                let m2 = m.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, _, _, cx| {
                    if let Some(frac) = local_frac(&bounds, ev.position.x) {
                        m2.update(cx, |st, cx| st.move_timeline_drag(frac, cx));
                    }
                });
                let u2 = u.clone();
                let u_bounds = track_bounds_cell();
                let u_spans = spans.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, _, _, cx| {
                    let (anchor, draft) = {
                        let st = u2.read(cx);
                        (st.trajectory.timeline_drag, st.trajectory.timeline_draft)
                    };
                    let Some(anchor) = anchor else {
                        u2.update(cx, |st, cx| st.clear_timeline_drag(cx));
                        return;
                    };
                    let track_w = u_bounds
                        .get()
                        .map(|b| f32::from(b.size.width))
                        .unwrap_or(0.) as f64;
                    let cur_frac = local_frac(&u_bounds, ev.position.x);
                    u2.update(cx, |st, cx| {
                        // 锚点与草稿是域分数;光标按同一视口折算,取不到 bounds
                        // 时视作原地
                        let domain = cur_frac.map_or(anchor, |f| st.track_to_domain(f));
                        // 位移 <3px 视为点击:域分数之差按视口跨度折回 track 像素
                        let (v0, v1) = st.trajectory.timeline_viewport.unwrap_or((0., 1.));
                        let is_click = (domain - anchor).abs() / (v1 - v0).max(1e-6) * track_w < 3.;
                        st.clear_timeline_drag(cx);
                        if is_click {
                            // 命中条形由条形自己的 on_click 选记录:这里再选一次会把它
                            // 切回去(select_trajectory_record 是开关)。空白 → 最小窗口
                            // 选区(4 个操作宽,以点击点为中心)
                            let on_bar =
                                u_spans.iter().any(|sp| domain >= sp.x0 && domain <= sp.x1);
                            if !on_bar {
                                let n = u_spans.len().max(1) as f64;
                                let half = 2. / n;
                                st.set_timeline_selection(Some((domain - half, domain + half)), cx);
                            }
                        } else if let Some(d) = draft {
                            st.set_timeline_selection(Some(d), cx);
                        }
                    });
                });
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

// ── 工具栏─────────────────────────────

pub(super) fn toolbar(store: &Entity<AppStore>, cx: &App) -> impl IntoElement {
    let st = store.read(cx);
    let s = snap(st);
    let input = store
        .read(cx)
        .trajectory
        .trajectory_search
        .as_ref()
        .map(|e| {
            div()
                .flex()
                .w(px(164.))
                .h(px(24.))
                .items_center()
                .child(Input::new(e).small())
        });
    // 库 Toolbar 接管条体与 roving 键盘焦点;尺寸档取 XSmall 使按钮与
    // 其包装层同为 20px(`input_h(XSmall)` = `h_5()`),与手绘药丸同高;
    // 条高/内外边距再由本处样式覆盖回原值(库 XSmall 档默认 h_7/p_1/gap_1)
    // 库 `Toolbar` 未实现 `InteractiveElement`,挂不了 debug_selector;
    // 外层包一层只作测试寻址(与 kits::collapse_strip 同款做法)
    div()
        .debug_selector(|| "traj-toolbar".to_string())
        .flex_shrink_0()
        .child(
            Toolbar::new("traj-toolbar")
                .xsmall()
                .h(px(32.))
                .px(px(8.))
                .gap(px(2.))
                .border_b_1()
                .border_color(theme::border(cx))
                .content(toggle_button(
                    cx,
                    "traj-toolbar-duration",
                    t!("trajectory.toolbar_duration"),
                    s.duration,
                    fixed(LiumaIcon::Clock, 12.),
                    {
                        let s = store.clone();
                        move |_, _, cx| {
                            s.update(cx, |st, cx| st.toggle_trajectory_duration(cx));
                        }
                    },
                ))
                .content(action_button(
                    cx,
                    "traj-toolbar-turns",
                    t!("trajectory.toolbar_turns"),
                    s.collapse.all_turns,
                    {
                        let s = store.clone();
                        move |_, _, cx| {
                            s.update(cx, |st, cx| st.toggle_all_turns(cx));
                        }
                    },
                ))
                .content(action_button(
                    cx,
                    "traj-toolbar-calls",
                    t!("trajectory.toolbar_calls"),
                    s.collapse.all_calls,
                    {
                        let s = store.clone();
                        move |_, _, cx| {
                            s.update(cx, |st, cx| st.toggle_all_calls(cx));
                        }
                    },
                ))
                // 计数文本与搜索框走 content(非 Sizable,库不施加尺寸档——
                // 原样保留);库要求宿主输入框置于条尾以保其自身方向键行为
                .content(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(theme::caption(cx))
                        .pl(px(8.))
                        .child(t!(
                            "trajectory.counts",
                            shown = s.view.records.len(),
                            total = s.view.total,
                            requests = s.view.requests.len()
                        )),
                )
                .contents(input.map(|el| el.into_any_element())),
        )
}

/// 工具栏切换钮(模式开关,pressed = 高亮;恒显自身图标)
///
/// 走 `custom` 变体而非默认 ghost:库 `Button` 自己必然设 hover 样式,
/// 再调 `.hover()` 会撞 GPUI 的「hover style already set」断言,故悬停配色
/// 只能经变体给定。也因此本钮以 `Toolbar::content` 挂入——`Toolbar::child`
/// 在渲染期强制 `prepare_for_toolbar()`(= `.ghost().compact()`),会把变体
/// 改回 ghost;尺寸档改由本处 `.xsmall()` 自持。
pub(super) fn toggle_button(
    cx: &App,
    id: &'static str,
    label: impl Into<gpui_kit::SharedString>,
    pressed: bool,
    icon: Icon,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    let label = label.into();
    let sel = id.to_string();
    let label_sel = format!("{id}-label");
    Button::new(id)
        .compact()
        .xsmall()
        .debug_selector(move || sel.clone())
        // 可见文字走子元素时,无障碍名仍要显式给(库的 `.label()` 二者兼供)
        .accessibility_label(label.to_string())
        .rounded(px(6.))
        .px(px(8.))
        // 库 `Button` 底是 `cursor_default()`,自定义变体不会转手型
        .cursor_pointer()
        .child(
            // 图标 + 文字自成一排:库对**子元素**内容自设
            // `.button_text_size(self.size)`,子元素自带字号压过继承 ——
            // 在钮根上写 `.text_size()` 到不了文字(XSmall 档 = 12px)
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(11.))
                .child(icon)
                .child(div().debug_selector(move || label_sel.clone()).child(label)),
        )
        .when(pressed, |el| {
            el.border_1().border_color(theme::glass_border(cx))
        })
        .custom(
            ButtonCustomVariant::new(cx)
                .color(if pressed {
                    theme::glass_bg(cx).into()
                } else {
                    theme::TRANSPARENT.into()
                })
                .foreground(if pressed {
                    theme::label(cx).into()
                } else {
                    theme::label_3(cx).into()
                })
                // 按下态原无悬停变化,与底色同值即无变化
                .hover(if pressed {
                    theme::glass_bg(cx).into()
                } else {
                    theme::border(cx).into()
                }),
        )
        .on_click(move |ev, w, cx| on_click(ev, w, cx))
}

/// 工具栏动作钮(展开/折叠动作,无 pressed 态;图标随状态
/// 翻转——全折叠显 ⊞(点=展开),展开显 ⊟(点=折叠),等宽字体)
pub(super) fn action_button(
    cx: &App,
    id: &'static str,
    label: impl Into<gpui_kit::SharedString>,
    all_collapsed: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    let label = label.into();
    let sel = id.to_string();
    let label_sel = format!("{id}-label");
    // 图标位是 Menlo 字形而非图标字体,故走 `Button` 的任意子元素槽
    // (`Button` 实现了 `ParentElement`),不用 `.icon()`
    Button::new(id)
        .compact()
        .xsmall()
        .debug_selector(move || sel.clone())
        .accessibility_label(label.to_string())
        .rounded(px(6.))
        .px(px(5.))
        // 库 `Button` 底是 `cursor_default()`,自定义变体不会转手型
        .cursor_pointer()
        .custom(
            ButtonCustomVariant::new(cx)
                .color(theme::TRANSPARENT.into())
                .foreground(theme::label_3(cx).into())
                .hover(theme::border(cx).into()),
        )
        // 字形与文字自成一排(字号同 toggle_button:库对子元素内容自设
        // `.button_text_size(self.size)`,写在钮根上到不了文字)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(11.))
                .child(
                    div()
                        .font_family("Menlo")
                        .text_size(px(12.))
                        .line_height(gpui_kit::relative(1.))
                        .child(if all_collapsed { "⊞" } else { "⊟" }),
                )
                .child(div().debug_selector(move || label_sel.clone()).child(label)),
        )
        .on_click(move |ev, w, cx| on_click(ev, w, cx))
}

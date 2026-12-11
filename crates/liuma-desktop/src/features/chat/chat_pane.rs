//! 消息滚动区:统一列宽居中(见 shell::metrics)。
//! gpui 内建 [`gpui_kit::list`] 虚拟化:逐项测高缓存(变高 markdown/卡片
//! 原生支持)、Bottom 对齐(聊天自底语义,logical 为 None 即钉底跟随)、
//! overdraw 预渲染缓冲;节点数变化经 store 的 splice 增量通知。
//! 节点渲染:用户气泡/助手正文(流式 markdown)/工具行(点击展开,
//! 渲染意图卡路由)/Think 行(点击展开)/回合收尾。

use gpui_kit::component::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::StyledExt;
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, Animation, AnimationExt as _, AnyElement, App, Div, Entity, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Rgba, SharedString,
    StatefulInteractiveElement, Styled, Window, actions, div, px, relative,
};
use tracing::info;

use super::projection::{
    AskPhase, AskRowState, ChatNode, CompactProgress, Deliverable, NavAnchor, NodePart, PlanStatus,
    ProcessActivity, RetryState, RowSlot, ToolState, TurnEnd, group_categories, live_header,
    process_title, settled_think_summary, streaming_think_summary,
};
use crate::kits::filetype::class_icon;
use crate::kits::icons::{self, LiumaIcon, fixed};
use crate::kits::popup::PopTrigger;
use crate::kits::theme;
use crate::shell::metrics::{H_PAD, NAV_GUTTER_W, SCROLLBAR_GUTTER_W};

use crate::kits::i18n::t;
use crate::shell::store::AppStore;

// 聊天正文右键「复制」:复制窗口级文档选中(聊天文字拖选)。不复用输入框
// 的 Copy(输入框聚焦时会先消费,复制到空输入选区);选中文本在右键弹菜单
// 时抓取,动作经 App 级全局 on_action 收口写剪贴板(见 shell/mod.rs)。
actions!(chat_pane, [CopyChatSelection]);

/// 标记绘制取证快照:(top, 锚序, x, y, 画布x, 画布宽)
#[cfg(test)]
pub(crate) type NavMarkerSnapshot = (usize, usize, f32, f32, f32, f32);

/// 标记绘制取证钩子(仅测试):记录最近一次绘制
#[cfg(test)]
pub(crate) fn nav_marker_probe(snap: NavMarkerSnapshot) {
    NAV_MARKER_PROBE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .replace(snap);
}

/// 标记取证快照(None = 从未绘制 = 「不亮」)。读取方只有 feature
/// `real-log` 门控的真机日志用例,随其门控(否则默认构建的测试面里是死代码)
#[cfg(all(test, feature = "real-log"))]
pub(crate) fn nav_marker_last() -> Option<NavMarkerSnapshot> {
    *NAV_MARKER_PROBE.lock().unwrap_or_else(|p| p.into_inner())
}

/// 清零取证(用例隔离;门控同 [`nav_marker_last`])
#[cfg(all(test, feature = "real-log"))]
pub(crate) fn nav_marker_reset() {
    *NAV_MARKER_PROBE.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

#[cfg(test)]
static NAV_MARKER_PROBE: std::sync::Mutex<Option<NavMarkerSnapshot>> = std::sync::Mutex::new(None);

/// 消息区整体(相对容器 + 虚拟化列 + 回底钮)
pub fn render(store: &Entity<AppStore>, window: &mut Window, cx: &mut App) -> impl IntoElement {
    // 布局取证(LIUMA_PROBE=anchors):锚点索引/投影快照
    if std::env::var_os("LIUMA_PROBE").is_some_and(|v| v == "anchors") {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8
            && let Some(id) = store.read(cx).state.current_id.clone()
        {
            let st = store.read(cx);
            let page = st
                .state
                .chats
                .get(&id)
                .map(|c| format!("nodes={}", c.nodes.len()))
                .unwrap_or_else(|| t!("chat.unknown_error").into());
            info!(
                target: "probe",
                "[probe-anchors] sid={id} index={} page [{page}] slots={}",
                st.chat.anchor_index.len(),
                st.chat.row_slots.len()
            );
        }
    }
    // 列宽先算(短借用;长借用与 window 互不冲突)
    let sidebar_collapsed = store.read(cx).sidebar_collapsed;
    let sidebar_px = store.read(cx).sidebar_px;
    let (panel_open, panel_px) = (store.read(cx).panel_open, store.read(cx).panel_px);
    // 内容列绝对像素宽:taffy 的文本测量只在「祖先有绝对 style 宽」
    // 时按宽 wrap(百分比/auto 全链无锚点 → MaxContent 单行测量 →
    // 盒高按单行、内容溢出与相邻消息重叠)。宽经 metrics 策略由
    // viewport−侧栏确定性推出(与 composer 同式同宽;见 shell::metrics)。
    let col_w = crate::shell::metrics::window_chat_col_w(
        window,
        sidebar_collapsed,
        sidebar_px,
        panel_open,
        panel_px,
    );
    let list_state = store.read(cx).chat.chat_list.clone();

    // 导航轨(刻度列 + 正常滚动条)派生:锚点 = 用户消息
    // (轮次开始);显示条件 = 有锚点且内容明显可滚(> 1/4 视口——刚溢出
    // 几行的短会话不值得一条轨;viewport 未布局时为 0,守卫跳过)。
    // 当前位置标记在 paint 相期逐帧绘制(见 nav_ticks),不走元素态
    let (nav_anchors_vec, show_nav_rail) = {
        // 全量锚点走签名缓存(nav_anchors_cached;稳态帧免全量重建)
        let anchors = store.update(cx, |s, _| s.nav_anchors_cached());
        let vp_h = f32::from(list_state.viewport_bounds().size.height);
        let scrollable = f32::from(list_state.max_offset_for_scrollbar().y);
        let show = !anchors.is_empty() && vp_h > 0. && scrollable > vp_h * 0.25;
        (anchors, show)
    };
    // 轨道几何(paint 捕获),供刻度带等距居中
    let nav_track = store.read(cx).chat.nav_track;

    // 转写区进行中指示 = 列表流尾伪行(run_status_row,随内容滚动);
    // 这里只留运行布尔(回底钮弧光耦合)
    let has_run_status = {
        let st = store.read(cx);
        st.state
            .current_id
            .as_deref()
            .is_some_and(|id| st.is_running(id))
    };
    // 手动压缩状态行(/compact 受理 → 终局事件清位;瞬态不入节点):
    // 排队(回合进行中受理,驱动等 turn 间隙)与进行两态
    let (compact_queued, compact_running, compact_progress) = {
        let st = store.read(cx);
        match st
            .state
            .current_id
            .as_deref()
            .and_then(|id| st.state.chats.get(id))
        {
            Some(c) => (
                c.compact_queued,
                c.compact_running,
                c.compact_progress.clone(),
            ),
            None => (false, false, None),
        }
    };

    // 历史加载骨架:冷会话整档读档期间(点击会话 → history 落地)聊天
    // 区不能裸白——有反馈才不像「没有内容」。投影已就位(重开已缓存
    // 会话)则不显示
    let history_loading_empty = {
        let st = store.read(cx);
        let nodes_empty = st
            .current_chat()
            .map(|c| c.nodes.is_empty())
            .unwrap_or(true);
        st.chat.history_loading && nodes_empty
    };

    // 逐项闭包持 store 实体:虚拟化下只有可视(+overdraw)项被
    // 渲染,每项单次 read 借用(与旧全量 to_vec 相比,流式重绘成本
    // 恒定于可视项数)。列 gap(16)由每项包裹容器 py(8) 承担。
    // 行源 = 行槽(Node 平铺 / 轮过程组行),非 nodes 原始序
    let item_store = store.clone();
    let vh = window.viewport_size().height;
    let list = gpui_kit::list(list_state.clone(), move |ix, _window, cx| {
        let st = item_store.read(cx);
        // 流尾伪行:插队待投递气泡(session/queue 权威快照)+ 乐观用户
        // 气泡(RPC 回执即显,user/message 帧到达按 id 替换)+ 运行状态
        // 行(running 即在,恒为流尾最后一行);
        // 行号 = 行槽之后,steering 先于 optimistic 先于状态行
        let Some(slot) = st.chat.row_slots.get(ix) else {
            let off = ix - st.chat.row_slots.len();
            let Some(id) = st.state.current_id.as_deref() else {
                return div().into_any_element();
            };
            let Some(chat) = st.state.chats.get(id) else {
                return div().into_any_element();
            };
            let entries: Vec<&crate::features::chat::QueueEntry> = chat
                .queue
                .iter()
                .filter(|e| e.placement == crate::features::chat::QueuePlacement::Steering)
                .collect();
            if let Some(entry) = entries.get(off) {
                // 与节点行同款包裹(w_full + justify_center + 列宽内衬):
                // taffy 里 auto 宽收缩到内容宽,缺这层时 justify_end 无自由
                // 空间可分配,气泡塌到列左缘(「插队消息渲染到左侧」回归源)
                return div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(pending_bubble(
                        &item_store,
                        cx,
                        &entry.id,
                        // 完整原文(preview 已单行化,仅供 dock 展示面)
                        entry.full_text(),
                        "pending-steering",
                        col_w,
                    ))
                    .into_any_element();
            }
            let Some(p) = chat.pending_user.get(off - entries.len()) else {
                // 运行状态行:running 即在,用时恒显(<1s 显示 0 秒)
                let running = st
                    .state
                    .current_id
                    .as_deref()
                    .is_some_and(|sid| st.is_running(sid));
                if !running {
                    return div().into_any_element();
                }
                let elapsed = st
                    .state
                    .current_id
                    .as_deref()
                    .and_then(|sid| st.run_elapsed(sid))
                    .unwrap_or_default();
                return div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(div().w(col_w).child(run_status_row(elapsed, cx)))
                    .into_any_element();
            };
            return div()
                .w_full()
                .flex()
                .justify_center()
                .child(pending_bubble(
                    &item_store,
                    cx,
                    &p.id,
                    &p.text,
                    "pending-user",
                    col_w,
                ))
                .into_any_element();
        };
        // test 钩子 selector 沿用节点原始序号(组行另行标注):布局
        // 回归测试按 node-{n} 检索,折叠收拢的节点以缺席跳过
        // (release 下 node_ix 无消费者)
        #[cfg_attr(not(test), allow(unused_variables))]
        let (el, node_ix) = match slot {
            // 平铺节点:成员行与答前思考/正文同一左缘(无缩进/引导线)。
            // `part = Body` 的助手槽只出正文半边(思考行已归前一组),
            // 折叠轮同理只露最终答复
            RowSlot::Node { ix: n, part } => {
                let Some(node) = st.current_nodes().get(*n) else {
                    return div().into_any_element();
                };
                // 零高节点不占行距:统一 py 会留下空隙,行间疏密不均
                if crate::features::chat::projection::invisible_node(node) {
                    return div().into_any_element();
                }
                let settled = st.current_chat().and_then(|c| c.compact_settled.clone());
                let el = render_node_part(
                    &item_store,
                    cx,
                    &st.chat.open_reasoning,
                    &st.chat.open_context,
                    settled.as_ref(),
                    &st.chat.expanded_tools,
                    &st.chat.open_retries,
                    *n,
                    node,
                    *part,
                    col_w,
                )
                .into_any_element();
                (el, Some(*n))
            }
            RowSlot::TurnHead {
                turn_key,
                end,
                run_ms,
            } => {
                let el = turn_head_row(&item_store, cx, turn_key, *end, *run_ms, vh, col_w)
                    .into_any_element();
                (el, None)
            }
            RowSlot::Group {
                key,
                first,
                last,
                closed,
                open,
                ..
            } => {
                let el = group_seat(
                    &item_store,
                    cx,
                    key,
                    *first,
                    *last,
                    *closed,
                    *open,
                    vh,
                    col_w,
                )
                .into_any_element();
                (el, None)
            }
        };
        let anim_key = slot_key_for_anim(slot, st.current_nodes());
        let el = enter_anim(el, &anim_key, st.current_chat());
        // 行距(折进上内边距):
        // 过程行 6px、助手正文前后 12px、轮控制行前 16px(其下自带发丝
        // 分隔线),其余行沿用 8/8。组座位自身不带下边距(body 自带 mt)
        let (row_pt, row_pb) = match slot {
            RowSlot::TurnHead { .. } => (px(16.), px(0.)),
            RowSlot::Group { .. } => (px(6.), px(4.)),
            RowSlot::Node {
                part: NodePart::Body,
                ..
            } => (px(6.), px(6.)),
            RowSlot::Node { ix, .. } => match st.current_nodes().get(*ix) {
                Some(ChatNode::Assistant { .. }) => (px(6.), px(6.)),
                _ => (px(8.), px(8.)),
            },
        };
        // 布局回归测试钩子:节点 bounds 可经 debug_bounds 检索(release 无操作)
        #[cfg(test)]
        let el = {
            use gpui_kit::InteractiveElement as _;
            let sel = node_ix
                .map(|n| format!("node-{n}"))
                .unwrap_or_else(|| format!("row-{ix}"));
            div()
                .pt(row_pt)
                .pb(row_pb)
                .debug_selector(move || sel)
                .child(el)
                .into_any_element()
        };
        #[cfg(not(test))]
        let el = div().pt(row_pt).pb(row_pb).child(el).into_any_element();
        // 列体本身拉满整行承接滚轮(中栏两侧空白也要能滚——此前列表只有
        // col_w 宽,滚轮命中区随之变窄);行内容限宽居中,**包在最外层**,
        // 上面的 selector bounds 保持与中栏一致(布局测试按它断言缩进)。
        // 包裹层必须 w_full:taffy 里 auto 宽度收缩到内容宽,justify_center
        // 就没有自由空间可分配(居中失效 = 全部贴左)
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(div().w(col_w).child(el))
            .into_any_element()
    });

    div()
        .relative()
        // 列向:滚动容器经 main-axis(flex_1+min_h0)收缩到可视高
        .v_flex()
        .min_h(px(0.))
        .flex_1()
        .child(
            div()
                .flex()
                .min_w(px(0.))
                .min_h(px(0.))
                .flex_1()
                // 骨架的定位锚(absolute inset_0)
                .relative()
                // 左锚点槽 + 右滚动条槽(与 metrics::chat_col_w 的扣减同
                // 源):窄窗下列吃满可用宽时,刻度/滚动条 thumb 不得叠上
                // 文字。所有列对齐
                // 容器(turn_status/底部栈/hero)同款 padding 保中心线
                .pl(px(H_PAD + NAV_GUTTER_W))
                .pr(px(H_PAD + SCROLLBAR_GUTTER_W))
                // 右键:有文档选中 → 原生菜单「复制」(复制拖选的聊天正文)。
                // 无选中不弹(与系统文本区一致);选中文本在此抓取(菜单动作
                // 经 App 级 on_action 消费,那里无 window 回读实时选中)
                .on_mouse_down(MouseButton::Right, {
                    let menu_store = store.clone();
                    move |ev: &MouseDownEvent, window, cx| {
                        if !gpui_kit::base::TextSelection::has_selection(window, cx) {
                            return;
                        }
                        let text = gpui_kit::base::TextSelection::selected_text(window, cx);
                        menu_store.update(cx, |st, _cx| {
                            st.chat.pending_copy_text = Some(text);
                        });
                        NativeMenu::new()
                            .menu(t!("chat.copy_menu"), Box::new(CopyChatSelection))
                            .show(ev.position, window, cx);
                    }
                })
                // 列表满宽:滚轮命中区 = 整个消息区(行级居中由 item
                // 包裹层承担,见上方 justify_center)
                .child(list.h_full().w_full().py(px(8.)))
                .when(history_loading_empty, |el| {
                    el.child(
                        div()
                            .debug_selector(|| "history-skeleton".to_string())
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(13.))
                                    .text_color(theme::caption(cx))
                                    .child(Spinner::new().small())
                                    .child(t!("chat.loading_history")),
                            ),
                    )
                }),
        )
        .when(
            compact_running || compact_queued || compact_progress.is_some(),
            |el| {
                // 槽位 padding 与 turn-status 同款(与列表容器同一中心线)。
                // 三态优先级:失败终局行(自动路径失败的唯一信号;静态,
                // 下轮清)→ 直播进度行(真实字符数 + 覆盖式填充)→
                // 排队(静态)/进行(呼吸;无进度通道的老日志)
                let row: AnyElement = match compact_progress.as_ref() {
                    Some(p) if p.phase == "failed" => {
                        compact_row(t!("chat.compact_failed"), false, "compact-failed", cx)
                    }
                    Some(p) if !p.terminal() => compact_progress_row(p, window, cx),
                    _ if compact_running => {
                        compact_row(t!("chat.compact_running"), true, "compact-running", cx)
                    }
                    _ => compact_row(t!("chat.compact_queued"), false, "compact-queued", cx),
                };
                el.child(
                    div()
                        .pl(px(H_PAD + NAV_GUTTER_W))
                        .pr(px(H_PAD + SCROLLBAR_GUTTER_W))
                        .child(div().mx_auto().w(col_w).px(px(4.)).pb(px(8.)).child(row)),
                )
            },
        )
        .when(show_nav_rail, |el| {
            let s = store.read(cx);
            let ui = NavUiState {
                hovered: s.chat.nav_hover,
            };
            // 刻度列挂面板左缘;滚动条用组件库默认件,挂内容列(shell/mod.rs)
            el.child(nav_ticks(
                store,
                &nav_anchors_vec,
                nav_track,
                ui,
                list_state.clone(),
                cx,
            ))
        })
        // 回底钮:离开底部时出现,右下角悬浮(与 composer 发送钮同
        // 列)。可见性读
        // 权威的 at_bottom()(实时);at_bottom_ui 只是滚动回调的
        // notify 去重缓存,初排瞬态事件翻转它时不代表真实位置
        // 运行状态行已入流(随内容滚动),常态悬浮位即可。
        // 输出中在外圈叠品牌色旋转弧光,收尾即退回常态钮
        .when(!store.read(cx).at_bottom(), |el| {
            let s = store.clone();
            el.child(
                div()
                    .absolute()
                    .bottom(px(16.))
                    // 右下角:离卡片右缘留出呼吸间隙
                    .right(px(28.))
                    .flex()
                    .size(px(38.))
                    .items_center()
                    .justify_center()
                    .when(has_run_status, |el| el.child(stream_ring()))
                    .child(
                        div()
                            .id("back-to-bottom")
                            .debug_selector(|| "back-to-bottom".to_string())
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
                            // 挡点击不挡滚轮:悬浮于滚动区上,滚轮要穿透
                            .block_mouse_except_scroll()
                            .hover(|s| s.opacity(0.85))
                            .on_click(move |_, _, cx| {
                                s.update(cx, |st, cx| {
                                    st.chat.pinned = true;
                                    st.chat.chat_list.scroll_to(gpui_kit::ListOffset {
                                        item_ix: usize::MAX,
                                        offset_in_item: px(0.),
                                    });
                                    cx.notify();
                                });
                            })
                            .child(fixed(IconName::ArrowDown, 12.).text_color(theme::label(cx))),
                    ),
            )
        })
}

/// 回底钮输出中特效:品牌色旋转弧光(亮弧 + 拖尾折线近似)。相位取
/// 进程级单调时钟(元素每帧重建,构造时刻不能当相位基准);重绘由
/// with_animation 驱动,元素卸载即停
fn stream_ring() -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .child(
            gpui_kit::canvas(
                move |_, _, _| {},
                move |bounds, _, window, cx| {
                    let center = gpui_kit::point(
                        bounds.origin.x + bounds.size.width / 2.,
                        bounds.origin.y + bounds.size.height / 2.,
                    );
                    let radius = f32::from(bounds.size.width) / 2. - 2.;
                    let head = spin_phase(1.4) * std::f64::consts::TAU;
                    let stroke = 2.;
                    if let Ok(trail) = arc_span(center, radius, stroke, head - 2.4, 2.4) {
                        window.paint_path(trail, theme::brand(cx).opacity(0.25));
                    }
                    if let Ok(bright) = arc_span(center, radius, stroke, head - 1.75, 1.75) {
                        window.paint_path(bright, theme::brand(cx));
                    }
                },
            )
            .size_full(),
        )
        .with_animation(
            "back-to-bottom-spin",
            Animation::new(std::time::Duration::from_millis(1400)).repeat(),
            |el, _| el,
        )
}

/// 旋转相位(0..1;进程级单调时钟)
fn spin_phase(period_secs: f64) -> f64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let t0 = EPOCH.get_or_init(std::time::Instant::now);
    (t0.elapsed().as_secs_f64() % period_secs) / period_secs
}

/// 圆弧路径(圆心/半径/描边宽/起角/弧长,弧度;折线近似)
fn arc_span(
    center: gpui_kit::Point<Pixels>,
    radius: f32,
    stroke: f32,
    start_rad: f64,
    sweep_rad: f64,
) -> Result<gpui_kit::Path, anyhow::Error> {
    let mut builder = gpui_kit::PathBuilder::stroke(px(stroke));
    let segments = ((sweep_rad.abs() / std::f64::consts::TAU * 64.0).ceil() as usize).clamp(2, 64);
    let pts: Vec<gpui_kit::Point<Pixels>> = (0..=segments)
        .map(|i| {
            let angle = start_rad + sweep_rad * (i as f64) / (segments as f64);
            gpui_kit::point(
                center.x + px((angle.cos() * radius as f64) as f32),
                center.y + px((angle.sin() * radius as f64) as f32),
            )
        })
        .collect();
    builder.add_polygon(&pts, false);
    builder.build()
}

/// 新节点入场窗口(140ms 淡入 + 6px 上移)
const NODE_ENTER_MS: std::time::Duration = std::time::Duration::from_millis(140);

/// 压缩完成闪窗口(条走满 + SUCCESS 淡出;年龄门控同上)
const COMPACT_SETTLE_MS: std::time::Duration = std::time::Duration::from_millis(400);

/// 完成闪是否在窗内(年龄门控:虚拟化把标记行重挂时不重放闪;
/// 与节点入场同一套做法)
pub(crate) fn settle_active(at: std::time::Instant, now: std::time::Instant) -> bool {
    now.duration_since(at) < COMPACT_SETTLE_MS
}

/// 新节点入场(桌面增量):140ms 淡入 + 轻微上移。**年龄门控**
/// ——出生超窗直接原样返回:gpui list 虚拟化会把滚出 overdraw 的项重挂,
/// 无门控则每次滚回都重放入场。`relative().top()` 视觉位移不改布局
/// 高度(list 测高稳定);动画完成态 = 原样,超窗摘除 wrapper 无缝。
/// with_animation 内建尊重系统 reduce-motion。历史载入(merge_history)
/// 不记 born,整段会话重放不触发。
fn enter_anim(
    el: AnyElement,
    key: &str,
    chat: Option<&super::projection::ChatState>,
) -> AnyElement {
    let Some(born) = chat.and_then(|c| c.node_born.get(key)) else {
        return el;
    };
    if born.elapsed() >= NODE_ENTER_MS {
        return el;
    }
    let sel = format!("node-enter-{key}");
    div()
        .debug_selector(move || sel.clone())
        .relative()
        .child(el)
        .with_animation(
            SharedString::from(format!("node-enter-{key}")),
            Animation::new(NODE_ENTER_MS)
                .with_easing(gpui_kit::component::animation::ease_out_cubic),
            |wrapper, delta| {
                wrapper
                    .opacity(0.2 + 0.8 * delta)
                    .top(px(-6.0 * (1.0 - delta)))
            },
        )
        .into_any_element()
}

/// 工具行扫光周期(2.6s)
const TOOL_SWEEP_MS: std::time::Duration = std::time::Duration::from_millis(2600);

/// 扫光带(110px「透明→低透明白」渐变,2.6s/轮、90% 后停右的呼吸
/// 节拍;`left(relative(..))` 相对行宽位移无需知道行宽;repeat 动画
/// 元素卸载即停)。运行中的行(工具/思考/组座位头/状态行)共用
fn sweep_band(id: (&'static str, usize), sel: Option<String>, cx: &App) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(110.))
        .when_some(sel, |el, s| el.debug_selector(move || s.clone()))
        .bg(gpui_kit::linear_gradient(
            90.,
            gpui_kit::linear_color_stop(gpui_kit::transparent_black(), 0.),
            gpui_kit::linear_color_stop(theme::sweep(cx), 1.),
        ))
        .with_animation(id, Animation::new(TOOL_SWEEP_MS).repeat(), |band, delta| {
            // 0..90% 行程(二次缓出),90%..100% 停右留白
            let f = (delta / 0.9).min(1.0);
            let f = 1.0 - (1.0 - f) * (1.0 - f);
            band.left(relative(f * 1.3 - 0.2))
        })
        .into_any_element()
}

/// 工具行运行中扫光(与前导状态点共存 = 「状态点 + 扫光」双要素)
fn tool_sweep(ix: usize, cx: &App) -> AnyElement {
    sweep_band(
        ("liuma-tool-sweep", ix),
        Some(format!("tool-sweep-{ix}")),
        cx,
    )
}

/// 刻度长度表(hover 渐变,逐像素实测:激活 26,邻线随距离
/// 递减 20/14/10,距离 ≥4 及常态一律 6;左对齐、当前轮只变白不改长)
const TICK_WIDTHS: [f32; 5] = [26., 20., 14., 10., 6.];

/// 导航轨 UI 态(渲染期从 ListState 读好传入,轨内不再取 cx)。
/// 当前轮**不在**元素态:滚动只重绘列表自身,元素颜色要等 store
/// notify 才刷新(冻结/闪烁源)——位置标记由 paint 相期 canvas 逐帧
/// 实时绘制(见 nav_ticks 内 marker),与滚动条同款机制
struct NavUiState {
    hovered: Option<usize>,
}

/// 消息锚点刻度列(**窗口左缘**,定稿形态:「短横线是左侧集中
/// 居中密集状态」「激活的时候线变长,周围的线也渐变长」+ 截图逐像素
/// 实测):一条用户消息一根短横线,**全部左对齐**(线左缘距面板左 24),
/// **固定间距 10px 密排成带、整带纵向居中**(63 刻度实测 pitch 恒 10、
/// 带中心 = 视口中心)。常态 6×2 灰(白 22%);**当前轮变白不改长**;
/// hover 激活:线变白加长(26)且邻线按距离渐变长([20,14,10],≥4 回
/// 常态,见 TICK_WIDTHS),浮出多行摘要卡(标题粗体白 + 正文预览,
/// 卡挂刻度右侧、垂直居中对准激活线)。点刻度跳轮次。容器不做鼠标
/// 阻挡(卡要伸出容器右缘,挡了会吃掉消息区点击);点击阻挡下沉到
/// 刻度行与卡本体。
///
/// **当前轮标记在 paint 相期逐帧绘制**(白色覆盖当前刻度线,读实时
/// 滚动位):滚动每帧重绘列表与画布,标记零延迟跟手。此前走元素态
/// (颜色烤进刻度元素),而滚动只重绘列表不重绘兄弟元素——高亮冻结,
/// 事件回调口径与渲染口径在轮次边界互相打架又造成闪烁,实测双症状
fn nav_ticks(
    store: &Entity<AppStore>,
    anchors: &[NavAnchor],
    track: Option<(f32, f32)>,
    ui: NavUiState,
    list_state: gpui_kit::ListState,
    cx: &App,
) -> impl IntoElement {
    let NavUiState { hovered } = ui;
    let (_, track_h) = match track {
        Some((top, bottom)) => (top, (bottom - top).max(0.)),
        None => (0., 0.),
    };
    // 固定间距 10px 密排,整带纵向居中;锚多到放不下时间距压缩(上下
    // 留 16 边距)
    let n = anchors.len();
    let pitch = if n > 1 {
        ((track_h - 32.) / (n - 1) as f32).min(10.)
    } else {
        10.
    };
    let band_top = (track_h - (n.max(1) - 1) as f32 * pitch) / 2.;
    // hover 激活的刻度序号(锚点列表下标),渐变宽度按距离取
    let hovered_ix = hovered;
    let tick = |i: usize, a: &NavAnchor, y_track: f32| {
        let slot = a.slot_ix;
        let key = a.key.clone();
        let card_key = key.clone();
        let jump_key = key.clone();
        let sc = store.clone();
        let hh = store.clone();
        let sel = format!("nav-point-{key}");
        let line_sel = format!("nav-line-{key}");
        let dist = hovered_ix
            .map(|h| (h as i32 - i as i32).unsigned_abs() as usize)
            .unwrap_or(usize::MAX);
        let w = TICK_WIDTHS[dist.min(4)];
        let is_active = dist == 0;
        let color = if is_active {
            theme::label(cx)
        } else {
            theme::tick_idle(cx)
        };
        // 刻度行:热区高 16,线左缘 = pl(24)(实测 23.5);行本体挡点击
        let mut el = div()
            .debug_selector(move || sel.clone())
            .id(gpui_kit::ElementId::Name(SharedString::from(format!(
                "nav-point-{}",
                key.replace(':', "_")
            ))))
            .absolute()
            .left_0()
            .w(px(56.))
            .h(px(16.))
            .top(px(y_track - 8.))
            .flex()
            .items_center()
            .pl(px(24.))
            .cursor_pointer()
            .block_mouse_except_scroll()
            .on_hover(move |entered, _, cx| {
                if *entered {
                    hh.update(cx, |st, cx| st.set_nav_hover(Some(i), cx));
                } else if hh.read(cx).chat.nav_hover == Some(i) {
                    // 移出即清(带守卫:先进入邻行/卡时不清,deferred 按
                    // 绘制序执行,enter 在后则守卫挡掉旧行的 exit)
                    hh.update(cx, |st, cx| st.set_nav_hover(None, cx));
                }
            })
            .on_click(move |_, _, cx| {
                let key = jump_key.clone();
                sc.update(cx, |st, cx| {
                    match slot {
                        Some(ix) => st.jump_to_nav(ix, cx),
                        // 未加载锚(历史分页窗口外):load-through——
                        // 逐页前插直至锚点入窗,再顶对齐跳转
                        None => st.jump_to_unloaded_anchor(&key, cx),
                    }
                });
            })
            .child(
                div()
                    .debug_selector(move || line_sel.clone())
                    .flex_shrink_0()
                    .w(px(w))
                    .h(px(2.))
                    .rounded(px(1.))
                    .bg(color),
            );
        if is_active {
            let title = a.title.clone();
            let body = a.preview.clone();
            // 摘要卡:挂靠刻度行,伸到刻度列右侧(卡左缘 ~60,垂直居中
            // 对准激活线;单行消息卡矮一半,top 相应减半)。贴轨顶的首
            // 刻度卡下移让位,不越窗顶(轨顶距窗顶仅 12px)
            let has_body = !body.is_empty();
            let card_top = if y_track < 60. {
                8.
            } else if has_body {
                -50.
            } else {
                -26.
            };
            // 卡自带 hover 双向:行退出先清、卡进入再置回(deferred 按
            // 绘制序,卡是行后代后画,指针从行移入卡不闪卡)
            let cc = store.clone();
            let mut card = div()
                .debug_selector({
                    let card_key = card_key.clone();
                    move || format!("nav-card-{card_key}")
                })
                .id(gpui_kit::ElementId::Name(SharedString::from(format!(
                    "nav-card-{}",
                    card_key.replace(':', "_")
                ))))
                .absolute()
                .left(px(60.))
                .top(px(card_top))
                .w(px(320.))
                .p(px(16.))
                .rounded(px(12.))
                .bg(theme::dock(cx))
                .shadow_md()
                .block_mouse_except_scroll()
                .on_hover(move |entered, _, cx| {
                    if *entered {
                        cc.update(cx, |st, cx| st.set_nav_hover(Some(i), cx));
                    } else if cc.read(cx).chat.nav_hover == Some(i) {
                        cc.update(cx, |st, cx| st.set_nav_hover(None, cx));
                    }
                })
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme::label(cx))
                        .truncate()
                        .child(title),
                );
            if has_body {
                card = card.child(
                    div()
                        .mt(px(6.))
                        .max_h(px(63.))
                        .overflow_hidden()
                        .text_size(px(13.))
                        .text_color(theme::label_2(cx))
                        .line_height(relative(1.5))
                        .child(body),
                );
            }
            el = el.child(card);
        }
        el
    };
    div()
        .debug_selector(|| "nav-rail".to_string())
        .id("nav-rail")
        .absolute()
        .left_0()
        .top(px(12.))
        .bottom(px(64.))
        // 容器宽到能罩住摘要卡;不做鼠标阻挡、不挂 hover(行与卡自带
        // 双向 hover——行带 BlockMouseExceptScroll 后,hit_test 的 hover
        // 计数在行处冻结,容器永远轮不到,挂了也是死代码)
        .w(px(384.))
        // 列表区 span 捕获(刻度带居中用;滚动条全高后的 span 另存
        // nav_scroll_track,两套几何互不干扰)
        .child(div().absolute().inset_0().child({
            let cap = store.clone();
            gpui_kit::canvas(
                move |b, _, cx| {
                    let top = b.origin.y.as_f32();
                    cap.update(cx, |st, cx| {
                        let bottom = st.chat.nav_track.map(|(_, b)| b).unwrap_or(top);
                        st.note_nav_track(top, bottom, cx);
                    });
                },
                |_, _, _, _| {},
            )
        }))
        .child(div().absolute().left_0().right_0().bottom_0().child({
            let cap = store.clone();
            gpui_kit::canvas(
                move |b, _, cx| {
                    let bottom = b.origin.y.as_f32();
                    cap.update(cx, |st, cx| {
                        let top = st.chat.nav_track.map(|(t, _)| t).unwrap_or(bottom);
                        st.note_nav_track(top, bottom, cx);
                    });
                },
                |_, _, _, _| {},
            )
        }))
        .children(
            anchors
                .iter()
                .enumerate()
                .map(|(i, a)| tick(i, a, band_top + i as f32 * pitch)),
        )
        // 当前轮标记(paint 相期):读实时滚动位选锚,白色 6×2 覆盖当前
        // 刻度线(「变白不改长」)。每帧随滚动重绘 = 零延迟跟手、无
        // notify 无闪烁。线左缘 24 与刻度行 pl(24) 同源
        .child({
            let marker_slots: Vec<Option<usize>> = anchors.iter().map(|a| a.slot_ix).collect();
            gpui_kit::canvas(
                move |_, _, _| marker_slots,
                move |b, marker_slots, window, cx| {
                    let top = list_state.logical_scroll_top().item_ix;
                    // 常亮不灭:命中区取最近已加载锚;窗口边界之上(正在看
                    // 更早轮的尾部、其锚未加载)回落到已加载首锚的前一个
                    let ix = crate::features::chat::projection::current_nav_ix_clamped(
                        &marker_slots,
                        top,
                    );
                    // 坐标必须以画布 bounds 原点为基(容器在侧栏右侧,
                    // 窗口绝对 x=24 会画进侧栏底下 = 标记「不亮」实测)
                    let y = b.origin.y + px(band_top + ix as f32 * pitch);
                    let x = b.origin.x + px(24.);
                    #[cfg(test)]
                    nav_marker_probe((
                        top,
                        ix,
                        f32::from(x),
                        f32::from(y),
                        f32::from(b.origin.x),
                        f32::from(b.size.width),
                    ));
                    let mut quad = gpui_kit::fill(
                        gpui_kit::Bounds {
                            origin: gpui_kit::point(x, y - px(1.)),
                            size: gpui_kit::size(px(6.), px(2.)),
                        },
                        theme::label(cx),
                    );
                    quad.corner_radii = px(1.).into();
                    window.paint_quad(quad);
                },
            )
            .absolute()
            .inset_0()
        })
}

/// 注入行的展示头:从 `source` 派生 role 与 label。
/// role = recall(source.kind=session-reference)| inject(其余);label = 可读来源名
/// (references 会话名 / plugin 插件名 / instructions 路径 / kind 兜底)。
pub fn context_provenance(source: &serde_json::Value) -> (&'static str, String) {
    let kind = source["kind"].as_str().unwrap_or("context");
    if kind == "session-reference" {
        // 召回:join 被引会话 label;缺省回退 kind
        let labels: Vec<String> = source["references"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| r["label"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let label = if labels.is_empty() {
            "session-reference".to_string()
        } else {
            labels.join(", ")
        };
        ("recall", label)
    } else if kind == "plugin" {
        // 插件来源:label 读 source.plugin(如 liuma/system-prompt)
        let label = source["plugin"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| "plugin".to_string());
        ("inject", label)
    } else if kind == "agent-instructions" {
        // 工作区指令:label = changes[].path 去重连接(文件清单
        // 语义),其次 paths,再 path 兜底
        let mut labels: Vec<String> = Vec::new();
        for item in source["changes"].as_array().into_iter().flatten() {
            if let Some(p) = item["path"].as_str()
                && !labels.iter().any(|l| l == p)
            {
                labels.push(p.to_string());
            }
        }
        if labels.is_empty() {
            labels = source["paths"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|p| p.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
        }
        let label = if labels.is_empty() {
            source["path"].as_str().unwrap_or(kind).to_string()
        } else {
            labels.join(", ")
        };
        ("inject", label)
    } else {
        let label = source["path"]
            .as_str()
            .or_else(|| source["name"].as_str())
            .map(String::from)
            .unwrap_or_else(|| kind.to_string());
        ("inject", label)
    }
}

/// 上下文注入行:折叠头为图标+标题(注入·来源)+摘要;
/// 点击展开主体(模型可见文本)。recall → 会话图标,其余 → 文件图标。
/// (结算/回发通知不进本行:投影层已不为其建节点——通知是模型侧
/// turn 输入,用户侧信号由任务面板承担)
fn context_block(
    store: &Entity<AppStore>,
    cx: &App,
    open_context: &std::collections::HashSet<String>,
    ix: usize,
    key: &str,
    content: &str,
    source: &serde_json::Value,
) -> impl IntoElement {
    let open = open_context.contains(key);
    let s = store.clone();
    let key = key.to_string();
    let click_key = key.clone();
    let (role, label) = context_provenance(source);
    let title = if role == "recall" {
        t!("chat.recall", label = label)
    } else {
        t!("chat.inject", label = label)
    };
    let icon = if role == "recall" {
        fixed(LiumaIcon::Message, 14.).into_any_element()
    } else {
        fixed(IconName::File, 14.).into_any_element()
    };
    // 折叠摘要 = 注入文本首行(截断);与 Think 行同构
    let summary = summary_line(content);
    let content_owned = content.to_string();
    let grp = format!("mr-ctx-{ix}");
    let row_sel = format!("ctx-row-{key}");
    let row = member_row(
        store,
        icon,
        grp,
        title,
        Some(MemberSummary::Text(summary)),
        None,
        None,
        open,
        false,
        Some(row_sel),
        cx,
    )
    .id(("context", ix))
    .on_click(move |_, _, cx| {
        let key = click_key.clone();
        s.update(cx, |st, cx| st.toggle_context(&key, cx));
    });
    let mut col = div().v_flex().flex_shrink_0();
    col = col.child(row);
    if open {
        col = col.child(
            div()
                .mt(px(4.))
                .text_size(px(13.))
                .text_color(theme::label_3(cx))
                .line_height(relative(1.5))
                .whitespace_normal()
                .child(content_owned),
        );
    }
    col.into_any_element()
}

/// 压缩状态行:终端形图标 + `compact`
/// 标题 + 2px 圆点分隔 + 消息,全部中性色(仅错误态标红——红色走
/// notice())。running = 透明度呼吸 shimmer;排队态静态。
/// 用于:进行中(compact-running)/ 排队(compact-queued)/ 空反馈
/// (compact-row,kind=empty 的文案走词典;宿主载荷是英文常量)。
fn compact_row(
    message: impl Into<SharedString>,
    running: bool,
    selector: &'static str,
    cx: &App,
) -> AnyElement {
    let message = message.into().to_string();
    let row = div()
        .debug_selector(move || selector.to_string())
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .child(fixed(IconName::SquareTerminal, 14.).text_color(theme::caption(cx)))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(13.))
                .text_color(theme::label(cx))
                .child("compact"),
        )
        // 2px 圆点分隔(label-caption 色)
        .child(
            div()
                .flex_shrink_0()
                .size(px(2.))
                .rounded_full()
                .bg(theme::caption(cx)),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .truncate()
                .text_size(px(13.))
                .text_color(theme::caption(cx))
                .child(message.to_string()),
        );
    if running {
        row.with_animation(
            "liuma-compact-running",
            Animation::new(std::time::Duration::from_millis(1800))
                .repeat()
                .with_easing(gpui_kit::pulsating_between(0.45, 0.95)),
            |el, delta| el.opacity(delta),
        )
        .into_any_element()
    } else {
        row.into_any_element()
    }
}

/// 进度填充色面(半透明,盖住整行——含文字;读数透过去仍然清楚)
fn fill_color(color: Rgba) -> Rgba {
    Rgba { a: 0.20, ..color }
}

/// 压缩进度行(compaction/progress 直播)。行骨架与静默行一致(图标 +
/// `compact` + 圆点 + 相位文本 + 右对齐百分比);进度形态 = 一层**覆盖式
/// 半透明填充**:从行首按真实进度向右铺满、盖在文字之上(「这一行正在被
/// 处理」的语义就该盖住它),透明度 0.20,读数仍清楚。
///
/// 不自绘库控件:库 `Progress` 强制药丸圆角(半径 = 高度/2),画不出整行
/// 矩形填充;`ShimmerText` 只作用于字形。故此处是 div 叠层组合,值过渡走
/// 库的 `transition`(首帧即取目标值,其后向新目标平滑滑动;`reduce_motion`
/// 由库内部直接落到目标,不再插值)。
///
/// 分子 = 真实已生成字符数,分母 = 前缀估算;百分比封顶 99%,完成由 `done`
/// 相位宣告(填充不由自己宣布完成)。`judge` 相位没有字符流、没有分母 →
/// 不定态(库 `Progress` 的 loading 同款走位:先涨后滑的块),不假装百分比;
/// 减少动态偏好下不定态不画填充,由文本交代正在做什么。
fn compact_progress_row(
    progress: &CompactProgress,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let phase = match progress.phase.as_str() {
        "judge" => t!("chat.compact_phase_judge"),
        "commit" => t!("chat.compact_phase_commit"),
        _ => t!("chat.compact_phase_summarize"),
    };
    let indeterminate = progress.phase == "judge";
    let pct = progress.percent();
    let tip = t!(
        "chat.compact_progress_tip",
        chars = progress.generated_chars,
        secs = progress.elapsed_ms / 1000
    )
    .into_owned();
    // 确定态:宽度值过渡(库原语;帧间隔 200ms/64 字符,不插值会跳格)
    let frac = gpui_kit::base::transition(
        (("compact-progress", progress.through_seq), "fill"),
        (pct / 100.).clamp(0., 1.),
        gpui_kit::base::Transition::new(std::time::Duration::from_millis(240)),
        window,
        cx,
    );
    div()
        .id("compact-progress")
        .debug_selector(|| "compact-progress".to_string())
        .relative()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .child(fixed(IconName::SquareTerminal, 14.).text_color(theme::caption(cx)))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(13.))
                .text_color(theme::label(cx))
                .child("compact"),
        )
        .child(
            div()
                .flex_shrink_0()
                .size(px(2.))
                .rounded_full()
                .bg(theme::caption(cx)),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .truncate()
                .text_size(px(13.))
                .text_color(theme::caption(cx))
                .child(t!("chat.compact_running_phase", phase = phase)),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(12.))
                .text_color(theme::caption(cx))
                .child(format!("{}%", pct.round() as u32)),
        )
        // 覆盖式填充(**最后一个子元素** = 画在文字之上)
        .child(match (indeterminate, cx.reduce_motion()) {
            (false, _) => div()
                .debug_selector(|| "compact-fill".to_string())
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(relative(frac))
                .rounded(px(2.))
                .bg(fill_color(theme::brand(cx)))
                .into_any_element(),
            // 不定态:先涨后滑的块(库 Progress loading 同款走位)
            (true, false) => div()
                .debug_selector(|| "compact-fill-indeterminate".to_string())
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .rounded(px(2.))
                .bg(fill_color(theme::brand(cx)))
                .with_animation(
                    "liuma-compact-fill",
                    Animation::new(std::time::Duration::from_millis(1200)).repeat(),
                    |el, delta| {
                        let start =
                            relative(gpui_kit::ease_in_out(((delta - 0.5) / 0.5).clamp(0., 1.)));
                        let end = relative(gpui_kit::ease_in_out(1.0 - delta));
                        el.when(delta > 0.5, |el| el.left(start)).right(end)
                    },
                )
                .into_any_element(),
            // 减少动态:不定态不画填充(没有分母就不假装有)
            (true, true) => div().into_any_element(),
        })
        // 桌面独有:悬停看真实明细(字符数真值 + 已用时长;百分比是
        // 估算,故不在此列)
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                .text_size(px(12.))
                .build(window, cx)
        })
        .into_any_element()
}

/// 压缩标记行(compaction/summary;quiet 行样式):终端图标 +
/// `compact` + 圆点分隔 + 单行统计(条数 + 估算 token + 已生效裁掉
/// 条数)+ 常显箭头,点击**定位台账记录**——摘要全文的归宿是检查器
/// 「摘要」页,聊天流不再就地展开。
///
/// `key` 的 seq 即 `compaction/summary` 事件 seq,而台账那条
/// `compacted` 记录的 seq 同源,故定位无需第二个身份字段。
#[allow(clippy::too_many_arguments)]
fn compaction_block(
    store: &Entity<AppStore>,
    ix: usize,
    key: &str,
    items: Option<u64>,
    tokens: Option<u64>,
    pruned: Option<u64>,
    settle: Option<std::time::Instant>,
    cx: &App,
) -> impl IntoElement {
    // 完成闪:进度会话刚收尾(年龄门控——虚拟化重挂不重放,照节点
    // 入场的既有做法);条走满 + SUCCESS 色,400ms 淡出后即静默行
    let settle = settle.filter(|at| settle_active(*at, std::time::Instant::now()));
    let s = store.clone();
    let seq = key.strip_prefix("cpt:").and_then(|v| v.parse::<u64>().ok());
    let message = match (items, tokens) {
        (Some(n), Some(t)) => match pruned.filter(|p| *p > 0) {
            Some(p) => t!("chat.compaction_pruned", n = n, t = t, p = p).into_owned(),
            None => t!("chat.compaction_done", n = n, t = t).into_owned(),
        },
        _ => t!("chat.compact_fallback").to_string(),
    };
    let sel = format!("compact-done-{ix}");
    div()
        .id(("compaction", ix))
        .debug_selector(move || sel.clone())
        .v_flex()
        .cursor_pointer()
        .child(
            div()
                .relative()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(24.))
                .child(fixed(IconName::SquareTerminal, 14.).text_color(theme::caption(cx)))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(13.))
                        .text_color(theme::label(cx))
                        .child(t!("chat.compact_title")),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(2.))
                        .rounded_full()
                        .bg(theme::caption(cx)),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(theme::caption(cx))
                        .child(message),
                )
                // 定位入台账(常显弱箭头:hover 才显的入口等于没有入口)
                .child(fixed(IconName::ChevronRight, 12.).text_color(theme::caption(cx)))
                // 完成闪:填充走满 + SUCCESS,400ms 淡出(与进行中同一几何
                // ——整行覆盖式填充,故交接读起来是「同一块水涨满后退场」)
                .when_some(settle, |row, _| {
                    row.child(
                        div()
                            .debug_selector(|| "compact-settle".to_string())
                            .absolute()
                            .left_0()
                            .right_0()
                            .top_0()
                            .bottom_0()
                            .rounded(px(2.))
                            .bg(fill_color(theme::success(cx)))
                            .with_animation(
                                "liuma-compact-settle",
                                Animation::new(COMPACT_SETTLE_MS)
                                    .with_easing(gpui_kit::component::animation::ease_out_cubic),
                                |bar, delta| bar.opacity(1.0 - delta),
                            ),
                    )
                }),
        )
        .on_click(move |_, _, cx| {
            let Some(seq) = seq else {
                return;
            };
            s.update(cx, |st, cx| {
                st.inspect_record("compacted", seq, cx);
            });
        })
}

/// 成员行摘要槽内容:纯文本 / 流式思考摘要(左锚定增长 + 右缘渐隐)/
/// 可点文件链接(路径渲染为下划线链接,点击开侧栏预览,行内空白区
/// 仍是展开热区)
enum MemberSummary {
    Text(String),
    /// 流式思考摘要:左锚定、不省略,溢出从右缘 48px 渐隐
    Streaming(String),
    File {
        text: String,
        path: String,
    },
}

/// leading 图标盒(16px;折叠态 hover 图标→chevron-down 交叉淡化,
/// 展开态常显 chevron-up)。think/tool 行与组座位头共用
fn leading_swap_box(group: &str, leading: AnyElement, open: bool, cx: &App) -> Div {
    let caption = theme::caption(cx);
    let g = SharedString::from(group.to_string());
    div()
        .flex_shrink_0()
        .size(px(16.))
        .relative()
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .when(open, |el| el.opacity(0.))
                .when(!open, |el| el.group_hover(g.clone(), |st| st.opacity(0.)))
                .child(leading),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .when(open, |el| {
                    el.child(fixed(IconName::ChevronUp, 14.).text_color(caption))
                })
                .when(!open, |el| {
                    el.opacity(0.)
                        .group_hover(g, |st| st.opacity(1.))
                        .child(fixed(IconName::ChevronDown, 14.).text_color(caption))
                }),
        )
}

/// 成员行统一骨架(与 `compact_row` 同几何):
/// min_h24 = [leading 16px 盒] gap6 [标题 13px 不收缩] [2×2 圆点]
/// [摘要 13px flex_1 + min_w(0) 单行省略——**恒显**(展开态不换空
/// 占位)] [suffix 不收缩] ([chevron 14] 仅非 leading 模式)。
/// 素色行:无底色,hover 铺 LAYER;行文字三档灰、hover 升二档灰;
/// summary=None 时圆点连摘要一起消失。chevron_leading = 图标↔chevron
/// 在 leading 位交叉淡化(think/tool 行),否 = 尾随 chevron(context/
/// retry 行)。点击区/展开体归各块自有(id + on_click 由调用方链上)。
#[allow(clippy::too_many_arguments)]
fn member_row(
    store: &Entity<AppStore>,
    leading: AnyElement,
    group: String,
    title: impl Into<SharedString>,
    summary: Option<MemberSummary>,
    summary_color: Option<Rgba>,
    suffix: Option<AnyElement>,
    open: bool,
    chevron_leading: bool,
    selector: Option<String>,
    cx: &App,
) -> Div {
    let title = title.into().to_string();
    let mut row = div()
        .flex()
        .min_w(px(0.))
        .min_h(px(24.))
        .w_full()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .group(group.clone())
        .when_some(selector, |el, sel: String| {
            el.debug_selector(move || sel.clone())
        });
    row = if chevron_leading {
        row.child(leading_swap_box(&group, leading, open, cx))
    } else {
        row.child(leading)
    };
    row = row.child(
        div()
            .flex_shrink_0()
            .text_size(px(13.))
            .text_color(theme::label_3(cx))
            .group_hover(group.clone(), |s| s.text_color(theme::label_2(cx)))
            .child(title),
    );
    row = match summary {
        Some(summary) => {
            let (summary_color, hover_upgrade) = match summary_color {
                Some(c) => (c, false),
                None => (theme::label_3(cx), true),
            };
            let text = |el: Div, summary: String| {
                let el = el.text_size(px(13.)).text_color(summary_color);
                if hover_upgrade {
                    el.group_hover(group.clone(), |s| s.text_color(theme::label_2(cx)))
                        .child(summary)
                } else {
                    el.child(summary)
                }
            };
            let slot: AnyElement = match summary {
                MemberSummary::Text(summary) => {
                    text(div().min_w(px(0.)).flex_1().truncate(), summary).into_any_element()
                }
                MemberSummary::Streaming(summary) => {
                    // 流式摘要:左锚定增长,右缘 48px 渐隐(无省略号;
                    // 溢出裁剪)
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .relative()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_size(px(13.))
                                .text_color(summary_color)
                                .child(summary),
                        )
                        .child(div().absolute().top_0().bottom_0().right_0().w(px(48.)).bg(
                            gpui_kit::linear_gradient(
                                90.,
                                gpui_kit::linear_color_stop(gpui_kit::transparent_black(), 0.),
                                gpui_kit::linear_color_stop(theme::base(cx), 1.),
                            ),
                        ))
                        .into_any_element()
                }
                MemberSummary::File { text, path } => {
                    // 链接槽不收缩(shrink-to-fit);点击开预览,
                    // stop_propagation 防触发行折叠
                    let s = store.clone();
                    div()
                        .id(SharedString::from(format!("link-{group}")))
                        .flex_shrink_0()
                        .text_size(px(13.))
                        .text_color(theme::label_2(cx))
                        .underline()
                        .child(text)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            let p = path.clone();
                            s.update(cx, |st, cx| st.open_deliverable(&p, cx));
                        })
                        .into_any_element()
                }
            };
            row = row.child(
                div()
                    .flex_shrink_0()
                    .mx(px(2.))
                    .size(px(2.))
                    .rounded_full()
                    .bg(theme::caption(cx)),
            );
            row.child(slot)
        }
        None => row.child(div().min_w(px(0.)).flex_1()),
    };
    if let Some(suffix) = suffix {
        row = row.child(suffix);
    }
    // 非 leading 模式保留尾随 chevron(折叠态 hover 才淡入;展开态
    // 常显向下)。leading 模式 chevron 已在图标位交叉淡化
    if !chevron_leading {
        row = row.child(
            div()
                .flex_shrink_0()
                .when(open, |el| {
                    el.child(fixed(IconName::ChevronDown, 14.).text_color(theme::caption(cx)))
                })
                .when(!open, |el| {
                    el.opacity(0.)
                        .group_hover(group, |style| style.opacity(1.))
                        .child(fixed(IconName::ChevronRight, 14.).text_color(theme::caption(cx)))
                }),
        );
    }
    row
}

/// 状态点:10px 双层——外圈同色 10% 光晕 +
/// inset 20% 实心核。失败 = DANGER 红,被中断 = WARN amber。
fn state_dot(color: Rgba) -> AnyElement {
    div()
        .flex_shrink_0()
        .relative()
        .size(px(10.))
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded_full()
                .bg(color.opacity(0.1)),
        )
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(px(2.))
                .size(px(6.))
                .rounded_full()
                .bg(color),
        )
        .into_any_element()
}

/// 注入文本折叠摘要(取首行截断到 ~160 字符;内容超长时截断)
fn summary_line(text: &str) -> String {
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let first = first.trim();
    if first.chars().count() > 160 {
        let cut: String = first.chars().take(160).collect();
        format!("{cut}…")
    } else {
        first.to_string()
    }
}

/// 行槽 → 入场动画门控 key:Node 沿用节点 key(查 born 表);组座位
/// 无 born 记录(折叠不产生新节点)→ 动画自然跳过
fn slot_key_for_anim(slot: &RowSlot, nodes: &[ChatNode]) -> String {
    match slot {
        RowSlot::Node { ix, .. } => nodes
            .get(*ix)
            .map(|nd| nd.key().to_string())
            .unwrap_or_default(),
        RowSlot::Group { key, .. } => key.clone(),
        RowSlot::TurnHead { turn_key, .. } => turn_key.clone(),
    }
}

/// 活动归类 → 组头标签
fn activity_label(a: ProcessActivity) -> std::borrow::Cow<'static, str> {
    match a {
        ProcessActivity::Thinking => t!("chat.step_thinking"),
        ProcessActivity::Read => t!("chat.step_read"),
        ProcessActivity::ReadImage => t!("chat.step_read_image"),
        ProcessActivity::Write => t!("chat.step_write"),
        ProcessActivity::Edit => t!("chat.step_edit"),
        ProcessActivity::Search => t!("chat.step_search"),
        ProcessActivity::Commands => t!("chat.step_commands"),
        ProcessActivity::Code => t!("chat.step_code"),
        ProcessActivity::WebSearch => t!("chat.step_web_search"),
        ProcessActivity::WebFetch => t!("chat.step_web_fetch"),
        ProcessActivity::Subagents => t!("chat.step_subagents"),
        ProcessActivity::Plan => t!("chat.step_plan"),
        ProcessActivity::Questions => t!("chat.step_questions"),
        ProcessActivity::Tools => t!("chat.step_tools"),
    }
}

/// 活动归类 → 14px 图标(工具族沿用工具行图标口径;思考独用 Think 形)
fn activity_icon(a: ProcessActivity) -> AnyElement {
    match a {
        ProcessActivity::Thinking => fixed(LiumaIcon::Think, 14.).into_any_element(),
        ProcessActivity::Commands => icons::tool_icon("bash").into(),
        ProcessActivity::Read => icons::tool_icon("file_read").into(),
        ProcessActivity::ReadImage => icons::tool_icon("read_image").into(),
        ProcessActivity::Search => icons::tool_icon("grep").into(),
        ProcessActivity::Write => icons::tool_icon("write").into(),
        ProcessActivity::Edit => icons::tool_icon("file_edit").into(),
        ProcessActivity::Code => icons::tool_icon("code").into(),
        ProcessActivity::WebSearch => icons::tool_icon("web_search").into(),
        ProcessActivity::WebFetch => icons::tool_icon("web_fetch").into(),
        ProcessActivity::Subagents => icons::tool_icon("subagent").into(),
        ProcessActivity::Plan => icons::tool_icon("todo_write").into(),
        ProcessActivity::Questions => icons::tool_icon("ask").into(),
        ProcessActivity::Tools => fixed(LiumaIcon::Sparkles, 14.).into_any_element(),
    }
}

/// 座位体渐隐遮罩(顶/底 24px;页面底色向透明过渡,纯 div 无
/// hitbox 不挡点击)
fn fade_v(top: bool, base: Rgba) -> AnyElement {
    div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(24.))
        .when(top, |el| el.top_0())
        .when(!top, |el| el.bottom_0())
        .when(top, |el| {
            el.bg(gpui_kit::linear_gradient(
                180.,
                gpui_kit::linear_color_stop(base, 0.),
                gpui_kit::linear_color_stop(gpui_kit::transparent_black(), 1.),
            ))
        })
        .when(!top, |el| {
            el.bg(gpui_kit::linear_gradient(
                180.,
                gpui_kit::linear_color_stop(gpui_kit::transparent_black(), 0.),
                gpui_kit::linear_color_stop(base, 1.),
            ))
        })
        .into_any_element()
}

/// 座位体限高上限(视口高的一半与之取小)
const SEAT_BODY_MAX_H: f32 = 400.;

/// 轮控制行(「已完成，用时 X」/「已停止」/「处理失败」)。
///
/// 轮级折叠入口:一行 33px、下缘 0.5px 发丝线、右缘 chevron 随开合
/// 旋转;正常完成轮点它展开过程(默认收拢),中断/错误轮不可收
/// (过程恒在,结局由「已停止」/错误行自己交代)。
#[allow(clippy::too_many_arguments)]
fn turn_head_row(
    store: &Entity<AppStore>,
    cx: &App,
    turn_key: &str,
    end: TurnEnd,
    run_ms: u64,
    _vh: Pixels,
    col_w: Pixels,
) -> impl IntoElement {
    let open = store.read(cx).chat.open_turns.contains(turn_key);
    let label: String = match end {
        TurnEnd::Aborted => t!("chat.turn_stopped").to_string(),
        TurnEnd::Failed => t!("chat.turn_head_failed").to_string(),
        TurnEnd::Completed if run_ms > 0 => t!(
            "chat.turn_done_for",
            duration = crate::shell::reducer::format_run_duration_wide(
                std::time::Duration::from_millis(run_ms),
            )
        )
        .to_string(),
        TurnEnd::Completed => t!("chat.turn_done").to_string(),
    };
    let foldable = end == TurnEnd::Completed;
    let s = store.clone();
    let key = turn_key.to_string();
    let chevron = if foldable {
        div()
            .flex_shrink_0()
            .ml(px(4.))
            .text_color(theme::label_3(cx))
            .child(fixed(
                if open {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                },
                14.,
            ))
            .into_any_element()
    } else {
        div().into_any_element()
    };
    let mut row = div()
        .id(SharedString::from(format!("turn-head-{turn_key}")))
        .debug_selector(move || format!("turn-head-{turn_key}"))
        .w(col_w)
        .h(px(33.))
        .flex()
        .items_center()
        .pb(px(8.))
        .border_b(px(0.5))
        .border_color(theme::border(cx))
        .text_size(px(13.6))
        .text_color(theme::label_3(cx))
        .when(foldable, |el| {
            el.cursor_pointer()
                .hover(|s| s.text_color(theme::label_2(cx)))
        })
        .child(div().min_w(px(0.)).truncate().flex_1().child(label))
        .child(chevron);
    if foldable {
        row = row.on_click(move |_, _, cx| {
            let key = key.clone();
            s.update(cx, |st, cx| st.toggle_turn_group(&key, cx));
        });
    }
    row
}

/// 轮过程组座位(组头 + 可选展开体):
/// - 未收口的运行(直播尾段):组头 = 「正在运行命令 · 动态详情」(归类
///   标签 + 运行中工具参数详情,无运行工具回退思考摘要),扫光;
/// - 已收口的运行:组头 = 分类并词(「执行了命令」/「执行了命令并已读取
///   文件」/«已读取文件，已搜索代码，执行了命令等»);
/// - **默认收拢成一行组头**;点组头展开 → 限高
///   `min(400px, 50vh)` 内滚 + 顶/底 24px 渐隐(直播尾段贴底跟随);
///   成员行 gap 6,零高节点跳过。
#[allow(clippy::too_many_arguments)]
fn group_seat(
    store: &Entity<AppStore>,
    cx: &App,
    key: &str,
    first: usize,
    last: usize,
    closed: bool,
    open: bool,
    vh: Pixels,
    col_w: Pixels,
) -> Div {
    let grp = format!("seat-{first}");
    let sel = format!("turn-group-{first}");
    let (icon, label, sweep) = if !closed {
        let (activity, detail) = live_header(store.read(cx).current_nodes(), first, last);
        let mut label = activity_label(activity).to_string();
        if let Some(d) = detail {
            label.push_str(" · ");
            label.push_str(&d);
        }
        (activity_icon(activity), label, true)
    } else {
        let st = store.read(cx);
        let categories = group_categories(st.current_nodes(), first, last);
        let label = process_title(&categories);
        // 图标取分类首项,无工具(只有思考)时回退
        // thinking——**不能**换别的图标,否则同一活动在直播/收口两态下
        // 会长得不一样
        let activity = categories
            .first()
            .copied()
            .unwrap_or(ProcessActivity::Thinking);
        let icon = activity_icon(activity);
        (icon, label, false)
    };
    let s = store.clone();
    let click_key = key.to_string();
    let header = div()
        .id(("turn-group", first))
        .flex()
        .min_h(px(24.))
        .flex_shrink_0()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .group(grp.clone())
        .text_size(px(13.6))
        .text_color(theme::label_3(cx))
        .group_hover(grp.clone(), |s| s.text_color(theme::label_2(cx)))
        // 展开态组头下留 8px
        .when(open, |el| el.pb(px(8.)))
        .debug_selector(move || sel.clone())
        .child(leading_swap_box(&grp, icon, open, cx))
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .truncate()
                .text_color(theme::label_3(cx))
                .child(label),
        )
        .when(sweep, |el| {
            el.relative()
                .overflow_hidden()
                .child(sweep_band(("liuma-seat-sweep", first), None, cx))
        })
        .on_click(move |_, _, cx| {
            let key = click_key.clone();
            s.update(cx, |st, cx| st.toggle_group(&key, cx));
        });
    let mut seat = div().w(col_w).v_flex();
    seat = seat.child(header);
    // 收拢 = 只有组头;展开才建组体
    if !open {
        return seat;
    }
    let handle = store
        .read(cx)
        .chat
        .group_scrolls
        .get(key)
        .cloned()
        .unwrap_or_default();
    let off_y = f32::from(handle.offset().y);
    let max_y = f32::from(handle.max_offset().y);
    let at_bottom = off_y >= -max_y - 2.0;
    // 直播尾段:展开时贴底跟随
    if !closed && (at_bottom || max_y <= 1.0) {
        handle.scroll_to_bottom();
    }
    let can_up = off_y < -0.5;
    let can_down = max_y > 1.0 && -off_y < max_y - 0.5;
    let st = store.read(cx);
    let compact_settled = st.current_chat().and_then(|c| c.compact_settled.clone());
    let mut body = div()
        .id(("group-body", first))
        .debug_selector(move || format!("group-body-{first}"))
        .flex()
        .v_flex()
        .gap(px(6.))
        .max_h(px(SEAT_BODY_MAX_H).min(vh / 2.))
        .overflow_y_scroll()
        .track_scroll(&handle);
    for (k, node) in st
        .current_nodes()
        .iter()
        .enumerate()
        .take(last + 1)
        .skip(first)
    {
        if crate::features::chat::projection::invisible_node(node) {
            continue;
        }
        // 组内助手节点只露思考行(正文已切开在组外)
        let part = match node {
            ChatNode::Assistant { text, .. } if !text.is_empty() => NodePart::Reasoning,
            _ => NodePart::Full,
        };
        let child = render_node(
            store,
            cx,
            &st.chat.open_reasoning,
            &st.chat.open_context,
            compact_settled.as_ref(),
            &st.chat.expanded_tools,
            &st.chat.open_retries,
            k,
            node,
            part,
            col_w,
        )
        .into_any_element();
        // 布局回归测试钩子与外层平铺行同款:成员按 node-{n} 检索
        #[cfg(test)]
        let child = {
            use gpui_kit::InteractiveElement as _;
            div()
                .debug_selector(move || format!("node-{k}"))
                .child(child)
                .into_any_element()
        };
        body = body.child(child);
    }
    let base = theme::base(cx);
    let body = div()
        .relative()
        .child(body)
        .when(can_up, |el| el.child(fade_v(true, base)))
        .when(can_down, |el| el.child(fade_v(false, base)));
    seat.child(body)
}

/// 运行状态行(流尾伪行,随内容滚动):顶部发丝分隔线 + 圆环 spinner +
/// 「工作中,用时 X ···」——用时恒显(<1s 显示 0 秒),扫光带
/// 表达进行中;running 消失即伪行随行数收缩卸载
fn run_status_row(elapsed: std::time::Duration, cx: &App) -> Div {
    let label = crate::shell::reducer::format_run_duration_wide(elapsed);
    div()
        .debug_selector(|| "turn-status".to_string())
        .w_full()
        .v_flex()
        .child(div().h(px(1.)).w_full().bg(theme::border(cx)))
        .child(
            div()
                .mt(px(10.))
                .relative()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(12.))
                .text_color(theme::label_2(cx))
                .child(
                    Spinner::new()
                        .icon(IconName::LoaderCircle)
                        .small()
                        .color(theme::label_2(cx).into()),
                )
                .child(t!("chat.working_for", duration = label).to_string())
                .child(sweep_band(("liuma-run-status", 0), None, cx)),
        )
}

/// 单节点分发(`part` 只对助手节点有意义:正文半边 / 思考半边)
#[allow(clippy::too_many_arguments)]
fn render_node_part(
    store: &Entity<AppStore>,
    cx: &App,
    open_reasoning: &std::collections::HashSet<String>,
    open_context: &std::collections::HashSet<String>,
    compact_settled: Option<&(String, std::time::Instant)>,
    expanded_tools: &std::collections::HashSet<String>,
    open_retries: &std::collections::HashSet<String>,
    ix: usize,
    node: &ChatNode,
    part: NodePart,
    col_w: Pixels,
) -> impl IntoElement {
    render_node(
        store,
        cx,
        open_reasoning,
        open_context,
        compact_settled,
        expanded_tools,
        open_retries,
        ix,
        node,
        part,
        col_w,
    )
}

/// 单节点分发(整块)
#[allow(clippy::too_many_arguments)]
fn render_node(
    store: &Entity<AppStore>,
    cx: &App,
    open_reasoning: &std::collections::HashSet<String>,
    open_context: &std::collections::HashSet<String>,
    compact_settled: Option<&(String, std::time::Instant)>,
    expanded_tools: &std::collections::HashSet<String>,
    open_retries: &std::collections::HashSet<String>,
    ix: usize,
    node: &ChatNode,
    part: NodePart,
    col_w: Pixels,
) -> impl IntoElement {
    match node {
        ChatNode::User {
            key,
            text,
            images,
            files,
            time,
            ..
        } => user_bubble(store, cx, ix, key, text, images, files, *time, col_w).into_any_element(),
        ChatNode::Context {
            key,
            content,
            source,
        } => context_block(store, cx, open_context, ix, key, content, source).into_any_element(),
        ChatNode::Assistant {
            key,
            text,
            reasoning,
            streaming,
            ..
        } => {
            // 中断截尾:紧邻下一节点是 aborted 收口 → 正文尾挂「已停止」pill
            let interrupted_after = store.read(cx).current_chat().is_some_and(|c| {
                matches!(
                    c.nodes.get(ix + 1),
                    Some(ChatNode::TurnTail { aborted: true, .. })
                )
            });
            // 折叠轮的最终答复步骤:答前内嵌思考一并隐藏
            // (组收起时不漏答前思考,展开才可见)
            let hide_reasoning = {
                let st = store.read(cx);
                st.current_chat().is_some_and(|c| {
                    let mut tail_key = None;
                    for n in &c.nodes[ix + 1..] {
                        match n {
                            ChatNode::TurnTail {
                                key: k,
                                aborted: false,
                                ..
                            } => {
                                tail_key = Some(k.as_str());
                                break;
                            }
                            // 中断/错误收口段恒平铺:思考照常显示
                            ChatNode::TurnTail { .. } | ChatNode::Notice { .. } => break,
                            _ => {}
                        }
                    }
                    tail_key.is_some_and(|k| !st.chat.open_turns.contains(k))
                })
            };
            assistant_block(
                store,
                cx,
                open_reasoning,
                ix,
                key,
                text,
                reasoning,
                *streaming,
                interrupted_after,
                hide_reasoning,
                part,
                col_w,
            )
            .into_any_element()
        }
        ChatNode::Tool {
            key,
            name,
            summary,
            state,
            arguments,
            output,
            view,
            images,
        } => tool_block(
            store,
            expanded_tools,
            cx,
            ix,
            key,
            name,
            summary,
            *state,
            arguments,
            output.as_deref(),
            view.as_ref(),
            images,
        )
        .into_any_element(),
        ChatNode::TurnTail {
            key,
            aborted,
            turn,
            ended_ms,
            run_ms,
            deliverables,
        } => turn_tail(
            store,
            cx,
            ix,
            key,
            *aborted,
            *turn,
            *ended_ms,
            *run_ms,
            deliverables,
        )
        .into_any_element(),
        ChatNode::Notice { kind, .. } => match kind {
            crate::features::chat::projection::NoticeKind::TurnError { detail } => {
                let detail = detail
                    .clone()
                    .unwrap_or_else(|| t!("chat.unknown_error").to_string());
                notice_error(&detail, cx).into_any_element()
            }
            // 宿主 settlement 原文直显(locale-owned 数据);本地通告 =
            // 构建期定稿文案
            crate::features::chat::projection::NoticeKind::Compaction { text } => {
                notice(text, cx).into_any_element()
            }
            crate::features::chat::projection::NoticeKind::Local { text } => {
                notice(text, cx).into_any_element()
            }
        },
        ChatNode::Compaction {
            key,
            items,
            tokens,
            pruned,
        } => {
            let settle = compact_settled.filter(|(k, _)| k == key).map(|(_, at)| *at);
            compaction_block(store, ix, key, *items, *tokens, *pruned, settle, cx)
                .into_any_element()
        }
        ChatNode::CompactStatus { .. } => {
            compact_row(t!("chat.compact_empty"), false, "compact-row", cx).into_any_element()
        }
        ChatNode::Plan { key, plan, status } => {
            plan_archive_card(store, cx, ix, key, plan, *status).into_any_element()
        }
        ChatNode::Retry {
            key,
            retry,
            max_retries,
            delay_ms,
            message,
            state,
            ..
        } => retry_row(
            store,
            cx,
            open_retries,
            ix,
            key,
            *retry,
            *max_retries,
            *delay_ms,
            message,
            *state,
        )
        .into_any_element(),
    }
}

/// 计划归档卡(plan/submitted 落档):标题行(图标 + 「计划」 + 状态
/// 徽标 + 展开箭头)常显;正文 markdown 仅展开时渲染(默认折叠,
/// 归档可随时查看)。状态:待批准 WARN / 已批准 SUCCESS / 已取消 CAPTION。
fn plan_archive_card(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    plan: &str,
    status: PlanStatus,
) -> impl IntoElement {
    let open = store.read(cx).chat.open_plans.contains(key);
    let (status_text, status_color) = match status {
        PlanStatus::Draft | PlanStatus::Pending => (t!("shell.plan_pending"), theme::warning(cx)),
        PlanStatus::Approved => (t!("shell.plan_approved"), theme::success(cx)),
        PlanStatus::Declined => (t!("shell.plan_declined"), theme::caption(cx)),
        PlanStatus::Cancelled => (t!("shell.plan_cancelled"), theme::caption(cx)),
        PlanStatus::Failed => (t!("shell.plan_failed"), theme::danger(cx)),
    };
    let s_toggle = store.clone();
    let key_owned = key.to_string();
    let body_sel = format!("plan-body-{ix}");
    div()
        .id(gpui_kit::ElementId::Name(SharedString::from(format!(
            "plan-node-{ix}"
        ))))
        .debug_selector(move || format!("plan-node-{ix}"))
        .w_full()
        .v_flex()
        .gap(px(6.))
        .rounded(px(10.))
        .border_1()
        .border_color(theme::border(cx))
        .bg(theme::layer(cx))
        .p(px(10.))
        // 标题行:点击展开/收起
        .child(
            div()
                .id(gpui_kit::ElementId::Name(SharedString::from(format!(
                    "plan-node-head-{ix}"
                ))))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(theme::dock(cx)))
                .child(fixed(LiumaIcon::ListChecks, 14.).text_color(theme::label_2(cx)))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme::label(cx))
                        .child(t!("shell.plan_tab")),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(status_color)
                        .child(status_text),
                )
                .child(div().flex_1())
                // 「查看」:开右栏计划标签。
                // 只拦 click(不触发行展开);mousedown 放行使根级外点
                // 关菜单照常收口。ghost 形态(无常驻底色,hover 才显):
                // 显式 12px——缺省字号继承后比 13px 标题还大,实测突兀
                .child({
                    let s_view = store.clone();
                    div()
                        .id(gpui_kit::ElementId::Name(SharedString::from(format!(
                            "plan-view-chip-{ix}"
                        ))))
                        .debug_selector(move || format!("plan-view-chip-{ix}"))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .h(px(20.))
                        .px(px(6.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(theme::caption(cx))
                        .hover(|s| s.bg(theme::dock(cx)).text_color(theme::label_2(cx)))
                        .child(fixed(IconName::Eye, 12.))
                        .child(t!("chat.view"))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            s_view.update(cx, |st, cx| {
                                st.open_panel_tab(crate::shell::panel::PanelTab::Plan, cx)
                            });
                        })
                })
                .child(
                    fixed(
                        if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        },
                        12.,
                    )
                    .text_color(theme::caption(cx)),
                )
                .on_click(move |_, _, cx| {
                    s_toggle.update(cx, |st, cx| {
                        if !st.chat.open_plans.remove(&key_owned) {
                            st.chat.open_plans.insert(key_owned.clone());
                        }
                        cx.notify();
                    });
                }),
        )
        // 正文:仅展开时渲染;block 形态 + max_h 内滚(超长计划不撑爆)
        .when(open, |el| {
            el.child(
                div()
                    .id(gpui_kit::ElementId::Name(SharedString::from(
                        body_sel.clone(),
                    )))
                    .debug_selector(move || body_sel.clone())
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .text_size(px(13.))
                    .text_color(theme::label_2(cx))
                    .child(crate::kits::markdown_tv::tv_static(
                        key.to_string(),
                        plan,
                        cx,
                    )),
            )
        })
}

/// 用户气泡折叠阈值:估行超此值(≈315px)默认折叠,用户可手动展开
/// (例外集 = chat.user_unfolded)
const USER_FOLD_LINES: usize = 15;
/// 折叠态露出的预览行数(渐隐盖住第 6 行下缘)
const USER_PREVIEW_LINES: usize = 6;
/// 用户气泡行高(14px 字号 × 1.5 相对行高,与气泡文本 div 同源)
const USER_LINE_H: f32 = 21.;

/// 用户气泡文本估行:显式 `\n` 逐段 + 按文本宽估折行(ascii 0.55 /
/// 全角 1.0 × 14px 字宽)。启发式与 layout_tests 的 est_lines 同源,
/// ±1 行误差由「阈值 15 − 预览 6」的余量吸收
pub(crate) fn estimate_user_lines(text: &str, text_w: f32) -> usize {
    text.lines()
        .map(|l| {
            let units: f32 = l
                .chars()
                .map(|c| if c.is_ascii() { 0.55 } else { 1.0 })
                .sum();
            ((units * 14. / text_w.max(1.)).ceil() as usize).max(1)
        })
        .sum()
}

/// 用户气泡:绝对宽 = 列宽 70%(原 525/748;同内容列,防测量塌陷),
/// 圆角 22,底色 #2b2b2c,整体靠右(气泡 + 动作行随右缘,动作行在文档流内)
#[allow(clippy::too_many_arguments)]
/// 圆角 22,底色 #2b2b2c,整体靠右(气泡 + 动作行随右缘,动作行在文档流内)
fn user_bubble(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    text: &str,
    images: &[serde_json::Value],
    files: &[serde_json::Value],
    time: i64,
    col_w: Pixels,
) -> impl IntoElement {
    let bw = crate::shell::metrics::bubble_w(col_w);
    // 超长判定(渲染期现算:窗口宽变 → 气泡宽变 → 折叠态自然重判)。
    // 文本宽 = 气泡宽 − 左右内衬 16×2
    let text_w = f32::from(bw) - 2. * 16.;
    let over = !text.is_empty() && estimate_user_lines(text, text_w) > USER_FOLD_LINES;
    let collapsed = over && !store.read(cx).chat.user_unfolded.contains(key);
    let toggle_store = store.clone();
    div()
        .v_flex()
        .flex_shrink_0()
        .items_end()
        .gap(px(4.))
        .child(
            div()
                // 内容自适应宽,封顶 70% 列宽:短消息(单 @token / 短语)气泡
                // 紧贴内容,长消息在 max 内 wrap。
                // 撤 `.w(bw)` 固定宽——那会把「📄 justfile」撑成整列宽度。
                .max_w(bw)
                .rounded(px(22.))
                .bg(theme::bubble(cx))
                .px(px(16.))
                .py(px(10.))
                .text_size(px(13.6))
                .text_color(theme::label(cx))
                // 统一行高 = 1.5(24px @16px 同比例):
                // 文本 div 不再继承 gpui 默认 phi()(1.618→22.5px),避免
                // 与胶囊/图标混排时行盒高度不一致造成垂直错位
                .line_height(relative(1.5))
                .v_flex()
                .items_end()
                .gap(px(8.))
                // I 型光标 = 文本可选的视觉提示(选择基建见 markdown.rs)
                .cursor_text()
                // 布局测试钩子:气泡自身 bounds(短消息贴合内容/长消息封顶 wrap)
                .debug_selector(move || format!("user-bubble-{ix}"))
                // 附件消息先渲染缩略/文件卡,后接文本。仅当真有附件时才
                // 挂卡——否则空 div + gap(8) 会凭空把内容挤出气泡垂直
                // 中心,造成「内容不居中」错位。
                .when(!images.is_empty(), |el| {
                    el.child(crate::features::attachments::message_images(
                        store, images, cx,
                    ))
                })
                .when(!files.is_empty(), |el| {
                    el.child(crate::features::attachments::message_files(files, cx))
                })
                .when(!text.is_empty(), |el| {
                    // 超长折叠:预览行数封顶 + 底部渐隐(透明 → 气泡底色,
                    // gpui 渐变仅两止点,同 tool_sweep 手法)+ 展开/收起钮
                    el.child(
                        div()
                            .relative()
                            .when(collapsed, |el| {
                                el.max_h(px(USER_PREVIEW_LINES as f32 * USER_LINE_H))
                                    .overflow_hidden()
                            })
                            .child(bubble_rich_text(ix, text, cx))
                            .when(collapsed, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .bottom_0()
                                        .h(px(44.))
                                        .bg(gpui_kit::linear_gradient(
                                            180.,
                                            gpui_kit::linear_color_stop(
                                                gpui_kit::transparent_black(),
                                                0.,
                                            ),
                                            gpui_kit::linear_color_stop(theme::bubble(cx), 1.),
                                        ))
                                        .debug_selector(move || format!("user-fade-{ix}")),
                                )
                            }),
                    )
                })
                // 展开钮挂气泡内文本之后(右对齐同侧):仅超长消息渲染,
                // 短消息零侵入
                .when(over, |el| {
                    let key_owned = key.to_string();
                    el.child(
                        div()
                            .id(("user-fold", ix))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(theme::caption(cx))
                            .hover(|s| s.text_color(theme::label_2(cx)))
                            .debug_selector(move || format!("user-fold-{ix}"))
                            .child(if collapsed {
                                t!("common.expand").to_string()
                            } else {
                                t!("common.collapse").to_string()
                            })
                            .on_click(move |_, _, cx| {
                                toggle_store
                                    .update(cx, |st, cx| st.toggle_user_message(&key_owned, cx));
                            }),
                    )
                }),
        )
        .child({
            // 操作行:时间戳 + 复制(时刻在图标前;早于最新消息
            // hover 才显现,最新恒显)
            let is_last = store
                .read(cx)
                .current_chat()
                .is_some_and(|c| c.nodes.len() == ix + 1);
            let grp = format!("user-act-{ix}");
            let actions = div()
                .flex()
                .items_center()
                .gap(px(4.))
                .when(time > 0, |el| {
                    el.child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme::caption(cx))
                            .pr(px(2.))
                            .child(crate::kits::fmt::fmt_clock_md(time)),
                    )
                })
                .child(copy_button(store, cx, ("copy-user", ix), "copy", key, text));
            if is_last {
                actions.into_any_element()
            } else {
                div()
                    .group(grp.clone())
                    .flex()
                    .flex_col()
                    .items_end()
                    .child(actions.opacity(0.).group_hover(grp, |s| s.opacity(1.)))
                    .into_any_element()
            }
        })
}

/// 用户气泡富文本:`@file`/`@folder`/`@session` 渲染成胶囊,
/// 其余文本原样分段。GPUI 无真正 inline 混排,以 flex-wrap 近似:
/// 文本片段与胶囊同为 flex item,断行由 wrap 承担。文本片段经
/// [`gpui_kit::base::SelectableText`] 参与窗口选择(拖选/复制)。
fn bubble_rich_text(ix: usize, text: &str, cx: &App) -> impl IntoElement {
    let tokens = super::reference::scan_at_tokens(text);
    // 气泡 order:聊天域 + 消息序 × 步长 + 段序(分区常量见
    // kits::selection_order)
    let order = |seg: usize| {
        crate::kits::selection_order::CHAT_ORDER_BASE
            + (1 + ix as u64) * crate::kits::selection_order::ORDER_STRIDE
            + seg as u64
    };
    if tokens.is_empty() {
        return div()
            .child(
                gpui_kit::base::SelectableText::new(
                    SharedString::from(format!("user-sel-{ix}-0")),
                    text.to_string(),
                )
                .document_order(order(0)),
            )
            .into_any_element();
    }
    let mut children: Vec<AnyElement> = Vec::new();
    let mut cursor = 0;
    let mut seg = 0usize;
    let text_seg =
        |range: std::ops::Range<usize>, children: &mut Vec<AnyElement>, seg: &mut usize| {
            if range.is_empty() {
                return;
            }
            let id = SharedString::from(format!("user-sel-{ix}-{}", *seg));
            *seg += 1;
            children.push(
                div()
                    .child(
                        gpui_kit::base::SelectableText::new(id, text[range].to_string())
                            .document_order(order(*seg)),
                    )
                    .into_any_element(),
            );
        };
    for tok in &tokens {
        text_seg(cursor..tok.start, &mut children, &mut seg);
        children.push(bubble_ref_chip(tok, cx).into_any_element());
        cursor = tok.end;
    }
    text_seg(cursor..text.len(), &mut children, &mut seg);
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(2.))
        .children(children)
        .into_any_element()
}

/// 单个 @ 引用胶囊:图标 + 主题蓝 label
fn bubble_ref_chip(tok: &super::reference::AtToken, cx: &App) -> impl IntoElement {
    use super::reference::AtKind;
    let (icon, label) = match tok.kind {
        AtKind::Session => (fixed(LiumaIcon::Message, 14.), format!("@{}", tok.label)),
        AtKind::Folder => (fixed(IconName::Folder, 14.), basename_of(&tok.label)),
        AtKind::File => (fixed(IconName::File, 14.), basename_of(&tok.label)),
    };
    let chip_debug = label.clone();
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(4.))
        .mx(px(2.))
        .text_color(theme::brand(cx))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .line_height(relative(1.5))
        .whitespace_nowrap()
        .debug_selector(move || format!("ref-chip-{chip_debug}"))
        .child(icon)
        .child(label)
}

/// 胶囊显示 label = 路径 basename(切片后取末尾段)
fn basename_of(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .trim_end_matches('/')
        .to_string()
}

/// 助手正文 + Think 折叠行(流式摘要右跟随;中断截尾挂「已停止」pill)
#[allow(clippy::too_many_arguments)]
fn assistant_block(
    store: &Entity<AppStore>,
    cx: &App,
    open_reasoning: &std::collections::HashSet<String>,
    ix: usize,
    key: &str,
    text: &str,
    reasoning: &str,
    streaming: bool,
    interrupted_after: bool,
    hide_reasoning: bool,
    part: NodePart,
    col_w: Pixels,
) -> impl IntoElement {
    // 槽层只露半边时另一半整体不建节点:Body = 只出正文(思考已归组),
    // Reasoning = 只出思考行(正文已切开在组外)
    let show_reasoning = part != NodePart::Body;
    let show_body = part != NodePart::Reasoning;
    let open = open_reasoning.contains(key);
    let s = store.clone();
    let key = key.to_string();
    let click_key = key.clone();
    // gap 10:Think 折叠行与正文之间留呼吸感(6 过贴,过程与结论糊在一起)
    // 显式限宽 = col_w:链上(style 适配层→asst-body→styled_view→
    // TextView)不给绝对宽,taffy 对 auto 宽祖先链的文本测量会回落
    // MaxContent/混合相,盒宽与列宽不再同源。钉死确定宽后折行宽恒 =
    // 裁剪盒宽(与下方行包装 `div().w(col_w)` 同源)。
    // 注:真机「行尾字形被裁」的根因不在此——是折行逐字定价与整行
    // shape 的偏差,机制与实测见 kits::theme::FONT_SANS。
    let mut col = div()
        .v_flex()
        .flex_shrink_0()
        .relative()
        .w(col_w)
        .gap(px(10.));
    if show_reasoning && !reasoning.is_empty() && !hide_reasoning {
        let grp = format!("mr-think-{ix}");
        let row_sel = format!("think-row-{key}");
        // 折叠摘要:直播中取最后一个**已完成段落**的首行(段落收行才
        // 前进,不随逐字抖动);定稿取全文首行。`**` 一律去除,反引号
        // 等原样保留为纯文本。空摘要 = 行内只剩标题(圆点连摘要消失)
        let summary = if streaming {
            let s = streaming_think_summary(reasoning);
            (!s.is_empty()).then_some(MemberSummary::Streaming(s))
        } else {
            let s = settled_think_summary(reasoning);
            (!s.is_empty()).then_some(MemberSummary::Text(s))
        };
        let row = member_row(
            store,
            fixed(LiumaIcon::Think, 14.).into_any_element(),
            grp,
            t!("chat.think_label").to_string(),
            summary,
            None,
            None,
            open,
            true,
            Some(row_sel),
            cx,
        )
        .id(("think", ix))
        // 流式扫光与工具行同款
        .relative()
        .overflow_hidden()
        .when(streaming, |el| el.child(tool_sweep(ix, cx)))
        .on_click({
            let s = s.clone();
            move |_, _, cx| {
                let key = click_key.clone();
                s.update(cx, |st, cx| st.toggle_reasoning(&key, cx));
            }
        });
        col = col.child(row);
        if open {
            // 展开正文:markdown 渲染 + pl22 与标题文字对齐
            col = col.child(div().mt(px(4.)).pl(px(22.)).child(
                crate::kits::markdown_tv::tv_static(format!("think-{key}"), reasoning, cx),
            ));
        }
    }
    // 正文区:仅在有内容时出现——推理期活动指示由 Think 行的
    // 尾部摘要 + 光标承担(此前的孤立 ▍ 行视觉上不成指示)
    if show_body && !text.is_empty() {
        // 正文 = gpui-kit TextView(流式经渲染前 flush 的 push_str 增量
        // 驱动,见 ChatStore::sync_chat_list;定稿幂等)。流式光标在
        // 文档尾外层追加(试验形态;mermaid 待插件批次接入)
        let body_view = store.read(cx).chat.tv_streams.view_composed(
            &key,
            text,
            |v| {
                // 文件链接拦截(相对路径 → 侧栏预览;http → 浏览器),
                // 配合提示词「文件提及链接化」指引
                v.plugin(
                    crate::features::chat::mermaid_plugin::MermaidTextViewPlugin {
                        store: store.clone(),
                    },
                )
                .on_link_click(crate::kits::markdown_tv::link_intercept(store))
            },
            cx,
        );
        let body_key = key.clone();
        let body = div()
            .debug_selector(move || format!("asst-body-{body_key}"))
            .min_w(px(0.))
            .relative()
            .child(body_view);
        col = col.child(body);
        // 中断截尾:「已停止」quiet pill 挂正文尾(左对齐;
        // 轮尾徽标仅在无正文轮兜底,不双标)
        if interrupted_after && !streaming {
            col = col.child(
                div().mt(px(6.)).flex().child(
                    div()
                        .debug_selector(|| "asst-stopped".to_string())
                        .flex()
                        .h(px(18.))
                        .items_center()
                        .px(px(6.))
                        .rounded(px(6.))
                        .bg(theme::layer(cx))
                        .text_size(px(11.))
                        .text_color(theme::caption(cx))
                        .child(t!("chat.message_stopped")),
                ),
            );
        }
        // 消息本体无操作行:复制/赞踩/分支统一由轮尾行承载,
        // 作用对象 = 轮内最后一条有 message_id 的消息(last_reply)
    }
    col
}

#[allow(clippy::too_many_arguments)]
fn tool_block(
    store: &Entity<AppStore>,
    expanded_tools: &std::collections::HashSet<String>,
    cx: &App,
    ix: usize,
    key: &str,
    name: &str,
    summary: &str,
    state: ToolState,
    arguments: &str,
    output: Option<&str>,
    view: Option<&serde_json::Value>,
    images: &[serde_json::Value],
) -> impl IntoElement {
    let expanded = expanded_tools.contains(key);
    let s = store.clone();
    let key = key.to_string();
    let click_key = key.clone();
    // 错误行折叠摘要 = 失败首行(错误色 + leading 红状态点);
    // todo_write 行摘要 = 解析该次调用 args(计数 + 首个进行中,
    // 非全局当前态 —— 每行反映本次写入);
    // 正常摘要 = 键序取值,路径工具做工作区相对化。
    let failure_line = if state == ToolState::Error {
        output.and_then(|o| o.lines().find(|l| !l.trim().is_empty()))
    } else {
        None
    };
    let todo_row = if name == "todo_write" && failure_line.is_none() {
        super::projection::todo_row_summary(arguments)
    } else {
        None
    };
    // ask_user_question 行:事件折叠态决定摘要;Open/Continued 挂「回答」
    // 入口(收起卡的唯一重开通道;行键 = asks 键同构 `call:{seq}`)
    let ask_row = store.read(cx).state.current_id.as_deref().and_then(|sid| {
        store
            .read(cx)
            .state
            .chats
            .get(sid)
            .and_then(|c| c.asks.get(key.as_str()).cloned())
    });
    let ask_summary = ask_row.as_ref().map(|r| match r.phase {
        AskPhase::Open => t!("ask.row_waiting").to_string(),
        AskPhase::Continued => t!("ask.row_continued").to_string(),
        AskPhase::Cancelled => t!("ask.row_cancelled").to_string(),
        AskPhase::Answered => {
            let total = r.questions.as_array().map_or(0, Vec::len);
            let n = r
                .answers
                .as_ref()
                .and_then(|a| a.as_array())
                .map_or(0, Vec::len)
                .min(total);
            t!("ask.row_answered", n = n, total = total).to_string()
        }
    });
    let answer_btn = ask_row
        .as_ref()
        .filter(|r| matches!(r.phase, AskPhase::Open | AskPhase::Continued))
        .map(|_| {
            let s2 = store.clone();
            let bkey = key.to_string();
            let sel = format!("ask-answer-btn-{bkey}");
            div()
                .id(("ask-answer-btn", ix))
                .debug_selector(move || sel.clone())
                .flex_shrink_0()
                .px(px(8.))
                .py(px(2.))
                .rounded(px(6.))
                .border_1()
                .border_color(theme::border(cx))
                .text_size(px(11.))
                .text_color(theme::label(cx))
                .cursor_pointer()
                .hover(|st| st.bg(theme::dock(cx)))
                // 拦截冒泡:点击回答不得触发行开合
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    let key = bkey.clone();
                    s2.update(cx, |st, cx| st.reopen_ask_from_row(&key, cx));
                })
                .child(t!("ask.row_answer_btn").to_string())
                .into_any_element()
        });
    let ws_root = ws_root_of(store.read(cx));
    // skill 行摘要 = 参数名(折叠态「Skill <名>」:标题槽
    // 固定「Skill」,名字落摘要槽)
    let mut summary_display = match name {
        "file_read" | "file_edit" => super::projection::relativize(ws_root.as_deref(), summary),
        "skill" => super::toolcard::skill_arg_name(arguments).unwrap_or_default(),
        _ => summary.to_string(),
    };
    // 标题本地化(不暴露模型面名);todo/skill 维持专名特例,
    // 未知工具标题「工具调用」、原名进摘要前缀
    let title = if name == "todo_write" {
        t!("chat.todo_write_title").to_string()
    } else if name == "skill" {
        "Skill".to_string()
    } else {
        match tool_display_name(name) {
            Some(t) => t.to_string(),
            None => {
                summary_display = format!("{name} · {summary_display}");
                t!("chat.generic_tool").to_string()
            }
        }
    };
    let summary_line = failure_line
        .map(str::to_string)
        .or(todo_row.as_ref().map(|s| s.text.clone()))
        .or(ask_summary)
        .unwrap_or(summary_display);
    // 摘要槽:失败/todo 摘要纯文本;路径工具 = 可点文件链接
    // (相对路径点击开侧栏预览)
    let summary_slot = if failure_line.is_some() || todo_row.is_some() || ask_row.is_some() {
        MemberSummary::Text(summary_line)
    } else if matches!(name, "file_read" | "file_edit") && !summary_line.is_empty() {
        MemberSummary::File {
            text: summary_line.clone(),
            path: summary_line,
        }
    } else {
        MemberSummary::Text(summary_line)
    };
    // 行尾后缀(不收缩):todo 并行计数 +n / diff 行内统计 +a -b
    // (等宽小字)
    let suffix_el = todo_row
        .as_ref()
        .filter(|s| s.extra > 0)
        .map(|s| {
            div()
                .debug_selector(|| "row-suffix".to_string())
                .flex_shrink_0()
                .text_size(px(13.))
                .text_color(theme::label_3(cx))
                .child(format!("+{}", s.extra))
                .into_any_element()
        })
        .or(answer_btn)
        .or_else(|| {
            (failure_line.is_none())
                .then(|| super::toolcard::diff_totals(view))
                .flatten()
                .map(|(added, removed)| {
                    div()
                        .debug_selector(|| "row-suffix".to_string())
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(theme::caption(cx))
                        .font_family("Menlo")
                        .child(format!("+{added} -{removed}"))
                        .into_any_element()
                })
        });
    let grp = format!("mr-tool-{ix}");
    let row_sel = format!("tool-row-{key}");
    // 失败/被中断:leading 换状态点(红/amber)
    let leading: AnyElement = if failure_line.is_some() {
        state_dot(theme::danger(cx))
    } else if state == ToolState::Stopped {
        state_dot(theme::warning(cx))
    } else {
        icons::tool_icon(name).into()
    };
    let mut col = div().v_flex().flex_shrink_0().gap(px(4.));
    let row = member_row(
        store,
        leading,
        grp,
        title,
        Some(summary_slot),
        failure_line.map(|_| theme::danger(cx)),
        suffix_el,
        expanded,
        true,
        Some(row_sel),
        cx,
    )
    .id(("tool", ix))
    // 运行中扫光的定位上下文 + 圆角裁剪(光带随行圆角出入)
    .relative()
    .overflow_hidden()
    // 运行中扫光(Done/Error/Stopped 无;叠加层不拦截点击 —— 纯 div
    // 无 hitbox,行点击穿透)
    .when(state == ToolState::Running, |el| {
        el.child(tool_sweep(ix, cx))
    })
    .on_click(move |_, _, cx| {
        let key = click_key.clone();
        s.update(cx, |st, cx| st.toggle_tool(&key, cx));
    });
    col = col.child(row);
    if expanded {
        col = col.child(tool_expanded_body(
            store, cx, ix, &key, name, state, arguments, output, view, images,
        ));
    }
    col
}

/// ask 已答只读卡(review 形态,不折叠):题面 + 完整选项列表
/// 只读回看——选中行悬停色提亮 + 描边,未选中行素底;单选指示座显
/// 序号、多选显勾选框;自定义答案 = 同形状行(用过才出现),跳过题 =
/// note 行。答案按 id 与题对齐,缺答/多答按事件原样呈现,不猜不补
/// (wire 契约:selected 空 = 用户跳过)
fn ask_answers_card(row: &AskRowState, cx: &App) -> AnyElement {
    let answers_by_id: std::collections::HashMap<&str, &serde_json::Value> = row
        .answers
        .as_ref()
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a["id"].as_str().map(|id| (id, a)))
                .collect()
        })
        .unwrap_or_default();
    let items = row
        .questions
        .as_array()
        .map(|qs| {
            qs.iter()
                .map(|q| {
                    let ans = q["id"]
                        .as_str()
                        .and_then(|id| answers_by_id.get(id).copied());
                    let options = q["options"]
                        .as_array()
                        .map(|os| {
                            os.iter()
                                .map(|o| {
                                    (
                                        o["label"].as_str().unwrap_or_default().to_string(),
                                        o["description"].as_str().map(str::to_string),
                                    )
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    (
                        q["question"].as_str().unwrap_or_default().to_string(),
                        options,
                        q["multi_select"].as_bool().unwrap_or(false),
                        ans.and_then(|a| a["selected"].as_array().cloned()),
                        ans.and_then(|a| a["custom"].as_str().map(str::to_string)),
                    )
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    div()
        .id("ask-answers-card")
        .debug_selector(|| "ask-answers-card".to_string())
        .w_full()
        .rounded(px(8.))
        .bg(theme::dock(cx))
        .p(px(10.))
        .v_flex()
        .gap(px(10.))
        .children(
            items
                .into_iter()
                .map(|(question, options, multi, selected, custom)| {
                    let chosen = |label: &str| {
                        selected
                            .as_ref()
                            .is_some_and(|s| s.iter().any(|v| v.as_str() == Some(label)))
                    };
                    let custom_text = custom.as_deref().map(str::trim).unwrap_or("");
                    let skipped = custom_text.is_empty()
                        && selected.as_ref().is_none_or(|s| {
                            s.iter()
                                .all(|v| v.as_str().map(str::trim).unwrap_or("").is_empty())
                        });
                    div()
                        .v_flex()
                        .gap(px(6.))
                        .child(
                            div()
                                .debug_selector(|| "ask-answers-q".to_string())
                                .text_size(px(12.))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(theme::label_2(cx))
                                .child(question),
                        )
                        // 选项列表:行间 1px,行自体带圆角与 min-height
                        .child(
                            div()
                                .debug_selector(|| "ask-answer-opts".to_string())
                                .v_flex()
                                .gap(px(1.))
                                .children(options.iter().enumerate().map(|(oi, (label, desc))| {
                                    ask_answer_option(
                                        oi + 1,
                                        multi,
                                        label,
                                        desc.as_deref(),
                                        chosen(label),
                                        cx,
                                    )
                                })),
                        )
                        .children(
                            (!custom_text.is_empty()).then(|| ask_answer_custom(custom_text, cx)),
                        )
                        .when(skipped, |el| {
                            el.child(
                                div()
                                    .debug_selector(|| "ask-answer-skipped".to_string())
                                    .px(px(6.))
                                    .text_size(px(12.))
                                    .text_color(theme::caption(cx))
                                    .child(t!("ask.review_skipped").to_string()),
                            )
                        })
                }),
        )
        .into_any_element()
}

/// 已答选项行:指示座(单选 = 序号方块,多选 = 勾选
/// 框)+ 文案列;选中行 = 悬停色底 + 描边,未选中 = 素底。行间 1px
/// 归容器,行自体只管形状
fn ask_answer_option(
    ix: usize,
    multi: bool,
    label: &str,
    desc: Option<&str>,
    chosen: bool,
    cx: &App,
) -> AnyElement {
    div()
        .debug_selector(move || format!("ask-answer-opt-{ix}"))
        .flex()
        .items_start()
        .gap(px(8.))
        .w_full()
        .min_h(px(30.))
        .px(px(6.))
        .py(px(5.))
        .rounded(px(6.))
        .border_1()
        .border_color(if chosen {
            theme::border(cx)
        } else {
            theme::border(cx).opacity(0.)
        })
        .when(chosen, |el| el.bg(theme::bubble(cx)))
        .child(ask_answer_seat(ix, multi, chosen, cx))
        .child(
            div()
                .v_flex()
                .flex_1()
                .min_w(px(0.))
                .gap(px(1.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::label(cx))
                        .child(label.to_string()),
                )
                .children(desc.map(|d| {
                    div()
                        .text_size(px(12.))
                        .text_color(theme::caption(cx))
                        .child(d.to_string())
                })),
        )
        .into_any_element()
}

/// 指示座(18×18,首行对齐补 2px):单选 = 序号方块(layer 底 +
/// caption 序号,恒定不变——选中态由行底承载);多选 = 12×12
/// 勾选框,选中 brand 填充 + on_brand 勾,未选素底描边
fn ask_answer_seat(ix: usize, multi: bool, chosen: bool, cx: &App) -> AnyElement {
    let brand = gpui_kit::Hsla::from(theme::brand(cx));
    div()
        .flex_shrink_0()
        .mt(px(2.))
        .size(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .child(if multi {
            div()
                .size(px(12.))
                .rounded(px(3.))
                .flex()
                .items_center()
                .justify_center()
                .when(chosen, |el| {
                    el.bg(brand)
                        .child(fixed(IconName::Check, 9.).text_color(theme::on_brand(cx)))
                })
                .when(!chosen, |el| {
                    el.border_1().border_color(theme::border_2(cx))
                })
                .into_any_element()
        } else {
            div()
                .size_full()
                .rounded(px(4.))
                .bg(theme::layer(cx))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme::caption(cx))
                .child(ix.to_string())
                .into_any_element()
        })
        .into_any_element()
}

/// 自定义答案行(用过才出现):选项形状 + 勾选款
/// 指示座镜像「这里答的是文本」
fn ask_answer_custom(text: &str, cx: &App) -> AnyElement {
    div()
        .debug_selector(|| "ask-answer-custom".to_string())
        .flex()
        .items_start()
        .gap(px(8.))
        .w_full()
        .min_h(px(30.))
        .px(px(6.))
        .py(px(5.))
        .rounded(px(6.))
        .child(ask_answer_seat(0, true, true, cx))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .text_size(px(13.))
                .text_color(theme::label(cx))
                .child(text.to_string()),
        )
        .into_any_element()
}

/// 展开体路由:视图在场按 `card` 分发(终端/read/search/diff),
/// bash 前台例外认名取命令素材(运行中/旧会话无视图同走终端卡);
/// 其余与窄化失败 → IN/OUT 通用卡
#[allow(clippy::too_many_arguments)]
fn tool_expanded_body(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    name: &str,
    state: ToolState,
    arguments: &str,
    output: Option<&str>,
    view: Option<&serde_json::Value>,
    images: &[serde_json::Value],
) -> AnyElement {
    use super::toolcard::{self, CardView};
    // ask_user_question 已答:只读答案卡(题面 + 所选 + 自定义;
    // pending 结果文本走通用 IN/OUT 卡)
    if name == "ask_user_question"
        && let Some(row) = store.read(cx).state.current_id.as_deref().and_then(|sid| {
            store
                .read(cx)
                .state
                .chats
                .get(sid)
                .and_then(|c| c.asks.get(key))
        })
        && row.phase == AskPhase::Answered
    {
        return ask_answers_card(row, cx);
    }
    let narrowed = view.and_then(toolcard::narrow);
    let term = match &narrowed {
        Some(CardView::Terminal(t)) => Some(t),
        _ => None,
    };
    // 执行错误(Error 且非信号终止:spawn 失败/取消,无退出状态)与
    // 后台启动(输出是 job id 文本)走通用卡;信号终止经视图携带
    let signal = term.and_then(|t| t.signal.as_deref());
    let execution_error = state == ToolState::Error && signal.is_none();
    // shell 工具的模型面名字随平台走(`bash` / `pwsh`),终端卡不跟着分两次写
    let body: AnyElement = if name == liuma_sandbox::shell::tool_name()
        && !execution_error
        && let Some(command) = bash_command(arguments)
    {
        let t = term;
        super::terminal::render(
            store,
            cx,
            ix,
            key,
            &command,
            t.and_then(|t| t.cwd.as_deref()),
            output,
            state,
            t.and_then(|t| t.exit_code),
            t.and_then(|t| t.signal.as_deref()),
        )
        .into_any_element()
    } else {
        match narrowed {
            Some(CardView::Read(card)) => {
                let ws_root = ws_root_of(store.read(cx));
                toolcard::render_read(store, cx, ix, key, &card, ws_root.as_deref())
                    .into_any_element()
            }
            Some(CardView::Search(card)) => {
                let mut body = div()
                    .v_flex()
                    .child(toolcard::render_search(store, cx, ix, key, &card));
                // 截断 recovery footer:卡下 tertiary 尾注(原始输出的截断行)
                if let Some(note) = toolcard::search_recovery_footer(output) {
                    body = body.child(
                        div()
                            .ml(px(4.))
                            .text_size(px(13.))
                            .text_color(theme::label_3(cx))
                            .child(note),
                    );
                }
                body.into_any_element()
            }
            Some(CardView::Diff(card)) => {
                toolcard::render_diff(store, cx, ix, key, &card).into_any_element()
            }
            Some(CardView::Present(card)) => {
                let ws_root = ws_root_of(store.read(cx));
                toolcard::render_present(store, cx, ix, &card, ws_root.as_deref())
                    .into_any_element()
            }
            // todo_write 展开体 = 该次写入的任务列表(结构化渲染,弃
            // IN/OUT JSON 卡;与 todo_dock 同一视觉语言),失败附错误首行
            _ if name == "todo_write" => {
                todo_write_expanded(ix, arguments, output, state == ToolState::Error, cx)
            }
            // skill 展开体 = Instructions 卡(加载中/失败/
            // 正文三态;Inspect 药丸由展开体外层恒挂, cx)
            _ if name == "skill" => {
                toolcard::render_skill(store, cx, ix, key, output, state == ToolState::Error)
                    .into_any_element()
            }
            _ => io_card(ix, arguments, output, state == ToolState::Error, cx),
        }
    };
    // 展开体底部恒挂 Inspect 药丸,点击跳到轨迹该调用。
    let inspect = inspect_button(store, ix, key, cx);
    // 结果图片(MCP 图片桥):卡体下挂消息同款图库(引用按 id 加载)
    let mut wrap = div()
        .v_flex()
        .items_start()
        .gap(px(4.))
        // 卡体显式满列宽:外层 items_start 会按内容宽收缩卡(短内容 →
        // 半宽的 file_read);宽卡再包 w_full 后内部 overflow_scroll 才有
        // 锚点,超宽的 bash 输出在卡内横向滚而非溢出卡外。
        .child(div().w_full().child(body));
    if !images.is_empty() {
        wrap = wrap.child(crate::features::attachments::message_images(
            store, images, cx,
        ));
    }
    wrap.child(inspect).into_any_element()
}

/// 展开体底部的 Inspect 药丸:点击切到轨迹 tab 并打开该 tool
/// 调用的检查器。
fn inspect_button(store: &Entity<AppStore>, ix: usize, key: &str, cx: &App) -> AnyElement {
    let s = store.clone();
    let k = key.to_string();
    let sel = format!("inspect-{key}");
    let grp = format!("inspect-pill-{key}");
    // 药丸形态(全圆角 + 11px,hover 才显现)
    div()
        .id(("inspect", ix))
        .debug_selector(move || sel.clone())
        .group(grp.clone())
        .flex()
        .flex_shrink_0()
        .h(px(18.))
        .items_center()
        .gap(px(5.))
        .rounded_full()
        .px(px(8.))
        .border_1()
        .border_color(theme::border_2(cx))
        .cursor_pointer()
        .text_size(px(11.))
        .text_color(theme::label_2(cx))
        .opacity(0.)
        .group_hover(grp, |st| st.opacity(1.))
        .child(fixed(LiumaIcon::Code, 12.).into_any_element())
        .child(t!("chat.inspect"))
        .on_click(move |_, _, cx| {
            let k = k.clone();
            s.update(cx, |st, cx| st.inspect_call(&k, cx));
        })
        .into_any_element()
}

/// 当前会话工作区根(折叠行路径相对化与卡横幅共用)
fn ws_root_of(st: &AppStore) -> Option<String> {
    let id = st.state.current_id.as_deref()?;
    let default = st.default_workspace();
    let ws = crate::shell::reducer::workspace_of(id, &default);
    st.sessions
        .ws_paths
        .get(ws)
        .map(|p| p.display().to_string())
}

/// bash 调用的终端卡素材:参数里的 command(后台启动/参数异常 →
/// None 走通用卡)
fn bash_command(arguments: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(arguments).ok()?;
    if v["run_in_background"].as_bool().unwrap_or(false) {
        return None;
    }
    v["command"].as_str().map(str::to_string)
}

/// IN/OUT 卡(代码块表面 + l1 描边,IN/OUT 两个
/// 段落,中缝 l2 发丝线;段落各自 150px 封顶内部滚;失败调用的 OUT
/// 段用错误色)
/// todo_write 展开卡:该次调用写入的整表任务列表(状态点 + 内容,
/// 与 todo_dock 行同构);空表显「(空)」,失败附错误首行。
/// 坏 JSON(流中截断/坏参数)回落 IN/OUT 通用卡。
fn todo_write_expanded(
    ix: usize,
    arguments: &str,
    output: Option<&str>,
    is_error: bool,
    cx: &App,
) -> AnyElement {
    let parsed: Option<Vec<super::projection::TodoItem>> =
        serde_json::from_str::<serde_json::Value>(arguments)
            .ok()
            .and_then(|v| {
                v["todos"].as_array().map(|list| {
                    list.iter()
                        .map(|t| super::projection::TodoItem {
                            content: t["content"].as_str().unwrap_or_default().to_string(),
                            status: t["status"].as_str().unwrap_or("pending").to_string(),
                        })
                        .collect()
                })
            });
    let Some(todos) = parsed else {
        return io_card(ix, arguments, output, is_error, cx);
    };
    let mut card = div()
        .id(("todo-write-card", ix))
        .debug_selector(|| "todo-write-card".to_string())
        .v_flex()
        .ml(px(4.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme::border(cx))
        .bg(theme::layer(cx))
        .overflow_hidden()
        .px(px(12.))
        .py(px(8.))
        .when(todos.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::caption(cx))
                    .child(t!("chat.empty_output")),
            )
        })
        .children(
            todos
                .iter()
                .map(|i| super::todo_dock::todo_row(i, cx))
                .collect::<Vec<_>>(),
        );
    if is_error {
        card = card.child(
            div()
                .text_size(px(12.))
                .text_color(theme::danger(cx))
                .child(
                    output
                        .and_then(|o| o.lines().find(|l| !l.trim().is_empty()))
                        .map(str::to_string)
                        .unwrap_or_else(|| t!("chat.unknown_error").into_owned()),
                ),
        );
    }
    card.into_any_element()
}

fn io_card(
    ix: usize,
    arguments: &str,
    output: Option<&str>,
    is_error: bool,
    cx: &App,
) -> AnyElement {
    let card_sel = format!("io-card-{ix}");
    let mut card = div()
        .id(("io-card", ix))
        .debug_selector(move || card_sel.clone())
        .v_flex()
        .ml(px(4.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme::border(cx))
        .bg(theme::code(cx))
        .overflow_hidden()
        .font_family("Menlo")
        .text_size(px(12.))
        .line_height(relative(1.5))
        .child(io_section(
            "io-in",
            ix,
            "IN",
            &pretty_json(arguments),
            false,
            cx,
        ));
    if let Some(o) = output {
        card = card
            .child(
                div()
                    .h(px(1.))
                    .w_full()
                    .flex_shrink_0()
                    .bg(theme::border_2(cx)),
            )
            .child(io_section("io-out", ix, "OUT", o, is_error, cx));
    }
    card.into_any_element()
}

/// 一个 IN/OUT 段落:[标签 | 文本] 两栏,pre-wrap 换行,完整展示。
/// 不做段内 max_h 内滚:list 行内嵌滚动容器的高度测量与绘制脱节
/// (行槽按未裁剪内容计、绘制按 max_h 裁,展开即叠绘错乱,真机
/// subagent 超长参数首触此坑);聊天列表本身即滚动容器,不嵌套。
fn io_section(
    id: &'static str,
    ix: usize,
    label: &str,
    body: &str,
    error: bool,
    cx: &App,
) -> impl IntoElement {
    let sel = format!("{id}-{ix}");
    div()
        .id((id, ix))
        .debug_selector(move || sel.clone())
        .flex()
        .items_baseline()
        .gap(px(14.))
        .px(px(16.))
        .py(px(12.))
        .child(
            div()
                .flex_shrink_0()
                .text_color(theme::caption(cx))
                .child(label.to_string()),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .text_color(if error {
                    theme::danger(cx)
                } else {
                    theme::label_2(cx)
                })
                .child(body.to_string()),
        )
}

/// 消息复制钮(文档流内常显,20px 命中区;点击写剪贴板,图标
/// Copy→Check——图标恒可见,hover
/// 只加底色。此前的浮层方案锚在内容列外,被滚动容器横向裁剪,
/// 生产不可见不可点。`sel_ns` = 调试选择器命名空间(消息行/轮尾行
/// 各自独立,防同 key 双钮撞 selector)
fn copy_button(
    store: &Entity<AppStore>,
    cx: &App,
    id: impl Into<gpui_kit::ElementId>,
    sel_ns: &str,
    key: &str,
    text: &str,
) -> impl IntoElement {
    let copied = store.read(cx).chat.copied_key.as_deref() == Some(key);
    let s = store.clone();
    let k = key.to_string();
    let t = text.to_string();
    let sel = format!("{sel_ns}-{key}");
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .size(px(20.))
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(theme::caption(cx))
        .hover(|st| st.bg(theme::layer(cx)).text_color(theme::label_2(cx)))
        .child(if copied {
            fixed(IconName::Check, 13.)
                .text_color(theme::brand(cx))
                .into_any_element()
        } else {
            fixed(IconName::Copy, 13.).into_any_element()
        })
        // 测试钩子:按消息 key 稳定检索(release 空操作)
        .debug_selector(move || sel.clone())
        .on_click(move |_, _, cx| {
            let (k, t) = (k.clone(), t.clone());
            s.update(cx, |st, cx| st.copy_message(&k, &t, cx));
        })
}

/// 复制钮(正文延迟取):调用方只给节点 key,点击时经 store 现取正文。
/// 回合收尾行用它替代 `copy_button`——后者要求把正文传进来,而渲染期
/// 克隆整段助手正文在大会话下是每帧每尾行一份
fn reply_copy_button(
    store: &Entity<AppStore>,
    cx: &App,
    id: impl Into<gpui_kit::ElementId>,
    sel_ns: &str,
    key: &str,
) -> impl IntoElement {
    let copied = store.read(cx).chat.copied_key.as_deref() == Some(key);
    let s = store.clone();
    let k = key.to_string();
    let sel = format!("{sel_ns}-{key}");
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .size(px(20.))
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(theme::caption(cx))
        .hover(|st| st.bg(theme::layer(cx)).text_color(theme::label_2(cx)))
        .child(if copied {
            fixed(IconName::Check, 13.)
                .text_color(theme::brand(cx))
                .into_any_element()
        } else {
            fixed(IconName::Copy, 13.).into_any_element()
        })
        // 测试钩子:按消息 key 稳定检索(release 空操作)
        .debug_selector(move || sel.clone())
        .on_click(move |_, _, cx| {
            let k = k.clone();
            s.update(cx, |st, cx| {
                let text = st.reply_text_of(&k);
                st.copy_message(&k, &text, cx);
            });
        })
}

/// 回合收尾行:复制/赞/踩/
/// 分支 + 用量 pill + 用时 pill + 时钟,同一行;中断轮保留警示标。
/// 详情卡根级渲染,点击坐标锚定)+ 产物行
#[allow(clippy::too_many_arguments)]
fn turn_tail(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    aborted: bool,
    turn: u64,
    ended_ms: i64,
    run_ms: i64,
    deliverables: &[Deliverable],
) -> impl IntoElement {
    let st = store.read(cx);
    let session = st.state.current_id.clone().unwrap_or_default();
    // 本轮最后一条真实 assistant 消息(动作行的作用对象,同源动作行语义)。
    // 只带 key / message_id / 有无正文——正文本身在点击时现取(渲染期克隆
    // 整段正文是大会话每帧的分配源)
    let last_reply = st.state.chats.get(&session).and_then(|c| {
        c.nodes[..ix.min(c.nodes.len())]
            .iter()
            .rev()
            .find_map(|n| match n {
                ChatNode::Assistant {
                    key,
                    text,
                    message_id,
                    ..
                } if !message_id.is_empty() => {
                    Some((key.clone(), message_id.clone(), !text.is_empty()))
                }
                _ => None,
            })
    });
    let bucket = st.chat.turn_usage.get(&(session.clone(), turn)).cloned();
    let total = bucket.as_ref().map(|b| {
        b["uncachedInputTokens"].as_u64().unwrap_or(0)
            + b["cacheReadTokens"].as_u64().unwrap_or(0)
            + b["cacheWriteTokens"].as_u64().unwrap_or(0)
            + b["outputTokens"].as_u64().unwrap_or(0)
    });
    let nodes = st.current_chat().map(|c| c.nodes.as_slice());
    // 中断徽标去重:段末正文已带「已停止」pill 时轮尾不再重复标
    let has_body_before = nodes
        .and_then(|ns| ix.checked_sub(1).and_then(|p| ns.get(p)))
        .is_some_and(|n| matches!(n, ChatNode::Assistant { text, .. } if !text.is_empty()));
    // 操作行显隐:最新轮与中断轮恒显,
    // 更早的轮 hover 才显现
    let is_last = nodes.is_some_and(|ns| ns.len() == ix + 1);
    let reveal_always = is_last || aborted;
    let row = div()
        .flex()
        .flex_shrink_0()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        // 复制(作用本轮最终答复)
        .when_some(
            last_reply
                .as_ref()
                .filter(|(_, _, has_text)| *has_text)
                .map(|(rkey, _, _)| rkey.clone()),
            |el, rkey| {
                el.child(reply_copy_button(
                    store,
                    cx,
                    SharedString::from(format!("tail-copy-{key}")),
                    "tail-copy",
                    &rkey,
                ))
            },
        )
        // 赞/踩(有评分后追加「补充说明」,与消息动作行同源)
        .when_some(
            last_reply
                .as_ref()
                .map(|(_, mid, _)| mid.clone())
                .filter(|m| !m.is_empty()),
            |el, message_id| {
                el.children(crate::features::feedback::actions(store, &message_id, cx))
            },
        )
        // 分支(整会话分叉并打开;收尾行处 ≈ 分叉至此)
        .when(!session.is_empty(), |el| {
            let fork_store = store.clone();
            let fork_session = session.clone();
            let fork_turn_key = key.to_string();
            let fork_sel = format!("turn-tail-{key}-fork");
            el.child(
                div()
                    .id(SharedString::from(format!("tail-fork-{key}")))
                    .debug_selector(move || fork_sel.clone())
                    .size(px(24.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(theme::caption(cx))
                    .hover(|s| s.bg(theme::dock(cx)))
                    .on_click(move |_, _, cx| {
                        fork_store.update(cx, |st, cx| {
                            st.fork_from_turn(&fork_session, &fork_turn_key, cx)
                        });
                    })
                    .child(fixed(LiumaIcon::GitBranch, 12.)),
            )
        })
        // 中断轮警示标(无正文轮的中断语义兜底;有正文时由正文尾
        // 「已停止」pill 承担,不双标)
        .when(aborted && !has_body_before, |el| {
            el.child(
                div()
                    .debug_selector(|| "tail-aborted".to_string())
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .text_color(theme::caption(cx))
                    .child(fixed(IconName::TriangleAlert, 12.))
                    .child(t!("chat.interrupted")),
            )
        })
        .when_some(total.filter(|t| *t > 0), |el, total| {
            el.child(tail_pill(
                store,
                format!("{key}-usage"),
                format!("turn-tail-{key}-usage"),
                fixed(LiumaIcon::Database, 12.).into_any_element(),
                t!(
                    "chat.usage_tok",
                    v = crate::kits::fmt::fmt_tokens_abbrev(total)
                )
                .into_owned(),
                super::store::TailCardKind::Usage,
                session.clone(),
                turn,
                cx,
            ))
        })
        .when(run_ms > 0, |el| {
            el.child(tail_pill(
                store,
                format!("{key}-time"),
                format!("turn-tail-{key}-time"),
                fixed(LiumaIcon::Clock, 12.).into_any_element(),
                t!(
                    "chat.time_run",
                    v = crate::kits::fmt::fmt_duration_run(run_ms)
                )
                .into_owned(),
                super::store::TailCardKind::Time,
                session.clone(),
                turn,
                cx,
            ))
        })
        .when(ended_ms > 0, |el| {
            el.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::caption(cx))
                    .child(crate::kits::fmt::fmt_clock_md(ended_ms)),
            )
        });
    // 早轮操作行默认隐没,hover 整行显现(最新轮/中断轮恒显)。
    // 交付卡片在统计行**上方**(同序:卡片网格 → 操作条)
    let cards = (!deliverables.is_empty()).then(|| deliverables_grid(store, key, deliverables, cx));
    if reveal_always {
        div()
            .v_flex()
            .flex_shrink_0()
            .gap(px(4.))
            .children(cards)
            .child(row)
    } else {
        let grp_act = format!("tail-act-{key}");
        div().v_flex().flex_shrink_0().gap(px(4.)).child(
            div()
                .group(grp_act.clone())
                .flex()
                .flex_col()
                .children(cards)
                .child(row.opacity(0.).group_hover(grp_act, |s| s.opacity(1.))),
        )
    }
}

/// 轮尾统计 pill(用量/用时;点击弹对应卡——组件库 Popover 托管开
/// 态/外点关闭/上开定位,内容闭包捕获本 pill 的会话与轮号,store 不
/// 再有开态旗标与点击坐标捕获)
#[allow(clippy::too_many_arguments)]
fn tail_pill(
    store: &Entity<AppStore>,
    id: String,
    sel: String,
    icon: AnyElement,
    label: String,
    kind: super::store::TailCardKind,
    session: String,
    turn: u64,
    cx: &App,
) -> AnyElement {
    let s_card = store.clone();
    Popover::new(SharedString::from(format!("tail-pop-{sel}")))
        .appearance(false)
        .anchor(Anchor::BottomLeft)
        .trigger(PopTrigger(
            div()
                .id(SharedString::from(id))
                .debug_selector(move || sel.clone())
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .h(px(24.))
                .rounded_full()
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(theme::label_2(cx))
                .hover(|s| s.bg(theme::dock(cx)))
                .child(icon)
                .child(label),
        ))
        // 卡面 chrome(原根级挂载包裹层同款:圆角/描边/亮盘白/阴影)
        .content(move |_, _, cx| {
            let card = match kind {
                super::store::TailCardKind::Usage => turn_usage_card(&s_card, cx, &session, turn),
                super::store::TailCardKind::Time => turn_time_card(&s_card, cx, &session, turn),
            };
            div()
                .id("turn-tail-card")
                .debug_selector(|| "turn-tail-card".to_string())
                .rounded(px(12.))
                .border_1()
                .border_color(theme::border(cx))
                .bg(if theme::is_dark(cx) {
                    theme::layer(cx)
                } else {
                    theme::card(cx)
                })
                .shadow_md()
                .child(card)
                .into_any_element()
        })
        .into_any_element()
}

/// 本轮用量卡(用量 pill 详情):头部总数 +
/// 提供方 / 模型 + 缓存命中 + 输入侧桶 + 输出(含推理后缀)
pub(crate) fn turn_usage_card(
    store: &Entity<AppStore>,
    cx: &App,
    session: &str,
    turn: u64,
) -> AnyElement {
    let bucket = turn_bucket(store, cx, session, turn);
    let mut card = detail_card_base();
    let (total, rows) = match bucket {
        Some(b) => {
            let uncached = b["uncachedInputTokens"].as_u64().unwrap_or(0);
            let read = b["cacheReadTokens"].as_u64().unwrap_or(0);
            let write = b["cacheWriteTokens"].as_u64().unwrap_or(0);
            let output = b["outputTokens"].as_u64().unwrap_or(0);
            let reasoning = b["reasoningTokens"].as_u64().unwrap_or(0);
            let total = uncached + read + write + output;
            let mut rows: Vec<(String, String)> = vec![(
                t!("chat.provider_model").to_string(),
                b["routes"]
                    .as_array()
                    .map(|r| {
                        r.iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default(),
            )];
            if let Some(hit) = crate::kits::fmt::fmt_cache_hit(read, uncached + read + write) {
                rows.push((t!("chat.stats_cache_hit").to_string(), format!("{hit}%")));
            }
            rows.push((t!("chat.stats_uncached").to_string(), tok_exact(uncached)));
            rows.push((t!("chat.stats_cache_read").to_string(), tok_exact(read)));
            if write != 0 {
                rows.push((t!("chat.stats_cache_write").to_string(), tok_exact(write)));
            }
            let mut output_text = tok_exact(output);
            if reasoning > 0 {
                output_text.push_str(&t!("chat.reasoning_suffix", v = tok_exact_raw(reasoning)));
            }
            rows.push((t!("chat.stats_output").to_string(), output_text));
            (Some(total), rows)
        }
        None => (None, vec![]),
    };
    card = card.child(card_head(
        fixed(LiumaIcon::Database, 14.).into_any_element(),
        t!("chat.turn_usage"),
        total.map(|t| format!("{} tok", crate::kits::fmt::fmt_exact_count(t))),
        cx,
    ));
    for (label, value) in rows {
        card = card.child(detail_row(&label, value, cx));
    }
    card.into_any_element()
}

/// 本轮用时和速度卡(用时 pill 详情):
/// 本轮总用时 / 输出速度（TPS）/ 首 token 用时（TTFT）
pub(crate) fn turn_time_card(
    store: &Entity<AppStore>,
    cx: &App,
    session: &str,
    turn: u64,
) -> AnyElement {
    let bucket = turn_bucket(store, cx, session, turn);
    let mut card = detail_card_base();
    card = card.child(card_head(
        fixed(LiumaIcon::Clock, 14.).into_any_element(),
        t!("chat.turn_time_speed"),
        None,
        cx,
    ));
    if let Some(b) = bucket {
        card = card
            .child(detail_row(
                t!("chat.turn_total_time"),
                crate::kits::fmt::fmt_duration_run(b["runMs"].as_i64().unwrap_or(0)),
                cx,
            ))
            .child(detail_row(
                t!("chat.turn_tps"),
                format!(
                    "{} tok/s",
                    crate::kits::fmt::fmt_tps(b["tokensPerSecond"].as_f64().unwrap_or(0.0))
                ),
                cx,
            ))
            .child(detail_row(
                t!("chat.turn_ttft"),
                crate::kits::fmt::fmt_duration_compact(b["ttftMs"].as_i64().unwrap_or(0)),
                cx,
            ));
    }
    card.into_any_element()
}

/// 指定轮的用量桶(无桶 → None)
fn turn_bucket(
    store: &Entity<AppStore>,
    cx: &App,
    session: &str,
    turn: u64,
) -> Option<serde_json::Value> {
    store
        .read(cx)
        .chat
        .turn_usage
        .get(&(session.to_string(), turn))
        .cloned()
}

/// 详情卡容器(与状态栏统计卡同形:p14/min_w260/行距 10)
fn detail_card_base() -> Div {
    div().v_flex().gap(px(10.)).p(px(14.)).min_w(px(260.))
}

/// 卡头部(图标+标题,可选右对齐总数)+ 发丝分隔线
fn card_head(
    icon: AnyElement,
    title: impl Into<SharedString>,
    total: Option<String>,
    cx: &App,
) -> AnyElement {
    let title = title.into();
    div()
        .v_flex()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon)
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::label(cx))
                        .child(title.to_string()),
                )
                .when_some(total, |el, t| {
                    el.child(div().flex_1()).child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme::label(cx))
                            .child(t),
                    )
                }),
        )
        .child(div().h(px(1.)).w_full().bg(theme::border(cx)))
        .into_any_element()
}

/// 详情卡行(label 左侧灰 / 值右对齐)
fn detail_row(label: impl Into<SharedString>, value: String, cx: &App) -> AnyElement {
    let label = label.into();
    div()
        .flex()
        .items_baseline()
        .justify_between()
        .gap(px(16.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::label_2(cx))
                .child(label.to_string()),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::label(cx))
                .child(value),
        )
        .into_any_element()
}

/// 「{千分位} tok」
fn tok_exact(v: u64) -> String {
    format!("{} tok", tok_exact_raw(v))
}

/// 千分位精确值
fn tok_exact_raw(v: u64) -> String {
    crate::kits::fmt::fmt_exact_count(v)
}

/// 产物行:basename chip + 完整路径 title,点击系统打开
/// 交付呈现(双组形态):present 宣告 = 60px 交付卡(交付层,
/// 带描述,>4 折叠);未宣告变更 = 单张聚合卡(变更层,>4 折叠)。
/// 两组折叠状态独立(键 = turn 尾 key 与 key+「-ann」)。
/// 整行/整卡点击 = 侧栏预览;分体钮交互全保留(hover 显现)
fn deliverables_grid(
    store: &Entity<AppStore>,
    tail_key: &str,
    deliverables: &[Deliverable],
    cx: &App,
) -> impl IntoElement {
    type Indexed<'a> = Vec<(usize, &'a Deliverable)>;
    let (announced, mut changes): (Indexed, Indexed) = deliverables
        .iter()
        .enumerate()
        .partition(|(_, d)| d.announced);
    // 变更组按文件名排序(git porcelain 输出序不定;宣告组保模型序)
    changes.sort_by(|a, b| a.1.path.cmp(&b.1.path));
    // 借用即取即放:展开态读完再进视图构建
    let (ann_expanded, ch_expanded) = {
        let st = store.read(cx);
        (
            st.chat.card_expanded.contains(&format!("{tail_key}-ann")),
            st.chat.card_expanded.contains(tail_key),
        )
    };
    const COLLAPSE: usize = 4;
    let ann_shown = if ann_expanded {
        announced.len()
    } else {
        announced.len().min(COLLAPSE)
    };
    let ann_collapsible = announced.len() > COLLAPSE;
    let ann_hidden = announced.len() - ann_shown;
    let ch_shown = if ch_expanded {
        changes.len()
    } else {
        changes.len().min(COLLAPSE)
    };
    let ch_collapsible = changes.len() > COLLAPSE;
    let ch_hidden = changes.len() - ch_shown;
    div()
        .v_flex()
        .mt(px(4.))
        .gap(px(8.))
        // 交付层:宣告卡(60px,带描述与分体钮)
        .children(
            announced[..ann_shown]
                .iter()
                .map(|(i, d)| deliverable_card(store, *i, d, cx)),
        )
        .when(ann_collapsible, |el| {
            el.child(deliverables_toggle(
                store,
                format!("{tail_key}-ann"),
                format!("deliv-ann-more-{tail_key}"),
                ann_expanded,
                ann_hidden,
                cx,
            ))
        })
        // 变更层:聚合卡
        .when(!changes.is_empty(), |el| {
            el.child(changes_card(
                store,
                tail_key,
                &changes,
                ch_shown,
                ch_hidden,
                ch_expanded,
                ch_collapsible,
                cx,
            ))
        })
}

/// 折叠开关(与卡语言搭配的浅底圆角条):「+N 个文件」⇄「收起」。
/// expand_key = 折叠状态的读写键,sel = 元素 id/selector(两者解耦)
fn deliverables_toggle(
    store: &Entity<AppStore>,
    expand_key: String,
    sel: String,
    expanded: bool,
    hidden: usize,
    cx: &App,
) -> impl IntoElement {
    let s = store.clone();
    let sel_dbg = sel.clone();
    div()
        .id(SharedString::from(sel))
        .debug_selector(move || sel_dbg.clone())
        .h(px(32.))
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(10.))
        .border_1()
        .border_color(theme::border(cx))
        .bg(theme::dock(cx))
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(theme::label_2(cx))
        .hover(|s| s.bg(theme::border(cx)))
        .on_click({
            let expand_key = expand_key.clone();
            move |_, _, cx| {
                let expand_key = expand_key.clone();
                s.update(cx, |st, cx| st.toggle_card_expanded(&expand_key, cx));
            }
        })
        .child(if expanded {
            t!("common.collapse").to_string()
        } else {
            t!("chat.more_files", n = hidden).to_string()
        })
}

/// 变更聚合卡:头 = 代码 tile + 「已编辑 N
/// 个文件」+ 合计统计(绿增红删);卡内文件行 = glyph + basename +
/// 红绿统计 + 行尾分体钮(hover 显现,直开/reveal 保留);行点击 =
/// 侧栏预览;卡内 >4 折叠
#[allow(clippy::too_many_arguments)]
fn changes_card(
    store: &Entity<AppStore>,
    tail_key: &str,
    changes: &[(usize, &Deliverable)],
    shown_n: usize,
    hidden: usize,
    expanded: bool,
    collapsible: bool,
    cx: &App,
) -> impl IntoElement {
    let (total_add, total_del) = changes
        .iter()
        .filter_map(|(_, d)| d.stat)
        .fold((0u64, 0u64), |(a, r), (add, del)| (a + add, r + del));
    let code = crate::kits::filetype::FileClass::Code;
    let code_tint = theme::deliverable_tile_tint(code);
    let s_toggle = store.clone();
    let k = tail_key.to_string();
    div()
        .debug_selector(move || format!("changes-card-{tail_key}"))
        .v_flex()
        .rounded(px(16.))
        .border_1()
        .border_color(theme::border(cx))
        .bg(theme::deliverable_surface(cx))
        .overflow_hidden()
        // 头:tile + 标题 + 合计统计
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(12.))
                .py(px(10.))
                .child(
                    div()
                        .size(px(36.))
                        .flex_shrink_0()
                        .rounded(px(10.))
                        .bg(Rgba {
                            a: 0.14,
                            ..code_tint
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(class_icon(code, 18.).text_color(code_tint)),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .text_color(theme::label(cx))
                                .child(t!("chat.changes_edited", n = changes.len()).to_string()),
                        )
                        .when(total_add > 0 || total_del > 0, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .text_size(px(10.))
                                    .font_family("Menlo")
                                    .when(total_add > 0, |el| {
                                        el.child(
                                            div()
                                                .text_color(theme::success(cx))
                                                .child(format!("+{total_add}")),
                                        )
                                    })
                                    .when(total_del > 0, |el| {
                                        el.child(
                                            div()
                                                .text_color(theme::danger(cx))
                                                .child(format!("-{total_del}")),
                                        )
                                    }),
                            )
                        }),
                ),
        )
        // 分隔线
        .child(div().h(px(1.)).bg(theme::border(cx)))
        // 文件行(>4 折叠)
        .child(
            div().v_flex().py(px(4.)).children(
                changes[..shown_n]
                    .iter()
                    .map(|(i, d)| changes_row(store, *i, d, cx)),
            ),
        )
        // 卡内折叠开关
        .when(collapsible, |el| {
            el.child(
                div()
                    .id(SharedString::from(format!("deliv-more-{tail_key}")))
                    .debug_selector({
                        let sel = format!("deliv-more-{tail_key}");
                        move || sel.clone()
                    })
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .px(px(12.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(theme::caption(cx))
                    .hover(|s| s.text_color(theme::label_2(cx)))
                    .on_click({
                        let k = k.clone();
                        move |_, _, cx| {
                            let k = k.clone();
                            s_toggle.update(cx, |st, cx| st.toggle_card_expanded(&k, cx));
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(if expanded {
                                t!("common.collapse").to_string()
                            } else {
                                t!("chat.changes_all", n = hidden).to_string()
                            })
                            .child(fixed(
                                if expanded {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                },
                                12.,
                            )),
                    ),
            )
        })
}

/// 变更卡内文件行(32px):glyph + basename + 红绿统计 + 行尾分体钮
/// (hover 显现,直开/reveal 保留)。点击 = 侧栏预览
fn changes_row(store: &Entity<AppStore>, ix: usize, d: &Deliverable, cx: &App) -> impl IntoElement {
    let name = d
        .path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&d.path)
        .to_string();
    let ext_label = {
        let label = liuma_attachment::file_extension_label(&name);
        if label.is_empty() {
            "FILE".to_string()
        } else {
            label
        }
    };
    let class = crate::kits::filetype::file_class(&name);
    let tint = theme::deliverable_tile_tint(class);
    let grp = format!("changes-row-{ix}-{}", d.path);
    let s = store.clone();
    let p = d.path.clone();
    let full_sel = d.path.clone();
    div()
        .id(("deliv-row", ix))
        .debug_selector(move || format!("deliv-row-{}", full_sel))
        .group(grp.clone())
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(28.))
        .px(px(12.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::dock(cx)))
        .on_click(move |_, _, cx| {
            let p = p.clone();
            s.update(cx, |st, cx| st.open_deliverable(&p, cx));
        })
        .child(class_icon(class, 14.).text_color(tint))
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .text_size(px(12.))
                .text_color(theme::label_2(cx))
                .truncate()
                .child(name),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(11.))
                .font_family("Menlo")
                .child(match d.stat {
                    Some((add, del)) => {
                        let mut row = div().flex().gap(px(5.));
                        if add > 0 {
                            row = row.child(
                                div()
                                    .text_color(theme::success(cx))
                                    .child(format!("+{add}")),
                            );
                        }
                        if del > 0 {
                            row = row.child(
                                div().text_color(theme::danger(cx)).child(format!("-{del}")),
                            );
                        }
                        row.into_any_element()
                    }
                    None => div()
                        .text_color(theme::caption(cx))
                        .child(ext_label)
                        .into_any_element(),
                }),
        )
        // 行尾分体钮(hover 显现;直开/reveal 交互保留)
        .child(
            div()
                .flex_shrink_0()
                .opacity(0.)
                .group_hover(grp, |s| s.opacity(1.))
                .children(crate::features::opener::deliverable_split_button(
                    store, &d.path, ix, cx,
                )),
        )
}

/// 单张交付卡(规格:60px / rounded 16 / hairline / 40px 类型
/// tile / 文件名 13px + 描述 10px 双行 / 右缘 opener 分体钮)。
/// 整卡点击 = 侧栏预览(open_deliverable,chip 语义继承);分体钮
/// 两半 mouse_down 断传播,点击不落入卡预览(D9 层叠)
fn deliverable_card(
    store: &Entity<AppStore>,
    ix: usize,
    d: &Deliverable,
    cx: &App,
) -> impl IntoElement {
    let (name, subtitle) =
        super::toolcard::deliverable_texts(&d.path, d.description.as_deref(), d.stat);
    let class = crate::kits::filetype::file_class(&name);
    let tint = theme::deliverable_tile_tint(class);
    let grp = format!("deliv-card-{ix}-{}", d.path);
    let hint = t!("chat.deliverable_preview_hint").to_string();
    let sub = subtitle.clone();
    let s = store.clone();
    let p = d.path.clone();
    let full_sel = d.path.clone();
    div()
        .id(("deliv", ix))
        .debug_selector(move || format!("deliv-{}", full_sel))
        .group(grp.clone())
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(60.))
        .px(px(10.))
        .rounded(px(16.))
        .border_1()
        .border_color(theme::border(cx))
        .bg(theme::deliverable_surface(cx))
        .cursor_pointer()
        .hover(|s| s.bg(theme::layer(cx)))
        .on_click(move |_, _, cx| {
            let p = p.clone();
            s.update(cx, |st, cx| st.open_deliverable(&p, cx));
        })
        // 类型 tile:40×40 / r10 / tint@0.14 底 + 20px 家族 glyph
        .child(
            div()
                .size(px(40.))
                .flex_shrink_0()
                .rounded(px(10.))
                .bg(Rgba { a: 0.14, ..tint })
                .flex()
                .items_center()
                .justify_center()
                .child(class_icon(class, 20.).text_color(tint)),
        )
        // 文本列:文件名 13px;副标题 10px ⇄ hover「在侧边栏预览」
        // (两层绝对叠置,group_hover 换 opacity;tail 操作行同款)
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme::label(cx))
                        .truncate()
                        .child(name),
                )
                .child(
                    div()
                        .relative()
                        .h(px(13.))
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .text_size(px(10.))
                                .text_color(theme::label_3(cx))
                                .truncate()
                                .child(sub)
                                // hover 时描述隐去(与提示层互换显示,
                                // 两层同显会文字重叠)
                                .opacity(1.)
                                .group_hover(grp.clone(), |s| s.opacity(0.)),
                        )
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .text_size(px(10.))
                                .text_color(theme::label_2(cx))
                                .truncate()
                                .child(hint)
                                .opacity(0.)
                                .group_hover(grp, |s| s.opacity(1.)),
                        ),
                ),
        )
        // 右缘:opener 文件变体分体钮(非 macOS/清单未就绪不渲染)
        .children(crate::features::opener::deliverable_split_button(
            store, &d.path, ix, cx,
        ))
}

/// 通告行(回合出错等;错误语义用 DANGER 红,非 WARN 黄)
/// LLM 请求重试行(llm/retry 折叠行):头行 = 图标 + 状态行
/// 「{label}（{retry}/{maximum}） · {seconds}s」(全角括号);
/// 展开 =「重试延迟：{delay}ms」「失败原因：{message}」。
/// 等待态直播中每秒倒计时(sync_retry_tick 触发重绘,渲染期推秒,
/// 下限 1);重放与已终态为静态排定值
#[allow(clippy::too_many_arguments)]
fn retry_row(
    store: &Entity<AppStore>,
    cx: &App,
    open_retries: &std::collections::HashSet<String>,
    ix: usize,
    key: &str,
    retry: u32,
    max_retries: u32,
    delay_ms: u64,
    message: &str,
    state: RetryState,
) -> impl IntoElement {
    let open = open_retries.contains(key);
    let now = std::time::Instant::now();
    let deadline = store
        .read(cx)
        .current_chat()
        .and_then(|c| c.retry_deadlines.get(key))
        .copied();
    let live = deadline.is_some_and(|d| d > now);
    // 秒数:等待态直播取剩余(下限 1);其余取排定值
    let seconds = match (state, deadline) {
        (RetryState::Waiting, Some(d)) if live => (d.duration_since(now).as_millis() as u64)
            .div_ceil(1000)
            .max(1),
        _ => delay_ms.div_ceil(1000).max(1),
    };
    let label = match state {
        RetryState::Waiting if live => t!("chat.retry_waiting_live"),
        RetryState::Waiting => t!("chat.retry_waiting"),
        RetryState::Started => t!("chat.retry_started"),
        RetryState::Cancelled => t!("chat.retry_cancelled"),
    };
    let status = t!(
        "chat.retry_status",
        label = label,
        attempt = retry,
        max = max_retries,
        seconds = seconds
    )
    .into_owned();
    let s = store.clone();
    let click_key = key.to_string();
    let detail_delay = t!("chat.retry_delay", ms = delay_ms);
    let detail_message = t!("chat.retry_reason", msg = message);
    let grp = format!("mr-retry-{ix}");
    let row_sel = format!("retry-row-{ix}");
    let row = member_row(
        store,
        fixed(LiumaIcon::RefreshCw, 14.).into_any_element(),
        grp,
        t!("chat.retry_title").to_string(),
        Some(MemberSummary::Text(status)),
        None,
        None,
        open,
        false,
        Some(row_sel),
        cx,
    )
    .id(("retry", ix))
    .on_click(move |_, _, cx| {
        let key = click_key.clone();
        s.update(cx, |st, cx| st.toggle_retry(&key, cx));
    });
    let mut col = div().v_flex().flex_shrink_0();
    col = col.child(row);
    if open {
        col = col.child(
            div()
                .mt(px(4.))
                .v_flex()
                .gap(px(2.))
                .text_size(px(12.))
                .text_color(theme::label_3(cx))
                .child(detail_delay)
                .child(detail_message),
        );
    }
    col
}

/// 通告行(压缩失败/本地通告):红状态点 + 错误色文本
fn notice(text: &str, cx: &App) -> impl IntoElement {
    div()
        .debug_selector(|| "turn-notice".to_string())
        .flex()
        .flex_shrink_0()
        .items_start()
        .gap(px(8.))
        // 状态点 10px vs 文字首行高:下移补差,中心与首行文字对齐
        .child(
            div()
                .flex_shrink_0()
                .mt(px(4.))
                .child(state_dot(theme::danger(cx))),
        )
        // 文本块 flex_1 + min_w(0):在定宽列内自动换行(长错误信息
        // 单行会溢出;点对齐首行)
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .text_size(px(13.))
                .text_color(theme::danger(cx))
                .line_height(relative(1.5))
                .child(text.to_string()),
        )
}

/// 回合错误通告:红状态点 +「本轮运行失败」
/// 标题(error 色)+ 宿主错误原文详情(次级色,自动换行)
fn notice_error(detail: &str, cx: &App) -> impl IntoElement {
    div()
        .debug_selector(|| "turn-notice".to_string())
        .flex()
        .flex_shrink_0()
        .items_start()
        .gap(px(8.))
        .child(
            div()
                .flex_shrink_0()
                .mt(px(4.))
                .child(state_dot(theme::danger(cx))),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .v_flex()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme::danger(cx))
                        .child(t!("chat.turn_failed")),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme::label_2(cx))
                        .line_height(relative(1.5))
                        .whitespace_normal()
                        .child(detail.to_string()),
                ),
        )
}

/// JSON 串美化(失败原样)
fn pretty_json(s: &str) -> String {
    serde_json::from_str::<serde_json::Value>(s)
        .and_then(|v| serde_json::to_string_pretty(&v))
        .unwrap_or_else(|_| s.to_string())
}

/// 流尾待定气泡(插队待投递 / 乐观用户):与用户气泡同款视觉(右对齐;
/// 无标注无透明度——待定语义由位置表达:气泡位于流尾、被持久
/// user/message 行原位接管,视觉无缝)。标注式 chrome(小标 + 降透明)
/// 曾使它成为唯一被装饰的用户样式气泡,破坏右对齐节奏,已移除。
/// 超长折叠与用户气泡同款(键 = 条目/消息 id)
fn pending_bubble(
    store: &Entity<AppStore>,
    cx: &App,
    key: &str,
    text: &str,
    prefix: &'static str,
    col_w: Pixels,
) -> impl IntoElement {
    let bw = crate::shell::metrics::bubble_w(col_w);
    let text_w = f32::from(bw) - 2. * 16.;
    let over = !text.is_empty() && estimate_user_lines(text, text_w) > USER_FOLD_LINES;
    let collapsed = over && !store.read(cx).chat.user_unfolded.contains(key);
    let toggle_store = store.clone();
    let toggle_id = key.to_string();
    // 各闭包独立持有的选择器串(move 闭包不可共享)
    let sel_row = format!("{prefix}-{key}");
    let sel_bubble = format!("{prefix}-bubble-{key}");
    let sel_fade = format!("{prefix}-fade-{key}");
    let sel_fold = format!("{prefix}-fold-{key}");
    let id_fold = sel_fold.clone();
    div()
        .debug_selector(move || sel_row)
        .w(col_w)
        .flex()
        .justify_end()
        .px(px(0.))
        .child(
            div()
                .debug_selector(move || sel_bubble)
                .max_w(bw)
                .rounded(px(22.))
                .bg(theme::bubble(cx))
                .px(px(16.))
                .py(px(10.))
                .text_size(px(13.6))
                .text_color(theme::label(cx))
                .line_height(relative(1.5))
                .v_flex()
                .items_end()
                .gap(px(8.))
                .child(
                    div()
                        .relative()
                        .when(collapsed, |el| {
                            el.max_h(px(USER_PREVIEW_LINES as f32 * USER_LINE_H))
                                .overflow_hidden()
                        })
                        .child(text.to_string())
                        .when(collapsed, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .bottom_0()
                                    .h(px(44.))
                                    .bg(gpui_kit::linear_gradient(
                                        180.,
                                        gpui_kit::linear_color_stop(
                                            gpui_kit::transparent_black(),
                                            0.,
                                        ),
                                        gpui_kit::linear_color_stop(theme::bubble(cx), 1.),
                                    ))
                                    .debug_selector(move || sel_fade.clone()),
                            )
                        }),
                )
                .when(over, |el| {
                    el.child(
                        div()
                            .id(SharedString::from(id_fold))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(theme::caption(cx))
                            .hover(|s| s.text_color(theme::label_2(cx)))
                            .debug_selector(move || sel_fold)
                            .child(if collapsed {
                                t!("common.expand").to_string()
                            } else {
                                t!("common.collapse").to_string()
                            })
                            .on_click(move |_, _, cx| {
                                toggle_store
                                    .update(cx, |st, cx| st.toggle_user_message(&toggle_id, cx));
                            }),
                    )
                }),
        )
}

/// 模型面工具名 → 展示名(未知工具返回 `None`,调用方回退「工具调用」+
/// 原名摘要前缀)。原属 `dict/chat.rs` 的手写映射,随该切片迁入文案系统。
fn tool_display_name(name: &str) -> Option<std::borrow::Cow<'static, str>> {
    Some(match name {
        "bash" | "shell" => t!("chat.tool_bash"),
        "file_read" | "read" => t!("chat.tool_read"),
        "write" => t!("chat.tool_write"),
        "file_edit" | "edit" => t!("chat.tool_edit"),
        "present" => t!("chat.tool_present"),
        "grep" => t!("chat.tool_grep"),
        "glob" => t!("chat.tool_glob"),
        "file_search" => t!("chat.tool_search"),
        "web_search" => t!("chat.tool_web_search"),
        "web_fetch" => t!("chat.tool_web_fetch"),
        "read_image" => t!("chat.tool_read_image"),
        "code" => t!("chat.tool_code"),
        "ask" | "ask_user_question" => t!("chat.tool_ask"),
        "jobs" => t!("chat.tool_jobs"),
        "goal" => t!("chat.tool_goal"),
        "workflow" => t!("chat.tool_workflow"),
        "subagent" => t!("chat.tool_subagent"),
        "subagent_list" => t!("chat.tool_subagent_list"),
        "exit_plan_mode" => t!("chat.tool_exit_plan"),
        "ralph" => t!("chat.tool_ralph"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{context_provenance, estimate_user_lines};
    use crate::features::chat::projection::{settled_think_summary, streaming_think_summary};
    use serde_json::json;

    /// 流式 Think 摘要 = 最后一个已完成段落的首行(段落收行才前进)
    #[test]
    fn think_summary_streaming_advances_per_paragraph() {
        assert_eq!(
            streaming_think_summary("开头静态内容\n中间\n正在思考的末尾"),
            "开头静态内容",
            "首行收行后即为当前摘要"
        );
        assert_eq!(
            streaming_think_summary("第一段\n\n第二段首行\n还没收行"),
            "第二段首行"
        );
        assert_eq!(streaming_think_summary("还没收行"), "");
        assert_eq!(streaming_think_summary(""), "");
    }

    /// 定稿 Think 摘要 = 首个非空行
    #[test]
    fn think_summary_settled_takes_first_content() {
        assert_eq!(
            settled_think_summary("正在思考的开头\n中间\n结尾预告"),
            "正在思考的开头"
        );
        assert_eq!(settled_think_summary("\n \n行二"), "行二");
        assert_eq!(settled_think_summary(""), "");
    }

    /// 4a:provenance 派生 — recall(session-reference)/ inject(其余)与 label。
    #[test]
    fn context_provenance_derives_role_and_label() {
        let src = json!({ "kind": "session-reference", "references": [
            { "sessionId": "s1", "label": "设计讨论" },
        ] });
        let (role, label) = context_provenance(&src);
        assert_eq!(role, "recall");
        assert_eq!(label, "设计讨论");

        let src = json!({ "kind": "agent-instructions", "path": "/w/AGENTS.md" });
        let (role, label) = context_provenance(&src);
        assert_eq!(role, "inject");
        assert_eq!(label, "/w/AGENTS.md");

        // agent-instructions:changes[].path 去重连接优先(多层发现语义)
        let src = json!({ "kind": "agent-instructions", "path": "/w/AGENTS.md", "changes": [
            { "action": "set", "scope": ".\u{0}AGENTS.md", "path": "AGENTS.md", "digest": "a" },
            { "action": "set", "scope": "sub\u{0}AGENTS.md", "path": "sub/AGENTS.md", "digest": "b" },
            { "action": "set", "scope": ".\u{0}AGENTS.md", "path": "AGENTS.md", "digest": "c" }
        ] });
        let (_, label) = context_provenance(&src);
        assert_eq!(label, "AGENTS.md, sub/AGENTS.md");

        // paths 数组次之
        let src = json!({ "kind": "agent-instructions", "paths": ["AGENTS.md"] });
        let (_, label) = context_provenance(&src);
        assert_eq!(label, "AGENTS.md");

        // plugin 来源 → label 读 source.plugin
        let src = json!({ "kind": "plugin", "plugin": "liuma/system-prompt" });
        let (role, label) = context_provenance(&src);
        assert_eq!(role, "inject");
        assert_eq!(label, "liuma/system-prompt");

        // 无扩展字段 → kind 兜底
        let src = json!({ "kind": "plugin" });
        let (role, label) = context_provenance(&src);
        assert_eq!(role, "inject");
        assert_eq!(label, "plugin");
    }

    /// 估行:显式 \n 逐段 + 按文本宽折行(ascii 0.55 / 全角 1.0 × 14px)
    #[test]
    fn estimate_user_lines_counts_explicit_and_wrapped() {
        // 纯显式换行:3 段各 1 行
        assert_eq!(estimate_user_lines("甲\n乙\n丙", 400.), 3);
        // 全角按宽折行:12 汉字 × 14px = 168px,容宽 100 → 2 行
        assert_eq!(estimate_user_lines("一二三四五六七八九十一二三", 100.), 2);
        // ascii 0.55 折算:100 × 0.55 × 14 = 770px,容宽 200 → 4 行
        assert_eq!(estimate_user_lines(&"a".repeat(100), 200.), 4);
        // 空串 = 0 行(lines() 空迭代;气泡文本 child 本就仅非空渲染)
        assert_eq!(estimate_user_lines("", 200.), 0);
    }
}

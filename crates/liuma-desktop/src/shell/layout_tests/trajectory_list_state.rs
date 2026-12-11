//! 轨迹台账的列表状态:重绘期 / 滚轮回读 / 翻页自触发 / 行虚拟化

use super::support::*;
use super::*;

/// 回归锁:轨迹拖拽/拖宽态曾在 render(Prepaint 相位)直接注册窗口级
/// on_mouse_event,debug 断言炸「this method can only be called during
/// paint」(点时间线即崩);现经 canvas.paint(Paint 相位)注册——
/// 拖拽/拖宽双态在场时渲染必须存活,清空后同样正常
#[gpui_kit::test]
fn trajectory_drag_state_renders_in_paint_phase(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, "traj-drag");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let rec = |index: u64| TrajectoryRecord {
        index,
        seq: index,
        kind: "message".into(),
        turn: Some(1),
        group: "Step 1".into(),
        turn_start: index == 1,
        text: format!("记录 {index}"),
        result: None,
        is_error: false,
        time_seconds: Some(1.2),
        started_at: Some(1000 + index as i64 * 100),
        request_number: None,
        input: None,
        output: None,
        think: None,
        ttft_ms: None,
        payload: None,
        output_detail: None,
        thinking_detail: None,
        system_prompt: None,
        tools_catalog: None,
        schema_detail: None,
        source: None,
        decision: None,
        fold: None,
    };

    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: vec![rec(1), rec(2), rec(3)],
                requests: vec![],
                has_older: false,
                total: 3,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
            // 拖拽 + 拖宽双态在场:旧实现于 render(Prepaint)直接注册
            // 窗口级 on_mouse_event → debug 断言炸
            st.trajectory.timeline_drag = Some(0.5);
            st.trajectory.inspector_resize_anchor = Some((100., st.trajectory.inspector_width));
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("timeline-track").is_some(),
        "拖拽态应正常渲染时间线"
    );

    // 拖拽态清空后一帧:监听自然消失,渲染仍正常
    cx.update(|app| {
        store.update(app, |st, _| st.trajectory.timeline_drag = None);
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("timeline-track").is_some(),
        "拖拽态清空后仍应正常渲染"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 轨迹台账滚轮回归锁:**回调内不得回读 ListState**。
///
/// gpui 在 `StateInner::scroll` 里持 `borrow_mut` 调用 scroll_handler,故
/// handler 内任何 `logical_scroll_top()` / `max_offset_for_scrollbar()` 回读
/// 都会 `already mutably borrowed` panic——真机表现为「打开轨迹面板一滚就
/// 崩」。本锁派发真实滚轮事件走通该路径(崩了即失败),并覆盖跟随态与
/// 近顶翻页两条派生路径
#[gpui_kit::test]
fn trajectory_wheel_scroll_does_not_reenter_list_state(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use gpui_kit::{ScrollDelta, ScrollEvent};
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, "traj-wheel");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };

    const N: u64 = 200;
    let rec = |index: u64| TrajectoryRecord {
        index,
        seq: index,
        kind: "message".into(),
        turn: Some(1),
        group: "Message".into(),
        turn_start: index == 1,
        text: format!("记录 {index}"),
        result: None,
        is_error: false,
        time_seconds: Some(0.01),
        started_at: Some(1000 + index as i64),
        request_number: None,
        input: None,
        output: Some(1),
        think: None,
        ttft_ms: None,
        payload: None,
        output_detail: None,
        thinking_detail: None,
        system_prompt: None,
        tools_catalog: None,
        schema_detail: None,
        source: None,
        decision: None,
        fold: None,
    };
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: (1..=N).map(rec).collect(),
                requests: vec![],
                // 有更早记录:near-top 触发翻页这条路径也要走通
                has_older: true,
                total: N,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.trajectory.trajectory_version += 1;
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    redraw(cx, &mut wcx);
    redraw(cx, &mut wcx);

    let bounds = wcx
        .debug_bounds("trajectory-scroll")
        .expect("台账滚动区缺失");
    let center = gpui_kit::point(
        bounds.origin.x + bounds.size.width / 2.,
        bounds.origin.y + bounds.size.height / 2.,
    );
    let wheel = |wcx: &mut gpui_kit::VisualTestContext, dy: f32| {
        // 崩溃点:handler 里回读 ListState 时此调用直接 panic
        wcx.simulate_event(ScrollEvent {
            position: center,
            delta: ScrollDelta::Pixels(gpui_kit::point(px(0.), px(dy))),
            ..Default::default()
        });
        wcx.run_until_parked();
    };

    // ① 上滚即时停跟(库内 follow_state 由滚动事件更新)
    wheel(&mut wcx, 600.);
    assert!(
        !cx.update(|app| store
            .read(app)
            .trajectory
            .trajectory_list
            .is_following_tail()),
        "上滚后 list 应停跟"
    );

    // ② 连续上滚到首行(虚拟列表按需测高,单次大幅滚动到不了顶——与真实
    //    用户一致地逐段滚)→ 渲染期 flush 触发「加载更早」,该路径亦须无 panic
    let mut reached_top = false;
    for _ in 0..200 {
        wheel(&mut wcx, 400.);
        if cx.update(|app| {
            store
                .read(app)
                .trajectory
                .trajectory_list
                .logical_scroll_top()
                .item_ix
        }) == 0
        {
            reached_top = true;
            break;
        }
    }
    assert!(reached_top, "连续上滚应能到达首行");
    // 翻页已发出并落地:假宿主对无日志会话返回空页(total 归零)→ 应用后
    // 窗内的 total 不再是注入的 N
    assert_ne!(
        cx.update(|app| store.read(app).trajectory.trajectory.total),
        N,
        "到达首行应触发「加载更早」并应用回包"
    );

    // ③ 滚回底部:库在布局期自动重挂跟随
    for _ in 0..200 {
        wheel(&mut wcx, -400.);
        if cx.update(|app| {
            store
                .read(app)
                .trajectory
                .trajectory_list
                .is_following_tail()
        }) {
            break;
        }
    }
    assert!(
        cx.update(|app| store
            .read(app)
            .trajectory
            .trajectory_list
            .is_following_tail()),
        "滚回底部应自动恢复跟随"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 轨迹翻页**不得自触发**回归锁。
///
/// `ListAlignment::Top` 下 `logical_scroll_top()` 在「未滚动 / 被 reset」时
/// 返回 `item_ix: 0`,与「真的在顶部」不可区分。而台账行槽形状变化必调
/// `reset` —— 于是每次 reset 都被误判成「在顶部」→ 触发「加载更早」→ 又
/// 要 reset → 翻页级联(实测记录数 200→700→…→2000,期间翻页行 Spinner
/// 常转 = 整窗 60fps 十余秒)。本锁:有更早记录但不滚动,不得触发翻页
#[gpui_kit::test]
fn trajectory_paging_is_not_self_triggered(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, "traj-page");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let rec = |index: u64| TrajectoryRecord {
        index,
        seq: index,
        kind: "message".into(),
        turn: Some(1),
        group: "Message".into(),
        turn_start: index == 1,
        text: format!("记录 {index}"),
        result: None,
        is_error: false,
        time_seconds: Some(0.01),
        started_at: Some(1000 + index as i64),
        request_number: None,
        input: None,
        output: Some(1),
        think: None,
        ttft_ms: None,
        payload: None,
        output_detail: None,
        thinking_detail: None,
        system_prompt: None,
        tools_catalog: None,
        schema_detail: None,
        source: None,
        decision: None,
        fold: None,
    };
    const WINDOW: u64 = 200;
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: (1..=WINDOW).map(rec).collect(),
                requests: vec![],
                has_older: true,
                total: 5000,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.trajectory.trajectory_version += 1;
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    redraw(cx, &mut wcx);
    redraw(cx, &mut wcx);
    // 多帧静置:位置被 reset 清掉后不得被读成「在顶部」
    for _ in 0..3 {
        redraw(cx, &mut wcx);
    }
    cx.update(|app| {
        let st = store.read(app);
        assert_eq!(
            st.trajectory.trajectory.records.len(),
            WINDOW as usize,
            "未滚动不得触发翻页"
        );
        assert!(!st.trajectory.scroll_pos_known, "未滚动时位置不可信");
    });

    // 关键:reset 清掉位置后,**小幅下滚**不得被误判成「在顶部」
    // (Top 对齐把 None 读成 item_ix 0;下滚 ≤48px 时 offset 也很小 → 误触发)
    let bounds = wcx
        .debug_bounds("trajectory-scroll")
        .expect("台账滚动区缺失");
    let center = gpui_kit::point(
        bounds.origin.x + bounds.size.width / 2.,
        bounds.origin.y + bounds.size.height / 2.,
    );
    wcx.simulate_event(gpui_kit::ScrollEvent {
        position: center,
        // 负 delta = 向下滚(离开顶部)
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-20.))),
        ..Default::default()
    });
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    cx.update(|app| {
        let st = store.read(app);
        assert!(
            !st.trajectory.trajectory.loading_older,
            "向下滚不得触发「加载更早」(位置被清后误判在顶部)"
        );
        assert_eq!(
            st.trajectory.trajectory.records.len(),
            WINDOW as usize,
            "向下滚不得让记录数增长(翻页级联)"
        );
    });
    let _ = std::fs::remove_dir_all(root);
}

/// 轨迹台账**虚拟化**回归锁:长台账只构建可视(+overdraw)行。
///
/// 此前台账是自绘滚动区 + `.children(全部行)`,且每帧 `snap()` 深拷贝整份
/// 台账——千行会话滚动是 MB 级分配 + O(n²) 逐行全表扫。本锁钉两件事:
/// ① 远端行**无** bounds(证明未构建)、近端行有 bounds;
/// ② 行槽对齐 ListState 的条数 == 行槽数(虚拟列表长度不失配)。
/// 夹具 7–9 行的既有用例全在可视区,不受虚拟化影响(见上一条用例)
#[gpui_kit::test]
fn trajectory_ledger_virtualizes_rows(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, "traj-virt");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };

    // 300 行(远超可视窗):全部 message 行,无折叠
    const N: u64 = 300;
    let rec = |index: u64| TrajectoryRecord {
        index,
        seq: index,
        kind: "message".into(),
        turn: Some(1),
        group: "Message".into(),
        turn_start: index == 1,
        text: format!("记录 {index}"),
        result: None,
        is_error: false,
        time_seconds: Some(0.01),
        started_at: Some(1000 + index as i64),
        request_number: None,
        input: None,
        output: Some(1),
        think: None,
        ttft_ms: None,
        payload: None,
        output_detail: None,
        thinking_detail: None,
        system_prompt: None,
        tools_catalog: None,
        schema_detail: None,
        source: None,
        decision: None,
        fold: None,
    };
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: (1..=N).map(rec).collect(),
                requests: vec![],
                has_older: false,
                total: N,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.trajectory.trajectory_version += 1;
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    // 两遍:list 首帧建立视口(测高),第二帧才铺开可视行
    redraw(cx, &mut wcx);
    redraw(cx, &mut wcx);

    // ① 台账默认跟尾(新记录在下):可视窗在尾部 → 尾部行构建、头部行不构建
    assert!(
        wcx.debug_bounds("trajectory-row-300").is_some(),
        "尾部可视行应构建"
    );
    assert!(
        wcx.debug_bounds("trajectory-row-1").is_none(),
        "远端头部行不应构建(虚拟化失效:整表 {N} 行全建)"
    );

    // ② 滚到顶:可视窗随之切换(说明构建范围跟视口走,而非定窗)
    cx.update(|app| {
        store.update(app, |st, _| {
            // 停跟(库内 follow_state):否则下一帧布局会把视口拉回尾部
            st.trajectory.trajectory_list.pause_following_tail();
            st.trajectory
                .trajectory_list
                .scroll_to(gpui_kit::ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.),
                });
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("trajectory-row-1").is_some(),
        "滚到顶后头部行应构建"
    );

    // ③ 行槽与 ListState 条数一致(对齐失效会出现行缺失/错位)
    cx.update(|app| {
        let st = store.read(app);
        let rows = st
            .trajectory
            .view_cache
            .as_ref()
            .map(|c| c.rows.len())
            .unwrap_or(0);
        assert_eq!(rows as u64, N, "行槽数应等于记录数");
        assert_eq!(
            st.trajectory.trajectory_list.item_count(),
            rows,
            "ListState 条数应与行槽对齐"
        );
    });
    let _ = std::fs::remove_dir_all(root);
}

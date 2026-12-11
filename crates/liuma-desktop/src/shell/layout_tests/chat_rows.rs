//! 消息列的行:气泡 / 工具卡 / diff 卡、助手正文可见性、流式、对齐与滚动

use super::support::*;
use super::*;

#[gpui_kit::test]
fn workspace_chat_nodes_do_not_overlap(cx: &mut TestAppContext) {
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-test-{}", std::process::id()));
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");

    let assistant_shared = std::rc::Rc::new(std::cell::RefCell::new(Vec::<(usize, String)>::new()));
    let assistant_capture = assistant_shared.clone();
    let node_count = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let node_count_capture = node_count.clone();
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        let id = store
            .read(cx)
            .state
            .current_id
            .clone()
            .expect("启动后有当前会话");
        let mut chat = ChatState::default();
        for i in 0..12usize {
            if i % 3 == 0 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{i}"),
                    text: long_para(i),
                    images: Vec::new(),
                    files: Vec::new(),
                    time: 0,
                });
            } else {
                chat.nodes.push(ChatNode::Assistant {
                    key: format!("a:1:{i}"),
                    text: big_md(&format!("消息{}", i)),
                    text_ver: 1,
                    reasoning: long_para(i + 1),
                    streaming: false,
                    usage: None,
                    message_id: format!("mid-{i}"),
                });
            }
            if i % 5 == 0 {
                chat.nodes.push(ChatNode::Tool {
                    key: format!("call:{i}"),
                    name: "bash".into(),
                    summary: "ls -la".into(),
                    state: ToolState::Done,
                    arguments: "{\"command\":\"ls -la\"}".into(),
                    output: Some("file-a\nfile-b".into()),
                    view: Some(serde_json::json!({
                        "card": "terminal", "exitCode": 0, "signal": null,
                        "cwd": "/tmp/ws",
                    })),
                    images: Vec::new(),
                });
            }
        }
        chat.nodes.push(ChatNode::TurnTail {
            key: "turn-end:99".into(),
            aborted: false,
            turn: 1,
            ended_ms: 0,
            run_ms: 1_200,
            deliverables: vec![],
        });
        for (n, node) in chat.nodes.iter().enumerate() {
            if let ChatNode::Assistant { text, .. } = node {
                assistant_capture.borrow_mut().push((n, text.clone()));
            }
        }
        node_count_capture.set(chat.nodes.len());
        store.update(cx, |s, _| {
            s.state.chats.insert(id, chat);
        });
        WorkspaceView::new(store, cx)
    });

    // 走窗口自然渲染(refresh):裸 draw 的 request_layout 期无
    // view 上下文,TextView::markdown 的 use_keyed_state 会 panic
    cx.refresh().expect("窗口刷新失败");
    cx.run_until_parked();
    let _ = view;

    // 双胶囊卡分离(主行 padding/gap 回归锚):侧栏卡右缘不得
    // 越过内容卡左缘
    let sb = cx
        .debug_bounds("sidebar-card")
        .expect("sidebar-card bounds 缺失");
    let cc = cx
        .debug_bounds("content-card")
        .expect("content-card bounds 缺失");
    assert!(
        sb.right() <= cc.left() + px(0.5),
        "双卡重叠:sidebar right {:?} > content left {:?}",
        sb.right(),
        cc.left()
    );

    // 虚拟化(gpui list)后仅可视(+overdraw)节点有 bounds:
    // 在场节点依序不重叠;缺席节点跳过(Bottom 对齐下首屏只有
    // 尾部节点在视口,头部节点被虚拟化裁剪是正确行为)。全节点
    // 扫描(种子 16 节点),断言在场 ≥3 且顺序单调
    let total_nodes = node_count.get();
    let mut prev: Option<Bounds<Pixels>> = None;
    let mut present = 0usize;
    for n in 0..=total_nodes {
        let name = format!("node-{n}").leak() as &'static str;
        let Some(b) = cx.debug_bounds(name) else {
            continue;
        };
        present += 1;
        if let Some(p) = prev {
            assert!(
                b.top() >= p.bottom() - px(0.5),
                "{name} 与上一节点重叠:top {:?} < prev.bottom {:?}",
                b.top(),
                p.bottom()
            );
        }
        prev = Some(b);
    }
    assert!(present >= 3, "虚拟化后应至少有数个节点在场,得到 {present}");
    // 绘制溢出探测:在场 assistant 节点盒高不得低于估算行数所需高度
    // (wrap 测量偏矮时内容将溢出盒子与相邻消息重叠)。
    let col_width: f32 = metrics::chat_col_w(cc.size.width).into();
    let assistant_at = assistant_shared.borrow().clone();
    for (n, text) in assistant_at {
        let Some(b) = cx.debug_bounds(format!("node-{n}").leak()) else {
            continue; // 虚拟化缺席:不在场不探测
        };
        let est_lines: f32 = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let units: f32 = l
                    .chars()
                    .map(|c| if c.is_ascii() { 0.55 } else { 1.0 })
                    .sum();
                (units * 14. / col_width).ceil().max(1.)
            })
            .sum();
        let est_height = est_lines * 22.4 * 0.8; // 留 20% 余量
        assert!(
            b.size.height >= px(est_height),
            "node-{n} 盒高 {:?} 低于估算 {:.0}px(行数 {:.0})——测量偏矮,内容将溢出盒子",
            b.size.height,
            est_height,
            est_lines
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

/// 用户气泡内容自适应:短消息气泡宽度贴合内容(远小于 70% 列宽封顶),
/// 长消息在封顶内 wrap 且盒高足够(不溢出)。回归源截图「📄 justfile」
/// 气泡紧贴内容、非整列拉伸。
#[gpui_kit::test]
fn user_bubble_width_adapts_to_content(cx: &mut TestAppContext) {
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-bubble-{}", std::process::id()));
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");

    let (view, cx) = cx.add_window_view(|_window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        let id = store
            .read(cx)
            .state
            .current_id
            .clone()
            .expect("启动后有当前会话");
        let mut chat = ChatState::default();
        // 短消息:单 @ 引用胶囊 → 应贴合内容
        chat.nodes.push(ChatNode::User {
            key: "user:short".into(),
            text: "@file:justfile".into(),
            images: Vec::new(),
            files: Vec::new(),
            time: 0,
        });
        chat.nodes.push(ChatNode::User {
            key: "user:long".into(),
            text: long_para(4),
            images: Vec::new(),
            files: Vec::new(),
            time: 0,
        });
        store.update(cx, |s, _| {
            s.state.chats.insert(id, chat);
        });
        WorkspaceView::new(store, cx)
    });

    cx.refresh().expect("窗口刷新失败");
    cx.run_until_parked();
    let _ = view;

    // 列宽从内容卡 bounds 推导(与主布局测试同源),封顶气泡宽随列等比
    let cc = cx
        .debug_bounds("content-card")
        .expect("content-card bounds 缺失");
    let col_w: f32 = metrics::chat_col_w(cc.size.width).into();
    let bw = metrics::bubble_w(metrics::chat_col_w(cc.size.width));

    let short = cx.debug_bounds("user-bubble-0").expect("短用户气泡缺失");
    let long = cx.debug_bounds("user-bubble-1").expect("长用户气泡缺失");
    // 短气泡内容垂直居中:唯一内容 = @file 胶囊,其中心应与气泡
    // (含 py10 padding)的内容盒中心对齐——回归「空图块 div + gap(8)
    // 把内容挤出气泡垂直中心」错位。
    let chip = cx
        .debug_bounds("ref-chip-file:justfile")
        .expect("短气泡应含 ref 胶囊");
    let short_center = short.origin.y + short.size.height / 2.;
    let chip_center = chip.origin.y + chip.size.height / 2.;
    assert!(
        (short_center - chip_center).abs() < px(1.),
        "短气泡内容未垂直居中:气泡中心 {:.1} vs 胶囊中心 {:.1}",
        short_center,
        chip_center
    );
    // 短气泡宽应显著小于封顶(贴合内容,不整列拉伸)
    assert!(
        short.size.width < bw * 0.6,
        "短气泡应贴合内容(< 封顶 60%),实际宽 {:?},封顶 {:?}",
        short.size.width,
        bw
    );
    // 长气泡宽应在封顶附近(被 max_w 截断),允许留 padding 余量
    assert!(
        long.size.width <= bw + px(0.5),
        "长气泡不得超封顶 {:?},实际 {:?}",
        bw,
        long.size.width
    );
    // 长气泡盒高足够:多行 wrap 不应溢出盒(测量偏矮会与邻消息重叠)
    let est_lines = long_para(4)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let units: f32 = l
                .chars()
                .map(|c| if c.is_ascii() { 0.55 } else { 1.0 })
                .sum();
            (units * 14. / col_w).ceil().max(1.)
        })
        .sum::<f32>();
    let est_height = est_lines * 22.4 * 0.8;
    assert!(
        long.size.height >= px(est_height),
        "长气泡盒高 {:?} 低于估算 {:.0}px(行数 {:.0})——文本将溢出",
        long.size.height,
        est_height,
        est_lines
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 超长用户消息折叠:估行超阈值(15)默认折叠——露前 6 行 + 底部渐隐
/// + 展开钮;短消息零侵入(无钮无渐隐)。点击展开 → 全文 + 收起钮 +
/// 高度显著增长 + 行槽重测收窄到该行;再点收起对称回落。
#[gpui_kit::test]
fn long_user_message_folds_with_fade_and_expand(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState};
    let (store, mut wcx, root) = menu_harness(cx, "user-fold");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };

    // 超长消息:40 段显式行(每段都长于一行)≫ 15 行阈值
    let long_text = (0..40)
        .map(|i| format!("{i} {}", long_para(0)))
        .collect::<Vec<_>>()
        .join("\n");
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:0".into(),
                text: long_text,
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "短消息".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            st.state.chats.insert(id, chat);
            cx.notify();
        })
    });
    redraw(cx, &mut wcx);

    // 折叠态:渐隐 + 展开钮在场;短消息无钮无渐隐
    assert!(
        wcx.debug_bounds("user-fade-0").is_some(),
        "超长消息折叠态应有渐隐"
    );
    assert!(
        wcx.debug_bounds("user-fold-0").is_some(),
        "超长消息应有展开钮"
    );
    assert!(
        wcx.debug_bounds("user-fold-1").is_none(),
        "短消息不应有展开钮"
    );
    let folded = wcx.debug_bounds("user-bubble-0").expect("长消息气泡缺失");
    // 预览 6 行 × 21 + 上下内衬 20 + 展开钮一行 + 余量
    assert!(
        folded.size.height < px(6. * 21. + 20. + 30. + 30.),
        "折叠态气泡应封顶预览高度,实为 {:?}",
        folded.size.height
    );

    // 展开:高度显著增长 + 重测收窄到该行(0 号槽)
    click_sel(&mut wcx, "user-fold-0");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("user-fade-0").is_none(),
        "展开态不应有渐隐"
    );
    let unfolded = wcx
        .debug_bounds("user-bubble-0")
        .expect("展开态长消息气泡缺失");
    assert!(
        unfolded.size.height > folded.size.height + px(20. * 21. * 0.8),
        "展开态应显著高于折叠态:展开 {:?} vs 折叠 {:?}",
        unfolded.size.height,
        folded.size.height
    );
    let ranges = cx.update(|app| store.read(app).chat.last_remeasure_ranges.clone());
    assert!(
        ranges.iter().any(|r| r.contains(&0)),
        "折叠切换应重测该行槽,实为 {ranges:?}"
    );

    // 收起:对称回落
    click_sel(&mut wcx, "user-fold-0");
    redraw(cx, &mut wcx);
    let refolded = wcx
        .debug_bounds("user-bubble-0")
        .expect("再折叠后长消息气泡缺失");
    assert!(
        (refolded.size.height - folded.size.height).abs() < px(2.),
        "再折叠应回到折叠高度:再折 {:?} vs 首折 {:?}",
        refolded.size.height,
        folded.size.height
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 回归锁(乐观显示渲染面):pending_user 在场 → 流尾渲染乐观气泡;
/// 同 id 的 user/message 帧到达后伪行消失、真实用户行入列(原位交接,
/// 不双影)
#[gpui_kit::test]
fn optimistic_user_bubble_renders_and_hands_off(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState, PendingUser};
    let (store, mut wcx, root) = menu_harness(cx, "opt-bubble");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
    let sid = cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "先前的消息".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.pending_user.push(PendingUser {
                id: "m-9".into(),
                text: "乐观消息".into(),
            });
            st.state.chats.insert(id.clone(), chat);
            cx.notify();
            id
        })
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("pending-user-m-9").is_some(),
        "乐观气泡应渲染在流尾"
    );

    // 交接:同 id 的 user/message 事件帧 → 伪行消失、真实行入列
    let event_frame = liuma_core::proto::ServerRequest {
        r#type: "server-request".into(),
        rpc_id: "t".into(),
        method: "session/event".into(),
        payload: serde_json::json!({
            "sessionId": sid,
            "event": { "type": "user/message", "seq": 9, "time": 0,
                "data": { "id": "m-9",
                          "content": [ { "type": "text", "text": "乐观消息" } ],
                          "source": { "kind": "user" } },
                "surfaceOp": "append" },
        }),
    };
    cx.update(|app| {
        store.update(app, |st, cx| {
            let _ = reducer::apply_frame(&mut st.state, event_frame);
            cx.notify();
        })
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("pending-user-m-9").is_none(),
        "user/message 到达后乐观伪行应消失(不双影)"
    );
    assert!(
        wcx.debug_bounds("user-bubble-1").is_some(),
        "真实用户行应入列(第二条用户消息)"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 工具卡(Read)展开后:收起按钮**恒显示**(hidden>0 无条件
/// 渲染,不随展开消失)+ 展开体底部有 Inspect 药丸;点 Inspect 开右栏
/// 轨迹面板标签并打开该 tool 调用的记录检查器。
#[gpui_kit::test]
fn tool_read_expanded_keeps_collapse_and_inspect_jumps(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ToolState};
    use crate::features::trajectory::{InspectTarget, TrajectoryView};
    use crate::shell::panel::PanelTab;
    use liuma_core::trajectory::TrajectoryRecord;
    let (store, mut wcx, root) = menu_harness(cx, "read-inspect");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };

    // 10 行 read 卡(key=call:55;CHAT_CARD_MAX_LINES=8 → hidden=2,有折叠)。
    let lines: Vec<serde_json::Value> = (1..=10)
        .map(|n| serde_json::json!({ "number": n, "text": format!("line {n} of ten") }))
        .collect();
    let read_view = serde_json::json!({
        "card": "read",
        "path": "/ws/src/main.rs",
        "lines": lines,
        "totalLines": 10,
        "lang": "rust",
    });
    let rec = |index: u64, kind: &str, turn: Option<u64>| TrajectoryRecord {
        index,
        seq: index,
        kind: kind.into(),
        turn,
        group: "Step 1".into(),
        turn_start: false,
        text: format!("记录 {index}"),
        result: None,
        is_error: false,
        time_seconds: None,
        started_at: Some(1000),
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
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::Tool {
                key: "call:55".into(),
                name: "file_read".into(),
                summary: "src/main.rs".into(),
                state: ToolState::Done,
                arguments: "{\"path\":\"/ws/src/main.rs\"}".into(),
                output: Some("10 行".into()),
                view: Some(read_view),
                images: Vec::new(),
            });
            st.state.chats.insert(id.clone(), chat);
            // 展开工具卡 + 展开 read 卡(hidden>0 展开态)
            st.chat.expanded_tools.insert("call:55".into());
            st.chat.card_expanded.insert("call:55".into());
            // 轨迹先置空 + 无 loading:模拟「会话在轨迹 tab 打开前缓存为
            // 空白」的真实场景(见 trajectory_tab_entry_repulls_stale_blank_cache)。
            // 此时 inspect_call 同步 find 必落空,必须走延迟定位。
            st.trajectory.trajectory = TrajectoryView {
                records: vec![],
                requests: vec![],
                has_older: false,
                total: 0,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
        });
    });
    redraw(cx, &mut wcx);
    // 组体默认收拢成一行组头:展开后再断言组内件
    open_all_groups(cx, &store);
    redraw(cx, &mut wcx);

    // 展开后收起按钮 + Inspect 药丸都在场
    assert!(
        wcx.debug_bounds("inspect-call:55").is_some(),
        "展开体底部应有 Inspect 药丸"
    );
    assert!(
        wcx.debug_bounds("read-expand-0").is_some(),
        "展开后收起按钮仍应渲染(hidden>0)"
    );

    // Inspect 点击:轨迹缓存为空 → 只开面板标签,记录到位后(延迟定位
    // 收尾)才打开检查器。先验证登记成功但未立即选中。
    cx.update(|app| {
        store.update(app, |st, cx| st.inspect_call("call:55", cx));
    });
    redraw(cx, &mut wcx);
    let (active, insp, pending): (Option<PanelTab>, Option<InspectTarget>, bool) =
        cx.update(|app| {
            let st = store.read(app);
            (
                st.panel_active_tab.clone(),
                st.trajectory.inspector,
                st.trajectory.inspect_locate.is_some(),
            )
        });
    assert_eq!(active, Some(PanelTab::Trajectory), "Inspect 开轨迹面板标签");
    assert_eq!(insp, None, "记录未到位,暂不选中(延迟定位)");
    assert!(pending, "待定位 seq 已登记");

    // 轨迹数据到位(模拟 refresh_trajectory 完成回调)→ 延迟定位收尾:
    // 展开所属 turn + 选中记录开检查器。
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.trajectory.trajectory = TrajectoryView {
                records: vec![rec(55, "tool", Some(3))],
                requests: vec![],
                has_older: false,
                total: 1,
                loading: false,
                loading_older: false,
            };
            st.locate_inspect(cx);
        });
    });
    redraw(cx, &mut wcx);
    let insp = cx.update(|app| store.read(app).trajectory.inspector);
    assert_eq!(
        insp,
        Some(InspectTarget::Record(55)),
        "Inspect 应选中 call:55 的记录"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 回归锁(diff 卡 body 塌陷):库 Diff 外壳 size_full + flex_1 依赖
/// 有界父级,max_h 不构成确定高度——卡体在 auto 祖先链里塌 0 高,只剩
/// footer 与孤立复制钮。diff-body 必须持有 viewport 档位的确定高度
/// (展开 480 / 折叠 200),两档都锁。
#[gpui_kit::test]
fn diff_card_body_holds_bounded_height(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ToolState};
    let (store, mut wcx, root) = menu_harness(cx, "diff-body-height");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };

    let diff_view = serde_json::json!({
        "card": "diff",
        "diffs": [ {
            "path": "src/lib.rs",
            "oldText": "fn old() {}\n",
            "newText": "fn new() {\n    let s = 1;\n}\n",
        } ],
    });
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::Tool {
                key: "call:d1".into(),
                name: "edit_file".into(),
                summary: "src/lib.rs".into(),
                state: ToolState::Done,
                arguments: "{}".into(),
                output: None,
                view: Some(diff_view),
                images: Vec::new(),
            });
            st.state.chats.insert(id.clone(), chat);
            st.chat.expanded_tools.insert("call:d1".into());
            // 在场 = 展开档(viewport 480px)
            st.chat.card_expanded.insert("call:d1".into());
        });
    });

    // 组体默认收拢成一行组头:展开后再断言组内件
    open_all_groups(cx, &store);

    // DiffState 走后台任务下一拍落 store,首帧是 diff-placeholder-* 占位,
    // 轮询等 diff-body 真实帧
    let body_sel: &'static str = "diff-body-call:d1";
    let mut height = 0.;
    for _ in 0..150 {
        redraw(cx, &mut wcx);
        if let Some(b) = wcx.debug_bounds(body_sel) {
            height = b.size.height.into();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        height >= 400.,
        "展开档 diff-body 应持有 480px 档确定高度,实测 {height}"
    );

    // 收起卡内视口 → 折叠档 200px(修复前两档同塌 ≈16px)
    cx.update(|app| {
        store.update(app, |st, _| {
            st.chat.card_expanded.remove("call:d1");
        });
    });
    redraw(cx, &mut wcx);
    let collapsed = wcx
        .debug_bounds(body_sel)
        .expect("折叠档 diff-body 应仍在场");
    let h: f32 = collapsed.size.height.into();
    assert!(
        (150. ..=260.).contains(&h),
        "折叠档 diff-body 应持有 200px 档确定高度,实测 {h}"
    );

    // footer 字号锁:stats 行钉 11px 等宽(与折叠行尾 stats 同款),
    // 不设则继承环境 16px(行盒 ≈38px),同屏重复信息两档字号
    let footer = wcx
        .debug_bounds("diff-card-footer")
        .expect("diff footer 应在场");
    let fh: f32 = footer.size.height.into();
    assert!(
        fh <= 32.,
        "diff footer 应为 11px 小字行盒(≈29px 含 pb12),实测 {fh}"
    );
    // painted-text 观测:footer 统计行文案确实绘制(11px Menlo 小字,
    // 且为单文件键 chat.diff_stat_one 形态——复数键对回归观测量)
    let painted = wcx.update(|window, _| {
        gpui_kit::base::test_support::texts(window)
            .iter()
            .any(|t| t.text().contains("└ +") && t.visible())
    });
    assert!(painted, "footer 统计行应实际绘制(diff_stat 文案)");
    let _ = std::fs::remove_dir_all(root);
}

/// diff 卡 hunk 行内标记(回归锁):每段一枚复制标记,点按 → 该段新
/// 文本进剪贴板 + copied_key 反馈态(图标对勾与行高亮装饰同源该键)
#[gpui_kit::test]
fn diff_card_hunk_copy_marker_copies_hunk_text(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ToolState};
    let (store, mut wcx, root) = menu_harness(cx, "diff-hunk-copy");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地;标记点击靠 hit-testing 命中
        // 当前帧 hitbox,这里同步强制完整绘制(上游 decoration_tests
        // 同款 draw 三连),防 hitbox 停留旧帧
        wcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        wcx.update(|_, _| ());
    };

    let diff_view = serde_json::json!({
        "card": "diff",
        "diffs": [ {
            "path": "src/lib.rs",
            "oldText": "fn old() {}\n",
            "newText": "fn new() {\n    let s = 1;\n}\n",
        } ],
    });
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::Tool {
                key: "call:d2".into(),
                name: "edit_file".into(),
                summary: "src/lib.rs".into(),
                state: ToolState::Done,
                arguments: "{}".into(),
                output: None,
                view: Some(diff_view),
                images: Vec::new(),
            });
            // 带正文的助手步切开运行 → 运行已收口(closed):座位体不再
            // 贴底跟随,卡头与标记常驻视口内,行内标记可点
            chat.nodes.push(ChatNode::Assistant {
                key: "a:d2".into(),
                text: "done".into(),
                text_ver: 0,
                reasoning: String::new(),
                streaming: false,
                usage: None,
                message_id: String::new(),
            });
            st.state.chats.insert(id.clone(), chat);
            st.chat.expanded_tools.insert("call:d2".into());
            st.chat.card_expanded.insert("call:d2".into());
        });
    });
    open_all_groups(cx, &store);

    // DiffState 后台落 store,轮询等真实帧
    let body_sel: &'static str = "diff-body-call:d2";
    for _ in 0..150 {
        redraw(cx, &mut wcx);
        if wcx.debug_bounds(body_sel).is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(wcx.debug_bounds(body_sel).is_some(), "diff-body 应在场");
    // 行内标记在场(modified 侧第 1 行 = hunk 起点)。运行已收口,座位体
    // 不贴底,标记应整体落在座位视口内(hitbox 视口外 hover 恒假)
    let marker_sel: &'static str = "diff-hunk-marker-call:d2-1";
    let body_box = wcx.debug_bounds("group-body-0").expect("座位视口应在场");
    let marker_box = wcx
        .debug_bounds(marker_sel)
        .filter(|m| {
            m.origin.y >= body_box.origin.y
                && m.origin.y + m.size.height <= body_box.origin.y + body_box.size.height
        })
        .expect("滚回顶后标记应整体可见");
    wcx.simulate_click(marker_box.center(), gpui_kit::Modifiers::default());
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();

    let text = wcx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(
        text.as_deref(),
        Some("fn new() {\n    let s = 1;\n}\n"),
        "点按标记应复制该段新文本"
    );
    let copied = cx.update(|app| store.read(app).chat.copied_key.clone());
    assert_eq!(
        copied.as_deref(),
        Some("call:d2·hunk-1"),
        "copied_key 反馈态应指向该 hunk"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 消息复制:点击用户消息复制钮 → 剪贴板 = 消息文本 + Check 反馈态
#[gpui_kit::test]
fn message_copy_to_clipboard(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "copy");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    // 注入一条用户消息(隔离复制行为本身,不依赖发送时序)
    cx.update(|app| {
        store.update(app, |st, _| {
            let chat = st.state.chats.entry(id.clone()).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:42".into(),
                text: "要被复制的消息文本".into(),
                images: Vec::new(),
                files: Vec::new(),
                time: 0,
            });
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let sel = Box::leak("copy-user:42".to_string().into_boxed_str());
    assert!(wcx.debug_bounds(sel).is_some(), "复制钮未渲染");

    click_sel(&mut wcx, sel);
    cx.run_until_parked();
    let (copied, text) = cx.update(|app| {
        (
            store.read(app).chat.copied_key.clone(),
            app.read_from_clipboard()
                .and_then(|c| c.text().map(|t| t.to_string())),
        )
    });
    assert_eq!(copied.as_deref(), Some("user:42"), "反馈态未置位");
    assert_eq!(
        text.as_deref(),
        Some("要被复制的消息文本"),
        "剪贴板内容不符"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 真流式验证(假流式回归):以带节奏的合成 session/event 帧驱动
/// ——断言① 每 chunk 都触发视图重绘(store→view 观察链,缺失时
/// 窗口只在 OS 事件时重绘 = 假流式);② 文本逐帧增长;③ 内容超
/// 视口后跟随钉底(at_bottom 负值 offset 语义)。
#[gpui_kit::test]
fn streaming_frames_render_incrementally(cx: &mut TestAppContext) {
    use serde_json::json;
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-stream-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (bridge, _frames_rx) =
        HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
            .expect("桥构建失败");
    let sid = bridge.host().create_session(None, None, None);

    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (view, _wcx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        store.update(cx, |s, cx| {
            s.attach_window_state(window, cx);
            s.open_session(&sid, cx);
        });
        *store_capture.borrow_mut() = Some(store.clone());
        WorkspaceView::new(store, cx)
    });
    cx.run_until_parked();

    let store = store_cell.borrow().clone().expect("store 未捕获");
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("会话应已打开");

    // 合成帧(turn/step 计数与 translate 产出的客方形状一致)
    let frame = |seq: u64, ty: &str, data: serde_json::Value| liuma_core::proto::ServerRequest {
        r#type: "server-request".into(),
        rpc_id: String::new(),
        method: "session/event".into(),
        payload: serde_json::json!({
            "sessionId": sid,
            "event": {
                "type": ty,
                "seq": seq,
                "time": 0,
                "data": data,
            },
        }),
    };
    let mut seq = 1u64;
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.apply_frame(frame(seq, "turn/start", json!({ "turn": 1 })), cx)
        })
    });
    seq += 1;
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.apply_frame(
                frame(seq, "step/start", json!({ "turn": 1, "step": 1 })),
                cx,
            )
        })
    });
    seq += 1;
    cx.run_until_parked();

    let render_at = |cx: &mut TestAppContext| cx.update(|app| view.read(app).render_count);
    let mut distinct_lens: Vec<usize> = Vec::new();
    let mut renders_per_chunk: Vec<usize> = Vec::new();
    let mut follow_all = true;
    for i in 0..12usize {
        let line = format!("第{i}行:{}\n", "很长的内容".repeat(12));
        cx.update(|app| {
            store.update(app, |s, cx| {
                s.apply_frame(
                    frame(
                        seq,
                        "assistant/chunk",
                        json!({
                            "turn": 1, "step": 1,
                            "chunk": { "type": "text-delta", "index": 0, "text": line },
                        }),
                    ),
                    cx,
                );
                seq += 1;
            })
        });
        // 节奏:真 chunk 间隔量级;测试上下文在效果周期重绘
        std::thread::sleep(std::time::Duration::from_millis(40));
        cx.run_until_parked();
        let before = renders_per_chunk.last().copied().unwrap_or(0);
        let now = render_at(cx);
        renders_per_chunk.push(now);
        assert!(now > before, "chunk #{i} 未触发重绘(观察链断裂 = 假流式)");
        let (len, bottom) = cx.update(|app| {
            let st = store.read(app);
            let chat = st.current_chat().expect("chat");
            let len = chat
                .nodes
                .iter()
                .find_map(|n| match n {
                    ChatNode::Assistant { text, .. } => Some(text.len()),
                    _ => None,
                })
                .unwrap_or(0);
            (len, st.at_bottom())
        });
        distinct_lens.push(len);
        follow_all &= bottom;
    }
    // 文本逐帧增长(真流式的状态面)
    let uniq: std::collections::BTreeSet<usize> = distinct_lens.iter().copied().collect();
    assert!(uniq.len() >= 10, "应有逐 chunk 的中间长度,得到 {uniq:?}");
    // 12 个长行足以超视口高 → 跟随必须全程钉底
    assert!(follow_all, "流式期间应保持钉底(at_bottom 语义/跟随断裂)");
    let _ = std::fs::remove_dir_all(root);
}

/// 宽变后消息列滚动恢复(回归:窗口调整后滚动失效 + 卡顿)。
/// gpui list 宽变失效(`elements/list.rs` prepaint)只重测可视带,未测项
/// 0 高 → `scroll_max`(items.summary() 总高推导)缩到带区级:大上滚
/// 被 clamp,Bottom 对齐下等于 scroll_max 即甩回钉底。settle 全量
/// 重测(sync_chat_list_width / remeasure_chat_list)后总高精确,大上滚
/// 保留位移、可继续上滚、下滚甩底恢复钉底。
#[gpui_kit::test]
fn chat_scroll_survives_window_width_change(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, ScrollEvent, size};
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-scroll-{}", std::process::id()));
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");

    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (_view, wcx) = cx.add_window_view(|_window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        let id = store
            .read(cx)
            .state
            .current_id
            .clone()
            .expect("启动后有当前会话");
        let mut chat = ChatState::default();
        // 足够高的会话:总高 ≫ 宽变后带区(视口+600px overdraw)+ 1500px。
        // 每条消息独立成轮(正常收尾)——轮轮皆有定稿答案,不产生过程组,
        // 全部平铺保证纯滚动场景
        for i in 0..14usize {
            if i % 4 == 0 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{i}"),
                    text: long_para(i),
                    images: Vec::new(),
                    files: Vec::new(),
                    time: 0,
                });
            }
            chat.nodes.push(ChatNode::Assistant {
                key: format!("a:1:{i}"),
                text: big_md(&format!("消息{}", i)),
                text_ver: 1,
                reasoning: long_para(i + 1),
                streaming: false,
                usage: None,
                message_id: format!("mid-{i}"),
            });
            chat.nodes.push(ChatNode::TurnTail {
                key: format!("turn-end:{i}"),
                aborted: false,
                turn: i as u64,
                ended_ms: 0,
                run_ms: 0,
                deliverables: vec![],
            });
        }
        store.update(cx, |s, _| {
            s.state.chats.insert(id, chat);
        });
        *store_capture.borrow_mut() = Some(store.clone());
        WorkspaceView::new(store, cx)
    });
    // 克隆解除对 cx 的借用(与 menu_harness 同款;内部 Arc 共享)
    let mut wcx = wcx.clone();
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();

    let store = store_cell.borrow().clone().expect("store 未捕获");

    // 拉宽窗口(默认 1440 → 2400):列宽超过 748 保底档,宽变失效触发
    wcx.simulate_resize(size(px(2400.), px(1400.)));
    wcx.run_until_parked();
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();

    // settle(生产路径为 250ms 定时;测试直调同款重臂保证确定性)
    cx.update(|app| {
        store.update(app, |s, cx| s.remeasure_chat_list(cx));
    });
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();

    // 全量测高后总高精确:可为的上滚距离(scroll_max)≥ 一个大幅位移
    let (max_off, item_count) = cx.update(|app| {
        let st = store.read(app);
        let list = &st.chat.chat_list;
        (
            f32::from(list.max_offset_for_scrollbar().y),
            list.item_count(),
        )
    });
    assert!(
        max_off >= 1500.,
        "会话内容不足:scroll_max {max_off} 不足 1500px"
    );

    // 起点 = 钉底跟随(None → logical 落末项)
    let ix0 = cx.update(|app| {
        let st = store.read(app);
        st.chat.chat_list.logical_scroll_top().item_ix
    });
    assert!(
        ix0 >= item_count,
        "初始应钉底(item_ix {ix0} >= {item_count})"
    );

    // 上滚一次:返回 (距底距离 px, 是否钉底)。距底 = max_offset_for_scrollbar
    // − 内容顶像素;钉底(None)态内容顶像素是 total 高、max 是 total−viewport,
    // 该差式不成立 → 以 at_bottom() 判定为主,距离仅用于 Some 态。
    // 注意列表元素自身 .py(8)(上 8 下 8):scroll() 的 scroll_max 计入
    // padding,而 max_offset_for_scrollbar 只计 item 总高 → 距底恒偏少 16px,
    // 断言期望 = dy − 16
    let scroll = |wcx: &mut gpui_kit::VisualTestContext, dy: f32| {
        let cc = wcx
            .debug_bounds("content-card")
            .expect("content-card bounds 缺失");
        let p = gpui_kit::point(
            cc.origin.x + cc.size.width / 2.,
            cc.origin.y + cc.size.height / 2.,
        );
        wcx.simulate_event(ScrollEvent {
            position: p,
            delta: ScrollDelta::Pixels(gpui_kit::point(px(0.), px(dy))),
            ..Default::default()
        });
        wcx.run_until_parked();
        cx.update(|app| {
            let st = store.read(app);
            let list = &st.chat.chat_list;
            let bottom = st.at_bottom();
            let mx = f32::from(list.max_offset_for_scrollbar().y);
            let cur = f32::from(-list.scroll_px_offset_for_scrollbar().y);
            (mx - cur, bottom)
        })
    };
    // 大上滚 1500px:修复后保留位移(期望 1500 − 16px padding 偏置);
    // 未修复则被 clamp 甩回钉底
    let expected1 = 1500. - (8. + 8.);
    let (d1, bottom1) = scroll(&mut wcx, 1500.);
    assert!(!bottom1, "大上滚后仍未离开钉底 —— 滚动被带区 clamp 甩回");
    assert!(
        (d1 - expected1).abs() < 10.,
        "上滚 1500px 距底 {d1:.0}px 不符(应 ≈{expected1:.0})"
    );
    let (d2, bottom2) = scroll(&mut wcx, 500.);
    assert!(!bottom2, "第二滚后不应回底");
    assert!(
        d2 > d1 + 400.,
        "第二滚未再上移:距底 {d1:.0} → {d2:.0}(被带区 clamp?)"
    );

    // 大幅下滚(负 delta)→ 恢复钉底
    let (_, bottom3) = scroll(&mut wcx, -100000.);
    assert!(bottom3, "大幅下滚后应恢复钉底");
    let _ = std::fs::remove_dir_all(root);
}

/// composer 与消息列对齐(同列宽同中心线;窄窗最小宽下亦然):
/// 卡片左右缘与消息行左右缘逐像素一致(回归锁:composer 满宽错位)
#[gpui_kit::test]
fn composer_aligns_with_message_column(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "composer-align");
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::Assistant {
                key: "a:1:1".into(),
                text: "正文".into(),
                text_ver: 1,
                reasoning: String::new(),
                streaming: false,
                usage: None,
                message_id: "m-1".into(),
            });
            st.state.chats.insert(id, chat);
            st.chat.chat_version += 1;
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let node = wcx.debug_bounds("node-0").expect("消息行在场");
    let card = wcx.debug_bounds("composer-card").expect("composer 卡在场");
    let left_gap = (node.origin.x - card.origin.x).abs();
    let right_gap = (node.origin.x + node.size.width - (card.origin.x + card.size.width)).abs();
    assert!(
        left_gap <= px(2.) && right_gap <= px(2.),
        "composer 与消息列错位:左 {left_gap:?} 右 {right_gap:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 消息导航轨 = 滚动条一体化:锚点**只有用户消息(轮次开始)**,按文档
/// 坐标比例落位(canvas 捕获/邻点插值);轨上一条通高轨道线 + 可拖视口
/// 拇指 + 当前位白点;hover 摘要卡;点圆点跳轮次顶对齐;拖拇指滚动、
/// 拖到底恢复钉底。锚点槽位口径:每轮 [user, think-only(折组), 答复,
/// tail] 折叠后 4 槽,用户锚槽号 = 4t。
#[gpui_kit::test]
fn nav_rail_show_hover_card_and_jump(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "nav-rail");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };

    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for t in 0..10u32 {
                // 两行消息:hover 卡走「标题 + 正文」两级拆分
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{t}"),
                    text: format!("第{t}问\n这是第{t}轮的补充说明正文"),
                    images: vec![],
                    files: Vec::new(),
                    time: 0,
                });
                chat.nodes.push(ChatNode::Assistant {
                    key: format!("a:{t}:1"),
                    text: String::new(),
                    text_ver: 0,
                    reasoning: "思考".into(),
                    streaming: false,
                    usage: None,
                    message_id: String::new(),
                });
                // 长答复(40 段):10 轮累计总高必超一屏
                chat.nodes.push(ChatNode::Assistant {
                    key: format!("a:{t}:2"),
                    text: "答案".repeat(160),
                    text_ver: 1,
                    reasoning: String::new(),
                    streaming: false,
                    usage: None,
                    message_id: String::new(),
                });
                chat.nodes.push(ChatNode::TurnTail {
                    key: format!("turn-end:{t}"),
                    aborted: false,
                    turn: t as u64,
                    ended_ms: 0,
                    run_ms: 0,
                    deliverables: vec![],
                });
            }
            st.state.chats.insert(id, chat);
        });
    });
    redraw(cx, &mut wcx);
    // 未布局/未测齐时 viewport 与总高均记 0,须推过 settle 全量重测;
    // 首个 settle 后的 paint 才捕获正确 nav_track(通知走 250ms 防抖
    // 任务,需再推一轮时钟让锚线位置渲染出来)
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    redraw(cx, &mut wcx);

    // 轨在场;锚点只有用户消息(槽 4t):横线在场,组行不再是锚
    let diag = cx.update(|app| {
        let s = store.read(app);
        let l = &s.chat.chat_list;
        let anchors = chat::projection::nav_anchors(&s.chat.row_slots, s.current_nodes());
        format!(
            "slots={} anchors={} vp={:?} content={:?}",
            s.chat.row_slots.len(),
            anchors.len(),
            f32::from(l.viewport_bounds().size.height),
            f32::from(l.max_offset_for_scrollbar().y),
        )
    });
    assert!(
        wcx.debug_bounds("nav-rail").is_some(),
        "超一屏应显示导航轨({diag})"
    );
    let rail_b = wcx.debug_bounds("nav-rail").expect("刻度列 bounds");
    // 锚点刻度列(窗口左缘):用户消息出线,组行不是锚
    assert!(
        wcx.debug_bounds("nav-line-user:0").is_some()
            && wcx.debug_bounds("nav-line-user:4").is_some(),
        "用户消息锚点应出线(槽 4t)"
    );
    assert!(
        wcx.debug_bounds("nav-line-a:0:1").is_none(),
        "答复/组行不应是锚点(锚 = 用户消息)"
    );
    let l0 = wcx.debug_bounds("nav-line-user:0").expect("首刻度 bounds");
    let l36 = wcx
        .debug_bounds("nav-line-user:9")
        .expect("当前轮刻度 bounds");
    // 常态一律 6×2——当前轮只用白色区分不改长(实测)
    assert_eq!(l0.size.width, px(6.), "普通刻度应为 6px");
    assert_eq!(l36.size.width, px(6.), "当前轮刻度同宽,只白不改长");
    // 全部左对齐:线左缘 = 面板左缘 + 24(实测 23.5)
    assert!(
        (l0.left() - (rail_b.left() + px(24.))).abs() < px(3.),
        "刻度应左对齐于 24px 处,l0.left={:?}",
        l0.left()
    );
    // 固定间距 10px 密排:相邻刻度中心距 = 10(4 格 = 40)
    let c0 = l0.top() + l0.size.height / 2.;
    let c36 = l36.top() + l36.size.height / 2.;
    let c4 = wcx
        .debug_bounds("nav-line-user:4")
        .expect("轮1刻度 bounds")
        .top()
        + px(1.);
    assert!(
        (c4 - c0).abs() - px(40.) < px(3.),
        "刻度固定间距 10px,c4-c0={:?}",
        c4 - c0
    );
    // 整带纵向居中:首末刻度中点 = 轨中点(实测带中心=视口中心)
    let band_mid = (c0 + c36) / 2.;
    assert!(
        (band_mid - (rail_b.top() + rail_b.size.height / 2.)).abs() < px(4.),
        "刻度带应纵向居中,band_mid={band_mid:?} rail_mid={:?}",
        rail_b.top() + rail_b.size.height / 2.
    );
    assert!(
        wcx.debug_bounds("nav-card-user:0").is_none(),
        "未 hover 不应浮摘要卡"
    );

    // hover 首刻度 → 激活线加长变白 + 邻线渐变长 + 多行摘要卡浮现在
    // 刻度右侧
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: l0.origin.x + px(2.),
            y: c0,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    // 渐变宽度:激活 26,距离 1 → 20,距离 9(≥4)→ 常态 6
    let l0h = wcx
        .debug_bounds("nav-line-user:0")
        .expect("激活刻度 bounds");
    let l4h = wcx.debug_bounds("nav-line-user:1").expect("邻刻度 bounds");
    let l36h = wcx.debug_bounds("nav-line-user:9").expect("远刻度 bounds");
    assert_eq!(l0h.size.width, px(26.), "激活刻度应加长为 26px");
    assert_eq!(l4h.size.width, px(20.), "距离 1 的邻刻度应渐变为 20px");
    assert_eq!(l36h.size.width, px(6.), "距离 ≥4 刻度应保持常态 6px");
    let card = wcx
        .debug_bounds("nav-card-user:0")
        .expect("hover 刻度后应浮出摘要卡");
    assert_eq!(card.size.width, px(320.), "摘要卡应为 320px 宽");
    assert!(
        card.left() >= l0h.right() + px(8.),
        "摘要卡应在刻度右侧,card.left={:?} tick.right={:?}",
        card.left(),
        l0h.right()
    );
    // 卡垂直居中对准激活刻度
    let card_mid = card.top() + card.size.height / 2.;
    assert!(
        (card_mid - c0).abs() < px(35.),
        "摘要卡应垂直居中对准激活刻度,card_mid={card_mid:?} c0={c0:?}"
    );

    // 移出(向右挪进消息区中央,不在任何刻度上)→ 卡收起(hover 清空)
    let away_x = rail_b.origin.x + px(500.);
    let away_y = rail_b.origin.y + rail_b.size.height / 2.;
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: away_x,
            y: away_y,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("nav-card-user:0").is_none(),
        "移出刻度后摘要卡应收起"
    );

    // 点击轮 2 用户锚(key user:2,槽 8 = 行 node-8)→ 目标行顶对齐
    // 在场 + 解锁钉底
    click_sel(&mut wcx, "nav-point-user:2");
    redraw(cx, &mut wcx);
    let top = cx.update(|app| store.read(app).chat.chat_list.logical_scroll_top());
    assert_eq!(top.item_ix, 8, "点击导航刻度应顶对齐目标槽");
    assert!(
        !cx.update(|app| store.read(app).at_bottom()),
        "跳转应解锁钉底"
    );
    assert!(wcx.debug_bounds("node-8").is_some(), "目标用户行应在场");

    // 组件库默认滚动条(shell 层挂 content-card 全高;无自绘 debug
    // selector,其拖拽/显隐由组件库自身测试保障,此处不断言)
    let _ = std::fs::remove_dir_all(root);
}

/// TextView 迁移真实路径回归锁:发消息走 fake 流式,助手正文
/// (asst-body)必须有非零高度。flex_1 塌陷回归锁(垂直 flex 列 +
/// 父行高 auto 下 flex-basis 0 = 塌 0,真机表现为「聊天被吞」)
#[gpui_kit::test]
fn chat_assistant_body_visible_in_real_flow(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "tv-chat-visible");
    let bounds = wcx
        .debug_bounds("composer-hit")
        .expect("composer 输入区缺失");
    wcx.simulate_click(
        gpui_kit::Point {
            x: bounds.origin.x + bounds.size.width / 2.,
            y: bounds.origin.y + bounds.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.simulate_input("你好");
    wcx.simulate_keystrokes("enter");
    wcx.run_until_parked();
    // 等助手节点出现并可见(真实路径:sync_chat_list flush 驱动 +
    // TvStreamRegistry 挂载)
    let mut seen = None;
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        let key = cx.update(|app| {
            store
                .read(app)
                .current_nodes()
                .iter()
                .find_map(|n| match n {
                    ChatNode::Assistant { key, text, .. } if !text.is_empty() => Some(key.clone()),
                    _ => None,
                })
        });
        if let Some(key) = key {
            let sel: &'static str = Box::leak(format!("asst-body-{key}").into_boxed_str());
            if let Some(b) = wcx.debug_bounds(sel) {
                if f32::from(b.size.height) > 0. && f32::from(b.size.width) > 0. {
                    seen = Some((sel, f32::from(b.size.height)));
                    break;
                }
                seen = Some((sel, f32::from(b.size.height)));
            }
        }
    }
    let (sel, h) = seen.expect("助手正文行从未出现在视口(或无助手节点)");
    assert!(h > 0., "助手正文 {sel} 应有非零高度(实测 {h})");
    let _ = std::fs::remove_dir_all(root);
}

/// 历史路径(非流式)助手正文可见性:直注入 Assistant 节点(小消息 +
/// >4KiB 大消息各一)后,asst-body 必须有非零尺寸。大消息走异步解析
/// (≤4KiB 才同步),覆盖真机冷启动读历史的形态
#[gpui_kit::test]
fn chat_history_assistant_body_visible(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "tv-hist-visible");
    let big: String = (0..300)
        .map(|i| format!("第 {i} 行,包含一些中文与 `code` 内容。\n\n"))
        .collect();
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::Assistant {
                key: "a:0:1".into(),
                text: big,
                text_ver: 1,
                reasoning: String::new(),
                streaming: false,
                usage: None,
                message_id: "m1".into(),
            });
        });
    });
    // 单条大消息:钉底跟随显示其尾部,asst-body 必然在场且有视口级
    // 高度(>4KiB 历史文本走 TextView 异步解析路径的可见性锁)
    let mut h = 0.0f32;
    for _ in 0..200 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if let Some(b) = wcx.debug_bounds("asst-body-a:0:1") {
            h = f32::from(b.size.height);
            if h > 0. {
                break;
            }
        }
    }
    assert!(h > 0., "历史大消息正文应可见(实测高度 {h})");
    let _ = std::fs::remove_dir_all(root);
}

/// 流式后行不重叠回归锁(真机「重叠」事故):多 chunk 流式长回复
/// 落定后,相邻助手正文行的边界不得交叠(外层虚拟化列表行高缓存
/// 陈旧 → 下一行按旧偏移叠上来;修复 = drive 增量即 remeasure_items)
#[gpui_kit::test]
fn chat_streaming_rows_do_not_overlap(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "tv-overlap");
    let bounds = wcx
        .debug_bounds("composer-hit")
        .expect("composer 输入区缺失");
    wcx.simulate_click(
        gpui_kit::Point {
            x: bounds.origin.x + bounds.size.width / 2.,
            y: bounds.origin.y + bounds.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.simulate_input("长回复");
    wcx.simulate_keystrokes("enter");
    wcx.run_until_parked();
    // 等助手行出现并流式落定
    let mut bodies: Vec<(&'static str, Bounds<Pixels>)> = Vec::new();
    for _ in 0..200 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        bodies.clear();
        let keys = cx.update(|app| {
            store
                .read(app)
                .current_nodes()
                .iter()
                .filter_map(|n| match n {
                    ChatNode::Assistant { key, text, .. } if !text.is_empty() => Some(key.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        for key in &keys {
            let sel: &'static str = Box::leak(format!("asst-body-{key}").into_boxed_str());
            if let Some(b) = wcx.debug_bounds(sel) {
                bodies.push((sel, b));
            }
        }
        if !bodies.is_empty() {
            // 连续两帧尺寸稳定 = 流式落定
            let stable = bodies.clone();
            wcx.refresh().expect("刷新失败");
            cx.update(|_: &mut App| {});
            cx.run_until_parked();
            let stable2: Vec<_> = stable
                .iter()
                .map(|(sel, _)| (*sel, wcx.debug_bounds(sel)))
                .collect();
            if !stable.is_empty()
                && stable.iter().zip(stable2.iter()).all(|((_, a), b)| {
                    b.1.is_some_and(|b2| b2.origin == a.origin && b2.size == a.size)
                })
            {
                break;
            }
        }
    }
    assert!(!bodies.is_empty(), "助手正文应渲染");
    // 相邻行不重叠:前行底 ≤ 后行顶 + 1px 容差
    for pair in bodies.windows(2) {
        let (_, a) = pair[0];
        let (_, b) = pair[1];
        let a_bottom = f32::from(a.origin.y) + f32::from(a.size.height);
        let b_top = f32::from(b.origin.y);
        assert!(
            a_bottom <= b_top + 1.0,
            "相邻助手行重叠:前行底 {a_bottom} > 后行顶 {b_top}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

/// 回底钮回归锁:离开底部(滚轮上滚,未跟随尾行)时按钮出现,
/// 滚回底部后消失。可见性走滚动回调的翻转缓存 + 渲染期权威
/// at_bottom() 双保险(初排瞬态 is_following_tail=false 不得误显)。
#[gpui_kit::test]
fn back_to_bottom_button_tracks_scroll(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, ScrollEvent};
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-b2b-{}", std::process::id()));
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");

    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (_view, wcx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        // 滚动回调在 attach_window_state 安装(生产同路径)
        store.update(cx, |s, cx| s.attach_window_state(window, cx));
        let id = store
            .read(cx)
            .state
            .current_id
            .clone()
            .expect("启动后有当前会话");
        let mut chat = ChatState::default();
        // 足够滚两屏的内容
        for i in 0..28usize {
            if i % 4 == 0 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{i}"),
                    text: long_para(i),
                    images: Vec::new(),
                    files: Vec::new(),
                    time: 0,
                });
            }
            chat.nodes.push(ChatNode::Assistant {
                key: format!("a:1:{i}"),
                text: big_md(&format!("消息{}", i)),
                text_ver: 1,
                reasoning: long_para(i + 1),
                streaming: false,
                usage: None,
                message_id: format!("mid-{i}"),
            });
        }
        store.update(cx, |s, _| {
            s.state.chats.insert(id, chat);
        });
        *store_capture.borrow_mut() = Some(store.clone());
        WorkspaceView::new(store, cx)
    });
    let mut wcx = wcx.clone();
    wcx.refresh().expect("窗口刷新失败");
    cx.run_until_parked();
    let store = store_cell.borrow().clone().expect("store 未捕获");

    // 全量测高(直调同款)后滚动距离可信
    cx.update(|app| {
        store.update(app, |s, cx| s.remeasure_chat_list(cx));
    });
    wcx.refresh().expect("窗口刷新失败");
    cx.run_until_parked();

    let scroll = |wcx: &mut gpui_kit::VisualTestContext, dy: f32| {
        let cc = wcx
            .debug_bounds("content-card")
            .expect("content-card bounds 缺失");
        wcx.simulate_event(ScrollEvent {
            position: gpui_kit::point(
                cc.origin.x + cc.size.width / 2.,
                cc.origin.y + cc.size.height / 2.,
            ),
            delta: ScrollDelta::Pixels(gpui_kit::point(px(0.), px(dy))),
            ..Default::default()
        });
        wcx.run_until_parked();
    };

    // 初始钉底:按钮不在场
    assert!(
        wcx.debug_bounds("back-to-bottom").is_none(),
        "钉底时回底钮不应显示"
    );

    // 上滚离开底部:按钮出现 + 缓存翻假
    scroll(&mut wcx, 1500.);
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("back-to-bottom").is_some(),
        "上滚后回底钮应出现"
    );
    assert!(
        !cx.update(|app| store.read(app).chat.at_bottom_ui),
        "滚动回调应翻转缓存"
    );

    // 大幅下滚回底部:按钮消失
    scroll(&mut wcx, -20000.);
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("back-to-bottom").is_none(),
        "回到底部后回底钮应消失"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 插队待投递气泡右对齐:气泡 hug 内容且贴列右缘(与用户消息同侧)。
/// 回归「插队消息渲染到列左缘」——流尾伪行的 justify_end 若失去
/// 作用宽度(容器塌成内容宽),气泡会退到列左缘。
#[gpui_kit::test]
fn steering_bubble_hugs_right_edge(cx: &mut TestAppContext) {
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-steer-{}", std::process::id()));
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");

    let (view, cx) = cx.add_window_view(|_window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        let id = store
            .read(cx)
            .state
            .current_id
            .clone()
            .expect("启动后有当前会话");
        let mut chat = ChatState::default();
        chat.nodes.push(ChatNode::Assistant {
            key: "a:1:0".into(),
            text: long_para(1),
            text_ver: 1,
            reasoning: String::new(),
            streaming: false,
            usage: None,
            message_id: "mid-0".into(),
        });
        chat.queue.push(chat::QueueEntry {
            id: "s-1".into(),
            placement: chat::QueuePlacement::Steering,
            preview: "继续".into(),
            text: Some("继续".into()),
        });
        store.update(cx, |s, _| {
            s.state.chats.insert(id, chat);
        });
        WorkspaceView::new(store, cx)
    });

    cx.refresh().expect("窗口刷新失败");
    cx.run_until_parked();
    let _ = view;

    let outer = cx
        .debug_bounds("pending-steering-s-1")
        .expect("插队伪行 bounds 缺失");
    let bubble = cx
        .debug_bounds("pending-steering-bubble-s-1")
        .expect("插队气泡 bounds 缺失");
    assert!(
        outer.size.width > px(200.),
        "伪行容器应有列级宽度,得到 {:?}",
        outer.size.width
    );
    // 右对齐参照:assistant 正文块左缘 = 列左缘。气泡左缘必须落在列
    // 宽 60% 之外(即贴右),塌左时它会与 assistant 左缘几乎重合
    let anchor = cx.debug_bounds("node-0").expect("assistant 行缺失");
    let col_span = anchor.right() - anchor.left();
    assert!(
        bubble.left() > anchor.left() + col_span * 0.6,
        "插队气泡必须右对齐:bubble.left {:?} 落在列左 60% 内(anchor.left {:?},列宽 {:?})",
        bubble.left(),
        anchor.left(),
        col_span
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 行节奏对齐参照流:过程组内成员行 pitch = 24(行高)+ 6(间隙)= 30px,
/// 组头与首成员之间 4px,组外的答复正文按 12px 节奏落在组体之后。
/// 回归锁:旧实现把过程行平铺成 pt8/pb8(40px pitch),整屏比参照流松
/// 三分之一——「完全没对齐」的第一观感来源。
#[gpui_kit::test]
fn chat_rows_follow_group_rhythm(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "row-rhythm");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        wcx.update(|_, _| ());
    };

    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            // 0 user / 1 注入 / 2 think-only / 3 tool / 4 中途正文 / 5 tool
            // / 6 aborted 收尾
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "当前工作状态".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.nodes.push(ChatNode::Context {
                key: "ctx:2".into(),
                content: "AGENTS.md 基线".into(),
                source: serde_json::json!({ "kind": "agent-instructions" }),
            });
            chat.nodes.push(ChatNode::Assistant {
                key: "a:1:1".into(),
                text: String::new(),
                text_ver: 0,
                reasoning: "先看状态".into(),
                streaming: false,
                usage: None,
                message_id: String::new(),
            });
            for (ix, call) in ["call:3", "call:5"].into_iter().enumerate() {
                chat.nodes.push(ChatNode::Tool {
                    key: call.into(),
                    name: "bash".into(),
                    summary: "git status".into(),
                    state: ToolState::Done,
                    arguments: "{\"command\":\"git status\"}".into(),
                    output: None,
                    view: None,
                    images: Vec::new(),
                });
                if ix == 0 {
                    chat.nodes.push(ChatNode::Assistant {
                        key: "a:1:2".into(),
                        text: "我先看看仓库状态。".into(),
                        text_ver: 1,
                        reasoning: String::new(),
                        streaming: false,
                        usage: None,
                        message_id: String::new(),
                    });
                }
            }
            chat.nodes.push(ChatNode::TurnTail {
                key: "turn-end:7".into(),
                aborted: true,
                turn: 1,
                ended_ms: 0,
                run_ms: 0,
                deliverables: vec![],
            });
            st.state.chats.insert(id, chat);
        });
    });
    redraw(cx, &mut wcx);
    // 组默认收拢成一行组头:展开后量成员行节奏
    open_all_groups(cx, &store);
    redraw(cx, &mut wcx);

    // 中断轮:控制行 + 过程组都在场(不再平铺)
    let head = wcx
        .debug_bounds("turn-head-turn-end:7")
        .expect("控制行在场");
    let _ = head;
    // 注入行不进聊天流(参照实现 isVisibleChatNode 对 context 一律不产行)
    assert!(
        wcx.debug_bounds("node-1").is_none(),
        "注入行不得出现在聊天流里"
    );
    let think = wcx.debug_bounds("node-2").expect("think 行在组体内");
    let tool = wcx.debug_bounds("node-3").expect("工具行在组体内");
    let reply = wcx.debug_bounds("node-4").expect("答复正文在组外");
    // 组内成员行 pitch:24 + 6
    let pitch = tool.top() - think.top();
    assert_eq!(
        pitch,
        px(30.),
        "组内成员行距应为 30px(24 + 6),实得 {pitch:?}"
    );
    // 组外答复正文仍在过程组之后,且行距不再是旧平铺的 pt8/pb8 双档
    // (16px + 行高 = 40px pitch)——组体底(含 4px 下边距)到答复正文
    // 之间应短于旧节奏
    let gap = reply.top() - tool.bottom();
    assert!(gap < px(16.), "答复正文应紧贴过程组(12px 档),实得 {gap:?}");
    let _ = std::fs::remove_dir_all(root);
}

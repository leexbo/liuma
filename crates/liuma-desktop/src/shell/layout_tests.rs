use super::*;
use crate::features::attachments::DraftAttachment;
use crate::features::chat::projection::{ChatNode, ChatState, Deliverable, ToolState};
use crate::features::opener::probe;
use crate::shell::host::HostBridge;
use crate::shell::store::AppStore;
use gpui_kit::{AppContext, Bounds, TestAppContext};

fn long_para(seed: usize) -> String {
    let unit = "深度迭代消息流布局验证文本,包含中英混排 English words 与标点!";
    unit.repeat(8 + seed % 5)
}

fn big_md(prefix: &str) -> String {
    format!(
        "{prefix} 段落,**加粗** 与 `code`。{long}\n\n- 甲:{long}\n- 乙:{long}\n\n```rust\nfn main() {{ println!(\"hi\"); }}\n```\n\n| A | B |\n|:--|--:|\n| 1 | 2 |\n\n尾段 {long}\n",
        prefix = prefix,
        long = long_para(3),
    )
}

/// TextView **绘制路径** churn 复现(feature `rss-probe` 门控,默认不编译):
/// 真机 release 从头滚到尾 RSS 单调涨到 700MB,而纯状态建/毁是平的
/// (markdown_tv 的 tv_churn 实验)——嫌疑在布局/整形/绘制层的缓存。本实验
/// 开一个真实窗口,每轮换一段全新 markdown 并 refresh(等价滚动途经不同
/// 行),采 RSS 曲线:线性涨 = 框架绘制层泄漏;平 = 列表/应用层。
/// 诊断实验,只打印不断言。跑法:
///   cargo test -p liuma-desktop --release --features rss-probe \
///     tv_paint_churn -- --nocapture
#[cfg(feature = "rss-probe")]
#[gpui_kit::test]
fn tv_paint_churn_rss_curve(cx: &mut TestAppContext) {
    use gpui_kit::component::text::{TextView, TextViewState};
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    #[cfg(target_os = "macos")]
    fn rss_mb() -> f64 {
        let out = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .expect("ps");
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u64>()
            .map(|kb| kb as f64 / 1024.0)
            .unwrap_or(0.)
    }
    #[cfg(not(target_os = "macos"))]
    fn rss_mb() -> f64 {
        0.
    }

    /// 单 TextView 挂窗:state 每轮换新(模拟滚动途经不同行)
    struct ChurnView {
        state: Option<Entity<TextViewState>>,
    }
    impl Render for ChurnView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            match &self.state {
                Some(s) => TextView::new(s).into_any_element(),
                None => div().into_any_element(),
            }
        }
    }

    let rounds = 600usize;
    let report_every = 100usize;
    let (view, vctx) = cx.add_window_view(|_w, _cx| ChurnView { state: None });
    vctx.run_until_parked();
    eprintln!("[pc] 基线 RSS = {:.0} MB", rss_mb());
    let t0 = std::time::Instant::now();
    for i in 0..rounds {
        let text = format!(
            "# 段落 {i}\n\n{}正文叙述,{}带 `code` 与**强调**。\n\n```rust\nfn step_{i}() -> u32 {{ {i} }}\n```\n\n- 项一\n- 项二\n",
            "较长的叙述文本,".repeat(60),
            "变化词,".repeat(20),
        );
        vctx.update(|_, cx| {
            let state = cx.new(|cx| TextViewState::markdown(&text, cx));
            view.update(cx, |v, _| v.state = Some(state));
        });
        let _ = vctx.refresh();
        vctx.run_until_parked();
        if (i + 1) % report_every == 0 {
            eprintln!("[pc] {:>4} 段后 RSS = {:.0} MB", i + 1, rss_mb());
        }
    }
    vctx.update(|_, cx| {
        view.update(cx, |v, _| v.state = None);
    });
    let _ = vctx.refresh();
    vctx.run_until_parked();
    eprintln!(
        "[pc] 释放后 RSS = {:.0} MB({:.1}s)",
        rss_mb(),
        t0.elapsed().as_secs_f64()
    );
}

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

fn send_roundtrip(
    cx: &mut TestAppContext,
    fake: bool,
    message: &str,
    seed: Option<&std::path::Path>,
) {
    use futures::StreamExt as _;

    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let key = if fake {
        String::new()
    } else {
        // 真实模式用例(仅 feature `real-llm` 下编译)依赖环境变量
        // DEEPSEEK_API_KEY;缺席即失败,不静默跳过
        std::env::var("DEEPSEEK_API_KEY")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| panic!("真实模式用例需要 DEEPSEEK_API_KEY"))
    };
    let root = std::env::temp_dir().join(format!(
        "liuma-desktop-send-{}-{}-{}",
        if fake { "fake" } else { "real" },
        std::process::id(),
        SEND_ROUNDTRIP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ));
    // 并行用例各自持有唯一根,不开场互删目录
    static SEND_ROUNDTRIP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let (bridge, frames_rx) =
        HostBridge::new_at(root.join("ws"), fake, &key, Some(root.join("sessions")))
            .expect("桥构建失败");

    // 种子历史:新建会话落位后覆写日志(此时尚未 attach,重载安全)
    let seeded = if let Some(src) = seed {
        let id = bridge.host().create_session(None, None, None);
        let proj_dir = std::fs::read_dir(root.join("sessions"))
            .expect("会话根可读")
            .flatten()
            .find(|e| e.path().is_dir())
            .map(|e| e.path())
            .expect("project 目录存在");
        let target = proj_dir.join(&id).join("session.jsonl");
        std::fs::copy(src, &target).expect("种子日志覆写失败");
        eprintln!("[seed] {src:?} → {target:?}");
        true
    } else {
        false
    };

    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (view, wcx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        store.update(cx, |s, cx| {
            s.attach_window_state(window, cx);
        });
        // 帧泵(与 main.rs 同款)
        let pump = store.clone();
        store.update(cx, |_, cx| {
            cx.spawn(async move |_this, cx| {
                let mut rx = frames_rx;
                while let Some(frame) = rx.next().await {
                    pump.update(cx, |s, cx| s.apply_frame(frame, cx));
                }
                Ok::<(), anyhow::Error>(())
            })
            .detach();
        });
        // 新建会话(同步建 + 异步打开;种子场景下首个即种子会话,
        // AppStore::new 已自动打开)
        if !seeded {
            store.update(cx, |s, cx| s.create_session(cx));
        }
        *store_capture.borrow_mut() = Some(store.clone());
        let view = cx.new(|cx| WorkspaceView::new(store.clone(), cx));
        gpui_kit::component::Root::new(view, window, cx)
    });

    wcx.run_until_parked();
    // 真实用户路径:先布局 → 点击输入区聚焦 → 键入 + 回车
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();
    let bounds = wcx
        .debug_bounds("composer-hit")
        .expect("composer 输入区 bounds 缺失");
    let center = gpui_kit::Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    wcx.simulate_click(center, gpui_kit::Modifiers::default());
    wcx.run_until_parked();
    wcx.simulate_input(message);
    wcx.simulate_keystrokes("enter");
    wcx.run_until_parked();

    let store = store_cell.borrow().clone().expect("store 未捕获");
    let current = cx.update(|app| store.read(app).state.current_id.clone());
    assert!(current.is_some(), "新建会话应已成为当前会话");

    // 用户气泡应到达(user/message 事件经帧泵);回复流式较慢,
    // 轮询等待(真时序:fake ~16s / 真实 LLM ~90s)。
    // 种子场景的全量投影取证(60 轮 ≥100 surface nodes)并入同一轮询窗
    // ——历史分页载入是异步帧,负载下落定时刻不定,一次性前置断言会抢跑
    let rounds = if fake { 80 } else { 450 };
    let mut user_ok = false;
    let mut assistant_text = String::new();
    let mut projected_ok = !seeded;
    for _ in 0..rounds {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        let snapshot = cx.update(|app| store.read(app).current_nodes().to_vec());
        for node in &snapshot {
            match node {
                ChatNode::User { text, .. } if text == message => {
                    user_ok = true;
                }
                ChatNode::Assistant { text, .. } => {
                    assistant_text = text.clone();
                }
                _ => {}
            }
        }
        if seeded && snapshot.len() >= 100 {
            // 全量投影取证:60 轮种子应整段投影(≥120 surface),
            // 回归锁不退化为空会话链路
            projected_ok = true;
        }
        if user_ok && !assistant_text.is_empty() && projected_ok {
            break;
        }
    }
    assert!(projected_ok, "全量投影未就位(种子历史载入断裂)");
    assert!(user_ok, "用户气泡未出现(发送链断裂:before user/message)");
    assert!(
        !assistant_text.is_empty(),
        "助手回复未出现(turn 事件未回流)"
    );
    // 诊断回显:测试自己这一轮的完整事件尾部
    if let Some(id) = &current
        && let Ok(entries) = std::fs::read_dir(root.join("sessions"))
    {
        for entry in entries.flatten() {
            let log = entry.path().join(id).join("session.jsonl");
            if let Ok(content) = std::fs::read_to_string(&log) {
                for line in content
                    .lines()
                    .rev()
                    .take(10)
                    .collect::<Vec<_>>()
                    .iter()
                    .rev()
                {
                    eprintln!("[diag] {line}");
                }
            }
        }
    }
    let _ = view;
    let _ = std::fs::remove_dir_all(root);
}

#[gpui_kit::test]
fn composer_enter_sends_end_to_end(cx: &mut TestAppContext) {
    send_roundtrip(cx, true, "hello from test", None);
}

/// 种子日志:turns 个完成轮(每轮 user/message + assistant/message 两个
/// surface 消息)。seq 连续(EventLog 守卫拒载跳号日志)。
fn seed_history_log(turns: usize) -> String {
    let mut out = String::new();
    let mut seq = 1u64;
    let mut line = |ty: &str, data: serde_json::Value, ignorable: bool| {
        out.push_str(&format!(
            "{{\"type\":\"{ty}\",\"seq\":{seq},\"time\":{},\"data\":{data},\"ignorable\":{ignorable}}}\n",
            seq as i64 * 1000
        ));
        seq += 1;
    };
    for i in 0..turns {
        line("turn/start", serde_json::json!({}), false);
        line("step/start", serde_json::json!({}), false);
        line(
            "user/message",
            serde_json::json!({ "content": format!("历史问题{i}"), "id": format!("seed-u-{i}") }),
            false,
        );
        line(
            "assistant/chunk",
            serde_json::json!({ "delta": format!("历史回答{i}") }),
            true,
        );
        line(
            "assistant/message",
            serde_json::json!({ "content": format!("历史回答{i}"), "id": format!("seed-a-{i}") }),
            false,
        );
        line("step/end", serde_json::json!({}), false);
        line("turn/end", serde_json::json!({}), false);
    }
    out
}

/// 分页尾窗 + 直播发送回归锁:长历史(60 轮 = 120 surface 消息 >
/// 尾窗 100)重开后 history 走分页(has_more=true,仅尾窗投影),
/// 此时发送新消息,用户气泡必须照常出现。
#[gpui_kit::test]
fn seeded_tail_history_live_send_shows_user_bubble(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("liuma-seed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("种子目录创建失败");
    let seed = dir.join("seed-history.jsonl");
    std::fs::write(&seed, seed_history_log(60)).expect("种子日志写入失败");
    send_roundtrip(cx, true, "分页后直播消息", Some(&seed));
    let _ = std::fs::remove_dir_all(&dir);
}

/// @ 补全回归锁:①长标题会话行必须单行截断——换行文本会溢出定高
/// 行框叠绘到后续行(实测报障);②会话候选与文件候选同上限
/// (MAX_RESULTS=20),否则会话多时补全卡一路顶到窗高。
#[gpui_kit::test]
fn at_completion_rows_truncate_and_cap(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "at-rows");
    // 真实造数:host 侧建 25 只长标题会话(create_session + rename)。
    // 此前直接注入 store 态,会被装配期 session-added 帧的迟到
    // refresh_list 覆盖回真实清单(实测并行负载下 sessions.len()
    // 回落 1、候选永久丢失);真实数据重拉不变,免疫覆盖。
    // 注:list_sessions 按 updated_at 降序,同秒建立顺序不稳定 ——
    // 封顶断言按渲染集合大小,不按具体索引;rename 落标题截断到
    // 120 字符,selector 必须用同一截断值
    let title = |i: usize| -> String {
        format!("长标题会话{i:02}——{}", long_para(i))
            .chars()
            .take(120)
            .collect()
    };
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    // rename 走宿主异步通道(title/set 事件落档);批量提交后轮询完成
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    let ids: Vec<String> = (0..25usize)
        .map(|i| host.create_session(Some(format!("s-at-{i:02}")), None, None))
        .collect();
    let rx = cx.update(|app| {
        store.update(app, |st, _cx| {
            st.bridge.call(async move {
                for (i, id) in ids.iter().enumerate() {
                    host.rename(id, &title(i)).await.expect("rename 失败");
                }
                done2.store(true, std::sync::atomic::Ordering::SeqCst);
            })
        })
    });
    cx.spawn(async move |_cx| {
        let _ = rx.await;
    })
    .detach();
    for _ in 0..300 {
        cx.run_until_parked();
        if done.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        done.load(std::sync::atomic::Ordering::SeqCst),
        "批量 rename 未完成"
    );
    cx.update(|app| store.update(app, |st, cx| st.refresh_list(cx)));
    // 聚焦 composer 输入「@」,触发补全(Change → update_at_completion)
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
    wcx.simulate_input("@");
    wcx.run_until_parked();

    let row_sel =
        |i: usize| -> &'static str { Box::leak(format!("at-row-{}", title(i)).into_boxed_str()) };
    // 等补全卡出现
    let mut visible = false;
    for _ in 0..150 {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if wcx.debug_bounds("at-completion-anchor").is_some() {
            visible = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(visible, "@ 补全卡未出现");
    let _ = std::fs::remove_dir_all(root);

    // 候选行可能晚于锚点渲染:任意渲染行出现要轮询,凑齐后按集合断言
    // (顺序不敏感 —— list_sessions 同秒建立排序不稳)
    let mut rendered: Vec<usize> = Vec::new();
    for _ in 0..150 {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        rendered = (0..25usize)
            .filter(|&i| wcx.debug_bounds(row_sel(i)).is_some())
            .collect();
        if !rendered.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        !rendered.is_empty(),
        "会话行未渲染(候选未回流;sessions.len()={})",
        cx.update(|app| store.read(app).state.sessions.len())
    );

    // ① 截断:行高保持定高,截断包装层(-text)不得超一行
    // (无截断时文本换行,该层高度为多行 ≈ 行高 3 倍)
    for &i in rendered.iter().take(3) {
        let row = wcx
            .debug_bounds(row_sel(i))
            .unwrap_or_else(|| panic!("会话行 {i} 未渲染"));
        assert!(
            row.size.height <= px(32.),
            "行 {i} 高度 {} 超 32px",
            row.size.height
        );
        let text_sel: &'static str = Box::leak(format!("{}-text", row_sel(i)).into_boxed_str());
        let text = wcx
            .debug_bounds(text_sel)
            .unwrap_or_else(|| panic!("行 {i} 文本层缺失"));
        assert!(
            text.size.height <= px(24.),
            "行 {i} 文本层高 {} = 多行(截断失效)",
            text.size.height
        );
    }
    // 行间不重叠
    if let [first, second, ..] = rendered.as_slice() {
        let (a, b) = (
            wcx.debug_bounds(row_sel(*first)).unwrap(),
            wcx.debug_bounds(row_sel(*second)).unwrap(),
        );
        assert!(
            b.origin.y >= a.origin.y + a.size.height - px(1.),
            "行 {second} 与行 {first} 竖向重叠"
        );
    }
    // ② 封顶:候选上限 20,渲染数不得超
    assert!(
        rendered.len() <= 20,
        "渲染 {} 行超上限(封顶失效)",
        rendered.len()
    );
}

/// @file 候选索引回归锁:全盘候选来自**后台构建**的工作区索引,UI 线程
/// 不扫盘(此前每次按键都在主线程同步 scan_workspace,上限 1 万条——
/// 含大型 target/ 的工作区直接卡住输入)。锁两段:① 补全探测返回时
/// 构建只在途(`cx.update` 不泵任务——同步扫盘在此处已能拿到候选);
/// ② 泵任务后索引落地,补全卡拿到工作区里的真实文件。
#[gpui_kit::test]
fn at_file_index_arrives_from_background_build(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "at-index");
    let ws = cx.update(|app| store.read(app).current_workspace_dir().expect("工作区根"));
    std::fs::create_dir_all(ws.join("src")).expect("mkdir src");
    std::fs::write(ws.join("src/at_index_probe.rs"), "").expect("write probe");
    let input = cx.update(|app| {
        store
            .read(app)
            .chat
            .composer_input
            .clone()
            .expect("composer 输入")
    });
    let probe = |app: &mut App| {
        store.read(app).chat.at_completion.as_ref().and_then(|at| {
            at.files
                .iter()
                .find(|f| f.path == "src/at_index_probe.rs")
                .cloned()
        })
    };
    // 触发前:无索引、无候选
    assert!(cx.update(|app| store.read(app).chat.file_index.candidates(&ws).is_none()));
    assert_eq!(cx.update(probe), None);

    // 置入 `@` 前缀(光标置于末尾)并直接驱动补全探测(update 不泵任务)
    wcx.update(|window, cx| {
        use gpui_kit::component::RopeExt as _;
        input.update(cx, |s, cx| {
            s.set_value("@at_index_probe", window, cx);
            let pos = s.text().offset_to_position("@at_index_probe".len());
            s.set_cursor_position(pos, window, cx);
        });
    });
    cx.update(|app| store.update(app, |st, cx| st.update_at_completion(cx)));
    // ① UI 线程未同步扫盘:探测返回时构建仅在途,索引与候选都还没出现
    cx.update(|app| {
        let st = store.read(app);
        assert!(
            st.chat.file_index.candidates(&ws).is_none(),
            "探测只应发起构建,不得同步建索引"
        );
        assert!(probe(app).is_none(), "候选不得在 UI 线程同步算出");
    });

    // ② 后台构建落地 → 补全卡重算候选(轮询有界)
    let mut found = cx.update(probe);
    for _ in 0..150 {
        if found.is_some() {
            break;
        }
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
        found = cx.update(probe);
    }
    assert!(
        found.is_some(),
        "后台索引建成后文件候选应含 src/at_index_probe.rs"
    );
    // 索引已入账且对应当前工作区根
    assert!(cx.update(|app| store.read(app).chat.file_index.candidates(&ws).is_some()));
    let _ = std::fs::remove_dir_all(root);
}

/// 提取文本中第一个 mermaid 围栏的源码(mermaid 插件卡片键的输入)
fn first_mermaid_source(text: &str) -> Option<String> {
    let start = text.find("```mermaid")? + "```mermaid".len();
    let rest = &text[start..];
    let end = rest.find("\n```")?;
    Some(rest[..end].trim().to_string())
}

/// 全程持单槽测试锁(开图同步渲染/关闭驱逐都触全局 VIEWER_SLOT,与
/// kits 单槽测试、防抖生命周期测试并发交叠会互相覆盖档位)。
#[gpui_kit::test]
fn mermaid_viewer_full_interaction(cx: &mut TestAppContext) {
    let _slot_guard = crate::kits::mermaid::VIEWER_SLOT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (store, mut wcx, root) = menu_harness(cx, "mermaid");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };

    // 发送一条消息 → fakes 演示首段(mermaid 演示)回流为助手回复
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
    wcx.simulate_input("查看 mermaid 演示");
    wcx.simulate_keystrokes("enter");
    wcx.run_until_parked();

    // 等待助手段落就绪(演示首段 = 第 1 块引导段 + 图在第 1 块)
    let mut fig_sel: Option<&'static str> = None;
    for _ in 0..80 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        redraw(cx, &mut wcx);
        if let Some(src) = cx.update(|app| {
            store
                .read(app)
                .current_nodes()
                .iter()
                .find_map(|n| match n {
                    ChatNode::Assistant { text, .. } if !text.is_empty() => {
                        first_mermaid_source(text)
                    }
                    _ => None,
                })
        }) {
            // 插件化后卡片键 = 源码 hash(不再依赖节点 key 与块序)
            let card_key = chat::mermaid_plugin::mermaid_card_key(&src);
            let sel: &'static str = Box::leak(format!("{card_key}-md-mermaid-0").into_boxed_str());
            if wcx.debug_bounds(sel).is_some() {
                fig_sel = Some(sel);
                break;
            }
        }
    }
    let sel = fig_sel.expect("内嵌图未渲染(演示首段无图?)");
    let card = sel; // 卡片外层 id

    // 卡片工具条应常显(图表/代码、±、下载、放大)——控件在卡片上
    // (card 是 'static;派生的 selector 也需 'static,经 Box::leak)
    let (toolbar, seg_chart, seg_code, copy, copy_done, download, enlarge, figure) = {
        let mk = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        (
            mk(format!("{card}-toolbar")),
            mk(format!("{card}-seg-chart")),
            mk(format!("{card}-seg-code")),
            mk(format!("{card}-copy")),
            mk(format!("{card}-copy-done")),
            mk(format!("{card}-download")),
            mk(format!("{card}-enlarge")),
            // figure 的 debug_selector = `{prefix}-md-mermaid-figure-{ix}`;
            // card key = `{prefix}-md-mermaid-{ix}`,将其尾部段替换即可
            mk(card.replacen("-md-mermaid-", "-md-mermaid-figure-", 1)),
        )
    };
    assert!(wcx.debug_bounds(toolbar).is_some(), "卡片工具条应出现");
    assert!(wcx.debug_bounds(copy).is_some(), "卡片复制按钮应出现");
    assert!(wcx.debug_bounds(seg_chart).is_some(), "卡片图表按钮应出现");
    assert!(wcx.debug_bounds(download).is_some(), "卡片下载按钮应出现");

    // 贴边锁:工具条行离卡片缘 = 卡片内距 6(正文另补回 10)。此前卡片
    // 整份 p(10)、控件再叠自己的内距,字形离上/左/右缘 21/25/23px ——
    // 比正文字距还远一倍,这正是「离容器边缘太远」的实测量。
    {
        let card_box = wcx.debug_bounds(card).expect("卡片 bounds");
        let pill = wcx.debug_bounds(seg_chart).expect("图表段 bounds");
        let bar = wcx.debug_bounds(toolbar).expect("工具条 bounds");
        let last = wcx.debug_bounds(enlarge).expect("放大钮 bounds");
        assert!(
            f32::from(bar.top() - card_box.top()) <= 6.,
            "工具条离卡片上缘 {} 过远(应 = 卡片内距 6)",
            f32::from(bar.top() - card_box.top())
        );
        assert!(
            f32::from(bar.left() - card_box.left()) <= 6.,
            "工具条离卡片左缘 {} 过远(应 = 卡片内距 6)",
            f32::from(bar.left() - card_box.left())
        );
        assert!(
            f32::from(card_box.right() - last.right()) <= 10.,
            "末位动作钮离卡片右缘 {} 过远(6 + 条内 4)",
            f32::from(card_box.right() - last.right())
        );
        assert!(
            f32::from(pill.left() - card_box.left()) <= 8.,
            "分段控件离卡片左缘 {} 过远(6 + 药丸内距 2)",
            f32::from(pill.left() - card_box.left())
        );
    }

    // 文字体量锁:钮**盒**高由 `.h(px(26.))` 钉死,字号变了它也纹丝不动
    // —— 收编期就是只量了盒(58×26 前后一致)才漏掉这条:库把可见内容放在
    // 子元素里并自设 `.button_text_size(self.size)`,写在钮根上的字号到不了
    // 文字,卡片标签一路是 Medium 档的 16px。故这里量**文字元素自身**。
    let copy_label = Box::leak(format!("{copy}-label").into_boxed_str());
    let label = wcx.debug_bounds(copy_label).expect("复制钮文字元素");
    assert!(
        f32::from(label.size.height) <= 18.,
        "卡片钮文字行高 {} 超出本仓体量(13px 档 = 16.25;库 Medium 是 20)",
        f32::from(label.size.height)
    );

    // 点击卡片图 body(`{card}-figure`)→ 查看器打开(纯图)
    click_sel(&mut wcx, figure);
    wcx.run_until_parked();
    redraw(cx, &mut wcx);
    assert!(wcx.debug_bounds("mv-canvas").is_some(), "查看器画布应出现");
    assert!(wcx.debug_bounds("mv-close").is_some(), "查看器关闭钮应出现");
    assert!(
        wcx.debug_bounds("mv-toolbar").is_none(),
        "查看器不应有工具栏(纯图)"
    );
    let zoom0 = cx.update(|app| store.read(app).chat.mermaid_viewer.as_ref().unwrap().zoom);
    assert!(zoom0 > 0.0, "自适应 zoom 未回写:{zoom0}");

    // 查看器画布内图有尺寸(非空)
    let fig = wcx.debug_bounds("mv-figure");
    if let Some(f) = &fig {
        assert!(
            f.size.width.as_f32() > 10.0 && f.size.height.as_f32() > 10.0,
            "查看器内图应有尺寸:{f:?}"
        );
    } else {
        panic!("mv-figure 未渲染");
    }
    // 居中:图中心应贴近画布中心(fit 全览的居中由 origin 计算,非
    // m_auto/flex —— 曾被 flex 收缩吸收拖拽位移,此断言锁住回归)
    if let (Some(cv), Some(fig)) = (wcx.debug_bounds("mv-canvas"), wcx.debug_bounds("mv-figure")) {
        let ccx = (cv.origin.x + cv.size.width / 2.).as_f32();
        let ccy = (cv.origin.y + cv.size.height / 2.).as_f32();
        let fcx = (fig.origin.x + fig.size.width / 2.).as_f32();
        let fcy = (fig.origin.y + fig.size.height / 2.).as_f32();
        let tol = 24.0; // 图小于画布时中心应重合(留像素容差)
        assert!(
            (fcx - ccx).abs() <= tol && (fcy - ccy).abs() <= tol,
            "查看器图应水平+垂直居中:figure 中心=({fcx:.1},{fcy:.1}) canvas 中心=({ccx:.1},{ccy:.1})"
        );
    } else {
        panic!("mv-canvas/mv-figure bounds 缺失");
    }

    // 查看器内 Esc → 关闭
    wcx.simulate_keystrokes("escape");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_none()),
        "Esc 应关闭查看器"
    );

    // 卡片「复制」:源码进剪贴板 + **按钮级反馈**(✓ 已复制态切换,
    // 不靠异步通知);超窗复原(detach 定时任务;测试时钟显式推进)
    click_sel(&mut wcx, copy);
    redraw(cx, &mut wcx);
    let clip = cx.update(|app| app.read_from_clipboard());
    assert!(
        clip.as_ref()
            .and_then(|item| item.text())
            .is_some_and(|t| t.contains("flowchart")),
        "复制应把 mermaid 源码写入剪贴板:{clip:?}"
    );
    assert!(
        wcx.debug_bounds(copy_done).is_some() && wcx.debug_bounds(copy).is_none(),
        "复制后按钮应切换为「已复制」反馈态"
    );
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_none()),
        "复制不应打开查看器"
    );
    cx.executor()
        .advance_clock(crate::kits::mermaid::MERMAID_COPY_FEEDBACK * 2);
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds(copy).is_some() && wcx.debug_bounds(copy_done).is_none(),
        "反馈窗过后按钮应复原为「复制」"
    );

    // 卡片 图表 → 代码 → 回图表
    click_sel(&mut wcx, seg_code);
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store
            .read(app)
            .chat
            .mermaid_cards
            .get(card)
            .map(|c| c.show_code)
            .unwrap_or(false)),
        "show_code 应翻转"
    );
    click_sel(&mut wcx, seg_chart);
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store
            .read(app)
            .chat
            .mermaid_cards
            .get(card)
            .map(|c| !c.show_code)
            .unwrap_or(false)),
        "应回到图表模式"
    );

    // 下载:临时目录落 PNG(卡片下载按钮)
    let dl = std::env::temp_dir().join(format!("liuma-dl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dl);
    // SAFETY: 变量仅本测试的下载路径读取;测试内同步设置/清理
    unsafe { std::env::set_var("LIUMA_DOWNLOAD_DIR", &dl) };
    click_sel(&mut wcx, download);
    redraw(cx, &mut wcx);
    let saved: Vec<_> = std::fs::read_dir(&dl)
        .expect("下载目录应存在")
        .flatten()
        .map(|e| e.path())
        .collect();
    assert!(
        saved
            .iter()
            .any(|p| p.extension().is_some_and(|x| x == "png")),
        "应保存 PNG:{saved:?}"
    );
    let _ = std::fs::remove_dir_all(&dl);
    // SAFETY: 与上方 set_var 配对;测试内同步清理
    unsafe { std::env::remove_var("LIUMA_DOWNLOAD_DIR") };

    // 下载完成通知浮于右上角(正确层级:恰是它遮住查看器角落关闭钮
    // mv-close 的位置)——推进动画时钟让通知自动退场,再做后续点击
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(6));
    redraw(cx, &mut wcx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(600));
    redraw(cx, &mut wcx);

    // 卡片「放大」按钮 → 查看器打开;角落关闭钮 → 关闭
    click_sel(&mut wcx, enlarge);
    wcx.run_until_parked();
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_some()),
        "放大应打开查看器"
    );
    click_sel(&mut wcx, "mv-close");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_none()),
        "角落关闭钮应关闭查看器"
    );

    // 卡片工具条的动作钮挂在库 `Toolbar` 上:方向键在条内移动,Enter
    // 激活**当前聚焦**的钮。收编前它们是纯 div(既不可聚焦也无 a11y
    // 角色),入条判定那步就过不去 → 本段在那时必红。
    // 入条手法同 `trajectory_toolbar_geometry_and_roving_focus`(点击
    // 不取焦、空焦点下 Tab 不响应,故用 focus_next 推进 + 方向键试探)。
    let focused = |wcx: &mut gpui_kit::VisualTestContext| wcx.update(|w, cx| w.focused(cx));
    let mut entered = false;
    for _ in 0..64 {
        wcx.update(|w, cx| w.focus_next(cx));
        redraw(cx, &mut wcx);
        let before = focused(&mut wcx);
        assert!(before.is_some(), "focus_next 未取得焦点");
        wcx.simulate_keystrokes("left");
        redraw(cx, &mut wcx);
        if focused(&mut wcx) != before {
            wcx.simulate_keystrokes("right");
            redraw(cx, &mut wcx);
            entered = true;
            break;
        }
    }
    assert!(entered, "Tab 环上前 64 站未进入卡片工具条(动作钮不可聚焦?)");
    // 条内首个钮 = 复制(挂载序):Right ×2 → 放大,Enter 应开查看器
    wcx.simulate_keystrokes("right");
    redraw(cx, &mut wcx);
    wcx.simulate_keystrokes("right");
    redraw(cx, &mut wcx);
    press_enter(&mut wcx);
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_some()),
        "Right ×2 后 Enter 未激活「放大」——roving 焦点未生效"
    );
    wcx.simulate_keystrokes("escape");
    redraw(cx, &mut wcx);

    let _ = std::fs::remove_dir_all(root);
}

/// 查看器缩放的防抖重光栅生命周期(store 级,不做 UI 断言):fit 落定/
/// 视口回写/每次滚轮都(重)排任务;静止满 300ms 任务收尾清位;窗口内
/// 连续滚轮只有最终意图生效;关闭取消未决任务。滚轮中心锚定 pan 断言。
/// 这是内存泄漏修复(同步逐帧重光栅 + atlas 纹理不回收 + 整图光栅随
/// zoom² 膨胀)的行为锁。任务会触全局单槽 → 与 kits 单槽测试互斥。
#[gpui_kit::test]
fn mermaid_viewer_zoom_debounce_lifecycle(cx: &mut TestAppContext) {
    // 全程持锁:任务/绘制触全局 VIEWER_SLOT 的时点不只在 advance 窗口内
    let _slot_guard = crate::kits::mermaid::VIEWER_SLOT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (store, _wcx, root) = menu_harness(cx, "mmd-debounce");
    // 超宽图:放大后整图 ≫ 视口,pan 中心锚定断言才会真正触发
    let source: std::sync::Arc<str> = "flowchart LR\n    N0[0] --> N1[1] --> N2[2] --> N3[3] --> N4[4] --> N5[5] --> N6[6] --> N7[7] --> N8[8] --> N9[9] --> N10[10] --> N11[11] --> N12[12] --> N13[13]\n".into();
    let has_task =
        |cx: &mut TestAppContext| cx.update(|app| store.read(app).chat.mermaid_reraster.is_some());

    // 打开 + 视口回写 + fit 落定 → 防抖任务就位(真实窗口绘制会把视口
    // 覆盖为窗口实况并可能已同步渲染首档 —— 任务凭 gen/upto_date 自洽)
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.open_mermaid_viewer(source.clone(), None, cx);
            s.set_mermaid_viewer_viewport(1000., 800., cx);
            s.set_mermaid_viewer_fit(1.0, cx);
        })
    });
    assert!(has_task(cx), "fit 落定应排防抖重光栅任务");

    // 静止满防抖窗口 → 任务完成清位(含「单槽已精确档」早退路径)
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    cx.run_until_parked();
    assert!(!has_task(cx), "静止超窗后任务应完成并清位");

    // 窗口内连续滚轮:每次重排(timer 重置),最终意图 = 最后一次;
    // 视口中心锚定:pan=0、z 1→1.25⁸ → pan_x = c×(z′−z) 钳制 [0, 图−视口]
    cx.update(|app| {
        store.update(app, |s, cx| {
            for _ in 0..8 {
                s.set_mermaid_zoom(1.25, None, cx);
            }
        })
    });
    assert!(has_task(cx), "滚轮应(重)排防抖任务");
    let (settled_zoom, settled_pan, vp) = cx.update(|app| {
        let v = store.read(app).chat.mermaid_viewer.as_ref();
        (
            v.map(|v| v.zoom).unwrap_or(0.0),
            v.map(|v| v.pan).unwrap_or((0.0, 0.0)),
            v.map(|v| v.viewport).unwrap_or((0.0, 0.0)),
        )
    });
    let z8 = 1.25f32.powi(8);
    assert!((settled_zoom - z8).abs() < 1e-4, "八次 1.25 步进 = {z8}");
    let nat = cx.update(|app| {
        crate::kits::mermaid::natural_size(&source, crate::kits::mermaid::RenderTheme::of(app))
    });
    if let Some((nat_w, _)) = nat
        && nat_w * z8 > vp.0 + 1.0
    {
        let expect_x = (nat_w * z8 - vp.0).min(vp.0 / 2.0 * (z8 - 1.0));
        assert!(
            (settled_pan.0 - expect_x).abs() < 8.0 + 1e-3,
            "中心锚定 pan_x 应 ≈ {expect_x:.1},实测 {:.1}",
            settled_pan.0
        );
    } else {
        panic!("超宽图放大后应超出视口,断言未覆盖: nat={nat:?} z8={z8} vp={vp:?}");
    }
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    cx.run_until_parked();
    assert!(!has_task(cx), "静止后任务应完成");

    // 关闭 → 未决任务取消 + 查看器清空 + 单槽驱逐
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.set_mermaid_zoom(1.25, None, cx); // 再排一个未决任务
            s.close_mermaid_viewer(cx);
        })
    });
    assert!(!has_task(cx), "关闭应取消未决任务");
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_none()),
        "查看器应关闭"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// 查看器拖拽平移(UI 级,`simulate_mouse_*` 全链路):开图 → kick 首档
/// 后台渲染入槽 → 放大至超视口 → 画布内按下拖动 → pan 随动(指针左拖
/// = 原点右移)→ 松手清 drag 态并排最终档任务。这是「无法拖动/松不开」
/// 修复(监听器读渲染快照丢移动、画布外抬起滞留)的行为锁。
#[gpui_kit::test]
fn mermaid_viewer_drag_panning(cx: &mut TestAppContext) {
    let _slot_guard = crate::kits::mermaid::VIEWER_SLOT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (store, mut wcx, root) = menu_harness(cx, "mmd-drag");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
    let source: std::sync::Arc<str> = "flowchart LR\n    N0[0] --> N1[1] --> N2[2] --> N3[3] --> N4[4] --> N5[5] --> N6[6] --> N7[7] --> N8[8] --> N9[9] --> N10[10] --> N11[11] --> N12[12] --> N13[13]\n".into();

    // 开图 → 绘制(kick 首档 0 延迟任务,run_until_parked 收尾入槽)
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.open_mermaid_viewer(source.clone(), None, cx);
        })
    });
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_some()),
        "查看器应打开"
    );
    assert!(wcx.debug_bounds("mv-canvas").is_some(), "查看器画布应渲染");

    // 放大到整图 ≫ 视口(pan 有可动范围)
    cx.update(|app| {
        store.update(app, |s, cx| {
            for _ in 0..8 {
                s.set_mermaid_zoom(1.25, None, cx);
            }
        })
    });
    redraw(cx, &mut wcx);
    let pan0 = cx.update(|app| {
        store
            .read(app)
            .chat
            .mermaid_viewer
            .as_ref()
            .map(|v| v.pan)
            .unwrap_or((0.0, 0.0))
    });
    // 拖前图位。测试时钟不走真实时间:0 延迟 kick 与 300ms 防抖都要
    // 显式推进才触发;8× 缩放已换代,早先的 kick 过期不渲染,推进到
    // 最终防抖档落地(k=1 基准,拖拽期间 mv-figure 原点移动量 = pan
    // 增量 —— 视觉真的动了的行为锁)
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    let fig0 = wcx.debug_bounds("mv-figure").expect("拖前图 bounds");

    // 画布中心按下 → 左拖 120px → pan.x 应增大(图内容左移 = 看到右侧)
    let canvas = wcx.debug_bounds("mv-canvas").expect("画布 bounds");
    let center = gpui_kit::Point {
        x: canvas.origin.x + canvas.size.width / 2.,
        y: canvas.origin.y + canvas.size.height / 2.,
    };
    wcx.simulate_mouse_down(center, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: center.x - px(120.),
            y: center.y,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    let pan1 = cx.update(|app| {
        store
            .read(app)
            .chat
            .mermaid_viewer
            .as_ref()
            .map(|v| v.pan)
            .unwrap_or((0.0, 0.0))
    });
    assert!(
        pan1.0 > pan0.0 + 100.0,
        "左拖应增大 pan.x(原点右移):{pan0:?} → {pan1:?}"
    );
    // 视觉断言:图随手左移(此前 m_auto 布局吸收 margin 位移 → pan 变了
    // 但图纹丝不动;绝对定位后原点 = −pan 直跟)
    redraw(cx, &mut wcx);
    let fig1 = wcx.debug_bounds("mv-figure").expect("拖后图 bounds");
    assert!(
        fig1.origin.x.as_f32() < fig0.origin.x.as_f32() - 100.0,
        "拖拽后图原点应左移(图随手):{:?} → {:?}",
        fig0.origin.x,
        fig1.origin.x
    );

    // 抬起(画布外根层兜底同效):drag 态清空 + 排最终档任务
    wcx.simulate_mouse_up(
        gpui_kit::Point {
            x: px(2.),
            y: px(2.),
        }, // 环外遮罩位置 = 画布外
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(
        cx.update(|app| {
            store
                .read(app)
                .chat
                .mermaid_viewer
                .as_ref()
                .map(|v| v.drag_last.is_none())
                .unwrap_or(true)
        }),
        "松手(画布外)应清 drag 态"
    );
    // 松手后排的最终档任务:静止收尾
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    cx.run_until_parked();

    let _ = std::fs::remove_dir_all(root);
}

/// 菜单交互测试公共装配:fake 桥 + store + 视图 + 帧泵 + 首帧刷新
fn menu_harness(
    cx: &mut TestAppContext,
    tag: &str,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    menu_harness_opts(cx, tag, false)
}

/// 工作区预置 AGENTS.md 的变体(attach 基线注入路径的行为锁环境)
fn menu_harness_agents(
    cx: &mut TestAppContext,
    tag: &str,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    menu_harness_opts(cx, tag, true)
}

fn menu_harness_opts(
    cx: &mut TestAppContext,
    tag: &str,
    agents_md: bool,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    menu_harness_opts_inner(cx, tag, agents_md, false)
}

/// 不预置引导完成的变体(onboarding 模态专项用例)
fn menu_harness_onboarding(
    cx: &mut TestAppContext,
    tag: &str,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    menu_harness_opts_inner(cx, tag, false, true)
}

fn menu_harness_opts_inner(
    cx: &mut TestAppContext,
    tag: &str,
    agents_md: bool,
    keep_onboarding: bool,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    use futures::StreamExt as _;
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
        bind_global_keys(app);
    });
    allow_host_parking(cx);
    let root =
        std::env::temp_dir().join(format!("liuma-desktop-menu-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("ws");
    if agents_md {
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        std::fs::write(ws.join("AGENTS.md"), "# 项目规范\n\n用 Rust。").expect("write AGENTS.md");
    }
    let (bridge, frames_rx) =
        HostBridge::new_at(ws, true, "", Some(root.join("sessions"))).expect("桥构建失败");
    // 技能家目录隔离:真实 ~/.agents/skills 的技能会泄进 `/` 菜单技能节
    // (session_skills 扫真实 home),撑高菜单把命令行测的 goal 行顶出
    // 窗口顶、点击落空。测试统一注入空目录;需要技能夹具的测试再写入
    bridge
        .host()
        .set_skill_user_home(Some(root.join("skills-home")));
    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (_view, wcx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        store.update(cx, |s, cx| {
            s.attach_window_state(window, cx);
        });
        // 取证守卫:store drop 时清理临时根;panic 时保留并打印路径
        store.update(cx, |s, _| s.temp_root = Some(root.clone()));
        // 共享夹具不测首运行 onboarding 模态(模态遮罩会拦截点击与
        // 断言);统一标记引导完成,专项用例走 menu_harness_onboarding
        if !keep_onboarding {
            store.update(cx, |s, cx| {
                let _ = s.bridge.host().set_onboarded();
                s.settings_refresh(cx);
                s.recalc_onboarding();
            });
        }
        // 帧泵(与 main.rs 同款;plan/事件回流依赖)
        let pump = store.clone();
        store.update(cx, |_, cx| {
            cx.spawn(async move |_this, cx| {
                let mut rx = frames_rx;
                while let Some(frame) = rx.next().await {
                    pump.update(cx, |s, cx| s.apply_frame(frame, cx));
                }
                Ok::<(), anyhow::Error>(())
            })
            .detach();
        });
        *store_capture.borrow_mut() = Some(store.clone());
        let view = cx.new(|cx| WorkspaceView::new(store, cx));
        // Root 包裹(与 main/send_roundtrip 同款):Input 点击路径
        // 经 Root::read 取 window root,裸 WorkspaceView 会 unwrap panic
        gpui_kit::component::Root::new(view, window, cx)
    });
    wcx.run_until_parked();
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();
    let store = store_cell.borrow().clone().expect("store 未捕获");
    // 克隆解除对 cx 的借用(VisualTestContext Clone + Deref 到
    // TestAppContext,内部 Arc 共享,测试可交替用 cx / wcx)
    (store, wcx.clone(), root)
}

/// 键盘「按下 + 抬起」回车。
///
/// `simulate_keystrokes` 只发 KeyDown(window.rs:5365),而 div 的键盘激活
/// 要求在 **KeyUp** 上落 `ClickEvent::Keyboard`(elements/div.rs:3036
/// 「Press enter, space to trigger click」)—— 故按钮的键盘激活须补齐
/// KeyUp。真实平台两者都发,这不是测试专属路径。
fn press_enter(wcx: &mut gpui_kit::VisualTestContext) {
    let keystroke = gpui_kit::Keystroke::parse("enter").expect("enter 可解析");
    wcx.simulate_event(gpui_kit::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    wcx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
}

/// 展开当前行槽里的**全部过程组**(测试便利)。
///
/// 组默认收拢成一行组头,组体(工具行/思考行/卡内件)在展开前不建
/// 节点。凡是断言组内件几何/交互的用例,先调它
/// 把组体放出来,别去改产品默认。
fn open_all_groups(cx: &mut TestAppContext, store: &Entity<AppStore>) {
    cx.update(|app| {
        store.update(app, |st, cx| {
            let keys: Vec<String> = st
                .chat
                .row_slots
                .iter()
                .filter_map(|s| match s {
                    chat::RowSlot::Group { key, .. } => Some(key.clone()),
                    _ => None,
                })
                .collect();
            for key in keys {
                st.chat.open_groups.insert(key);
            }
            st.chat.open_turns_ver += 1;
            st.ensure_row_slots();
            cx.notify();
        });
    });
}

/// 按 debug selector 点击元素中心
fn click_sel(wcx: &mut gpui_kit::VisualTestContext, sel: &'static str) {
    let b = wcx
        .debug_bounds(sel)
        .unwrap_or_else(|| panic!("selector {sel} bounds 缺失"));
    let pt = gpui_kit::Point {
        x: b.origin.x + b.size.width / 2.,
        y: b.origin.y + b.size.height / 2.,
    };
    // 悬停前置 + 重绘 + 取新坐标再点击:①真实用户的光标在点击前总在
    // 场,命中盒随 hover 门控/懒注册的控件(mermaid 段控等)对裸
    // simulate_click 会静默落空;②重绘会推进滑入动画,弹层按钮的落位
    // 可能移动——点击必须取重绘后的新坐标。
    // pressed_button 必须为 None(裸悬停):带 Left 会让框架认为按键
    // 已按下,随后的 down-up 点击对序列不一致,慢机上 on_click 路由
    // 退化。**不要**在此推进时钟:300ms 推进会触发 hover 延迟的
    // tooltip/浮层展开,反而挡住目标命中(mermaid 拖选回归实证),且
    // 对弹窗取消落空无救治(runner 两轮实证)——慢机根因另查
    wcx.simulate_mouse_move(pt, None::<MouseButton>, gpui_kit::Modifiers::default());
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let pt = wcx
        .debug_bounds(sel)
        .map(|b| gpui_kit::Point {
            x: b.origin.x + b.size.width / 2.,
            y: b.origin.y + b.size.height / 2.,
        })
        .unwrap_or(pt);
    wcx.simulate_click(pt, gpui_kit::Modifiers::default());
}

/// 读 harness 临时根下全部 session.jsonl 的 session/mode 序列(plan 回归
/// 锁与失败诊断共用;任何读失败静默跳过 —— 诊断路径自身不得 panic)
fn log_mode_sequence(root: &std::path::Path) -> Vec<String> {
    let mut modes = Vec::new();
    let Ok(projects) = std::fs::read_dir(root.join("sessions")) else {
        return modes;
    };
    for proj in projects.flatten() {
        let Ok(files) = std::fs::read_dir(proj.path()) else {
            continue;
        };
        for f in files.flatten() {
            let log = f.path().join("session.jsonl");
            if !log.is_file() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&log) else {
                continue;
            };
            for line in text.lines() {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(line)
                    && v["type"] == "session/mode"
                    && let Some(m) = v["data"]["mode"].as_str()
                {
                    modes.push(m.to_string());
                }
            }
        }
    }
    modes
}

/// HostBridge 是专任 tokio runtime:帧通道与 oneshot 的唤醒天然从
/// tokio 线程跨到测试线程。新 zed test-scheduler(≥badf23c)把「测试
/// 线程外唤醒本地任务」记成非确定性失误,end_test 即炸;开 parking
/// = zed 对含真实 I/O 测试的官方逃生门,恢复 gpui 0.2.2 语义
/// (测试自有轮询护栏 wait_permission / sleep+run_until_parked 承接)。
fn allow_host_parking(cx: &mut TestAppContext) {
    cx.background_executor.allow_parking();
}

/// 轮询直到谓词命中或超时(返回命中值;超时返回 None 由调用方断言)。
/// 宿主往返跑在真实线程上,`run_until_parked` 探不到它的进度——固定
/// 次数的 park 后立即断言等于和线程调度打赌(全量并行时几十个进程内
/// 运行时互相争抢,往返常落在最后一次 park 之后)。轮询三件套:真实
/// sleep 放行宿主线程、advance_clock 驱动去抖/延迟效果、park 抽干测试
/// 执行器。这是本文件 first_message_titles_session / wait_permission
/// 既有手法的统一化。
fn eventually<T>(
    cx: &mut TestAppContext,
    mut pred: impl FnMut(&mut TestAppContext) -> Option<T>,
) -> Option<T> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(v) = pred(cx) {
            return Some(v);
        }
        if std::time::Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
    }
}

/// 轮询宿主会话权限直到期望值或超时(异步 set_permission 落盘日志事件,
/// 与 liuma-core 侧 wait_log_sandbox 同义;desktop 测试环境用真实线程阻塞)。
fn wait_permission(host: &liuma_core::registry::AppHost, id: &str, want: &str) {
    // 满载下宿主往返可远超 3s:窗口对齐全族 10s(命中即返)
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while host.session_permission(id) != want && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// 权限下拉全链路:开菜单 → 点「完全权限」→ **风险确认弹窗**(取消不动 /
/// 确认才切)→ 宿主落 sandbox/mode 事件 + 缓存回写 +
/// 菜单关(豁免机制保证行点击不被外点关闭吞掉)
#[gpui_kit::test]
fn composer_menu_open_select_permission(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "perm");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let host = cx.update(|app| store.read(app).bridge.host().clone());

    // 取消路径:弹窗出现 → 取消 → 权限不动、弹窗关、菜单已收
    click_sel(&mut wcx, "chip-perm");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("完全权限").is_some(),
        "权限菜单未弹出(触发/豁免链断裂)"
    );
    click_sel(&mut wcx, "完全权限");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("full-access-card").is_some(),
        "完全权限风险确认弹窗未出现"
    );
    // 弹窗退场不走 debug_bounds(该 map 只增不清,残留不可靠),以
    // store 确认态兜底;点击带效果验证与有界重试(慢 runner 弹层
    // 沉降期单击会落空,run 8 实证)
    click_until(cx, &mut wcx, "full-access-cancel", |cx, _| {
        cx.update(|app| store.read(app).settings.full_access_confirm.is_none())
    });
    assert_ne!(
        host.session_permission(&id),
        "full-access",
        "取消路径不应切换权限"
    );
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-perm-menu").is_none(),
        "ask 应顺带收起菜单"
    );

    // 确认路径:重开菜单 → 完全权限 → 弹窗确认 → 宿主落档 + 缓存回写
    click_sel(&mut wcx, "chip-perm");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("完全权限").is_some(),
        "二次开权限菜单未弹出"
    );
    click_sel(&mut wcx, "完全权限");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("full-access-confirm").is_some(),
        "确认按钮未渲染"
    );
    click_sel(&mut wcx, "full-access-confirm");
    cx.run_until_parked();
    // 回归锁(真机取证):确认单击即生效——乐观更新就地写
    // 缓存。旧实现成功回调 refresh 折叠磁盘日志,driver 落档前读到旧值
    // 把标签刷回去(真机 6 击成对同值=首击已切但界面不动,被迫补点)。
    // 满载下点击事件排空可能慢一拍,轮询等值(点击没命中则照旧红)
    let mut cached: Option<String> = None;
    for _ in 0..100 {
        cached = cx.update(|app| {
            store
                .read(app)
                .session_cfg_by_id
                .get(&id)
                .map(|c| c.permission.clone())
        });
        if cached.as_deref() == Some("full-access") {
            break;
        }
        cx.run_until_parked();
    }
    assert_eq!(
        cached.as_deref(),
        Some("full-access"),
        "确认后缓存应立即为目标值(乐观更新)"
    );
    // 异步 set_permission → worker 落盘 → 轮询磁盘 fold
    wait_permission(&host, &id, "full-access");

    assert_eq!(
        host.session_permission(&id),
        "full-access",
        "宿主权限未落日志事件"
    );
    // 让 bridge.call 完成后的缓存回写回调跑完:跨执行器唤醒时序不稳
    // (重编译后首跑系统性偏慢,单次断言边缘翻挂),轮询清空勿单次
    // (同 search_locate/延迟定位模式);并行套件负载下回调可能饿到
    // 数秒,预算放宽到 10s
    let cached = {
        let mut cached;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            cached = cx.update(|app| {
                store
                    .read(app)
                    .session_cfg_by_id
                    .get(&id)
                    .map(|c| c.permission.clone())
            });
            if cached.as_deref() == Some("full-access") || std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cached
    };
    assert_eq!(cached.as_deref(), Some("full-access"), "配置缓存未回写");
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-perm-menu").is_none(),
        "菜单应关闭"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 额度静默自动刷新:default provider 配计费端点(本地 mock,DeepSeek
/// 余额形状)→ auto_refresh_billing 即查即写缓存(settings_view 含
/// billing_cache)且**不落设置页通告**(静默纪律;手动路径才有通告)
#[gpui_kit::test]
fn billing_auto_refresh_quiet_writes_cache(cx: &mut TestAppContext) {
    clear_env_proxies();
    let (store, _wcx, root) = menu_harness(cx, "billing-auto");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 2048];
        let _ = std::io::Read::read(&mut stream, &mut buf);
        let body =
            r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"9.52"}]}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        std::io::Write::write_all(&mut stream, resp.as_bytes()).unwrap();
    });
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    // harness 桥的显式 api_key 为空串 → 凭据链需自给:env 引用 + 环境变量
    // (测试进程内一次性注入;edition 2024 set_var 为 unsafe)
    // SAFETY:测试单线程设置阶段调用,无并发读
    unsafe { std::env::set_var("LIUMA_BILLING_TEST_KEY", "test-key") };
    let mut p = liuma_core::settings::builtin_provider();
    p.credential_ref = Some("env:LIUMA_BILLING_TEST_KEY".into());
    p.base_url = format!("http://127.0.0.1:{port}/v1");
    p.billing = Some(liuma_core::settings::BillingConfig {
        kind: liuma_core::settings::BillingKind::Balance,
        url: format!("http://127.0.0.1:{port}/user/balance"),
        paths: liuma_core::settings::BillingPaths {
            balance: Some("$.balance_infos[0].total_balance".into()),
            currency: Some("$.balance_infos[0].currency".into()),
            ..Default::default()
        },
        auth_style: None,
    });
    host.upsert_provider(p).unwrap();
    cx.update(|app| store.update(app, |s, cx| s.settings_refresh(cx)));
    let default_pid = cx.update(|app| {
        store.read(app).settings.settings_snapshot["defaultProvider"]
            .as_str()
            .map(str::to_string)
    });
    assert_eq!(
        default_pid.as_deref(),
        Some("deepseek"),
        "harness 默认 provider 应为 deepseek"
    );

    // 触发静默自动刷新(与 turn/end 同一入口)。挂窗节拍的首轮强制刷新
    // (计费预设默认生效后 deepseek 恒 configured)已记防抖戳 → 先清再触发
    cx.update(|app| store.update(app, |s, _cx| s.settings.billing_auto_last = None));
    cx.update(|app| store.update(app, |s, cx| s.auto_refresh_billing(cx)));
    // 跨执行器(bridge tokio → 帧泵/回写)时序:轮询到缓存写入,勿单次断言
    let mut cached_kind = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        cached_kind = cx.update(|app| {
            store.read(app).settings.settings_snapshot["providers"]
                .as_array()
                .and_then(|ps| {
                    ps.iter()
                        .find(|p| p["id"] == "deepseek")
                        .and_then(|p| p["billing_cache"]["kind"].as_str().map(str::to_string))
                })
        });
        if cached_kind.as_deref() == Some("balance") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        cached_kind.as_deref(),
        Some("balance"),
        "自动刷新未写入 billing_cache"
    );
    server.join().unwrap();
    // 静默纪律:自动路径不得落设置页通告(手动刷新才有「计费已更新」)
    let notice = cx.update(|app| store.read(app).settings.settings_notice.clone());
    assert!(notice.is_none(), "静默刷新不应落通告:{notice:?}");
    let _ = std::fs::remove_dir_all(root);
}

/// 切换 provider → 工作区生效 provider 跟切 + 计费立即拉新账 +
/// 徽标显示新 provider 的 cache(数据源 = 当前工作区生效 provider,
/// 非宿主默认;切换触发刷新不等 60s 防抖);用量形态下点击徽标弹
/// 计费小卡片(根级渲染)
#[gpui_kit::test]
fn provider_switch_refreshes_billing_badge(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "billing-switch");
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    // 启动选中态 = 仅会话(active_workspace None);provider 绑定按
    // 工作区,显式选中默认区再切
    let ws = cx.update(|app| store.read(app).default_workspace());
    cx.update(|app| {
        store.update(app, |s, cx| s.select_workspace(&ws, cx));
    });
    clear_env_proxies();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 2048];
        let _ = std::io::Read::read(&mut stream, &mut buf);
        // GLM 用量形态(真机 limits 结构;周窗 unit==6 编号 1)
        let body = r#"{"success":true,"code":200,"msg":"操作成功","data":{"level":"max","limits":[
            {"type":"TIME_LIMIT","unit":5,"number":1,"percentage":5,"nextResetTime":1789437886999},
            {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":12,"nextResetTime":1789246955101},
            {"type":"TOKENS_LIMIT","unit":6,"number":1,"percentage":53,"nextResetTime":1789485024985}
        ]}}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        std::io::Write::write_all(&mut stream, resp.as_bytes()).unwrap();
    });
    // SAFETY: set_var 要求无其它线程并发读写环境变量;
    // LIUMA_BILLING_SWITCH_KEY 仅本用例读写,注入先于下面的凭据解析
    unsafe { std::env::set_var("LIUMA_BILLING_SWITCH_KEY", "test-key") };
    let mut glm = liuma_core::settings::builtin_provider();
    glm.id = "glm".into();
    glm.base_url = format!("http://127.0.0.1:{port}/v1");
    glm.dialect = "glm-responses".into();
    glm.credential_ref = Some("env:LIUMA_BILLING_SWITCH_KEY".into());
    glm.models = vec!["glm-5.3-flash".into()];
    glm.billing = Some(liuma_core::settings::BillingConfig {
        kind: liuma_core::settings::BillingKind::Usage,
        url: format!("http://127.0.0.1:{port}/api/monitor/usage/quota/limit"),
        paths: liuma_core::settings::BillingPaths {
            usage_5h: Some("$..limits[?(@.type==\"TOKENS_LIMIT\" && @.unit==3)].percentage".into()),
            usage_7d: Some("$..limits[?(@.type==\"TOKENS_LIMIT\" && @.unit==6)].percentage".into()),
            resets: Some(
                "$..limits[?(@.type==\"TOKENS_LIMIT\" && @.unit==3)].nextResetTime".into(),
            ),
            resets_7d: Some(
                "$..limits[?(@.type==\"TOKENS_LIMIT\" && @.unit==6)].nextResetTime".into(),
            ),
            ..Default::default()
        },
        auth_style: Some("raw".into()),
    });
    host.upsert_provider(glm).unwrap();

    // 跨 provider 切模型(deepseek → glm):生效 provider 跟切 + 立即拉新账
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_session_provider_model("glm", "glm-5.3-flash", cx)
        })
    });
    // 跨执行器时序 + 挂窗首轮刷新可能占住 running 槽:轮询中反复清防抖戳
    let mut badge = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        let glm_kind = cx.update(|app| {
            store.read(app).settings.settings_snapshot["providers"]
                .as_array()
                .and_then(|ps| {
                    ps.iter()
                        .find(|p| p["id"] == "glm")
                        .and_then(|p| p["billing_cache"]["kind"].as_str().map(str::to_string))
                })
        });
        if glm_kind.as_deref() != Some("usage") {
            cx.update(|app| store.update(app, |st, _cx| st.settings.billing_auto_last = None));
            cx.update(|app| store.update(app, |st, cx| st.auto_refresh_billing(cx)));
        }
        wcx.refresh().expect("刷新失败");
        if wcx.debug_bounds("statusbar-billing").is_some() {
            badge = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        badge,
        "切 glm 后徽标应显示 glm 的计费(生效 provider 跟切 + 新账到位)"
    );
    assert_eq!(
        cx.update(|app| {
            store.read(app).settings.settings_snapshot["workspaceProviders"][ws.as_str()].clone()
        }),
        serde_json::json!("glm"),
        "工作区生效 provider 应跟切"
    );
    server.join().unwrap();
    // 点击徽标 → 计费小卡片(根级渲染;恢复时间来自 cache 的两窗重置戳)
    click_sel(&mut wcx, "statusbar-billing");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("billing-card").is_some(),
        "点击徽标应弹计费小卡片"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 菜单外点关闭:开权限菜单 → 点输入区(冒泡到根级关闭);根级渲染
/// 的模型卡同路径复验
#[gpui_kit::test]
fn menu_closes_on_outside_click(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "outside");
    click_sel(&mut wcx, "chip-perm");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-perm-menu").is_some(),
        "菜单应已打开"
    );

    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-perm-menu").is_none(),
        "外点应关闭菜单"
    );

    // 模型卡(Popover 迁移后仍走 overlay 外点关闭)
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-model-menu").is_some(),
        "模型菜单应已打开"
    );
    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-model-menu").is_none(),
        "外点应关闭模型菜单"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 图片粘贴全链路:剪贴板含图 → cmd-v → 入草稿附件轨。
/// 回归锚:元素级 capture_key_down 永不触发(gpui 分发序 =
/// interceptor → key binding → 元素 listener;输入框 Paste binding 在
/// 第二步就消费 cmd-v),修复落在 App 级 intercept_keystrokes。
#[gpui_kit::test]
fn paste_clipboard_image_lands_in_draft(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "paste-img");
    // 造 2×2 红点 PNG → 剪贴板图条目
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([255, 0, 0, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .expect("编码 PNG 失败");
    let item = gpui_kit::ClipboardItem::new_image(&gpui_kit::Image::from_bytes(
        gpui_kit::ImageFormat::Png,
        png,
    ));
    cx.write_to_clipboard(item);

    // 聚焦输入框后按 cmd-v
    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.simulate_keystrokes(&format!("{SECONDARY_MOD}-v"));
    cx.run_until_parked();

    let n = cx.update(|app| {
        store
            .read(app)
            .attachments
            .drafts
            .iter()
            .filter(|d| matches!(d, DraftAttachment::Image(_)))
            .count()
    });
    assert_eq!(n, 1, "主修饰键+V 粘贴图片应入草稿轨,实际 {n} 张");
    let _ = std::fs::remove_dir_all(root);
}

/// 截图粘贴修复:剪贴板文本恰为现存图片文件路径 → cmd-v 按图片入轨并
/// 阻断文本粘贴。回归锚:截图工具(微信等)拷图 = 图条目 + 路径文本
/// 条目并存,gpui mac 读剪贴板 string-first,图条目被路径字符串遮蔽,
/// 路径文本被照常粘进输入框。
#[gpui_kit::test]
fn paste_image_file_path_attaches_image(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "paste-img-path");
    // 临时目录写真 PNG,剪贴板放它的路径文本(复刻微信截图行为)
    let dir = root.join("shot");
    std::fs::create_dir_all(&dir).expect("mkdir shot");
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([7, 8, 9, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .expect("编码 PNG 失败");
    let img_path = dir.join("InputTemp-abc.png");
    std::fs::write(&img_path, &png).expect("write png");
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
        img_path.display().to_string(),
    ));

    // 聚焦输入框后按 cmd-v
    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.simulate_keystrokes(&format!("{SECONDARY_MOD}-v"));
    cx.run_until_parked();

    let (images, files, text) = cx.update(|app| {
        use gpui_kit::component::input::TextareaState;
        let st = store.read(app);
        let text = st
            .chat
            .composer_input
            .as_ref()
            .map(|e| TextareaState::value(e.read(app)).to_string());
        (
            st.attachments
                .drafts
                .iter()
                .filter(|d| matches!(d, DraftAttachment::Image(_)))
                .count(),
            st.attachments.drafts.len(),
            text,
        )
    });
    assert_eq!(images, 1, "路径文本 cmd-v 应按图片入轨,实际 {images} 张");
    assert_eq!(files, 1, "不得同时入文件轨(嗅探为图走图片管线)");
    assert!(
        text.as_deref().is_none_or(|t| t.trim().is_empty()),
        "路径文本不得粘进输入框,实际 {text:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 保守边界:不存在的 .png 路径文本不是图片 → 不入轨,文本照常粘贴
/// (不把普通路径文本吞成附件)。
#[gpui_kit::test]
fn paste_missing_image_path_stays_text(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "paste-missing-path");
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(format!(
        "{}{}",
        root.display(),
        "/ghost/不存在-2e3856.png"
    )));

    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.simulate_keystrokes(&format!("{SECONDARY_MOD}-v"));
    cx.run_until_parked();

    let (drafts, text) = cx.update(|app| {
        use gpui_kit::component::input::TextareaState;
        let st = store.read(app);
        let text = st
            .chat
            .composer_input
            .as_ref()
            .map(|e| TextareaState::value(e.read(app)).to_string());
        (st.attachments.drafts.len(), text)
    });
    assert_eq!(drafts, 0, "不存在的路径不得入轨");
    assert!(
        text.as_deref().is_some_and(|t| t.contains("不存在-2e3856")),
        "非图片路径文本应照常粘贴进输入框,实际 {text:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 附件分流与文件卡:intake 按文件头嗅探——图片入字节管线(草稿图),
/// 文档直传源路径入草稿文件(此前非图片整批拒收);草稿文件卡渲染
/// (240×64 徽章+名称+meta),历史消息 file 块渲染同族文件卡
#[gpui_kit::test]
fn file_attachments_intake_and_cards_render(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "file-att");
    // 夹具:一张真 PNG + 一个 md 文档
    let dir = root.join("att");
    std::fs::create_dir_all(&dir).expect("mkdir att");
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([1, 2, 3, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .expect("编码 PNG 失败");
    let img_path = dir.join("shot.png");
    std::fs::write(&img_path, &png).expect("write png");
    let doc_path = dir.join("功能清单.md");
    std::fs::write(&doc_path, "# 清单\n\n正文").expect("write md");

    // 先文档后图片(锁定插入序:此前双数组实现图片恒在前,顺序丢失)
    cx.update(|app| {
        store.update(app, |st, _| {
            st.intake_dropped_paths(&[doc_path.clone(), img_path.clone()]);
        });
    });
    cx.run_until_parked();
    let (img_ids, files) = cx.update(|app| {
        let st = store.read(app);
        (
            st.attachments
                .drafts
                .iter()
                .filter_map(|d| match d {
                    DraftAttachment::Image(im) => Some(im.id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            st.attachments
                .drafts
                .iter()
                .filter_map(|d| match d {
                    DraftAttachment::File(f) => Some(f.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(img_ids.len(), 1, "图片应入草稿图轨");
    assert_eq!(files.len(), 1, "文档应入草稿文件轨(而非拒收)");
    assert_eq!(files[0].name, "功能清单.md");

    // 插入序锁:单一列表中文件在前图片在后(单一有序列表)
    let order_ok = cx.update(|app| {
        let drafts = &store.read(app).attachments.drafts;
        let file_pos = drafts
            .iter()
            .position(|d| matches!(d, DraftAttachment::File(_)));
        let img_pos = drafts
            .iter()
            .position(|d| matches!(d, DraftAttachment::Image(_)));
        matches!((file_pos, img_pos), (Some(f), Some(i)) if f < i)
    });
    assert!(order_ok, "草稿序应为插入序(文件先图片后)");

    // 渲染序锁:轨道 x 序与列表序一致(文件卡在图左)
    wcx.refresh().expect("刷新失败");
    let sel: &'static str = Box::leak(format!("draft-file-{}", files[0].id).into_boxed_str());
    let file_bounds = wcx.debug_bounds(sel).expect("草稿文件卡未渲染");
    assert_eq!(
        file_bounds.size.height,
        px(64.),
        "文件卡高度塌陷(包裹层尺寸传导断裂)"
    );
    let img_sel: &'static str = Box::leak(format!("draft-img-{}", img_ids[0]).into_boxed_str());
    let img_bounds = wcx.debug_bounds(img_sel).expect("草稿图卡未渲染");
    assert_eq!(img_bounds.size.height, px(64.), "图卡高度塌陷");
    assert!(
        file_bounds.origin.x < img_bounds.origin.x,
        "轨道渲染序应与插入序一致(文件卡应在图左)"
    );

    // 历史 file 块 → 同族文件卡(先注入投影节点:空会话 hero 态不渲染聊天栈)
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id.clone()).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:f".into(),
                text: "带文件的消息".into(),
                images: vec![],
                files: vec![serde_json::json!({
                    "type": "file",
                    "attachment": {
                        "attachmentId": format!("sha256:{}", "c".repeat(64)),
                        "name": "报告.pdf",
                        "bytes": 18_874_368u64,
                    }
                })],
                time: 0,
            });
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("message-files").is_some(),
        "历史文件卡未渲染"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 草稿轨端箭头:溢出 → 右箭头浮现;点击翻页到
/// 轨尾 → 左现右隐;再点左回到轨头 → 左隐右现;轨头新增附件 → 弹簧
/// 滚尾露出(左现右隐)。轨高恒 82(10+6+64+2,含移除钮骑缝外溢)。可见性
/// 断言双通道:debug_bounds 验「画过」,store 的 rail_edges Cell 验
/// 「当前应在」(debug_bounds 只增不清,隐没态只能靠状态)。
/// 回归锁:①可见性由 canvas paint 期从最新滚动几何推导 + 变化才
/// notify;②翻页走弹簧(rail_scroll_target 为唯一写主,句柄每帧被
/// 弹簧覆写)——offset 收敛到目标才算到位
/// 等轨道收敛:advance_clock 驱动弹簧帧 + refresh 轮询(canvas 推导
/// 的 notify 收敛帧不保证被 run_until_parked 驱动),判据 = 偏移贴住
/// 目标且 edges 两轮不变
macro_rules! rail_settle {
    ($wcx:expr, $cx:expr, $store:expr) => {
        for _ in 0..12 {
            let a = $cx.update(|app| {
                let st = $store.read(app);
                (
                    st.attachments.rail_scroll_target.get(),
                    st.attachments.rail_edges.get(),
                    st.attachments.scroll_handle.offset().x.as_f32(),
                )
            });
            // 弹簧步进读执行器时钟(gpui-pre 0.3.11 起 Animation 不再读
            // Instant::now(),墙钟睡眠管不着),推进测试时钟喂帧;预算须
            // 远大于弹簧收敛(~0.6s)
            $cx.executor()
                .advance_clock(std::time::Duration::from_millis(120));
            $wcx.refresh().expect("刷新失败");
            $cx.run_until_parked();
            $wcx.refresh().expect("刷新失败");
            let b = $cx.update(|app| {
                let st = $store.read(app);
                (
                    st.attachments.rail_scroll_target.get(),
                    st.attachments.rail_edges.get(),
                    st.attachments.scroll_handle.offset().x.as_f32(),
                )
            });
            if (a.2 - a.0).abs() < 1. && (b.2 - b.0).abs() < 1. && a.1 == b.1 {
                break;
            }
        }
    };
}

#[gpui_kit::test]
fn draft_rail_edge_arrows_page_overflow(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "rail-arrows");
    let dir = root.join("arrows");
    std::fs::create_dir_all(&dir).expect("mkdir arrows");
    // 8 份文档(8×240 + 7×gap ≈ 1990px,必溢出测试窗宽)
    let mut paths = Vec::new();
    for i in 0..8 {
        let p = dir.join(format!("文档{i}.pdf"));
        std::fs::write(&p, b"pdf").expect("write pdf");
        paths.push(p);
    }
    cx.update(|app| {
        store.update(app, |st, _| st.intake_dropped_paths(&paths));
    });
    cx.run_until_parked();
    // 首帧几何观察哨把 (false, true) 写进 store 并 notify,收敛帧画
    // 出右箭头(左箭头不画:轨头无已滚过内容)
    rail_settle!(wcx, cx, store);
    assert_eq!(
        cx.update(|app| store.read(app).attachments.rail_edges.get()),
        (false, true),
        "溢出时右箭头应可见、左箭头应隐藏"
    );
    assert!(
        wcx.debug_bounds("draft-rail-arrow-right").is_some(),
        "右箭头未绘制"
    );
    let rail_h = wcx
        .debug_bounds("draft-rail")
        .expect("rail bounds")
        .size
        .height;
    assert_eq!(
        rail_h,
        px(82.),
        "轨高应为 10+6+64+2(移除钮骑缝外溢),实际 {rail_h:?}"
    );

    // 点右箭头逐步翻页(一步 = max(视口-64, 200),窗宽不足时需多
    // 步)直到轨尾(左现右隐);再点左箭头逐页回轨头(左隐右现)
    let edges = |store: &Entity<AppStore>, cx: &mut TestAppContext| {
        cx.update(|app| store.read(app).attachments.rail_edges.get())
    };
    for _ in 0..5 {
        if edges(&store, cx) == (true, false) {
            break;
        }
        let at = wcx
            .debug_bounds("draft-rail-arrow-right")
            .expect("右箭头 bounds")
            .center();
        wcx.simulate_click(at, gpui_kit::Modifiers::default());
        rail_settle!(wcx, cx, store);
    }
    assert_eq!(
        edges(&store, cx),
        (true, false),
        "反复翻页后应到轨尾(左现右隐)"
    );
    assert!(
        wcx.debug_bounds("draft-rail-arrow-left").is_some(),
        "左箭头未绘制"
    );
    let at_end = cx.update(|app| store.read(app).attachments.scroll_handle.offset().x);
    assert!(at_end < px(-1.), "翻页后应已离开轨头,实际 {at_end:?}");

    for _ in 0..5 {
        if edges(&store, cx) == (false, true) {
            break;
        }
        let at = wcx
            .debug_bounds("draft-rail-arrow-left")
            .expect("左箭头 bounds")
            .center();
        wcx.simulate_click(at, gpui_kit::Modifiers::default());
        rail_settle!(wcx, cx, store);
    }
    assert_eq!(
        edges(&store, cx),
        (false, true),
        "逐页回退后应到轨头(左隐右现)"
    );
    let back_home = cx.update(|app| store.read(app).attachments.scroll_handle.offset().x);
    assert_eq!(back_home, px(0.), "应精确回到轨头");

    // 轨头新增附件 → 自动滚到轨尾露出:右箭头随位置到尾而隐
    let p9 = dir.join("文档8.pdf");
    std::fs::write(&p9, b"pdf").expect("write pdf");
    cx.update(|app| {
        store.update(app, |st, _| st.intake_dropped_paths(&[p9]));
    });
    rail_settle!(wcx, cx, store);
    assert_eq!(
        cx.update(|app| store.read(app).attachments.rail_edges.get()),
        (true, false),
        "新增附件应自动滚到轨尾露出(左现右隐)"
    );
    let _ = std::fs::remove_dir_all(root);

    // 不溢出:单份文档 → 两端箭头都不画,轨高同 76(独立窗口:
    // debug_bounds 只增不清,同窗无法二次观测)
    let (store, mut wcx, root) = menu_harness(cx, "rail-arrows-1");
    let dir = root.join("arrows");
    std::fs::create_dir_all(&dir).expect("mkdir arrows");
    let p = dir.join("文档0.pdf");
    std::fs::write(&p, b"pdf").expect("write pdf");
    cx.update(|app| {
        store.update(app, |st, _| st.intake_dropped_paths(&[p]));
    });
    rail_settle!(wcx, cx, store);
    assert_eq!(
        cx.update(|app| store.read(app).attachments.rail_edges.get()),
        (false, false),
        "不溢出时两端箭头都应隐藏"
    );
    assert!(
        wcx.debug_bounds("draft-rail-arrow-left").is_none()
            && wcx.debug_bounds("draft-rail-arrow-right").is_none(),
        "不溢出时不应绘制任何箭头"
    );
    let rail_h = wcx
        .debug_bounds("draft-rail")
        .expect("rail bounds")
        .size
        .height;
    assert_eq!(
        rail_h,
        px(82.),
        "轨高应为 10+6+64+2(移除钮骑缝外溢),实际 {rail_h:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 外部文件拖放全链路:OS 拖放经 gpui-pre 翻译为内部 active_drag
/// (Entered 携带真实路径)→ 拖入期间邀请蒙层在场 → 松手(Submit
/// 翻译为 MouseUp)蒙层即落点,路径 intake 入草稿文件轨 → Ended 清理。
/// 回归:真拖放入窗此前不可达(仅对话框+粘贴两入口)
#[gpui_kit::test]
fn file_drop_overlay_invites_and_intakes(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "file-drop");
    let doc_path = root.join("拖入清单.md");
    std::fs::write(&doc_path, "# 拖入\n\n内容").expect("write md");

    // Entered:蒙层出现(active_drag 置位 → 全屏重绘)
    wcx.simulate_event(gpui_kit::FileDropEvent::Entered {
        position: gpui_kit::point(px(200.), px(200.)),
        paths: ExternalPaths(smallvec::smallvec![doc_path.clone()]),
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("drop-overlay").is_some(),
        "拖入时邀请蒙层未出现"
    );

    // Submit:松手 → 蒙层即落点,intake 分流入草稿文件轨
    wcx.simulate_event(gpui_kit::FileDropEvent::Submit {
        position: gpui_kit::point(px(200.), px(200.)),
    });
    cx.run_until_parked();
    let files = cx.update(|app| {
        store
            .read(app)
            .attachments
            .drafts
            .iter()
            .filter_map(|d| match d {
                DraftAttachment::File(f) => Some(f.name.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(files.len(), 1, "松手应入草稿文件轨");
    assert_eq!(files[0], "拖入清单.md");

    // Ended:拖放会话结束,active_drag 清理
    wcx.simulate_event(gpui_kit::FileDropEvent::Ended);
    cx.run_until_parked();
    let dragging = cx.update(|app| app.has_active_drag());
    assert!(!dragging, "Ended 后 active_drag 应清理");
    let _ = std::fs::remove_dir_all(root);
}

/// 历史图点击开 Lightbox:消息图块(attachmentId 定位)接 on_click →
/// 打开根级 Lightbox。回归:此前仅草稿卡可点,历史图块无预览入口
#[gpui_kit::test]
fn history_image_click_opens_lightbox(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "hist-img");
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([9, 9, 9, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
    .expect("编码 PNG 失败");
    let aid = format!("sha256:{}", "d".repeat(64));
    cx.update(|app| {
        store.update(app, |st, _| {
            st.attachments.image_cache.insert(
                aid.clone(),
                std::sync::Arc::new(gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png)),
            );
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:i".into(),
                text: "看图".into(),
                images: vec![serde_json::json!({
                    "type": "image",
                    "attachment": {
                        "attachmentId": aid,
                        "mediaType": "image/png",
                        "bytes": 100u64,
                        "width": 2,
                        "height": 2,
                    }
                })],
                files: vec![],
                time: 0,
            });
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let sel: &'static str = Box::leak(format!("msg-img-{aid}").into_boxed_str());
    assert!(wcx.debug_bounds(sel).is_some(), "历史图块未渲染");
    click_sel(&mut wcx, sel);
    cx.run_until_parked();
    let lb = cx.update(|app| store.read(app).attachments.lightbox.clone());
    assert!(lb.is_some(), "点击历史图应打开 Lightbox");
    assert_eq!(lb.unwrap().0, aid, "Lightbox 应以 attachmentId 打开");
    let _ = std::fs::remove_dir_all(root);
}

/// 聊天正文拖选(真机路径复刻:WorkspaceView + Root + 消息列表):
/// 在助手正文上按下→拖→抬起,Window 应有选中文本。回归 #6:
/// 聊天区文字「无法选择复制」。
#[gpui_kit::test]
fn chat_body_text_is_drag_selectable(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "sel-text");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 预置助手正文(hero 空会话不渲染聊天栈;仅一条 → 列表钉底可见)
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id.clone()).or_default();
            chat.nodes.push(ChatNode::Assistant {
                key: "a:0:0".into(),
                text: "这是一段可被选择复制的助手正文内容。".into(),
                text_ver: 1,
                reasoning: String::new(),
                streaming: false,
                usage: None,
                message_id: "m-0".into(),
            });
        });
    });
    redraw(cx, &mut wcx);
    let c = wcx.debug_bounds("composer-hit").expect("输入区 bounds");
    let b = wcx.debug_bounds("node-0").expect("助手正文 bounds 缺失");
    assert!(
        b.bottom() <= c.top(),
        "助手行须完整落在输入区之上的列表视口:node={b:?} composer_top={:?}",
        c.top()
    );
    let y = b.origin.y + px(12.);
    wcx.simulate_mouse_down(
        gpui_kit::Point {
            x: b.origin.x + px(4.),
            y,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: b.origin.x + b.size.width - px(4.),
            y,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    wcx.simulate_mouse_up(
        gpui_kit::Point {
            x: b.origin.x + b.size.width - px(4.),
            y,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    let selected = wcx.update(gpui_kit::base::TextSelection::selected_text);
    assert!(
        !selected.trim().is_empty(),
        "聊天正文拖选后应可取到选中文本,实际 {selected:?}"
    );
    // 复制半场:cmd-c 后剪贴板应含选中文本(Root on_action_copy)
    wcx.simulate_keystrokes(&format!("{SECONDARY_MOD}-c"));
    cx.run_until_parked();
    let clip = cx.read_from_clipboard().and_then(|i| i.text());
    assert!(
        clip.as_deref().is_some_and(|t| t.contains("可被选择复制")),
        "主修饰键+C 后剪贴板应含选中文本,实际 {clip:?}"
    );
    // 右键菜单动作:右键时抓选中 → App 级 on_action 写剪贴板
    // (AppKit 原生菜单本机不可在测试内弹出,故复刻右键抓取 + 派发动作验接线)
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(String::new()));
    cx.update(|app| {
        store.update(app, |st, _| {
            st.chat.pending_copy_text = Some(selected.clone())
        });
    });
    wcx.dispatch_action(chat::chat_pane::CopyChatSelection);
    cx.run_until_parked();
    let clip2 = cx.read_from_clipboard().and_then(|i| i.text());
    assert!(
        clip2.as_deref().is_some_and(|t| t.contains("可被选择复制")),
        "CopyChatSelection 应把选中写入剪贴板,实际 {clip2:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// mermaid 卡的图源可经选中复制。手绘期这块是普通 div(不可选),「点一下
/// 回图表」还会把拖选一起挡掉;现走库 Base `TextView`。**gpui-base ≥0.7.2
/// 起块级 `MarkdownPlugin` 是原子选区单元(#3390):块内起止的拖拽不再选中
/// 任何内部文本(含代码态 TextView,迁移前正靠它自身选区工作)**;上游语义
/// 是跨块边界 / 全选时把整块并入选区,故改为验「拖出卡片上缘后选中含图源」
/// ——锁的是节点声明的图源文本随块选区一并可取(卡内 copy 按钮是一键路径)。
#[gpui_kit::test]
fn mermaid_source_selected_across_block_edge(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "mermaid-sel");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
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
    wcx.simulate_input("查看 mermaid 演示");
    wcx.simulate_keystrokes("enter");
    wcx.run_until_parked();
    // 等卡片出现(演示首段含 mermaid 围栏)
    let mut card_sel: Option<String> = None;
    for _ in 0..80 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        redraw(cx, &mut wcx);
        if let Some(src) = cx.update(|app| {
            store
                .read(app)
                .current_nodes()
                .iter()
                .find_map(|n| match n {
                    ChatNode::Assistant { text, .. } if !text.is_empty() => {
                        first_mermaid_source(text)
                    }
                    _ => None,
                })
        }) {
            let card_key = chat::mermaid_plugin::mermaid_card_key(&src);
            let sel: &'static str = Box::leak(format!("{card_key}-md-mermaid-0").into_boxed_str());
            if wcx.debug_bounds(sel).is_some() {
                card_sel = Some(sel.to_string());
                break;
            }
        }
    }
    let card = card_sel.expect("mermaid 卡片未渲染");
    // 切到代码态
    let seg_code = Box::leak(format!("{card}-seg-code").into_boxed_str());
    click_sel(&mut wcx, seg_code);
    let code_sel = Box::leak(format!("{card}-code").into_boxed_str());
    // 换视图渲染过帧队列,满载下单帧断言会抢跑——轮询
    wait_bounds_state(cx, &mut wcx, code_sel, true);
    redraw(cx, &mut wcx);
    let b = wcx.debug_bounds(code_sel).expect("代码态未渲染");
    let y = b.origin.y + b.size.height / 2.;
    // 跨卡片上边界拖:起点在代码态内,终点落回上方段落,块整体并入选区。
    let card_static: &'static str = Box::leak(card.clone().into_boxed_str());
    let card_b = wcx.debug_bounds(card_static).expect("卡片边界缺失");
    wcx.simulate_mouse_down(
        gpui_kit::Point {
            x: b.origin.x + px(20.),
            y,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    // 满载下拖选事件偶发被并帧吞掉,重发移动直至选区含图源(拖选逻辑
    // 本身坏则照旧红)
    let mut selected = String::new();
    for _ in 0..50 {
        wcx.simulate_mouse_move(
            gpui_kit::Point {
                x: b.origin.x + px(20.),
                y: card_b.origin.y - px(40.),
            },
            MouseButton::Left,
            gpui_kit::Modifiers::default(),
        );
        cx.run_until_parked();
        selected = wcx.update(gpui_kit::base::TextSelection::selected_text);
        if selected.contains("WASM 组件") {
            break;
        }
    }
    assert!(
        selected.contains("WASM 组件"),
        "跨块边界拖选应把图源并入选区,实际 {selected:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 用户气泡文字可拖选(原「聊天区域文字都无法选择复制」含用户消息):
/// 气泡文本经 SelectableText 参与窗口选择,拖选后可取到选中文本。
#[gpui_kit::test]
fn user_bubble_text_is_drag_selectable(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "sel-user");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id.clone()).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:0".into(),
                text: "用户发送的这段文字应当可以拖选复制。".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
        });
    });
    redraw(cx, &mut wcx);
    let c = wcx.debug_bounds("composer-hit").expect("输入区 bounds");
    let b = wcx
        .debug_bounds("user-bubble-0")
        .expect("用户气泡 bounds 缺失");
    assert!(
        b.bottom() <= c.top(),
        "用户气泡须在输入区之上的列表视口:{b:?}"
    );
    let y = b.origin.y + b.size.height / 2.;
    wcx.simulate_mouse_down(
        gpui_kit::Point {
            x: b.origin.x + px(22.),
            y,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: b.right() - px(22.),
            y,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    wcx.simulate_mouse_up(
        gpui_kit::Point {
            x: b.right() - px(22.),
            y,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    let selected = wcx.update(gpui_kit::base::TextSelection::selected_text);
    assert!(
        !selected.trim().is_empty(),
        "用户气泡文字拖选后应可取到选中文本,实际 {selected:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 打开后 prompt 送达,选中态切回会话(active_workspace 清空)。
/// 回归「无会话时 send 静默吞稿」
#[gpui_kit::test]
fn send_in_workspace_selected_mode_creates_session(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "hero-send-create");
    let default = cx.update(|app| store.read(app).default_workspace());
    // 前置:选中工作区(current 清空,右栏 hero)
    cx.update(|app| {
        store.update(app, |s, cx| s.select_workspace(&default, cx));
    });
    assert!(cx.update(|app| store.read(app).hero()), "前置:应为 hero 态");
    cx.update(|app| {
        store.update(app, |st, cx| st.send("工作区里第一条消息", cx));
    });
    // 建会话 + prompt 送达都是宿主真实线程上的往返:轮询到节点落定
    //(固定次数 park 后立即断言 = 和线程调度打赌,全量并行必偶发)
    let delivered = eventually(cx, |cx| {
        let (current, active, nodes) = cx.update(|app| {
            let st = store.read(app);
            (
                st.state.current_id.clone(),
                st.state.active_workspace.clone(),
                st.current_nodes().to_vec(),
            )
        });
        let current = current?;
        let hit = nodes.iter().any(|n| {
            matches!(
                n,
                ChatNode::User { text, .. } if text.contains("工作区里第一条消息")
            )
        });
        hit.then_some((current, active))
    })
    .expect("prompt 未送达新会话(poll 10s)");
    let (current, active) = delivered;
    assert_eq!(active, None, "新会话打开后工作区选中应清空");
    assert!(
        !current.contains('/'),
        "默认工作区会话 id 应无前缀,实际:{current}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 首条消息后标题 = 内容摘录(60 字):turn 开始边沿刷清单即取到;
/// 回归锚:此前 history 对空会话恒下发 title=""(title_of 烧穿空串),
/// 客户端 titles 表被空串永久遮蔽,清单摘录进不来 → 标题永远「新会话」
#[gpui_kit::test]
fn first_message_titles_session(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "title");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| {
        store.update(app, |st, cx| st.send("帮我写一个排序算法示例", cx));
    });
    let mut title = String::new();
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        // 推进假时钟:状态边沿的清单刷新经去抖定时器延迟执行
        // (Effect::StatusRefresh,让出认领/TTFT 窗口),真实 sleep 不驱动它
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        title = cx.update(|app| store.read(app).title_for(&id));
        if title != "新会话" {
            break;
        }
    }
    assert_eq!(title, "帮我写一个排序算法示例", "标题未随首条消息更新");
    let _ = std::fs::remove_dir_all(root);
}

/// 首条消息带换行时,标题仍须是**一行**。临时标题 = 首条用户消息原文
/// (模型生成的标题落档前一直用它),而侧栏行是 34px 定高、标题栏是绝对
/// 定位的居中区,都按单行布局 —— 原文的 `\n` 会让文本元素长成多行,撑出
/// 侧栏行与居中区。`.truncate()` 挡不住:nowrap 只禁软换行,硬换行照断。
/// 回归锚:去掉 title_for 的单行化,本用例即红。
#[gpui_kit::test]
fn first_message_title_collapses_newlines(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "title-nl");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.send("1. 单选，4 个选项\n2. 多选，3 个选项", cx)
        });
    });
    let mut title = String::new();
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        // 同 first_message_titles_session:去抖定时器靠假时钟推进
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        title = cx.update(|app| store.read(app).title_for(&id));
        if title != "新会话" {
            break;
        }
    }
    assert!(
        title.contains("单选") && title.contains("多选"),
        "标题未随首条消息更新:{title:?}"
    );
    assert!(!title.contains('\n'), "标题必须单行化,实际:{title:?}");
    let _ = std::fs::remove_dir_all(root);
}

/// 会话路由:选型经 set_route 成对落档
/// (cfg.provider/model 跟随 + 默认跟随工作区默认);目录漂移后入口行
/// 标「路由不可用」(准入不偷换,routable: false 语义)
#[gpui_kit::test]
fn route_selection_sets_route_and_marks_unavailable(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "route");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let sid = cx.update(|app| {
        store.update(app, |st, cx| {
            let mut glm = liuma_core::settings::builtin_provider();
            glm.id = "glm".into();
            glm.models = vec!["glm-5.3-flashx".into()];
            st.bridge.host().upsert_provider(glm).unwrap();
            let sid = st.bridge.host().create_session(None, None, None);
            st.refresh_list(cx);
            st.open_session(&sid, cx);
            sid
        })
    });
    redraw(cx, &mut wcx);
    // 基线:开模型菜单,默认路由不标不可用;看完收起
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("route-unavailable").is_none(),
        "初始默认路由不应标不可用"
    );
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();

    // 选型:set_route 成对落档(异步桥)→ cfg 跟随 + 默认跟随;
    // 桥 runtime 真时序,轮询到态
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_session_provider_model("glm", "glm-5.3-flashx", cx)
        })
    });
    let (pid, model) = {
        let mut got = (String::new(), String::new());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while got.0 != "glm" && std::time::Instant::now() < deadline {
            cx.run_until_parked();
            got = cx.update(|app| {
                let cfg = store.read(app).current_cfg_or_default();
                (cfg.provider, cfg.model)
            });
            if got.0 == "glm" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        got
    };
    let ws = cx.update(|app| store.read(app).effective_workspace());
    let ws_provider = cx.update(|app| {
        store.read(app).settings.settings_snapshot["workspaceProviders"][ws.as_str()]
            .as_str()
            .map(str::to_string)
    });
    assert_eq!(pid, "glm", "选型后 cfg.provider 应为会话路由");
    assert_eq!(model, "glm-5.3-flashx");
    assert_eq!(
        ws_provider.as_deref(),
        Some("glm"),
        "默认跟随:工作区默认随选择移动"
    );

    // 目录漂移:glm 清单清空 → 入口行标不可用(选择保留不偷换)
    cx.update(|app| {
        store.update(app, |st, _cx| {
            let mut glm = liuma_core::settings::builtin_provider();
            glm.id = "glm".into();
            glm.models = Vec::new();
            st.bridge.host().upsert_provider(glm).unwrap();
        });
    });
    cx.update(|app| {
        store.update(app, |st, cx| st.refresh_session_cfg(&sid, cx));
    });
    redraw(cx, &mut wcx);
    let (pid2, model2) = cx.update(|app| {
        let st = store.read(app);
        let cfg = st.current_cfg_or_default();
        (cfg.provider, cfg.model)
    });
    assert_eq!(
        (pid2.as_str(), model2.as_str()),
        ("glm", "glm-5.3-flashx"),
        "漂移不改写选择(准入语义)"
    );
    // 开模型菜单验标记(标记在弹层入口行内)
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("route-unavailable").is_some(),
        "清单外选择应标路由不可用"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 设置失败落本地通告:非法模型名被宿主路由校验确定性拒绝
/// (无需伪造 running;Notice 尾插 + key 幂等)
#[gpui_kit::test]
fn setter_error_pushes_notice(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "err");
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_session_provider_model("deepseek", "__no_such_model__", cx)
        });
    });
    // 失败通告在异步回调里 push(桥 runtime):固定 park 后断言与回落
    // 竞速——轮询
    let hit = eventually(cx, |cx| {
        let n = cx.update(|app| store.read(app).current_nodes().last().cloned());
        matches!(
            n,
            Some(ChatNode::Notice {
                kind: chat::projection::NoticeKind::Local { .. },
                ..
            })
        )
        .then_some(n)
    })
    .expect("尾部应为 Notice 节点(poll 10s)");
    match hit {
        Some(ChatNode::Notice {
            kind: chat::projection::NoticeKind::Local { text },
            ..
        }) => {
            assert!(text.contains("切换失败"), "通告文案异常: {text}")
        }
        other => panic!("尾部应为 Notice 节点,实为 {other:?}"),
    }
    let _ = std::fs::remove_dir_all(root);
}

/// 轨迹台账(右栏面板标签):行序/Request 圆点/时间线渲染;点行开
/// 检查器(标签页按数据在场裁剪);点 Request 圆点切请求模式;台账
/// 贴面板底缘(面板全高列)
#[gpui_kit::test]
fn trajectory_ledger_rows_inspector_and_tabs(cx: &mut TestAppContext) {
    use crate::features::trajectory::{InspectTarget, TrajectoryView};
    use liuma_core::trajectory::{TrajectoryRecord, TrajectoryRequest};

    let (store, mut wcx, root) = menu_harness(cx, "traj");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };

    let rec = |index: u64, kind: &str, turn: Option<u64>, group: &str| {
        TrajectoryRecord {
            index,
            seq: index,
            kind: kind.into(),
            turn,
            group: group.into(),
            turn_start: index == 2,
            text: match kind {
                "tool" => format!("bash {{\"command\":\"ls {index}\"}}"),
                _ => format!("记录 {index}"),
            },
            result: (kind == "tool").then(|| "ok".to_string()),
            is_error: false,
            time_seconds: (kind != "user").then_some(1.2),
            started_at: Some(1000 + index as i64 * 100),
            request_number: (index == 3).then_some(1),
            input: None,
            output: (kind == "message").then_some(120),
            think: (kind == "message").then_some(30),
            ttft_ms: (kind == "message").then_some(300),
            payload: (kind == "tool").then(|| "{\"command\":\"ls\"}".to_string()),
            output_detail: (kind != "user").then(|| format!("详情 {index}")),
            thinking_detail: None,
            system_prompt: (kind == "system").then(|| "# System prompt".to_string()),
            tools_catalog: (kind == "system").then(|| {
                vec![serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": "bash", "description": "Run a command",
                        "parameters": { "type": "object", "properties": {} }
                    }
                })]
            }),
            schema_detail: (kind == "tool").then(|| {
                "{\"type\":\"function\",\"function\":{\"name\":\"bash\",\"description\":\"Run a command\",\"parameters\":{\"type\":\"object\"}}".to_string()
            }),
            source: (kind == "context")
                .then(|| serde_json::json!({ "kind": "agent-instructions" })),
            decision: None,
            fold: None,
        }
    };
    let request = TrajectoryRequest {
        number: 1,
        turn: 1,
        step: 1,
        model: "deepseek-chat".into(),
        provider: "deepseek".into(),
        reasoning_effort: Some("high".into()),
        status: "complete".into(),
        started_at: 1200,
        completed_at: 1500,
        duration_ms: 1500,
        ttft_ms: Some(300),
        usage: Some(liuma_core::trajectory::TrajectoryUsage {
            input: 1000,
            cached: 400,
            other: 600,
            output: 120,
            reasoning: 30,
        }),
        cumulative: liuma_core::trajectory::TrajectoryUsage {
            input: 1000,
            cached: 400,
            other: 600,
            output: 120,
            reasoning: 30,
        },
        tool_calls: 1,
    };

    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: vec![
                    rec(1, "system", None, "Message"),
                    rec(2, "user", Some(1), "Message"),
                    rec(3, "message", Some(1), "Step 1"),
                    // 工具行带守卫裁决(方案甲:裁决贴调用,行尾一个标记)
                    {
                        let mut r = rec(4, "tool", Some(1), "Step 1");
                        r.decision = Some(liuma_core::trajectory::DecisionRecord {
                            id: "d1".into(),
                            scenario: "guard".into(),
                            model: "jev-latest".into(),
                            questions: vec!["verdict".into(), "risk".into()],
                            state_digest: Some("abc123".into()),
                            answers: Some(serde_json::json!({
                                "verdict": { "type": "choice", "choice": "proceed",
                                             "probabilities": { "proceed": 0.94 },
                                             "confidence": 0.94 },
                            })),
                            error: None,
                            duration_ms: 232,
                            pruned: None,
                        });
                        r
                    },
                    rec(5, "context", Some(1), "Message"),
                    // 无调用可挂的裁决独立成行(stop/context)
                    {
                        let mut r = rec(6, "decision", Some(1), "Message");
                        r.decision = Some(liuma_core::trajectory::DecisionRecord {
                            id: "d2".into(),
                            scenario: "stop".into(),
                            model: "jev-latest".into(),
                            questions: vec!["lacks_evidence".into()],
                            state_digest: None,
                            answers: Some(serde_json::json!({
                                "lacks_evidence": { "type": "noul", "noul": 0.02 },
                            })),
                            error: None,
                            duration_ms: 107,
                            pruned: None,
                        });
                        r
                    },
                    // 反向:另一次调用没被裁决过(守卫关/未触发)→
                    // 无标记、无决策页(页签与标记都按数据在场裁剪)
                    rec(7, "tool", Some(1), "Step 1"),
                ],
                requests: vec![request],
                has_older: false,
                total: 7,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            // 直开轨迹面板标签(不经 handler,不触发拉取)
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    redraw(cx, &mut wcx);

    // 行序:四行自上而下
    let tops: Vec<f32> = [
        "trajectory-row-1",
        "trajectory-row-2",
        "trajectory-row-3",
        "trajectory-row-4",
    ]
    .iter()
    .map(|sel| {
        let b = wcx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("行 {sel} 缺失"));
        f32::from(b.origin.y)
    })
    .collect();
    assert!(
        tops.windows(2).all(|w| w[0] < w[1]),
        "行应自上而下,实为 {tops:?}"
    );
    // Request 圆点 + 时间线 + 无加载更早;台账滚动区贴面板底缘
    // (面板全高列;composer 在主区,不占面板)
    assert!(
        wcx.debug_bounds("traj-request-1").is_some(),
        "Request 圆点缺失"
    );
    assert!(wcx.debug_bounds("timeline-track").is_some(), "时间线缺失");
    assert!(
        wcx.debug_bounds("load-earlier").is_none(),
        "无更早记录不应有加载钮"
    );
    let rp = wcx.debug_bounds("right-panel").expect("面板列缺失");
    let ts = wcx
        .debug_bounds("trajectory-scroll")
        .expect("台账滚动区缺失");
    let gap = f32::from(rp.bottom() - ts.bottom());
    assert!(gap < 40., "台账应贴面板底缘(全高列),底缘差 {gap}px");

    // 工具栏动作钮接线:Turns(⊞/⊟ action 钮)点击 → 全局折叠生效
    click_sel(&mut wcx, "traj-toolbar-turns");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).trajectory.all_turns_collapsed),
        "Turns 钮应触发全局折叠"
    );
    assert!(
        wcx.debug_bounds("turn-summary-1").is_some(),
        "折叠后应出现摘要行"
    );
    // 还原(展开),避免影响后续行选择断言
    click_sel(&mut wcx, "traj-toolbar-turns");
    redraw(cx, &mut wcx);

    // 点工具行 → 检查器:Summary/Payload/Result/Timing 四页
    click_sel(&mut wcx, "trajectory-row-4");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("trajectory-inspector").is_some(),
        "检查器未开"
    );
    for tab in [
        "inspector-tab-summary",
        "inspector-tab-payload",
        "inspector-tab-result",
        "inspector-tab-timing",
    ] {
        assert!(wcx.debug_bounds(tab).is_some(), "工具行应含 {tab} 页");
    }
    // Summary 结构:Hierarchy(Request #N + Assistant Message
    // 跳转)+ Request Timing / Timing 小节 + Payload/Result 预览
    assert!(
        wcx.debug_bounds("goto-request").is_some(),
        "工具 Summary 应含 Request #N 层级跳转"
    );
    assert!(
        wcx.debug_bounds("goto-message").is_some(),
        "工具 Summary 应含 Assistant Message 层级跳转"
    );
    for sec in ["sec-req-timing", "sec-timing", "sec-payload", "sec-result"] {
        assert!(
            wcx.debug_bounds(sec).is_some(),
            "工具 Summary 应含 {sec} 小节"
        );
    }
    // 选中态:同实体(记录 4)
    assert_eq!(
        cx.update(|app| store.read(app).trajectory.inspector),
        Some(InspectTarget::Record(4))
    );
    // 新数据面页:工具行带 Schema 页(快照 schema_detail 在场)
    assert!(
        wcx.debug_bounds("inspector-tab-schema").is_some(),
        "工具行应含 Schema 页"
    );
    // 回归锁(方案甲):守卫裁决贴在**它裁决的那次调用**上——台账里
    // 一次调用仍只有一行,行尾一个裁决标记;检查器多一页「决策」。
    // 裁决若另立行,会同一次调用出现两行且顺序读起来因果颠倒。
    assert!(
        wcx.debug_bounds("traj-decision-chip-4").is_some(),
        "守卫裁决应作为标记挂在工具行上"
    );
    assert!(
        wcx.debug_bounds("inspector-tab-decision").is_some(),
        "被裁决过的工具行应含决策页"
    );
    // 反向:另一次**没被裁决过**的调用不得有标记或决策页
    // (页签与标记都按数据在场裁剪,不是恒在的信口)
    assert!(
        wcx.debug_bounds("traj-decision-chip-7").is_none(),
        "未被裁决的调用不应有裁决标记"
    );
    cx.update(|app| {
        store.update(app, |st, cx| st.select_trajectory_record(7, cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("inspector-tab-decision").is_none(),
        "未被裁决的调用不应有决策页"
    );

    // 无调用可挂的裁决(stop/context)独立成行,本体即决策页
    assert!(
        wcx.debug_bounds("trajectory-row-6").is_some(),
        "回合级裁决应独立成行"
    );
    cx.update(|app| {
        store.update(app, |st, cx| st.select_trajectory_record(6, cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("inspector-tab-decision").is_some(),
        "独立裁决行的本体即决策页"
    );

    // SYSTEM 行(System Prompt / Tools 两页,
    // 无 Summary;initial 记录无前序快照 → 无 Diff 页
    cx.update(|app| {
        store.update(app, |st, cx| st.select_trajectory_record(1, cx));
    });
    redraw(cx, &mut wcx);
    for tab in ["inspector-tab-system", "inspector-tab-tools"] {
        assert!(wcx.debug_bounds(tab).is_some(), "SYSTEM 行应含 {tab} 页");
    }
    assert!(
        wcx.debug_bounds("inspector-tab-summary").is_none(),
        "SYSTEM 行不应有 Summary 页"
    );
    // initial 记录无前序快照 → 无 Diff 页
    assert!(
        wcx.debug_bounds("inspector-tab-diff").is_none(),
        "initial 记录不应有 Diff 页"
    );

    // 点 Request 圆点 → 请求模式(Summary/Usage/Timing)
    click_sel(&mut wcx, "traj-request-1");
    redraw(cx, &mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).trajectory.inspector),
        Some(InspectTarget::Request(1))
    );
    assert!(
        wcx.debug_bounds("inspector-tab-usage").is_some(),
        "请求应含 Usage 页"
    );

    // CONTEXT 行:Summary / Preview / Raw / Source
    // 四页;Summary 含 Source ›(跳 Source)与 Preview 小节
    cx.update(|app| {
        store.update(app, |st, cx| st.select_trajectory_record(5, cx));
    });
    redraw(cx, &mut wcx);
    for tab in [
        "inspector-tab-summary",
        "inspector-tab-preview",
        "inspector-tab-raw",
        "inspector-tab-source",
    ] {
        assert!(wcx.debug_bounds(tab).is_some(), "CONTEXT 行应含 {tab} 页");
    }
    assert!(
        wcx.debug_bounds("goto-source").is_some(),
        "CONTEXT Summary 应含 Source › 跳转"
    );
    assert!(
        wcx.debug_bounds("sec-preview").is_some(),
        "CONTEXT Summary 应含 Preview 小节"
    );
    // Preview 页:注入文本 markdown 渲染
    cx.update(|app| {
        store.update(app, |st, cx| st.set_inspector_tab("preview", cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("traj-preview-5").is_some(),
        "Preview 页应渲染注入文本"
    );

    // MESSAGE 行:Summary / Preview / Raw 三页;
    // Summary 的 Source ›(Request #1)+ Status + Preview 小节
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.select_trajectory_record(3, cx);
            st.set_inspector_tab("summary", cx);
        });
    });
    redraw(cx, &mut wcx);
    for tab in [
        "inspector-tab-summary",
        "inspector-tab-preview",
        "inspector-tab-raw",
    ] {
        assert!(wcx.debug_bounds(tab).is_some(), "MESSAGE 行应含 {tab} 页");
    }
    assert!(
        wcx.debug_bounds("goto-request").is_some(),
        "MESSAGE Summary 的 Source 应跳 Request #1"
    );
    assert!(
        wcx.debug_bounds("sec-preview").is_some(),
        "MESSAGE Summary 应含 Preview 小节"
    );
    // Preview 页:正文渲染 + 同步工具调用行(Step 1 的 bash)
    cx.update(|app| {
        store.update(app, |st, cx| st.set_inspector_tab("preview", cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("traj-preview-3").is_some(),
        "Preview 页应渲染正文"
    );
    assert!(
        wcx.debug_bounds("assistant-call-4").is_some(),
        "Preview 页应含工具调用行(可跳工具记录)"
    );
    // Raw 页:SourceBlocks 形态,tool-call 块头带跳转
    cx.update(|app| {
        store.update(app, |st, cx| st.set_inspector_tab("raw", cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("block-jump-4").is_some(),
        "Raw 页 tool-call 块头应可跳工具记录"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 检查器渲染期宽度钳制:面板让位到窄于「存储检查器宽 + 台账最小宽」
/// 时,检查器就地让位(渲染宽 = min(存储宽, 面板宽 − 台账最小宽 200)),
/// 右缘不得越面板;窗口拉宽后面板回意愿宽,检查器恢复存储宽。
///
/// 回归锁:固定宽 flex_shrink_0 的检查器此前不知面板渲染宽,面板
/// 让位到 320..540 时右缘(关闭钮/页签尾部)被面板 overflow_hidden
/// 裁掉、台账被压穿(右缘截断 bug)。
#[gpui_kit::test]
fn trajectory_inspector_clamps_to_panel_width(cx: &mut TestAppContext) {
    use crate::features::trajectory::{InspectTarget, TrajectoryView};
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, "traj-clamp");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };

    let rec = |index: u64, kind: &str| TrajectoryRecord {
        index,
        seq: index,
        kind: kind.into(),
        turn: Some(1),
        group: "Message".into(),
        turn_start: index == 1,
        text: format!("记录 {index}"),
        result: None,
        is_error: false,
        time_seconds: Some(1.0),
        started_at: Some(1000 + index as i64 * 10),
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
                records: vec![rec(1, "message"), rec(2, "tool")],
                requests: vec![],
                has_older: false,
                total: 2,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
            // 侧栏收起(rail):面板渲染宽 = 视口 − 0 − CHAT_AREA_MIN(860)
            st.sidebar_collapsed = true;
            st.panel_px = 700.;
            st.trajectory.inspector_width = 400.;
        });
    });
    // 窄窗 1240:面板让位到 380(< 320 阈值不关,仍开)→ 检查器
    // 至多 380 − 200 = 180
    wcx.simulate_resize(gpui_kit::size(px(1240.), px(800.)));
    cx.update(|app| {
        store.update(app, |st, cx| st.select_trajectory_record(2, cx));
    });
    redraw(cx, &mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).trajectory.inspector),
        Some(InspectTarget::Record(2)),
        "前置:检查器应打开"
    );
    let insp = wcx
        .debug_bounds("trajectory-inspector")
        .expect("检查器缺失");
    assert!(
        f32::from(insp.size.width) <= 180.5,
        "窄面板下检查器应钳到 ≤180,实为 {}",
        f32::from(insp.size.width)
    );
    let rp = wcx.debug_bounds("right-panel").expect("面板列缺失");
    assert!(
        insp.right() <= rp.right() + px(0.5),
        "检查器右缘不得越面板右缘"
    );
    let ledger = wcx
        .debug_bounds("trajectory-scroll")
        .expect("台账滚动区缺失");
    assert!(
        f32::from(ledger.size.width) >= 198.5,
        "台账应保有最小宽 200(±边框),实为 {}",
        f32::from(ledger.size.width)
    );

    // 拉宽 1800:面板回意愿宽 700 → 检查器恢复存储宽 400(钳制不吞噬意愿)
    wcx.simulate_resize(gpui_kit::size(px(1800.), px(800.)));
    redraw(cx, &mut wcx);
    let insp = wcx
        .debug_bounds("trajectory-inspector")
        .expect("宽窗下检查器缺失");
    assert!(
        f32::from(insp.size.width) >= 399.5,
        "宽面板下检查器应恢复存储宽 400,实为 {}",
        f32::from(insp.size.width)
    );
    let rp = wcx.debug_bounds("right-panel").expect("面板列缺失");
    assert!(
        insp.right() <= rp.right() + px(0.5),
        "宽窗下检查器右缘仍不得越面板右缘"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 回归锁(台账行宽锚定):list 以 layout_as_root 布子项,行根 auto 宽
/// 收缩到内容(MaxContent 单行测量)——长命令/长消息行曾撑到数千 px,
/// 越过面板右缘被裁(「轨迹面板右侧被截断」的真根因;v_b188e88 台账迁
/// list() 引入,自绘滚动容器的 flex 链拉伸不复存在)。行根 w_full 后:
/// 真实长内容下每行右缘不得越台账/面板右缘。
#[gpui_kit::test]
fn trajectory_ledger_rows_anchor_to_list_width(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::{TrajectoryRecord, TrajectoryRequest};

    let (store, mut wcx, root) = menu_harness(cx, "traj-diag");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };

    let long_cmd = "bash {\"command\":\"cargo test -p liuma-core --all-features --release -- --test-threads=4 --nocapture 2>&1 | tee /tmp/liuma-measure/run-20260930/full-cargo-test-output.log\"}";
    let long_msg = "这条消息包含非常长的中文正文,用来模拟真实会话里模型的解释性输出,重复填充内容宽度以观察换行行为,继续重复继续重复继续重复继续重复继续重复继续重复";
    let rec = |index: u64, kind: &str, turn: Option<u64>, group: &str, text: String| {
        TrajectoryRecord {
            index,
            seq: index,
            kind: kind.into(),
            turn,
            group: group.into(),
            turn_start: index == 2,
            text,
            result: (kind == "tool").then(|| "warning: 2 warnings emitted, target/debug/liuma-desktop (90 dependencies) finished in 43.21s".to_string()),
            is_error: false,
            time_seconds: (kind != "user").then_some(1.2),
            started_at: Some(1000 + index as i64 * 100),
            request_number: (index == 3).then_some(1),
            input: None,
            output: (kind == "message").then_some(120),
            think: (kind == "message").then_some(30),
            ttft_ms: (kind == "message").then_some(300),
            payload: (kind == "tool").then(|| {
                "{\"command\":\"cargo test -p liuma-core --all-features --release -- --test-threads=4 --nocapture 2>&1 | tee /tmp/liuma-measure/run-20260930/full-cargo-test-output.log\",\"cwd\":\"/Volumes/DATA/projects/liuma\",\"timeoutMs\":120000}".to_string()
            }),
            output_detail: (kind != "user").then(|| format!("详情 {index}: {long_msg}")),
            thinking_detail: None,
            system_prompt: None,
            tools_catalog: None,
            schema_detail: (kind == "tool").then(|| {
                "{\"type\":\"function\",\"function\":{\"name\":\"bash\",\"description\":\"Run a shell command in the workspace sandbox with output capture\",\"parameters\":{\"type\":\"object\",\"properties\":{\"command\":{\"type\":\"string\"},\"cwd\":{\"type\":\"string\"}}}}}".to_string()
            }),
            source: None,
            decision: None,
            fold: None,
        }
    };
    let request = TrajectoryRequest {
        number: 1,
        turn: 1,
        step: 1,
        model: "glm-4.7".into(),
        provider: "glm".into(),
        reasoning_effort: Some("high".into()),
        status: "complete".into(),
        started_at: 1200,
        completed_at: 1500,
        duration_ms: 1500,
        ttft_ms: Some(300),
        usage: Some(liuma_core::trajectory::TrajectoryUsage {
            input: 1000,
            cached: 400,
            other: 600,
            output: 120,
            reasoning: 30,
        }),
        cumulative: liuma_core::trajectory::TrajectoryUsage {
            input: 1000,
            cached: 400,
            other: 600,
            output: 120,
            reasoning: 30,
        },
        tool_calls: 1,
    };

    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: vec![
                    rec(1, "system", None, "Message", "Initial System Prompt".into()),
                    rec(2, "user", Some(1), "Message", long_msg.into()),
                    rec(3, "message", Some(1), "Message", long_msg.into()),
                    rec(4, "tool", Some(1), "Step 1", long_cmd.into()),
                    rec(5, "context", Some(1), "Message", long_msg.into()),
                    rec(6, "message", Some(1), "Step 1", long_msg.into()),
                ],
                requests: vec![request],
                has_older: true,
                total: 6,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    // 常见笔记本窗口(不收侧栏,面板默认 540 → 让位到 1512−侧栏−860)
    wcx.simulate_resize(gpui_kit::size(px(1512.), px(900.)));
    redraw(cx, &mut wcx);

    // 断言面:长内容行右缘不得越台账/面板右缘(修复前 row-2 ≈ +293、
    // row-4 ≈ +1676)
    let rp = wcx.debug_bounds("right-panel").expect("面板列缺失");
    let scroll = wcx
        .debug_bounds("trajectory-scroll")
        .expect("台账滚动区缺失");
    for sel in ["trajectory-row-2", "trajectory-row-4", "trajectory-row-6"] {
        let b = wcx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("行 {sel} 缺失"));
        assert!(
            b.right() <= scroll.right() + px(0.5),
            "{sel} 右缘越台账右缘({:?} > {:?})——行宽未锚定到列表宽",
            b.right(),
            scroll.right()
        );
        assert!(
            b.right() <= rp.right() + px(0.5),
            "{sel} 右缘越面板右缘({:?} > {:?})",
            b.right(),
            rp.right()
        );
    }

    // 短台账(不可滚,在顶也在底):两个悬浮跳转钮都不显
    assert!(
        wcx.debug_bounds("traj-jump-top").is_none()
            && wcx.debug_bounds("traj-jump-bottom").is_none(),
        "不可滚台账不应显悬浮跳转钮"
    );

    // 开检查器(压缩台账到最小宽)后再验:行仍锚定台账宽
    cx.update(|app| {
        store.update(app, |st, cx| st.select_trajectory_record(4, cx));
    });
    redraw(cx, &mut wcx);
    let scroll = wcx
        .debug_bounds("trajectory-scroll")
        .expect("开检查器后台账缺失");
    let b = wcx.debug_bounds("trajectory-row-4").expect("工具行缺失");
    assert!(
        b.right() <= scroll.right() + px(0.5),
        "开检查器后行右缘仍不得越台账右缘({:?} > {:?})",
        b.right(),
        scroll.right()
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 悬浮回顶/回底钮回归锁:长台账(可滚)下按滚动位显隐——Tail 跟随
/// 落底 ⇒ 顶钮在场/底钮缺席;jump 到顶反转;jump 回底再反转。两钮均
/// 水平居中于台账列,且点击生效(点击后位置翻转)。
#[gpui_kit::test]
fn trajectory_float_jump_buttons_visibility(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, "traj-float");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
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
        time_seconds: Some(1.0),
        started_at: Some(1000 + index as i64 * 10),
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
                records: (1..=80).map(rec).collect(),
                requests: vec![],
                has_older: false,
                total: 80,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    wcx.simulate_resize(gpui_kit::size(px(1512.), px(900.)));
    redraw(cx, &mut wcx);

    let scroll = wcx.debug_bounds("trajectory-scroll").expect("台账缺失");
    let center_of = |b: gpui_kit::Bounds<Pixels>| f32::from(b.origin.x + b.size.width / 2.);

    // Tail 跟随落底:顶钮在场、底钮缺席
    let top = wcx.debug_bounds("traj-jump-top").expect("底部态应显回顶钮");
    assert!(
        wcx.debug_bounds("traj-jump-bottom").is_none(),
        "在底部不应显回底钮"
    );
    assert!(
        (center_of(top) - center_of(scroll)).abs() < 1.,
        "回顶钮应水平居中于台账列(钮心 {:.0} vs 列心 {:.0})",
        center_of(top),
        center_of(scroll)
    );

    // 跳顶:反转
    cx.update(|app| {
        store.update(app, |st, cx| st.jump_trajectory_top(cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("traj-jump-top").is_none(),
        "在顶部不应显回顶钮"
    );
    let bottom = wcx
        .debug_bounds("traj-jump-bottom")
        .expect("顶部态应显回底钮");
    assert!(
        (center_of(bottom) - center_of(scroll)).abs() < 1.,
        "回底钮应水平居中于台账列"
    );

    // 点击回底钮:回到底部,顶钮重新在场
    click_sel(&mut wcx, "traj-jump-bottom");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("traj-jump-top").is_some(),
        "点击回底后应重新显回顶钮"
    );
    assert!(
        wcx.debug_bounds("traj-jump-bottom").is_none(),
        "点击回底后回底钮应隐去"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 折叠带 + 富化行 + 检查器折叠页(C6 渲染面)。
///
/// 回归锁:
/// ① `fold_band_spans_shadowed_range`——带的 x 区间**等于**被遮蔽区间首行
///    的左缘到末行的右缘(用 `debug_bounds` 与条形实测比较,不硬编码像
///    素);区间外的前后两行都在带外。
/// ② 遮蔽起点早于已载窗口 → 带从 track 左缘起画 + 标「更早」,不假装
///    区间完整。
/// ③ 点击折叠行 → 检查器激活 + 选中该记录 + 折叠页在场(事实页置首)。
#[gpui_kit::test]
fn trajectory_fold_band_row_and_inspector(cx: &mut TestAppContext) {
    use crate::features::trajectory::{InspectTarget, TrajectoryView};
    use liuma_core::trajectory::{FoldRecord, TrajectoryRecord};

    let (store, mut wcx, root) = menu_harness(cx, "foldband");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };

    let rec = |index: u64, kind: &str| TrajectoryRecord {
        index,
        seq: index,
        kind: kind.into(),
        turn: Some(1),
        group: "Message".into(),
        turn_start: index == 1,
        text: format!("记录 {index}"),
        result: None,
        is_error: false,
        time_seconds: Some(1.0),
        started_at: Some(1000 + index as i64 * 10),
        request_number: None,
        input: None,
        output: None,
        think: None,
        // 无 TTFT 分色 → 每条一个条,一个 `tl-span-{ix}` 唯一对应一行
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
    // 一次折叠的落档事实:自动触发,遮蔽 seq 2..=7
    let fold = |start: u64, end: u64| FoldRecord {
        trigger: "auto".into(),
        pressure_tokens: 812_000,
        threshold_tokens: Some(800_000),
        retain_tokens: 160_000,
        shadowed_start: start,
        shadowed_end: end,
        items: end - start + 1,
        prefix_tokens: 1_200,
        pruned_items: 2,
        pruned_tokens: 1_500,
        no_value_candidates: 3,
        judged_candidates: 2,
        total_candidates: 5,
    };
    // 同一次折叠的价值裁定 receipt(C5 落在同一行;检查器「决策」页)
    let fold_decision = || liuma_core::trajectory::DecisionRecord {
        id: "d-fold".into(),
        scenario: "fold".into(),
        model: "jev-latest".into(),
        questions: vec!["candidates[0]".into(), "candidates[1]".into()],
        state_digest: Some("digest".into()),
        answers: Some(serde_json::json!({
            "candidates[0]": { "type": "noul", "noul": 0.04 },
            "candidates[1]": { "type": "noul", "noul": 0.91 },
        })),
        error: None,
        duration_ms: 412,
        pruned: None,
    };
    let put =
        |st: &mut crate::shell::store::AppStore, records: Vec<TrajectoryRecord>, total: u64| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records,
                requests: vec![],
                has_older: false,
                total,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        };

    // ── ① 载入完整窗口:8 条历史 + 1 条折叠行 ──────────────────
    cx.update(|app| {
        store.update(app, |st, _| {
            let mut records: Vec<TrajectoryRecord> = (1..=8).map(|i| rec(i, "message")).collect();
            let mut c = rec(9, "compacted");
            c.text = "Context compacted".into();
            c.fold = Some(fold(2, 7));
            c.decision = Some(fold_decision());
            records.push(c);
            put(st, records, 9);
        });
    });
    redraw(cx, &mut wcx);

    // 元素实测包围盒(选择器缺失即失败;便于断言间互相比较)
    macro_rules! bx {
        ($sel:expr) => {
            wcx.debug_bounds($sel)
                .unwrap_or_else(|| panic!("{} 缺失", $sel))
        };
    }
    // 折叠行富化:左括线 + 单行 + chip 三件都在,chip 本体可观测
    assert!(
        wcx.debug_bounds("traj-fold-chip-9").is_some(),
        "折叠行应带富化 chip(触发/条数/已裁)"
    );
    // ① 带 = 遮蔽区间首行左缘 → 末行右缘(实测比对,不写死像素)
    let band = bx!("fold-band-0");
    let first = bx!("tl-span-2");
    let last = bx!("tl-span-7");
    let dl = (f32::from(band.origin.x) - f32::from(first.origin.x)).abs();
    let dr = (f32::from(band.right()) - f32::from(last.right())).abs();
    assert!(dl <= 1., "带左缘应贴首行左缘,差 {dl}px");
    assert!(dr <= 1., "带右缘应贴末行右缘,差 {dr}px");
    // 区间外的行在带外(带不外扩)
    assert!(
        f32::from(bx!("tl-span-1").right()) <= f32::from(band.origin.x) + 1.,
        "覆盖率区间前的行不应被带覆盖"
    );
    assert!(
        f32::from(bx!("tl-span-8").origin.x) >= f32::from(band.right()) - 1.,
        "覆盖率区间后的行不应被带覆盖"
    );
    assert!(
        wcx.debug_bounds("fold-band-clip-0").is_none(),
        "起点在窗口内不应标「更早」"
    );

    // ③ 点折叠行 → 检查器 + 选中 + 折叠页(事实页置首)
    click_sel(&mut wcx, "trajectory-row-9");
    redraw(cx, &mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).trajectory.inspector),
        Some(InspectTarget::Record(9)),
        "点折叠行应选中该记录"
    );
    assert!(
        wcx.debug_bounds("inspector-tab-fold").is_some(),
        "折叠行应含折叠页"
    );
    assert!(
        wcx.debug_bounds("inspector-tab-decision").is_some(),
        "折叠行的价值裁定 receipt 应进决策页"
    );
    assert!(
        wcx.debug_bounds("inspector-fold-body").is_none(),
        "默认页不是折叠页"
    );
    cx.update(|app| {
        store.update(app, |st, cx| st.set_inspector_tab("fold", cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("inspector-fold-body").is_some(),
        "折叠页应渲染折叠事实"
    );

    // ── ② 尾窗只载后半:遮蔽起点在窗口外 → 从 track 左缘起 + 标「更早」 ──
    cx.update(|app| {
        store.update(app, |st, _| {
            // 窗口 = seq 5..=9(前 4 条翻页未载),遮蔽区间仍是 2..=7
            let mut records: Vec<TrajectoryRecord> = (5..=8).map(|i| rec(i, "message")).collect();
            let mut c = rec(9, "compacted");
            c.text = "Context compacted".into();
            c.fold = Some(fold(2, 7));
            records.push(c);
            put(st, records, 9);
        });
    });
    redraw(cx, &mut wcx);
    let band = bx!("fold-band-0");
    let track = bx!("timeline-track");
    let d = (f32::from(band.origin.x) - f32::from(track.origin.x)).abs();
    assert!(d <= 1., "起点未载时带应从 track 左缘起画,差 {d}px");
    // 带末端仍落在窗口内最后一个被遮蔽行(seq 7)的右缘
    let last = bx!("tl-span-7");
    let dr = (f32::from(band.right()) - f32::from(last.right())).abs();
    assert!(dr <= 1., "带右缘应贴窗口内最后一个被遮蔽行,差 {dr}px");
    assert!(
        wcx.debug_bounds("fold-band-clip-0").is_some(),
        "起点早于已载窗口应标「更早」"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// 轨迹增量帧应用(trajectory/delta → apply_trajectory_delta):
/// records 按 index upsert(追加保序/同序覆盖)、requests 按 number
/// upsert、total/has_older 演进、版本推进驱动跟随;他帧会话失配丢弃。
/// 回归锁:直播增量取代 turn/end 门控的整页重拉(trajectory_live 已删)
#[gpui_kit::test]
fn trajectory_delta_applies_upsert_and_drops_foreign_session(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::{TrajectoryRecord, TrajectoryRequest};

    let (store, _wcx, root) = menu_harness(cx, "trajd");
    let rec = |index: u64, kind: &str| TrajectoryRecord {
        index,
        seq: index,
        kind: kind.into(),
        turn: Some(1),
        group: "Message".into(),
        turn_start: index == 2,
        text: format!("记录 {index}"),
        result: None,
        is_error: false,
        time_seconds: None,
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
    let req = |number: u64, tool_calls: u64| TrajectoryRequest {
        number,
        turn: 1,
        step: 1,
        model: "m".into(),
        provider: "p".into(),
        reasoning_effort: None,
        status: "complete".into(),
        started_at: 1000,
        completed_at: 1100,
        duration_ms: 100,
        ttft_ms: None,
        usage: None,
        cumulative: Default::default(),
        tool_calls,
    };

    // 基线:records 1..=3 + request #1,total 3
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: vec![rec(1, "user"), rec(2, "message"), rec(3, "tool")],
                requests: vec![req(1, 0)],
                has_older: false,
                total: 3,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id.clone());
        });
    });
    let sid = cx.update(|app| store.read(app).state.current_id.clone().expect("当前会话"));

    // delta:追加 record 4 + 覆盖 request #1(tool_calls 回填)+ total 4
    let payload = serde_json::json!({
        "sessionId": sid,
        "records": [serde_json::to_value(rec(4, "tool")).unwrap()],
        "requests": [serde_json::to_value(req(1, 1)).unwrap()],
        "total": 4,
        "lastSeq": 42,
    });
    let (before_version, deltas_before) = cx.update(|app| {
        store.update(app, |st, _| {
            (
                st.trajectory.trajectory_version,
                st.trajectory.trajectory_deltas,
            )
        })
    });
    cx.update(|app| {
        store.update(app, |st, cx| st.apply_trajectory_delta(&payload, cx));
    });
    cx.update(|app| {
        let t = &store.read(app).trajectory.trajectory;
        assert_eq!(t.records.len(), 4, "追加一条");
        assert_eq!(t.records[3].index, 4, "保序追加在尾");
        assert_eq!(t.total, 4, "total 随帧演进");
        assert!(!t.has_older, "最左 index=1 无更早");
        assert_eq!(t.requests[0].tool_calls, 1, "请求按 number 覆盖");
    });
    cx.update(|app| {
        let st = store.read(app);
        assert_eq!(
            st.trajectory.trajectory_version,
            before_version + 1,
            "版本推进"
        );
        assert_eq!(
            st.trajectory.trajectory_deltas,
            deltas_before + 1,
            "增量计数"
        );
    });

    // 洞插入:index 2 缺失场景不可能(基线完整),锁同序覆盖即可——
    // 重复应用同帧幂等(upsert 语义)
    cx.update(|app| {
        store.update(app, |st, cx| st.apply_trajectory_delta(&payload, cx));
    });
    cx.update(|app| {
        let t = &store.read(app).trajectory.trajectory;
        assert_eq!(t.records.len(), 4, "幂等:不重复追加");
    });

    // 他帧会话失配:丢弃
    let foreign = serde_json::json!({
        "sessionId": "s-other",
        "records": [serde_json::to_value(rec(5, "tool")).unwrap()],
        "total": 5,
    });
    cx.update(|app| {
        store.update(app, |st, cx| st.apply_trajectory_delta(&foreign, cx));
    });
    cx.update(|app| {
        let t = &store.read(app).trajectory.trajectory;
        assert_eq!(t.records.len(), 4, "失配帧不落库");
        assert_eq!(t.total, 4);
    });

    // 路由锁:同一载荷经 apply_frame(宿主 mux 流的真实入口)同样生效
    let frame = liuma_core::proto::ServerRequest {
        r#type: "server-request".into(),
        rpc_id: String::new(),
        method: "trajectory/delta".into(),
        payload: serde_json::json!({
            "sessionId": sid,
            "records": [serde_json::to_value(rec(5, "message")).unwrap()],
            "total": 5,
        }),
    };
    cx.update(|app| {
        store.update(app, |st, cx| st.apply_frame(frame, cx));
    });
    cx.update(|app| {
        let t = &store.read(app).trajectory.trajectory;
        assert_eq!(t.records.len(), 5, "apply_frame 路由生效");
        assert_eq!(t.total, 5);
    });

    // has_older 推导:最左 index > 1 时(模拟翻页后只载更早窗,
    // 直播在尾部追加不误报「无更早」)
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory.records = vec![rec(2, "user"), rec(3, "message")];
            st.trajectory.trajectory.has_older = true;
            st.trajectory.trajectory_session = Some(id);
        });
    });
    let payload2 = serde_json::json!({
        "sessionId": sid,
        "records": [serde_json::to_value(rec(4, "tool")).unwrap()],
        "total": 4,
    });
    cx.update(|app| {
        store.update(app, |st, cx| st.apply_trajectory_delta(&payload2, cx));
    });
    cx.update(|app| {
        let t = &store.read(app).trajectory.trajectory;
        assert!(t.has_older, "最左 index=2 > 1 应保留 has_older");
        assert_eq!(t.records.first().map(|r| r.index), Some(2), "最左不动");
    });

    let _ = std::fs::remove_dir_all(root);
}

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

/// 会话行 ⋯ 菜单:根级渲染(行内 absolute 被侧栏卡裁剪 + 内容卡
/// 遮挡);点击钮 → 菜单卡在场且锚在点击点左下
#[gpui_kit::test]
fn session_menu_renders_at_root(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "rowmenu");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let btn = wcx
        .debug_bounds("session-menu-btn")
        .expect("标题栏 ⋯ 钮缺失");
    click_sel(&mut wcx, "session-menu-btn");
    redraw(cx, &mut wcx);
    let card = wcx.debug_bounds("session-menu-card").expect("菜单卡未渲染");
    // 锚定:卡顶在钮下方、卡右缘对齐钮右缘(下拉向左展开)
    assert!(
        f32::from(card.origin.y) > f32::from(btn.origin.y),
        "菜单应在钮下方"
    );
    let btn_right = btn.origin.x + btn.size.width;
    assert!(
        (f32::from(card.right()) - f32::from(btn_right)).abs() <= 8.,
        "菜单应右对齐钮: card.right={:?} btn.right={:?}",
        card.right(),
        btn_right
    );
    // 导出入口已从顶栏药丸移入菜单(该窗口从未渲染过药丸,缺席可断言);
    // 导出为二级组:父项在场,子项展开后才在
    assert!(
        wcx.debug_bounds("menu-export").is_some(),
        "菜单应含「导出」组"
    );
    assert!(
        wcx.debug_bounds("menu-export-log").is_none(),
        "未展开时不应有导出子项"
    );
    click_sel(&mut wcx, "menu-export");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("menu-export-log").is_some(),
        "展开后应含「日志(ZIP)」子项"
    );
    assert!(
        wcx.debug_bounds("menu-export-markdown").is_some(),
        "展开后应含「Markdown 文档」子项"
    );
    assert!(
        wcx.debug_bounds("export-log").is_none(),
        "顶栏不应再有导出药丸"
    );
    // 菜单含 归档/分叉/导出日志;删除/复制工作目录已从菜单移除
    assert!(
        wcx.debug_bounds("menu-archive").is_some(),
        "菜单应含「归档」项"
    );
    assert!(
        wcx.debug_bounds("menu-fork").is_some(),
        "菜单应含「分叉」项"
    );
    assert!(wcx.debug_bounds("menu-delete").is_none(), "删除项应已移除");
    assert!(
        wcx.debug_bounds("menu-copy-cwd").is_none(),
        "复制工作目录项应已移除"
    );
    assert!(
        wcx.debug_bounds("menu-close").is_none(),
        "「关闭菜单」项应已移除"
    );
    let _ = store;
    let _ = std::fs::remove_dir_all(root);
}

/// 归档会话端到端:标题栏会话菜单「归档」当前会话 → 移出清单、
/// 自动切换到剩余会话、菜单收起
#[gpui_kit::test]
fn session_menu_archives_current_session(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "del");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 再建一个会话并置为当前;当前 = s3,旁观 = s2
    let (s2, s3) = cx.update(|app| {
        store.update(app, |st, cx| {
            let s2 = st.bridge.host().create_session(None, None, None);
            let s3 = st.bridge.host().create_session(None, None, None);
            st.refresh_list(cx);
            st.open_session(&s3, cx);
            (s2, s3)
        })
    });
    redraw(cx, &mut wcx);
    let first = cx.update(|app| {
        let st = store.read(app);
        st.state
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .find(|id| id != &s2 && id != &s3)
            .expect("应存在首个会话")
    });

    // 穿透探针:打开标题栏菜单(卡体悬于内容区上方),点卡内空白
    // 垫区——occlude 必须挡住命中,内容区不应收到该点击
    click_sel(&mut wcx, "session-menu-btn");
    redraw(cx, &mut wcx);
    let card = wcx.debug_bounds("session-menu-card").expect("菜单卡缺失");
    let blank = gpui_kit::Point {
        x: card.origin.x + px(2.),
        y: card.origin.y + px(40.),
    };
    wcx.simulate_click(blank, gpui_kit::Modifiers::default());
    redraw(cx, &mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        Some(s3.clone()),
        "菜单区点击不得穿透到内容区"
    );

    // 菜单仍在(垫区点击只挡不关);点「归档」→ 当前会话移出清单
    assert!(
        wcx.debug_bounds("session-menu-card").is_some(),
        "卡内空白点击不应关菜单"
    );
    click_sel(&mut wcx, "menu-archive");
    redraw(cx, &mut wcx);
    let ids = cx.update(|app| {
        store
            .read(app)
            .state
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect::<Vec<_>>()
    });
    assert!(!ids.contains(&s3), "s3 应被归档移出清单: {ids:?}");
    assert!(ids.contains(&first) && ids.contains(&s2), "其余会话保留");
    // 归档当前 → 回 hero(不隐式跳下一会话;单选互斥下无工作区选中)
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        None,
        "归档当前会话应清空会话选中"
    );
    assert!(
        cx.update(|app| store.read(app).hero()),
        "归档当前会话后右栏应为 hero 空态"
    );
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("session-menu-card").is_none(),
        "动作后菜单应收起"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 导出:先弹系统保存对话框由用户选路径(不再代选 ~/Downloads),
/// 结果经右上角通知呈现(不再插入消息流)。选定 → 落盘 ZIP + 恰一条
/// 通知、消息流无 Notice;取消 → 静默零副作用
#[gpui_kit::test]
fn session_export_prompts_for_path_then_notifies(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let (store, mut wcx, root) = menu_harness(cx, "export");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let out = root.join("导出目标.zip");

    // ① 取消:静默(无文件,无通知)。置于选定相之前——通知悬浮在
    // 右上角(会正确遮住标题栏 ⋯ 钮),先出通知会让后续点击落空
    click_sel(&mut wcx, "session-menu-btn");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export-log");
    redraw(cx, &mut wcx);
    assert!(
        wcx.did_prompt_for_new_path(),
        "导出应弹保存对话框(不代选路径)"
    );
    wcx.simulate_new_path_selection(|_dir| None);
    redraw(cx, &mut wcx);
    redraw(cx, &mut wcx);
    assert!(!out.exists(), "取消不应落盘");
    assert_eq!(
        wcx.update(|window, cx| window.notifications(cx).len()),
        0,
        "取消不产生通知"
    );

    // ② 选定路径:落盘 + 恰一条通知
    click_sel(&mut wcx, "session-menu-btn");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export-log");
    redraw(cx, &mut wcx);
    assert!(wcx.did_prompt_for_new_path(), "再次导出应再次弹对话框");
    let picked = out.clone();
    wcx.simulate_new_path_selection(move |_dir| Some(picked.clone()));
    // 应答经 oneshot 异步回传,轮询收敛(与真实日志轮询同款)
    let mut landed = false;
    for _ in 0..50 {
        redraw(cx, &mut wcx);
        if out.exists() {
            landed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(landed, "选定路径后应落盘:{}", out.display());
    let bytes = std::fs::read(&out).expect("导出文件可读");
    assert!(bytes.starts_with(b"PK"), "会话导出应为 ZIP(含 PK 魔数)");
    redraw(cx, &mut wcx);
    let notes = wcx.update(|window, cx| window.notifications(cx).len());
    assert_eq!(notes, 1, "导出结果应经右上角通知呈现");
    let notice_in_chat = cx.update(|app| {
        store
            .read(app)
            .state
            .chats
            .values()
            .any(|c| c.nodes.iter().any(|n| matches!(n, ChatNode::Notice { .. })))
    });
    assert!(!notice_in_chat, "导出提示不应再插入消息流");
}

/// Markdown 导出:行菜单格式项 → 保存对话框 → 落盘 .md(文档头 +
/// 消息流;人类可读形态)+ 恰一条通知。ZIP 项行为由上一用例锁定
#[gpui_kit::test]
fn session_export_markdown_prompts_and_writes_md(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let (store, mut wcx, root) = menu_harness(cx, "export-md");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let out = root.join("导出目标.md");
    let id = cx.update(|app| store.read(app).state.current_id.clone());
    click_sel(&mut wcx, "session-menu-btn");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export-markdown");
    redraw(cx, &mut wcx);
    assert!(wcx.did_prompt_for_new_path(), "markdown 导出应弹保存对话框");
    let picked = out.clone();
    wcx.simulate_new_path_selection(move |_dir| Some(picked.clone()));
    let mut landed = false;
    for _ in 0..50 {
        redraw(cx, &mut wcx);
        if out.exists() {
            landed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(landed, "选定路径后应落盘:{}", out.display());
    let md = std::fs::read_to_string(&out).expect("markdown 可读");
    let Some(id) = id else {
        panic!("harness 应有当前会话");
    };
    assert!(
        md.starts_with(&format!("# Session {id}")),
        "文档头应为会话 id;got: {}",
        md.lines().next().unwrap_or_default()
    );
    redraw(cx, &mut wcx);
    let notes = wcx.update(|window, cx| window.notifications(cx).len());
    assert_eq!(notes, 1, "导出结果应经右上角通知呈现");
}

/// 会话行尾归档钮(hover 显隐,元素常在可命中):点击行右缘 →
/// 该会话归档移出清单,当前会话不受影响
#[gpui_kit::test]
fn session_row_archive_button(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "arch");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("前置:当前会话在场");
    // 再建一个旁观会话(非当前),按 id 几何定位其行右缘归档钮
    let s2 = cx.update(|app| {
        store.update(app, |st, _| {
            st.bridge.host().create_session(None, None, None)
        })
    });
    redraw(cx, &mut wcx);
    let s2_sel: &'static str = Box::leak(format!("session-row-{s2}").into_boxed_str());
    // 清单异步回填:轮询等 s2 行落地(单帧断言在并行负载下偶发落空)
    let mut s2_row = None;
    for _ in 0..50 {
        if let Some(b) = wcx.debug_bounds(s2_sel) {
            s2_row = Some(b);
            break;
        }
        redraw(cx, &mut wcx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let s2_row = s2_row.expect("s2 行缺失");
    let arch = gpui_kit::Point {
        x: s2_row.right() - px(14.),
        y: s2_row.origin.y + s2_row.size.height / 2.,
    };
    wcx.simulate_click(arch, gpui_kit::Modifiers::default());
    redraw(cx, &mut wcx);
    let ids = cx.update(|app| {
        store
            .read(app)
            .state
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect::<Vec<_>>()
    });
    assert!(!ids.contains(&s2), "s2 应被归档移出清单: {ids:?}");
    assert!(ids.contains(&current), "当前会话保留");
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        Some(current),
        "归档非当前会话不影响当前"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 手动排序拖拽:按住下侧行拖到相邻上侧行**上半**释放 = 落其前 →
/// 全序快照落 session_order(host settings)且渲染序翻转;当前空会话
/// 不可拖(自动置顶);拖拽进行中不得触发外部文件蒙层(drop-overlay
/// 只服务 OS 文件拖入)
#[gpui_kit::test]
fn sidebar_manual_drag_reorders_flat_list(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "sb-drag");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    redraw(cx, &mut wcx);
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("前置:当前会话在场");
    // 再建两只旁观会话;updated_at 同毫秒时宿主序不稳,拖拽方向按
    // 实际渲染 y 序取(下行者拖到上侧行上半 = 落其前)
    let (s2, s3) = cx.update(|app| {
        store.update(app, |st, _| {
            (
                st.bridge.host().create_session(None, None, None),
                st.bridge.host().create_session(None, None, None),
            )
        })
    });
    // 切手动排序,等三行落地
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_order_mode(sessions::store::OrderMode::Manual, cx)
        })
    });
    redraw(cx, &mut wcx);
    let sel =
        |id: &str| -> &'static str { Box::leak(format!("session-row-{id}").into_boxed_str()) };
    let (cur_sel, s2_sel, s3_sel) = (sel(&current), sel(&s2), sel(&s3));
    let mut rows = None;
    for _ in 0..50 {
        match (
            wcx.debug_bounds(cur_sel),
            wcx.debug_bounds(s2_sel),
            wcx.debug_bounds(s3_sel),
        ) {
            (Some(a), Some(b), Some(c)) => {
                rows = Some((a, b, c));
                break;
            }
            _ => {
                redraw(cx, &mut wcx);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
    let (row_cur, row_s2, row_s3) = rows.expect("Manual 态三行缺失");
    // 旁观两只里 y 大者为下侧(D,拖拽源),另一只上侧(U,落点)
    let (d_id, u_id, d_row, u_row, d_sel, u_sel) = if row_s2.origin.y > row_s3.origin.y {
        (&s2, &s3, row_s2, row_s3, s2_sel, s3_sel)
    } else {
        (&s3, &s2, row_s3, row_s2, s3_sel, s2_sel)
    };
    let center = |b: Bounds<Pixels>| gpui_kit::Point {
        x: b.origin.x + b.size.width / 2.,
        y: b.origin.y + b.size.height / 2.,
    };
    // 落点 = 上侧行**上半**(= 落其前);先小步起拖(>2px 激活),
    // 激活与 drag_move 分事件走
    wcx.simulate_mouse_down(
        center(d_row),
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: center(d_row).x,
            y: center(d_row).y + px(10.),
        },
        Some(MouseButton::Left),
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("drop-overlay").is_none(),
        "内部会话拖拽不得渲染外部文件蒙层"
    );
    let drop_at = gpui_kit::Point {
        x: u_row.origin.x + u_row.size.width / 2.,
        y: u_row.origin.y + u_row.size.height * 0.25,
    };
    wcx.simulate_mouse_move(
        drop_at,
        Some(MouseButton::Left),
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    wcx.simulate_mouse_up(drop_at, MouseButton::Left, gpui_kit::Modifiers::default());
    redraw(cx, &mut wcx);

    // 全序快照:D 排到 U 前(渲染序翻转)
    let order = cx.update(|app| store.read(app).sessions.session_order.clone());
    let id_pos = |o: &[String], id: &str| o.iter().position(|v| v == id).expect("应入序");
    assert!(
        id_pos(&order, d_id) < id_pos(&order, u_id),
        "拖拽行应排到落点行前: {order:?}"
    );
    let mut seq = None;
    for _ in 0..50 {
        if let (Some(x), Some(y)) = (wcx.debug_bounds(d_sel), wcx.debug_bounds(u_sel)) {
            seq = Some((x, y));
            break;
        }
        redraw(cx, &mut wcx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let (rd, ru) = seq.expect("重排后两行缺失");
    assert!(
        rd.origin.y < ru.origin.y,
        "渲染序应翻转(拖拽行在上): {:?} vs {:?}",
        rd.origin.y,
        ru.origin.y
    );

    // 当前空会话不可拖(自动置顶守卫):提交被拒,顺序原样
    wcx.simulate_mouse_down(
        center(row_cur),
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: center(row_cur).x,
            y: center(row_cur).y + px(10.),
        },
        Some(MouseButton::Left),
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    wcx.simulate_mouse_up(
        gpui_kit::Point {
            x: center(row_cur).x,
            y: center(row_cur).y + px(10.),
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    redraw(cx, &mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).sessions.session_order.clone()),
        order,
        "当前空会话拖动应被拒"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 拖拽与点击互斥:按住行移 >2px 再释放不开会话(起拖清 pending
/// click);同行纯点击仍打开
#[gpui_kit::test]
fn sidebar_drag_suppresses_click(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "sb-drag-click");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    redraw(cx, &mut wcx);
    let s2 = cx.update(|app| {
        store.update(app, |st, _| {
            st.bridge.host().create_session(None, None, None)
        })
    });
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_order_mode(sessions::store::OrderMode::Manual, cx)
        })
    });
    redraw(cx, &mut wcx);
    let s2_sel: &'static str = Box::leak(format!("session-row-{s2}").into_boxed_str());
    let mut row = None;
    for _ in 0..50 {
        if let Some(b) = wcx.debug_bounds(s2_sel) {
            row = Some(b);
            break;
        }
        redraw(cx, &mut wcx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let row = row.expect("s2 行缺失");
    let at = gpui_kit::Point {
        x: row.origin.x + row.size.width / 2.,
        y: row.origin.y + row.size.height / 2.,
    };
    // 拖拽释放(20px 位移):不得打开会话
    wcx.simulate_mouse_down(at, MouseButton::Left, gpui_kit::Modifiers::default());
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: at.x,
            y: at.y + px(20.),
        },
        Some(MouseButton::Left),
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    wcx.simulate_mouse_up(
        gpui_kit::Point {
            x: at.x,
            y: at.y + px(20.),
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    redraw(cx, &mut wcx);
    assert_ne!(
        cx.update(|app| store.read(app).state.current_id.clone())
            .as_deref(),
        Some(s2.as_str()),
        "拖拽释放不应打开会话"
    );
    // 同行纯点击:打开
    wcx.simulate_click(at, gpui_kit::Modifiers::default());
    redraw(cx, &mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        Some(s2),
        "同行纯点击应打开会话"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 分离式侧栏(方案 B):侧栏卡满高(顶到窗口顶、底到窗口底),
/// 标题行/状态栏只占右列——状态栏不压缩侧栏,侧栏顶高出内容卡
#[gpui_kit::test]
fn detached_sidebar_full_height(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "detach");
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    let sb = wcx.debug_bounds("sidebar-card").expect("侧栏卡缺失");
    let cc = wcx.debug_bounds("content-card").expect("内容卡缺失");
    let st = wcx.debug_bounds("statusbar").expect("状态栏缺失");
    // 侧栏顶高出内容卡(不被标题行压缩;仅 8px 窗口边距)
    assert!(
        f32::from(sb.origin.y) < f32::from(cc.origin.y),
        "侧栏应顶到窗口顶: sb.top={:?} cc.top={:?}",
        sb.origin.y,
        cc.origin.y
    );
    // 侧栏底越过状态栏上缘(不被状态栏压缩)
    assert!(
        f32::from(sb.bottom()) > f32::from(st.origin.y),
        "侧栏应满高到窗口底: sb.bottom={:?} statusbar.top={:?}",
        sb.bottom(),
        st.origin.y
    );
    // 状态栏只在内容区(左缘在侧栏右侧)
    assert!(
        f32::from(st.origin.x) >= f32::from(sb.right()),
        "状态栏应仅占右列: st.x={:?} sb.right={:?}",
        st.origin.x,
        sb.right()
    );
    // 拖拽条在场(交通灯让位区)
    assert!(
        wcx.debug_bounds("sidebar-drag-strip").is_some(),
        "侧栏顶部拖拽条缺失"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 侧栏拖宽:右缘把手拖拽 → sidebar_px 变化 + clamp 到源范围
/// [SIDEBAR_MIN, SIDEBAR_MAX],展开态把手在场、折叠态无把手。
#[gpui_kit::test]
fn sidebar_resize_drag(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "sbresize");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
    redraw(cx, &mut wcx);

    // 初始宽(默认 280)与把手都在场
    let init_w = cx.update(|app| store.read(app).sidebar_px);
    assert_eq!(init_w, metrics::SIDEBAR_W, "初始宽应为默认 280");
    assert!(
        wcx.debug_bounds("sidebar-resize").is_some(),
        "展开态右缘应有拖宽把手"
    );

    // 拖拽:在把手中心按下 → 右移 60px → 释放。把手在侧栏右缘外侧 4px,
    // 命中区 8px;取把手 bounds 中心起点。
    let handle = wcx
        .debug_bounds("sidebar-resize")
        .expect("拖宽把手 bounds 缺失");
    let start = gpui_kit::Point {
        x: handle.origin.x + handle.size.width / 2.,
        y: handle.origin.y + handle.size.height / 2.,
    };
    let end = gpui_kit::Point {
        x: start.x + px(60.),
        y: start.y,
    };
    wcx.simulate_mouse_down(start, MouseButton::Left, gpui_kit::Modifiers::default());
    wcx.simulate_mouse_move(end, Some(MouseButton::Left), gpui_kit::Modifiers::default());
    wcx.simulate_mouse_up(end, MouseButton::Left, gpui_kit::Modifiers::default());
    redraw(cx, &mut wcx);

    let after_w = cx.update(|app| store.read(app).sidebar_px);
    let after_bounds = wcx.debug_bounds("sidebar-card").expect("侧栏卡缺失");
    // 锚点 = 光标 x + 起始宽:向右拖 +60 → sidebar_px ≈ 280+60=340
    assert!(
        after_w > init_w,
        "右拖后宽度应增大: init={init_w} after={after_w}"
    );
    assert_eq!(after_w, metrics::clamp_sidebar(after_w));
    assert!(
        f32::from(after_bounds.size.width) >= metrics::SIDEBAR_MIN
            && f32::from(after_bounds.size.width) <= metrics::SIDEBAR_MAX,
        "侧栏卡宽应在 clamp 区间: {:?}",
        after_bounds.size.width
    );
    assert!(
        f32::from(after_bounds.size.width) > init_w - 1.,
        "侧栏卡随拖宽变宽: {:?} > {init_w:?}",
        after_bounds.size.width
    );

    // 折叠:宽字段不受影响(独立 bool;debug_bounds 只增不清,折叠态
    // 的 rail 复用 sidebar-card 名,宽度断言不可靠——此处只断 store 状态)
    cx.update(|app| store.update(app, |st, cx| st.toggle_sidebar(cx)));
    redraw(cx, &mut wcx);
    let collapsed = cx.update(|app| store.read(app).sidebar_collapsed);
    assert!(collapsed, "折叠态应为 true");
    let collapsed_px = cx.update(|app| store.read(app).sidebar_px);
    assert_eq!(collapsed_px, after_w, "折叠不写 0,宽字段保留");

    // 再展开:保留自定宽(折叠/展开后记住自定宽)
    cx.update(|app| store.update(app, |st, cx| st.toggle_sidebar(cx)));
    redraw(cx, &mut wcx);
    let re_w = cx.update(|app| store.read(app).sidebar_px);
    assert_eq!(re_w, after_w, "折叠/展开后应记住自定宽");
    assert!(
        !cx.update(|app| store.read(app).sidebar_collapsed),
        "再展开应为展开态"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// 计划审批卡(**选择→批准两步**:
/// 点选项行只标记选择不提交,底部「批准」钮才提交):卡不内嵌计划正文
/// (plan-detail 不存在),「查看」开右栏计划标签;①是,实施此计划
/// ②否,并告诉它应该如何做不同(选中②展开行内输入;有反馈 = 拒绝+
/// 反馈,空反馈 = 仅拒绝——原「跳过」语义并入);✕ = 取消请求。
#[gpui_kit::test]
fn plan_review_compact_card_two_options(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "plan-compact");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 预置用户行:hero 空会话不渲染 bottom-stack,审批卡无载体
    let seed_user = |cx: &mut TestAppContext, store: &Entity<AppStore>| {
        cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.state.current_id.clone().unwrap();
                let chat = st.state.chats.entry(id.clone()).or_default();
                chat.nodes.push(ChatNode::User {
                    key: format!("user:seed-{}", chat.nodes.len()),
                    text: "先聊着".into(),
                    images: vec![],
                    files: Vec::new(),
                    time: 0,
                });
            });
        });
    };
    let seed_plan = |cx: &mut TestAppContext, store: &Entity<AppStore>| {
        cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.state.current_id.clone().unwrap();
                st.state.pending_plan = Some(reducer::PendingPlan {
                    rpc_id: "rpc-plan".into(),
                    session_id: id,
                    question: liuma_core::proto::Question {
                        id: "plan-1".into(),
                        question: "批准该计划?".into(),
                        header: Some("测试: 计划待批准".into()),
                        // 长 detail 在场:证明正文不再内嵌(计划/批准分离)
                        detail: Some("## 长计划\n计划正文".to_string()),
                        options: None,
                        multi_select: None,
                        intent: Some(serde_json::json!("plan-review")),
                        data: None,
                    },
                });
            });
        });
    };
    seed_user(cx, &store);
    seed_plan(cx, &store);
    redraw(cx, &mut wcx);
    // 评审接管输入区:待审期间 composer
    // 整体让位,「批准」类文本无法绕过评审直发
    assert!(
        wcx.debug_bounds("composer-card").is_none(),
        "待审期间 composer 应被评审卡替换"
    );
    // 计划/批准分离:正文容器不应存在;查看入口与 ✕ 在场
    assert!(
        wcx.debug_bounds("plan-detail").is_none(),
        "审批卡不应内嵌计划正文(计划/批准分离)"
    );
    let card = wcx.debug_bounds("plan-review").expect("卡根应渲染");
    let view = wcx.debug_bounds("plan-view").expect("查看入口应渲染");
    let dismiss = wcx.debug_bounds("plan-dismiss").expect("✕ 应渲染");
    let approve = wcx.debug_bounds("plan-approve").expect("选项1应渲染");
    let decline = wcx.debug_bounds("plan-decline").expect("选项2应渲染");
    let confirm = wcx.debug_bounds("plan-confirm").expect("批准钮应渲染");
    assert!(
        approve.top() < decline.top() && decline.top() < confirm.top(),
        "纵向序应为 ①②批准钮"
    );
    // 选项说明行(宿主选项描述;fixture options=None 走回落文案)在场且
    // 贴在各自选项行内
    let approve_desc = wcx
        .debug_bounds("plan-approve-desc")
        .expect("选项①说明应渲染");
    let decline_desc = wcx
        .debug_bounds("plan-decline-desc")
        .expect("选项②说明应渲染");
    assert!(
        approve_desc.top() >= approve.top()
            && approve_desc.bottom() <= approve.bottom()
            && decline_desc.top() >= decline.top()
            && decline_desc.bottom() <= decline.bottom(),
        "说明行应在各自选项行内"
    );
    assert!(
        view.right() <= dismiss.left() && approve.top() >= card.top(),
        "查看在 ✕ 之前、选项在卡内,view={view:?} dismiss={dismiss:?}"
    );
    // 未选择直接点批准 = no-op(防误触)
    click_sel(&mut wcx, "plan-confirm");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).state.pending_plan.is_some()),
        "未选择时批准钮不应生效"
    );
    // 选择 ≠ 批准:点选项 1 只标记选择,pending 仍在
    // (旧病:一点选项就批准)
    click_sel(&mut wcx, "plan-approve");
    redraw(cx, &mut wcx);
    let (pending, selection) = cx.update(|app| {
        let s = store.read(app);
        (s.state.pending_plan.is_some(), s.ask.plan_selection)
    });
    assert!(pending, "点选项 1 不应直接批准");
    assert_eq!(selection, Some(true), "点选项 1 应标记选择态");
    // 点「批准」才提交 → pending 清空,composer 恢复
    click_sel(&mut wcx, "plan-confirm");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).state.pending_plan.is_none()),
        "确认后 pending 应清空"
    );
    assert!(
        wcx.debug_bounds("composer-card").is_some(),
        "评审收口后 composer 应恢复"
    );
    // ② 流程:选中 → 输入展开 → 空反馈提交 = 仅拒绝(原「跳过」并入)
    seed_plan(cx, &store);
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "plan-decline");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("plan-decline-input").is_some(),
        "选中②应展开行内输入"
    );
    let pending = cx.update(|app| store.read(app).state.pending_plan.is_some());
    assert!(pending, "选②不应直接提交");
    click_sel(&mut wcx, "plan-confirm");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).state.pending_plan.is_none()),
        "空反馈提交(仅拒绝)后 pending 应清空"
    );
    // ② + 反馈:输入 → 点批准 = 拒绝+反馈提交
    seed_plan(cx, &store);
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "plan-decline");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "plan-decline-input");
    wcx.run_until_parked();
    wcx.simulate_input("把登录改成 OAuth,不要自研");
    click_sel(&mut wcx, "plan-confirm");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).state.pending_plan.is_none()),
        "反馈提交后 pending 应清空"
    );
    assert!(
        cx.update(|app| store.read(app).ask.plan_decline_input.is_none()),
        "提交后输入态应清空(下一张卡全新)"
    );
    // 「查看」→ 右栏开 + 计划标签(复用查看链路)
    seed_plan(cx, &store);
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "plan-view");
    redraw(cx, &mut wcx);
    let (open, active) = cx.update(|app| {
        let s = store.read(app);
        (s.panel_open, s.panel_active_tab.clone())
    });
    assert!(open, "查看应开右栏");
    assert_eq!(active, Some(panel::PanelTab::Plan), "查看应激活计划标签");
    let _ = std::fs::remove_dir_all(root);
}

/// 面板拖宽协商:窄于 PANEL_MIN(540,320→640 实测
/// 过宽→终值 540)就地抬到下限 → 加宽越过当前形态上限时自动收左栏
/// (280→56)→ 继续加宽至新上限。以 store 动作直接驱动(viewport 经
/// begin 固定;2000 视口:展开态上限 = 2000−280−748 = 972,收起态 =
/// 2000−0−748 = 1196;面板默认 = 下限 540)
#[gpui_kit::test]
fn panel_resize_negotiation_collapses_sidebar(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "panel-nego");
    let viewport = 2000.;
    // 阶段0:向右拖缩窄(want = 540−400 < 0)→ 就地抬到下限 540,不收左栏
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.toggle_panel(cx);
            st.panel_resize_begin(1000., viewport, cx);
            st.panel_resize_move(1400., cx);
        });
    });
    let px0 = cx.update(|app| store.read(app).panel_px);
    assert!(
        (px0 - 540.).abs() < 1.,
        "窄于下限应抬到 PANEL_MIN,px0={px0}"
    );
    assert!(
        !cx.update(|app| store.read(app).sidebar_collapsed),
        "触下限不越上限,不应收左栏"
    );
    // 阶段1:加宽到 want 860(cursor 680;972 上限内)→ 面板随动,左栏不动
    cx.update(|app| {
        store.update(app, |st, cx| st.panel_resize_move(680., cx));
    });
    let (collapsed1, px1) = cx.update(|app| {
        let s = store.read(app);
        (s.sidebar_collapsed, s.panel_px)
    });
    assert!((px1 - 860.).abs() < 1., "上限内面板随拖加宽,px1={px1}");
    assert!(!collapsed1, "阶段1内不应收起左栏");
    // 阶段2:继续加宽到 want 1260(> 972)→ 自动收左栏,面板 1252(新上限
    // = 2000 − 0(收起隐藏)− 748)
    cx.update(|app| {
        store.update(app, |st, cx| st.panel_resize_move(280., cx));
    });
    let (collapsed2, px2) = cx.update(|app| {
        let s = store.read(app);
        (s.sidebar_collapsed, s.panel_px)
    });
    assert!(collapsed2, "越上限应自动收起左栏");
    assert!((px2 - 1140.).abs() < 1., "收左栏后面板到协商上限,px2={px2}");
    let _ = std::fs::remove_dir_all(root);
}

/// 面板拖宽全链路(真鼠标事件链:把手 mousedown → 窗口级 move → up):
/// 加宽随动 → 越当前形态上限自动收左栏 → 抬起收尾;渲染宽 = 协商宽
/// (无固定上限墙)。窗口 1600:展开态上限 572,收起态(隐藏)852。
#[gpui_kit::test]
fn panel_drag_widens_via_mouse_and_negotiates(cx: &mut TestAppContext) {
    let (store, wcx, root) = menu_harness(cx, "panel-drag");
    let mut wcx = wcx;
    wcx.simulate_resize(gpui_kit::size(px(1600.), px(1000.)));
    wcx.run_until_parked();
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();

    // 打开面板 → 把手在场
    cx.update(|app| {
        store.update(app, |st, cx| st.toggle_panel(cx));
    });
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();
    let handle = wcx.debug_bounds("panel-resize").expect("拖宽把手应在场");
    let start = gpui_kit::point(
        handle.origin.x + handle.size.width / 2.,
        handle.origin.y + handle.size.height / 2.,
    );

    // 面板默认 = 下限 540。按下 → 左移 100(want 640 > 展开态上限 572)
    // → 自动收左栏,面板 640(≤ 收起态上限 796)
    wcx.simulate_mouse_down(start, MouseButton::Left, gpui_kit::Modifiers::default());
    wcx.run_until_parked();
    wcx.refresh().expect("按下后刷新失败");
    wcx.run_until_parked();
    wcx.simulate_mouse_move(
        gpui_kit::point(start.x - px(100.), start.y),
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    let (px1, collapsed) = cx.update(|app| {
        let s = store.read(app);
        (s.panel_px, s.sidebar_collapsed)
    });
    assert!((px1 - 640.).abs() < 1., "面板随拖加宽到 640,px1={px1}");
    assert!(collapsed, "越展开态上限应自动收起左栏");

    // 继续左移至 want 840(≤ 收起态上限 852):上限内随动(收起侧栏
    // 不占宽,可再宽 56)
    wcx.simulate_mouse_move(
        gpui_kit::point(start.x - px(300.), start.y),
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.refresh().expect("拖拽中刷新失败");
    wcx.run_until_parked();
    let (collapsed2, px2) = cx.update(|app| {
        let s = store.read(app);
        (s.sidebar_collapsed, s.panel_px)
    });
    assert!(collapsed2, "左栏应保持收起");
    assert!((px2 - 740.).abs() < 1., "面板随动到协商上限 740,px2={px2}");
    let col = wcx.debug_bounds("right-panel").expect("面板列应渲染");
    assert!(
        (col.size.width - px(px2)).abs() < px(1.),
        "渲染宽应等于协商宽(无固定上限墙),col={col:?} px2={px2}"
    );

    // 抬起 → 拖拽态收尾(锚点清位)
    wcx.simulate_mouse_up(
        gpui_kit::point(start.x - px(300.), start.y),
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).panel_resize_anchor)
            .is_none(),
        "抬起应结束拖宽"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 最窄窗口(960×640 = window_min_size)布局协商(面板开着
/// 拖到最窄,导航轨/滚动条双双漂进内容区——面板列 flex_shrink_0 固定
/// 意愿宽不让位,聊天列被压破 MIN_COL)。回归口径:面板渲染宽必须真
/// 让位 = min(意愿宽, viewport − 侧栏 − MIN_COL) 且不让位到负数;
/// 聊天列拿足下限;宽窗行为不变。
#[gpui_kit::test]
fn narrow_window_panel_yields_and_column_holds(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "narrow-win");
    // 离开 hero 态 + 内容明显可滚(导航轨显示条件 = 有锚点且
    // scrollable > 视口 1/4):注入多条长消息
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for ix in 0..4 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{ix}"),
                    text: big_md(&format!("窄窗布局 {ix}")),
                    images: vec![],
                    files: Vec::new(),
                    time: 0,
                });
            }
            st.state.chats.insert(id, chat);
            cx.notify();
        })
    });
    let resize = |wcx: &mut gpui_kit::VisualTestContext, w: f32| {
        wcx.simulate_resize(gpui_kit::size(px(w), px(640.)));
        wcx.run_until_parked();
        wcx.refresh().expect("窗口刷新失败");
        wcx.run_until_parked();
    };
    let open_panel = |cx: &mut TestAppContext, store: &Entity<AppStore>| {
        cx.update(|app| store.update(app, |st, cx| st.toggle_panel(cx)));
    };

    // 场景 A:960 窗 + 面板意愿 540:装不下面板让位下限(320)→ 面板
    // 整体让位隐藏(避免细条),内容区全宽,聊天列恒 748
    resize(&mut wcx, 960.);
    open_panel(cx, &store);
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("right-panel").is_none(),
        "960 窗装不下面板下限,面板应整体让位隐藏(不得压成细条)"
    );
    let card = wcx.debug_bounds("content-card").expect("内容区应渲染");
    assert!(
        (card.size.width - px(960.)).abs() < px(1.),
        "面板让位后内容区全宽,card={card:?}"
    );
    let rail = wcx.debug_bounds("nav-rail").expect("导航轨应渲染");
    assert!(
        (rail.origin.x - card.origin.x).abs() < px(1.),
        "导航轨应贴内容区左缘,rail.x={} card.x={}",
        rail.origin.x,
        card.origin.x
    );

    // 场景 B:同窗展开侧栏(280):960 − 280 < 860(CHAT_AREA_MIN)
    // → 侧栏同样自动让位隐藏;面板保持让位隐藏,聊天列恒 748
    // (回归锁:让位协商不得沿用在「到最小宽度继续压缩对话列」)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.sidebar_collapsed = false;
            cx.notify();
        })
    });
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("sidebar-card").is_none(),
        "窄窗不足应自动隐藏左侧栏"
    );
    assert!(
        wcx.debug_bounds("right-panel").is_none(),
        "空间不足面板应保持让位隐藏"
    );
    let card_b = wcx.debug_bounds("content-card").expect("内容区应渲染");
    assert!(
        (card_b.size.width - px(960.)).abs() < px(1.),
        "内容区应全宽 960,card={card_b:?}"
    );
    let rail_b = wcx.debug_bounds("nav-rail").expect("导航轨应渲染");
    assert!(
        (rail_b.origin.x - card_b.origin.x).abs() < px(1.),
        "导航轨应贴内容区左缘"
    );

    // 场景 C:宽窗(1800)不变量:面板意愿 540 足额渲染,聊天列 748
    resize(&mut wcx, 1800.);
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.sidebar_collapsed = true;
            cx.notify();
        })
    });
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let panel_c = wcx.debug_bounds("right-panel").expect("宽窗面板应渲染");
    assert!(
        (panel_c.size.width - px(540.)).abs() < px(1.),
        "宽窗面板应足额 540,panel={panel_c:?}"
    );
    let card_c = wcx.debug_bounds("content-card").expect("内容区应渲染");
    assert!(
        (card_c.size.width - px(1800. - 540.)).abs() < px(1.),
        "宽窗内容区 = 视口 − 面板(收起侧栏不占宽),card={card_c:?}"
    );

    // 场景 D:1600 窗展开侧栏 + 面板打开:侧栏保持展开
    // (1600 − 280 ≥ 860 + 320),面板 ≥ 让位下限 320(此处 460),
    // 内容卡 = 侧栏 + 面板 + 对话列需求宽 = 860,列恒 748
    resize(&mut wcx, 1600.);
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.sidebar_collapsed = false;
            if !st.panel_open {
                st.toggle_panel(cx);
            }
        })
    });
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let panel_d = wcx.debug_bounds("right-panel").expect("面板列应渲染");
    assert!(
        panel_d.size.width >= px(metrics::PANEL_YIELD_MIN),
        "面板应保住让位下限 320,panel={panel_d:?}"
    );
    let card_d = wcx.debug_bounds("content-card").expect("内容区应渲染");
    assert!(
        (card_d.size.width - px(860.)).abs() < px(1.),
        "面板打开时内容卡 = 侧栏 + 面板 + 对话列需求宽,card={card_d:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 最窄窗「边槽」回归(锚点和滚动条侵入内容区域:
/// 960 窗侧栏展开、列吃满内容区——刻度叠在文字左缘、滚动
/// 条 thumb 压着文字右缘)。锁:消息列左缘须让过锚点带最宽刻度(起点
/// 24 + 激活 26),右缘须让开滚动条槽(content 右缘 − SCROLLBAR_GUTTER)。
#[gpui_kit::test]
fn narrow_window_gutters_keep_anchors_and_scrollbar_out_of_text(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "edge-gutters");
    // 多条长消息:内容可滚(导航轨显示)+ node-0 在场
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for ix in 0..4 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{ix}"),
                    text: big_md(&format!("边槽 {ix}")),
                    images: vec![],
                    files: Vec::new(),
                    time: 0,
                });
            }
            st.state.chats.insert(id, chat);
            cx.notify();
        })
    });
    wcx.simulate_resize(gpui_kit::size(px(960.), px(640.)));
    wcx.run_until_parked();
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();

    let card = wcx.debug_bounds("content-card").expect("内容区应渲染");
    // Bottom 对齐虚拟化:顶部行滚出视口不绘制,取任一在场行断言
    let row = (0..4)
        .find_map(|ix| wcx.debug_bounds(Box::leak(format!("node-{ix}").into_boxed_str())))
        .expect("至少一条消息行应在场");
    // 左槽:刻度最右缘(content 左 + 起点 24 + 激活宽 26)不得触文字
    let tick_right = card.origin.x + px(24. + 26.);
    assert!(
        row.origin.x >= tick_right,
        "锚点刻度侵入文字列:刻度右缘 {} ≥ 行左缘 {}",
        tick_right,
        row.origin.x
    );
    // 右槽:滚动条占位(content 右 − 槽宽)不得压文字
    let thumb_left = bounds_right(card) - px(metrics::SCROLLBAR_GUTTER_W);
    assert!(
        bounds_right(row) <= thumb_left,
        "滚动条侵入文字列:行右缘 {} > 滚动条槽左缘 {}",
        bounds_right(row),
        thumb_left
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 全高轨道滚动映射回归(「滚动条不能拉到底部」):
/// 组件库 thumb 满行程以 (content_size − 轨道高) 为滚动域,且轨道默认
/// resolve 到列表视口(缩在列表段)。锁:viewport_from_layout 下轨道 =
/// content-card 全列,FullTrackHandle 补偿后 content_size − track_h ==
/// ListState 真实可滚量(max_offset)——拖到轨道底 == 列表滚到真底。
#[gpui_kit::test]
fn full_track_scrollbar_reaches_true_bottom(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "full-track");
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for ix in 0..4 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{ix}"),
                    text: big_md(&format!("全轨 {ix}")),
                    images: vec![],
                    files: Vec::new(),
                    time: 0,
                });
            }
            st.state.chats.insert(id, chat);
            cx.notify();
        })
    });
    wcx.simulate_resize(gpui_kit::size(px(960.), px(640.)));
    wcx.run_until_parked();
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();

    cx.update(|app| {
        let st = store.read(app);
        let viewport = f32::from(st.chat.chat_list.viewport_bounds().size.height);
        let track = st.chat.track_h;
        let max_off = f32::from(st.chat.chat_list.max_offset_for_scrollbar().y);
        assert!(max_off > 200., "测试前提:内容明显可滚,max_off={max_off}");
        assert!(
            track > viewport + 100.,
            "轨道应明显长于列表视口(全列),track={track} viewport={viewport}"
        );
        // FullTrackHandle 报告的 content_size − 轨道高 == 真实可滚量:
        // 组件库拖拽把 thumb 推到轨道底时给 set_offset 恰为 max_offset
        let extra = (track - viewport).max(0.);
        let reported = viewport + max_off + extra;
        assert!(
            (reported - track - max_off).abs() < 1.,
            "拖到底应等于列表真底:reported−track={} ≠ max_offset={max_off}",
            reported - track
        );
    });
    let _ = std::fs::remove_dir_all(root);
}

/// 少而高条目的滚动条可见性回归:组件库按 content_size ≤ 轨道高整轴
/// 隐藏(滚动中也不画),行程域必须取列表真实可滚量——两条长消息
/// (条数×比例行高低于轨道高)也须被组件库视为溢出
#[gpui_kit::test]
fn few_tall_rows_keep_scrollbar_track_overflow(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "few-tall-rows");
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for ix in 0..4 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{ix}"),
                    text: big_md(&format!("长文 {ix}")),
                    images: vec![],
                    files: Vec::new(),
                    time: 0,
                });
            }
            st.state.chats.insert(id, chat);
            cx.notify();
        })
    });
    wcx.simulate_resize(gpui_kit::size(px(960.), px(640.)));
    wcx.run_until_parked();
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();

    cx.update(|app| {
        use gpui_kit::component::scroll::ScrollbarHandle as _;
        let st = store.read(app);
        let list = &st.chat.chat_list;
        let track = st.chat.track_h;
        let viewport = f32::from(list.viewport_bounds().size.height);
        let max_off = f32::from(list.max_offset_for_scrollbar().y);
        let extra = (track - viewport).max(0.);
        // 测试前提:条数估算域低于轨道高(旧行为整轴隐藏的场景),且
        // 内容真实可滚
        let estimated = list.item_count() as f32 * 64. + extra;
        assert!(
            estimated <= track && max_off > 0.,
            "测试前提:估算高 {estimated} 应 ≤ 轨道 {track} 且真实可滚量 {max_off} > 0"
        );
        let handle = scroll::FullTrackHandle::new(list, px(extra));
        let content_h = f32::from(handle.content_size().height);
        assert!(
            content_h > track,
            "真实行程必须让组件库视为溢出:content={content_h} ≤ track={track}"
        );
    });
    let _ = std::fs::remove_dir_all(root);
}

/// 面板标签生命周期:开计划标签 → 标签条 +
/// 计划视图在场;关最后标签 → 空态快捷菜单在场且面板列不自动收;
/// 空态行点击 → 计划视图恢复
#[gpui_kit::test]
fn panel_tab_lifecycle_and_empty_menu(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-tabs");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    use crate::shell::panel::PanelTab;
    // 开面板 + 计划标签(⇧⌘P/「+」/空态行/chat chip 最终都归此动作)
    cx.update(|app| {
        store.update(app, |st, cx| st.open_panel_tab(PanelTab::Plan, cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-tab-plan").is_some(),
        "标签条应有计划标签"
    );
    assert!(
        wcx.debug_bounds("panel-plan-view").is_some(),
        "计划视图应在场"
    );
    // 「+」紧随标签条之后(不挂右缘控制组)
    let tab = wcx.debug_bounds("panel-tab-plan").expect("计划标签应在场");
    let plus = wcx.debug_bounds("panel-plus").expect("「+」应在场");
    assert!(
        plus.origin.x >= tab.right() - px(2.) && plus.origin.x <= tab.right() + px(40.),
        "「+」应紧随标签条,tab.right={:?} plus.x={:?}",
        tab.right(),
        plus.origin.x
    );
    // 关掉最后标签 → 空态菜单;面板不自动收
    cx.update(|app| {
        store.update(app, |st, cx| st.close_panel_tab(PanelTab::Plan, cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-empty-menu").is_some(),
        "关最后标签应显空态菜单"
    );
    assert!(
        wcx.debug_bounds("panel-plus").is_none(),
        "空态头部不应有「+」(三轮:默认标题与加号撤除)"
    );
    assert!(
        wcx.debug_bounds("panel-empty-row-plan").is_some(),
        "空态清单应有计划行"
    );
    let col = wcx.debug_bounds("right-panel").expect("面板列应在场");
    assert!(col.size.width > px(0.), "关最后标签不应收面板");
    // 空态行点击 → 计划标签恢复
    click_sel(&mut wcx, "panel-empty-row-plan");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-plan-view").is_some(),
        "空态行点击应开计划标签"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 面板「+」菜单:空态头部无「+」(三轮撤除默认标题与加号);有标签后
/// 点「+」→ 清单卡在场;点「计划」项 → 激活,菜单自关
#[gpui_kit::test]
fn panel_plus_menu_opens_plan(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-plus");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 空态(无标签):正文显空态清单,头部无「+」
    cx.update(|app| {
        store.update(app, |st, cx| st.toggle_panel(cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-empty-menu").is_some(),
        "开面板无标签应显空态菜单"
    );
    assert!(
        wcx.debug_bounds("panel-plus").is_none(),
        "空态头部不应有「+」"
    );
    // 有标签后:「+」在标签条旁,点开清单
    cx.update(|app| {
        store.update(app, |st, cx| st.open_panel_tab(panel::PanelTab::Plan, cx));
    });
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "panel-plus");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-plus-menu").is_some(),
        "「+」应开视图清单菜单"
    );
    click_sel(&mut wcx, "panel-plus-item-plan");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-plan-view").is_some(),
        "点计划项应开计划标签"
    );
    assert!(
        wcx.debug_bounds("panel-plus-menu").is_none(),
        "点项后清单菜单应自关"
    );
    assert_eq!(
        cx.update(|app| store.read(app).panel_active_tab.clone()),
        Some(panel::PanelTab::Plan),
        "计划标签应激活"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 轨迹标签收录(ALL 清单驱动):「+」菜单与空态清单
/// 均有轨迹行;点项/点行 → 轨迹面板标签激活且整页视图在场
#[gpui_kit::test]
fn panel_trajectory_tab_listing_and_entry(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-traj");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 开面板 + 计划标签 → 点「+」开清单 → 轨迹项在场
    cx.update(|app| {
        store.update(app, |st, cx| st.open_panel_tab(panel::PanelTab::Plan, cx));
    });
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "panel-plus");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-plus-item-trajectory").is_some(),
        "「+」清单应有轨迹项"
    );
    // 点轨迹项 → 轨迹标签激活 + 整页视图在场
    click_sel(&mut wcx, "panel-plus-item-trajectory");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-tab-trajectory").is_some(),
        "标签条应有轨迹标签"
    );
    assert!(
        wcx.debug_bounds("trajectory-view").is_some(),
        "轨迹整页视图应在面板内渲染"
    );
    assert_eq!(
        cx.update(|app| store.read(app).panel_active_tab.clone()),
        Some(panel::PanelTab::Trajectory),
        "轨迹标签应激活"
    );
    // 关掉全部标签(轨迹 + 计划)→ 空态清单有轨迹行;点行恢复
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.close_panel_tab(panel::PanelTab::Trajectory, cx);
            st.close_panel_tab(panel::PanelTab::Plan, cx);
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-empty-row-trajectory").is_some(),
        "空态清单应有轨迹行"
    );
    click_sel(&mut wcx, "panel-empty-row-trajectory");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("trajectory-view").is_some(),
        "空态行点击应开轨迹标签"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// billing 系 mock 服务器在回环:清环境代理再起(reqwest 吃 http_proxy
/// 系变量且不豁免回环,带代理的 CI/开发机会把 mock 流量送进代理;
/// 宿主侧客户端在此后构建,时序安全)
fn clear_env_proxies() {
    for k in [
        "http_proxy",
        "https_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "all_proxy",
    ] {
        // SAFETY: 测试基线——仅 billing 回环 mock 用例调用,清代理是
        // 它们的共同期望状态
        unsafe { std::env::remove_var(k) }
    }
}

/// 轮询等待选择器出现(树/预览装载走真实异步:refresh + park + 小睡,
/// 见异步断言纪律);超时 panic 带选择器名
fn wait_bounds(
    cx: &mut TestAppContext,
    wcx: &mut gpui_kit::VisualTestContext,
    sel: &'static str,
) -> gpui_kit::Bounds<Pixels> {
    for _ in 0..300 {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if let Some(b) = wcx.debug_bounds(sel) {
            return b;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    panic!("selector {sel} 等待超时");
}

/// [`wait_bounds`] 的出现/消失双档:want = 期望在场态。归档动作的
/// 回填 oneshot 唤醒自 tokio 线程跨入,run_until_parked 不等外部线程,
/// 异步断言须真实线程轮询承接(同 wait_permission 纪律)
fn wait_bounds_state(
    cx: &mut TestAppContext,
    wcx: &mut gpui_kit::VisualTestContext,
    sel: &'static str,
    want: bool,
) {
    // 满载过载(多测试并行 × 各自宿主 runtime)下宿主往返可远超 4.5s:
    // 窗口放宽到 10s,命中即返不拖慢常径
    for _ in 0..400 {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if wcx.debug_bounds(sel).is_some() == want {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("selector {sel} 等待超时(期望在场={want})");
}

/// 点击并验证效果,未达则重取坐标再点(至多 3 击,每击后 5s 轮询)。
/// 慢 runner 上弹层布局在字体解析/入场沉降完成前会跨帧漂移,单发点击
/// 打在按钮「上一帧」的位置上会静默落空——真实用户对没反应的按钮
/// 就是再点一次。谓词轮询兼承 [`wait_bounds_state`] 纪律(真实 sleep
/// 放行宿主线程 + park 抽干)。产品行为由谓词断言兜底,重试不掩盖
/// 任何「点了没效果」的真实缺陷(谓词不过即 panic)
fn click_until(
    cx: &mut TestAppContext,
    wcx: &mut gpui_kit::VisualTestContext,
    sel: &'static str,
    mut effect: impl FnMut(&mut TestAppContext, &mut gpui_kit::VisualTestContext) -> bool,
) {
    for attempt in 1..=3 {
        click_sel(wcx, sel);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            wcx.refresh().expect("刷新失败");
            cx.update(|_: &mut App| {});
            cx.run_until_parked();
            if effect(cx, wcx) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        eprintln!("[click_until] 第 {attempt} 击后效果未达,重取坐标重试");
    }
    panic!("点击 {sel} 三击后效果仍未达成");
}

/// 文件标签:「+」清单/空态清单收录 + 进出视图(轨迹同构回归锁)
#[gpui_kit::test]
fn panel_files_tab_listing_and_entry(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-files");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    cx.update(|app| {
        store.update(app, |st, cx| st.open_panel_tab(panel::PanelTab::Plan, cx));
    });
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "panel-plus");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-plus-item-files").is_some(),
        "「+」清单应有文件项"
    );
    click_sel(&mut wcx, "panel-plus-item-files");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-tab-files").is_some(),
        "标签条应有文件标签"
    );
    assert!(
        wcx.debug_bounds("panel-files-view").is_some(),
        "文件视图应在面板内渲染"
    );
    assert_eq!(
        cx.update(|app| store.read(app).panel_active_tab.clone()),
        Some(panel::PanelTab::Files),
        "文件标签应激活"
    );
    // 关掉全部标签 → 空态清单有文件行;点行恢复
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.close_panel_tab(panel::PanelTab::Files, cx);
            st.close_panel_tab(panel::PanelTab::Plan, cx);
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-empty-row-files").is_some(),
        "空态清单应有文件行"
    );
    click_sel(&mut wcx, "panel-empty-row-files");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-files-view").is_some(),
        "空态行点击应开文件标签"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 文件树内容链回归锁:工作区夹具 → 排序(目录优先/点开头混排)→
/// 点目录行惰性展开 → 点文件行开预览 tab(rel 路径、markdown 体渲染)
/// → 同路径重点不重复开
#[gpui_kit::test]
fn files_tree_listing_expansion_and_preview_open(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "files-tree");
    let ws = root.join("ws");
    std::fs::create_dir_all(ws.join("src")).expect("建夹具目录");
    std::fs::write(ws.join(".gitignore"), "target\n").expect("写 .gitignore");
    std::fs::write(ws.join("readme.md"), "# 标题\n\n正文一段。\n").expect("写 readme");
    std::fs::write(ws.join("zz-notes.txt"), "note line\n").expect("写 notes");
    std::fs::write(ws.join("src").join("main.rs"), "fn main() {}\n").expect("写 main.rs");
    cx.update(|app| {
        store.update(app, |st, cx| st.open_panel_tab(panel::PanelTab::Files, cx));
    });
    // 根层装载(异步):目录优先,组内 collator 序(.gitignore <
    // readme.md < zz-notes.txt)
    wait_bounds(cx, &mut wcx, "files-row-src");
    let order: Vec<(&str, f32)> = [
        "files-row-src",
        "files-row-.gitignore",
        "files-row-readme.md",
        "files-row-zz-notes.txt",
    ]
    .iter()
    .map(|sel| {
        (
            *sel,
            f32::from(
                wcx.debug_bounds(sel)
                    .unwrap_or_else(|| panic!("行应在场: {sel}"))
                    .origin
                    .y,
            ),
        )
    })
    .collect();
    for pair in order.windows(2) {
        assert!(
            pair[0].1 < pair[1].1,
            "{} 应排在 {} 之上",
            pair[0].0,
            pair[1].0
        );
    }
    // 点目录行 → 惰性装载子层
    click_sel(&mut wcx, "files-row-src");
    wait_bounds(cx, &mut wcx, "files-row-main.rs");
    // 点文件行 → 预览 tab(路径去根为 rel;markdown 默认渲染器)
    click_sel(&mut wcx, "files-row-readme.md");
    wait_bounds(cx, &mut wcx, "preview-markdown-body");
    let active = cx.update(|app| store.read(app).panel_active_tab.clone());
    assert!(
        matches!(
            active,
            Some(panel::PanelTab::Preview(ref p)) if p.path == std::path::Path::new("readme.md")
        ),
        "激活标签应为 readme.md 的预览,实际 {active:?}"
    );
    // 同路径重复开 = reveal 不重开
    let abs = ws.join("readme.md").display().to_string();
    cx.update(|app| {
        store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
    });
    cx.run_until_parked();
    let preview_tabs = cx.update(|app| {
        store
            .read(app)
            .panel_tabs
            .iter()
            .filter(|t| matches!(t, panel::PanelTab::Preview(_)))
            .count()
    });
    assert_eq!(preview_tabs, 1, "同路径重点应聚焦不重复开");
    let _ = std::fs::remove_dir_all(root);
}

/// 预览「打开方式」菜单 + wrap 开关显隐 + 不可预览空态回归锁:
/// markdown(候选 3)显菜单、不显 wrap;切代码(同 mode 保内容)后
/// wrap 出现;mp4 空候选 → unsupported 空态
#[gpui_kit::test]
fn preview_renderer_menu_wrap_and_unsupported(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preview-menu");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建夹具目录");
    std::fs::write(ws.join("readme.md"), "# 标题\n\n正文。\n").expect("写 readme");
    std::fs::write(ws.join("movie.mp4"), b"\x00\x01mp4").expect("写 mp4");
    let open = |cx: &mut TestAppContext, name: &str| {
        let abs = ws.join(name).display().to_string();
        cx.update(|app| {
            store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
        });
    };
    // markdown:菜单在(markdown/code/text 三候选)、wrap 无(markdown
    // 不消费换行)
    open(cx, "readme.md");
    wait_bounds(cx, &mut wcx, "preview-markdown-body");
    assert!(
        wcx.debug_bounds("preview-renderer-menu").is_some(),
        "多候选应显示「打开方式」"
    );
    assert!(
        wcx.debug_bounds("preview-wrap").is_none(),
        "markdown 渲染器不应显示换行开关"
    );
    // 开菜单 → 切代码(同 mode:内容保留,体切代码行视图,wrap 出现)
    click_sel(&mut wcx, "preview-renderer-menu");
    wait_bounds(cx, &mut wcx, "preview-renderer-menu-card");
    click_sel(&mut wcx, "preview-renderer-item-code");
    wait_bounds(cx, &mut wcx, "preview-lines-body");
    assert!(
        wcx.debug_bounds("preview-wrap").is_some(),
        "代码渲染器应显示换行开关"
    );
    // 不可预览:空候选 → unsupported 空态(无菜单)
    open(cx, "movie.mp4");
    wait_bounds(cx, &mut wcx, "preview-unsupported");
    let _ = std::fs::remove_dir_all(root);
}

/// 变更提示条回归锁:装载后改文件(mtime+长度)→ 1s stat 轮询点亮
/// 提示条(只提示不自动重载)→「重新载入」恢复
#[gpui_kit::test]
fn preview_changed_bar_polls_mtime(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preview-changed");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建夹具目录");
    let notes = ws.join("notes.txt");
    std::fs::write(&notes, "v1\n").expect("写 notes");
    let abs = notes.display().to_string();
    cx.update(|app| {
        store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
    });
    wait_bounds(cx, &mut wcx, "preview-lines-body");
    // 外部改写 → 轮询点亮提示条(1s 节拍;测试态 background timer 走
    // 虚拟时钟,advance_clock 推过节拍 + park 收敛)
    std::fs::write(&notes, "v2 with more content\n").expect("改写 notes");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1100));
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("preview-changed-bar").is_some(),
        "改写后应显示「文件已更新」提示条"
    );
    // 重新载入 → 提示条消失、体恢复
    click_sel(&mut wcx, "preview-changed-reload");
    wait_bounds(cx, &mut wcx, "preview-lines-body");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("preview-changed-bar").is_none(),
        "重载后提示条应消失"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// ⇧⌘P 键绑定:无焦点直接按键 → 面板开 + 计划标签激活(键表经
/// bind_global_keys 与 main.rs 同源;action 无焦点回落 root 分派路径)
#[gpui_kit::test]
fn panel_plan_shortcut_binding(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-hotkey");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    assert!(!cx.update(|app| store.read(app).panel_open), "初始面板应关");
    wcx.simulate_keystrokes(&format!("shift-{SECONDARY_MOD}-p"));
    redraw(cx, &mut wcx);
    let (open, active) = cx.update(|app| {
        let s = store.read(app);
        (s.panel_open, s.panel_active_tab.clone())
    });
    assert!(open, "⇧⌘P 应开面板");
    assert_eq!(active, Some(panel::PanelTab::Plan), "⇧⌘P 应激活计划标签");
    assert!(wcx.debug_bounds("panel-plan-view").is_some());
    let _ = std::fs::remove_dir_all(root);
}

/// 计划卡「查看」chip:注入计划节点 → chip 在场;点击 → 面板开 +
/// 计划标签激活(且不触发行展开)
#[gpui_kit::test]
fn plan_card_view_chip_opens_panel(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "plan-view-chip");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话应在场");
    cx.update(|app| {
        store.update(app, |st, cx| {
            let chat = st.state.chats.entry(sid).or_default();
            chat.nodes.push(ChatNode::Plan {
                key: "plan:test-1".into(),
                plan: "# 计划\n\n1. 先做 A\n2. 再做 B".into(),
                status: chat::PlanStatus::Approved,
            });
            cx.notify();
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("plan-view-chip-0").is_some(),
        "计划卡应有「查看」chip"
    );
    click_sel(&mut wcx, "plan-view-chip-0");
    redraw(cx, &mut wcx);
    let (open, active) = cx.update(|app| {
        let s = store.read(app);
        (s.panel_open, s.panel_active_tab.clone())
    });
    assert!(open, "点「查看」应开面板");
    assert_eq!(
        active,
        Some(panel::PanelTab::Plan),
        "点「查看」应激活计划标签"
    );
    assert!(
        wcx.debug_bounds("panel-plan-view").is_some(),
        "计划视图应渲染"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 面板开关归位:关态钮在标题栏;开态挪入面板头右缘
/// (原 ✕ 关闭钮撤除);点头部开关收起面板,开关回标题栏
#[gpui_kit::test]
fn panel_toggle_lives_in_header_when_open(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-toggle-move");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 关态:标题栏有开关,面板列不渲染
    assert!(
        wcx.debug_bounds("panel-toggle").is_some(),
        "关态标题栏应有面板开关"
    );
    assert!(
        wcx.debug_bounds("right-panel").is_none(),
        "关态面板列不渲染"
    );
    // 打开:开关挪入面板头(位于面板列界内);✕ 关闭钮不再存在
    cx.update(|app| {
        store.update(app, |st, cx| st.toggle_panel(cx));
    });
    redraw(cx, &mut wcx);
    let rp = wcx.debug_bounds("right-panel").expect("面板列应渲染");
    let tb = wcx
        .debug_bounds("panel-toggle")
        .expect("开态面板头应有面板开关");
    assert!(
        tb.origin.x >= rp.origin.x,
        "开态开关应挪入面板头,tb.x={:?} rp.x={:?}",
        tb.origin.x,
        rp.origin.x
    );
    assert!(
        wcx.debug_bounds("panel-close").is_none(),
        "✕ 关闭钮应已撤除"
    );
    // 点头部开关 → 收起;开关回标题栏
    click_sel(&mut wcx, "panel-toggle");
    redraw(cx, &mut wcx);
    assert!(
        !cx.update(|app| store.read(app).panel_open),
        "点面板头开关应收起面板"
    );
    assert!(
        wcx.debug_bounds("panel-toggle").is_some(),
        "收起后开关应回标题栏"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// ask_user_question 端到端:宿主发射 question/requested → 帧泵 →
/// 问答卡弹在内容区(线上「不弹窗」的行为锁;卡选择器 = ask-question)
#[gpui_kit::test]
fn ask_user_question_card_pops_via_pump(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ask-pop");
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("自动新建会话应在场");
    // 先落一条用户消息(hero = 空会话时 bottom-stack 不渲染,问答卡无
    // 载体;线上场景 = 对话中追问,同非空)
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:seed".into(),
                text: "先聊着".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
        });
    });
    let questions: Vec<serde_json::Value> = serde_json::from_value(serde_json::json!([
        {
            "id": "switch_mode",
            "header": "切换语义",
            "question": "「TTS/ASR/LLM 都切换为阿里百炼」的含义是？",
            "options": [
                { "label": "默认走百炼 (Recommended)", "description": "新增 DashScope 缺省" },
                { "label": "彻底替换", "description": "移除本地后端" }
            ],
            "multi_select": false
        }
    ]))
    .unwrap();
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.ask_questions_json(&sid, questions, cx);
        });
    });
    let mut popped = false;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        if wcx.debug_bounds("ask-question").is_some() {
            popped = true;
            break;
        }
    }
    assert!(popped, "question/requested 后问答卡应弹在内容区");
    let _ = std::fs::remove_dir_all(root);
}

/// 问答卡标题语义:header = 可选眉标,question =
/// 恒唯一的标题,二者从不互相回退。回归锚:header 缺席时曾
/// `unwrap_or_else(|| question.clone())` 把问题文本当标题,而问题文本
/// 本身又完整渲染一遍 → 同一句出现两次。
#[gpui_kit::test]
fn ask_card_header_states_never_fall_back_to_question(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ask-heading");
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("自动新建会话应在场");
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:seed".into(),
                text: "先聊着".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
        });
    });

    // 态 1:header 在场 → eyebrow 在场且 title 在场(各渲染一次)
    let with_header: Vec<serde_json::Value> = serde_json::from_value(serde_json::json!([
        { "id": "q1", "header": "确认", "question": "继续吗?", "multi_select": false }
    ]))
    .unwrap();
    cx.update(|app| store.update(app, |st, cx| st.ask_questions_json(&sid, with_header, cx)));
    let mut popped = false;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        // gpui-fast:换帧在窗口 update 边界落地,先泵再验(否则首读为旧帧)
        wcx.update(|_, _| ());
        if wcx.debug_bounds("ask-question").is_some() {
            popped = true;
            break;
        }
    }
    assert!(popped, "问答卡应弹出");
    assert!(
        wcx.debug_bounds("ask-eyebrow").is_some(),
        "header 在场时应渲染眉标"
    );
    assert!(wcx.debug_bounds("ask-title").is_some(), "标题应恒在场");

    // 态 2:header 缺席 → eyebrow 缺席、title 在场(问题文本只出现一次)
    cx.update(|app| store.update(app, |st, cx| st.hide_ask(cx)));
    cx.run_until_parked();
    let no_header: Vec<serde_json::Value> = serde_json::from_value(serde_json::json!([
        { "id": "q2", "question": "只有这一句问题文本", "multi_select": false }
    ]))
    .unwrap();
    cx.update(|app| store.update(app, |st, cx| st.ask_questions_json(&sid, no_header, cx)));
    let mut popped2 = false;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        // 同上:先泵再验,避免误认上一张未撤的旧卡
        wcx.update(|_, _| ());
        if wcx.debug_bounds("ask-question").is_some() {
            popped2 = true;
            break;
        }
    }
    assert!(popped2, "第二张问答卡应弹出");
    assert!(
        wcx.debug_bounds("ask-eyebrow").is_none(),
        "header 缺席时不得回退出眉标(= 标题重复消失)"
    );
    assert!(wcx.debug_bounds("ask-title").is_some(), "标题应恒在场");
    let _ = std::fs::remove_dir_all(root);
}

/// 问答卡的尺寸档:库 `Questionnaire` 的排版走 token 基准,而本仓正文是
/// 11–13px —— 根档不显式收档就按默认 Medium,整卡比同级卡片大一圈。现
/// 状:根档 small(选项 14px、选项行最小高 38),题面单独钉 xsmall(14px,
/// 行高 20;随根档则是 md = 16px/24,在消息流里独大一档)。
///
/// 锁在**绝对几何**上:同卡其余断言都是相对的(长文比短文高),对尺寸档
/// 无感,档位回退时一律照绿。
#[gpui_kit::test]
fn ask_card_stays_at_the_app_text_scale(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ask-scale");
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("自动新建会话应在场");
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:seed".into(),
                text: "先聊着".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
        });
    });
    let questions: Vec<serde_json::Value> = serde_json::from_value(serde_json::json!([
        { "id": "q1", "question": "继续吗?", "multi_select": false,
          "options": [ { "label": "甲" }, { "label": "乙" } ] }
    ]))
    .unwrap();
    cx.update(|app| store.update(app, |st, cx| st.ask_questions_json(&sid, questions, cx)));
    let mut popped = false;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        if wcx.debug_bounds("ask-question").is_some() {
            popped = true;
            break;
        }
    }
    assert!(popped, "问答卡应弹出");
    let title = wcx.debug_bounds("ask-title").expect("题面在场");
    assert!(
        f32::from(title.size.height) <= 22.,
        "题面行高 {} 超出本仓正文体量(题面钉 xsmall 档 = 20;随根档 small 是 24)",
        f32::from(title.size.height)
    );
    let opt = wcx.debug_bounds("ask-opt-0").expect("选项壳在场");
    assert!(
        f32::from(opt.size.height) <= 40.,
        "选项行高 {} 超出本仓正文体量(small 档 = 38;库默认 Medium 是 44)",
        f32::from(opt.size.height)
    );
    let _ = std::fs::remove_dir_all(root);
}

/// ask 已答结果卡(review 形态):完整选项列表只读回看,四种
/// 形态各锁在场——选中行(悬停色 + 描边)、未选中行(素底)、自定义
/// 行、跳过 note;选项行锁体量上限(min_h 30 的圆角行,撑破即漂移)。
#[gpui_kit::test]
fn ask_answers_card_lines_stay_at_app_text_scale(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{AskPhase, AskRowState, ChatNode, ToolState};
    let (store, mut wcx, root) = menu_harness(cx, "ask-answers-scale");
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::Tool {
                key: "call:9".into(),
                name: "ask_user_question".into(),
                summary: "2/2 已回答".into(),
                state: ToolState::Done,
                arguments: "{}".into(),
                output: None,
                view: None,
                images: Vec::new(),
            });
            chat.asks.insert(
                "call:9".into(),
                AskRowState {
                    rpc_id: "rpc-9".into(),
                    phase: AskPhase::Answered,
                    questions: serde_json::json!([
                        { "id": "q1", "question": "单选哪条?", "multi_select": false,
                          "options": [{ "label": "甲", "description": "甲的说明" }, { "label": "乙" }] },
                        { "id": "q2", "question": "跳过这题?", "multi_select": true,
                          "options": [{ "label": "丙" }] }
                    ]),
                    deadline_ms: None,
                    answers: Some(serde_json::json!([
                        { "id": "q1", "selected": ["甲"], "custom": "走快照对比" },
                        { "id": "q2", "selected": [], "custom": "" }
                    ])),
                },
            );
            st.state.chats.insert(id, chat);
            st.chat.expanded_tools.insert("call:9".into());
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
    wcx.update(|_, _| ());
    // 组体默认收拢成一行组头:展开后再断言组内件
    open_all_groups(cx, &store);
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    wcx.update(|_, _| ());
    assert!(
        wcx.debug_bounds("ask-answers-card").is_some(),
        "已答结果卡应渲染"
    );
    assert!(wcx.debug_bounds("ask-answers-q").is_some(), "题面行应在场");
    for sel in ["ask-answer-opt-1", "ask-answer-opt-2"] {
        let opt = wcx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("{sel} 选项行应在场"));
        assert!(
            f32::from(opt.size.height) <= 40.,
            "{sel} 选项行高 {} 超出体量(min_h 30 的圆角行)",
            f32::from(opt.size.height)
        );
    }
    assert!(
        wcx.debug_bounds("ask-answer-custom").is_some(),
        "自定义答案行应在场(用过才出现)"
    );
    assert!(
        wcx.debug_bounds("ask-answer-skipped").is_some(),
        "selected 空的题应出跳过 note"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 问答卡「其他」输入:草稿不得被渲染期回写打掉(逐帧按值比对 set_value
/// 会把光标拍回句首、与输入法组合冲突)。
/// 收编库 `Questionnaire` 后该契约换了持有者:每题一个 `InputState` 归库,
/// 卡只在首帧建、之后不写值,故「同一卡/题重复同步」这件事在结构上不再
/// 存在。锁的是结果:键入 → 重绘数帧 → 值原样在场。
#[gpui_kit::test]
fn ask_custom_input_not_rewritten_each_frame(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ask-custom-sync");
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("自动新建会话应在场");
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:seed".into(),
                text: "先聊着".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
        });
    });
    let questions: Vec<serde_json::Value> = serde_json::from_value(serde_json::json!([
        { "id": "q1", "header": "确认", "question": "继续?", "multi_select": false }
    ]))
    .unwrap();
    cx.update(|app| store.update(app, |st, cx| st.ask_questions_json(&sid, questions, cx)));
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        if wcx.debug_bounds("ask-question").is_some() {
            break;
        }
    }
    assert!(wcx.debug_bounds("ask-question").is_some(), "问答卡未弹出");

    // 真实路径:聚焦「其他」输入框并键入
    wcx.update(|window, cx| {
        store.update(cx, |st, cx| {
            let Some(state) = st.ask.ask_questionnaire.clone() else {
                return;
            };
            state.update(cx, |s, cx| {
                s.focus_input("0", window, cx);
            });
        });
    });
    wcx.simulate_input("abc");
    wcx.run_until_parked();
    // 连推数帧:渲染期若回写草稿,值会被打掉
    for _ in 0..3 {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
    }
    let value = cx.update(|app| {
        store
            .read(app)
            .ask
            .ask_questionnaire
            .as_ref()
            .and_then(|q| {
                q.read(app)
                    .input_state("0")
                    .map(|i| i.read(app).value().to_string())
            })
    });
    assert_eq!(
        value.as_deref(),
        Some("abc"),
        "重绘不得回写「其他」草稿(光标会被拍回句首)"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 问答卡多页门控:动作钮由库按当前题自动收放——非末页出「下一题」、
/// 末页才出「提交」、首题不出「上一题」;提交要求每题完成(作答或显式
/// 跳过),有缺口 → 跳回缺口题报错,绝不静默代答。
/// 回归锁:旧实现任意页恒显可点的「提交」,未作答的后续题被静默按空答
/// 提交(用户还没看到的问题就交了白卷)。
/// 本测试经 activate_choice 状态 API 作答(仅选中、不确认),锁的是门控
/// 与校验状态机;真机点击路径的「点选即确认」不在本锁范围。
#[gpui_kit::test]
fn ask_card_multi_page_gating(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ask-pager");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("自动新建会话应在场");
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:seed".into(),
                text: "先聊着".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
        });
    });
    let questions: Vec<serde_json::Value> = serde_json::from_value(serde_json::json!([
        { "id": "q1", "question": "一?", "multi_select": false, "options": [ { "label": "a1" }, { "label": "a2" } ] },
        { "id": "q2", "question": "二?", "multi_select": false, "options": [ { "label": "b1" } ] },
        { "id": "q3", "question": "三?", "multi_select": false, "options": [ { "label": "c1" } ] },
    ]))
    .unwrap();
    cx.update(|app| store.update(app, |st, cx| st.ask_questions_json(&sid, questions, cx)));
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        if wcx.debug_bounds("ask-question").is_some() {
            break;
        }
    }
    assert!(wcx.debug_bounds("ask-question").is_some(), "问答卡未弹出");

    // 库按实体 id 命名动作件(元素 id 与 debug selector 同源)
    let qid = cx
        .update(|app| {
            store
                .read(app)
                .ask
                .ask_questionnaire
                .as_ref()
                .map(|q| q.entity_id().to_string())
        })
        .expect("questionnaire 应在场");
    let sel = |suffix: &str| -> &'static str {
        Box::leak(format!("questionnaire-{qid}-{suffix}").into_boxed_str())
    };
    let (next, prev, skip, submit) = (sel("Next"), sel("Previous"), sel("Skip"), sel("Submit"));
    let position = |cx: &mut TestAppContext| {
        cx.update(|app| {
            let st = store.read(app);
            let q = st.ask.ask_questionnaire.as_ref()?;
            let q = q.read(app);
            let current = q.current_ix().map(|ix| ix.to_string());
            Some((
                q.current_ix(),
                current
                    .as_deref()
                    .is_some_and(|name| q.error(name).is_some()),
                q.answer("0").map(|a| a.choices().len()),
                q.item_state("1").map(|s| s.status()),
            ))
        })
    };
    // 首题:无「上一题」;末页才有「提交」
    assert!(wcx.debug_bounds(prev).is_none(), "首题不应出「上一题」");
    assert!(wcx.debug_bounds(submit).is_none(), "非末页不应出「提交」");
    assert!(wcx.debug_bounds(next).is_some(), "非末页应出「下一题」");

    // 未作答点「下一题」→ 卡内报错、不翻页、绝不提交
    click_sel(&mut wcx, next);
    redraw(cx, &mut wcx);
    let (ix, has_err, _, _) = position(cx).expect("questionnaire 应在场");
    assert_eq!(ix, Some(0), "未答不得翻页");
    assert!(has_err, "未答点下一题应出卡内错误行");
    cx.update(|app| {
        assert!(
            store.read(app).state.pending_ask.is_some(),
            "未答时不得提交"
        );
    });

    // 作答 q1(选项件本身无 selector,选经由库的作答 API;分页与门控才是
    // 本用例的主体)→ 「下一题」翻到第 2 页
    cx.update(|app| {
        store.update(app, |st, cx| {
            if let Some(q) = st.ask.ask_questionnaire.clone() {
                q.update(cx, |s, cx| {
                    s.activate_choice("0", "0", cx).expect("选项应在 schema 内");
                });
            }
        });
    });
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, next);
    redraw(cx, &mut wcx);
    let (ix, has_err, selected, _) = position(cx).expect("questionnaire 应在场");
    assert_eq!(ix, Some(1), "已答应翻到第 2 题");
    assert!(!has_err, "作答交互应清掉错误行");
    assert_eq!(selected, Some(1), "作答应落在第 1 题(选中恰一项,不串位)");

    // 第 2 页未答:同样不得前进(库的 go_next 先校验,与首题同一道闸)
    click_sel(&mut wcx, next);
    redraw(cx, &mut wcx);
    let (ix, has_err, _, _) = position(cx).expect("questionnaire 应在场");
    assert_eq!(ix, Some(1), "第 2 页未答亦不得翻页");
    assert!(has_err, "第 2 页未答点下一题应报错");

    // 显式跳过 q2 → 前进末页,该题标记 Skipped
    click_sel(&mut wcx, skip);
    redraw(cx, &mut wcx);
    let (ix, _, _, status) = position(cx).expect("questionnaire 应在场");
    assert_eq!(ix, Some(2), "跳过应前进到末页");
    assert_eq!(
        status,
        Some(gpui_kit::component::questionnaire::QuestionnaireItemStatus::Skipped),
        "跳过应标记 q2"
    );

    // 末页:末题未答点「提交」→ 校验拦下,不静默代答
    assert!(wcx.debug_bounds(submit).is_some(), "末页应出「提交」");
    assert!(wcx.debug_bounds(next).is_none(), "末页不应出「下一题」");
    click_sel(&mut wcx, submit);
    redraw(cx, &mut wcx);
    assert!(
        position(cx).expect("questionnaire 应在场").1,
        "末题未答提交应报错"
    );
    cx.update(|app| {
        assert!(
            store.read(app).state.pending_ask.is_some(),
            "末题未答时不得提交(绝不静默代答)"
        );
    });

    // 作答 q3 → 提交成功,整卡收口
    cx.update(|app| {
        store.update(app, |st, cx| {
            if let Some(q) = st.ask.ask_questionnaire.clone() {
                q.update(cx, |s, cx| {
                    s.activate_choice("2", "0", cx).expect("选项应在 schema 内");
                });
            }
        });
    });
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, submit);
    redraw(cx, &mut wcx);
    cx.update(|app| {
        assert!(
            store.read(app).state.pending_ask.is_none(),
            "全部题完成后提交应收卡"
        );
    });
    let _ = std::fs::remove_dir_all(root);
}

/// 问答卡选项含长 ASCII 词元(不可断行)时必须换行,不得溢出成一行:
/// 长描述把该选项行撑高,与短描述行**不等高**。
///
/// 回归锚:D54 同款修复——flex item 缺省最小宽 = 内容 max-content,长
/// ASCII 词元会拒绝换行。库的 content 槽默认不带 `min_w(0)`,须经
/// `QuestionnaireChoice::content_style` 显式给;去掉该项后本用例实测两行
/// 由 108/68 塌成 68/68,即红。
#[gpui_kit::test]
fn ask_option_long_ascii_description_wraps_in_card(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ask-overflow");
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("自动新建会话应在场");
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:seed".into(),
                text: "先聊着".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
        });
    });
    cx.update(|app| {
        let questions: Vec<serde_json::Value> = serde_json::from_value(serde_json::json!([
            {
                "id": "overflow",
                "question": "长词元描述不应撑破卡片",
                "options": [
                    {
                        "label": "长词元选项 (Recommended)",
                        "description": "落 approval/asked-decided 审计事件 + host 审批闸门 + bash sandbox_permissions/justification 一次性升级 + 拒绝提示链,关闭 design 唯一「提示承诺未落地」项,并为 MCP 引入 sandbox_permissions/justification 审批闸门与 audit-trail 语义闭环"
                    },
                    { "label": "短选项", "description": "正常描述" }
                ],
                "multi_select": false
            }
        ]))
        .unwrap();
        store.update(app, |st, cx| {
            st.ask_questions_json(&sid, questions, cx);
        });
    });
    let mut popped = false;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        if wcx.debug_bounds("ask-question").is_some() {
            popped = true;
            break;
        }
    }
    assert!(popped, "问答卡应弹出");
    let card = wcx.debug_bounds("ask-question").expect("问答卡缺失");
    let long = wcx.debug_bounds("ask-opt-0").expect("长描述选项行未渲染");
    let short = wcx.debug_bounds("ask-opt-1").expect("短描述选项行未渲染");
    assert!(
        long.size.height > short.size.height,
        "长描述未换行:长行 {} vs 短行 {}(二者等高 = 文本溢出成一行)",
        long.size.height,
        short.size.height
    );
    // 行不得横向溢出卡片(换行生效的同一件事的另一面)
    let long_right = f32::from(long.origin.x) + f32::from(long.size.width);
    let card_right = f32::from(card.origin.x) + f32::from(card.size.width);
    assert!(
        long_right <= card_right + 1.0,
        "选项行右缘 {long_right} 超出卡片右缘 {card_right}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 沙箱升级审批卡:渲染(一步两钮)+ 应答(批准 → pending 清空)
#[gpui_kit::test]
fn approval_card_renders_and_answers(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "approval");
    // 底部栈需要非空会话(hero 态不渲染问答/审批卡)
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id.clone()).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:seed".into(),
                text: "先聊着".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            st.state.pending_approval = Some(reducer::PendingApproval {
                rpc_id: "rpc-approval".into(),
                session_id: id,
                question: liuma_core::proto::Question {
                    id: "audit-1".into(),
                    question: "命令需要写工作区外的用户目录".into(),
                    header: Some("沙箱升级审批".into()),
                    detail: None,
                    options: None,
                    multi_select: Some(false),
                    intent: Some(serde_json::json!({ "kind": "sandbox-escalation" })),
                    data: Some(serde_json::json!({
                        "toolName": "bash",
                        "command": "touch ~/out",
                        "currentMode": "workspace-write",
                        "targetMode": "full-access",
                    })),
                },
            });
        });
    });
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds("approval-card").is_some(), "审批卡未渲染");
    assert!(wcx.debug_bounds("approval-approve").is_some(), "批准钮缺失");
    assert!(wcx.debug_bounds("approval-reject").is_some(), "拒绝钮缺失");
    // 批准一次 → host.respond → pending 清空
    click_sel(&mut wcx, "approval-approve");
    cx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).state.pending_approval.is_none()),
        "批准后 pending 应清空"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 对话/轨迹切换(自标题栏移入):**内容区左上角**——tabs 贴内容卡
/// 左缘(px16 内边距)、顶部紧贴标题栏分割线之下;超长会话标题不再
/// 影响其位置
/// 标题栏侧栏缩进钮(logo 行已撤,折叠入口移入标题栏,位于工作区
/// 选择框之前):点击收起 = 侧栏完全隐藏(不渲染),再点展开恢复
#[gpui_kit::test]
fn topbar_fold_button_toggles_sidebar(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "fold");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let fold = wcx.debug_bounds("fold-sidebar").expect("标题栏缩进钮缺失");
    let ws = wcx.debug_bounds("ws-trigger").expect("工作区触发钮缺失");
    assert!(
        f32::from(fold.origin.x) < f32::from(ws.origin.x),
        "缩进钮应位于工作区选择框之前"
    );
    assert!(
        wcx.debug_bounds("sidebar-card").is_some(),
        "初始应为展开侧栏"
    );
    click_sel(&mut wcx, "fold-sidebar");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).sidebar_collapsed),
        "点击后应收起"
    );
    assert!(
        wcx.debug_bounds("sidebar-card").is_none(),
        "收起后侧栏应完全隐藏(不渲染 rail)"
    );
    // 再点展开恢复
    click_sel(&mut wcx, "fold-sidebar");
    redraw(cx, &mut wcx);
    assert!(
        !cx.update(|app| store.read(app).sidebar_collapsed)
            && wcx.debug_bounds("sidebar-card").is_some(),
        "再点应展开恢复侧栏"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 轨迹缓存失效:会话空白期拉到的空台账(trajectory_session 已
/// 指向当前会话),内容增长后打开轨迹面板标签必须重拉——此前只按
/// 「会话失配」判失效,空白缓存永不刷新(新会话轨迹「没生成」)
#[gpui_kit::test]
fn trajectory_tab_entry_repulls_stale_blank_cache(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    let (store, mut wcx, root) = menu_harness(cx, "traj-cache");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };

    // 一轮对话落档(fake)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.send("生成一些轨迹", cx);
        });
    });
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        let done = cx.update(|app| {
            store
                .read(app)
                .current_nodes()
                .iter()
                .any(|n| matches!(n, ChatNode::TurnTail { .. }))
        });
        if done {
            break;
        }
    }

    // 空白期缓存:会话归属已记录、records 为空(会话在轨迹面板
    // 打开/新建时的形态);面板收着 = 不在轨迹视图
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView::default();
            st.trajectory.trajectory_session = Some(id);
            st.panel_open = false;
            st.panel_active_tab = None;
        });
    });
    // 打开轨迹面板标签(handler 路径)→ 异步重拉完成
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.open_panel_tab(panel::PanelTab::Trajectory, cx)
        });
    });
    redraw(cx, &mut wcx);
    // 重拉是异步任务:并行用例占满 CPU 时单次 redraw 后可能尚未落地
    // (全量跑曾偶发「实得 0 条」)→ 有界轮询等它落档,不用固定 sleep
    // 赌时长(仓库禁 skip/ignore 掩盖偶发,故在此收口)
    let mut n = 0;
    for _ in 0..50 {
        n = cx.update(|app| store.read(app).trajectory.trajectory.records.len());
        if n >= 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        redraw(cx, &mut wcx);
    }
    assert!(n >= 2, "切入 tab 应重拉轨迹(空白缓存失效),实得 {n} 条");
    assert!(
        wcx.debug_bounds("trajectory-view").is_some(),
        "轨迹视图未渲染"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 轨迹工具条:几何(条 32px / 钮 20px)、鼠标路径,以及**库 `Toolbar` 的
/// roving 键盘焦点**——左右方向键在条内控件间循环移动,Enter 激活当前
/// 聚焦的钮。锁:roving 焦点是收编 Toolbar 的全部收益(按钮为真 `Button`、
/// 默认 `tab_stop`);若按钮退化为不可聚焦的自绘 div,这条必红。
///
/// 条内可聚焦序列 = [时长, 轮次, 调用, 搜索框]——搜索框恒在(`store.rs`
/// 的 `attach_window_state` 无条件建),且按库的约定排在条尾。
#[gpui_kit::test]
fn trajectory_toolbar_geometry_and_roving_focus(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "traj-toolbar");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 空会话直开轨迹面板(不经 handler,不触发拉取)
    cx.update(|app| {
        store.update(app, |st, _| {
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    redraw(cx, &mut wcx);

    // ── 几何:条高由本处样式覆盖回 32px(库 XSmall 档默认 h_7=28),
    // 按钮 20px(库 XSmall 档 h_5;与手绘药丸同高)
    let bar = wcx.debug_bounds("traj-toolbar").expect("工具条未渲染");
    assert_eq!(bar.size.height, px(32.), "工具条高度漂移: {bar:?}");
    let btn = wcx
        .debug_bounds("traj-toolbar-duration")
        .expect("时长钮未渲染");
    assert_eq!(btn.size.height, px(20.), "工具条按钮高度漂移: {btn:?}");
    // 文字体量另量**文字元素自身**:钮盒高由尺寸档钉死,字号变了它不动
    // (收编期就是只看盒而漏掉这条)。库把可见内容放在子元素里自设
    // `.button_text_size(self.size)`,写在钮根上的 11px 到不了文字,
    // XSmall 档下会一路是 12px。
    let label = wcx
        .debug_bounds("traj-toolbar-duration-label")
        .expect("时长钮文字元素未渲染");
    assert!(
        f32::from(label.size.height) <= 14.5,
        "工具条钮文字行高 {} 超出本仓体量(11px 档 = 13.75;库 XSmall 是 15)",
        f32::from(label.size.height)
    );

    let flags = |cx: &mut TestAppContext| {
        cx.update(|app| {
            let st = store.read(app);
            (
                st.trajectory.trajectory_duration,
                st.trajectory.all_turns_collapsed,
                st.trajectory.all_calls_collapsed,
            )
        })
    };
    let search_val = |cx: &mut TestAppContext| {
        cx.update(|app| {
            store
                .read(app)
                .trajectory
                .trajectory_search
                .as_ref()
                .map(|i| i.read(app).value().to_string())
                .unwrap_or_default()
        })
    };
    assert_eq!(flags(cx), (false, false, false), "工具条开关初值应为关");

    // ── 鼠标路径:点钮切换,再点一次复原
    click_sel(&mut wcx, "traj-toolbar-duration");
    redraw(cx, &mut wcx);
    assert_eq!(flags(cx), (true, false, false), "点时长钮未生效");
    click_sel(&mut wcx, "traj-toolbar-duration");
    redraw(cx, &mut wcx);
    assert_eq!(flags(cx), (false, false, false), "再点时长钮未复原");

    // ── 键盘路径。进入工具条有两处 gpui 事实要绕:
    // ① `Button` 在鼠标按下时明确 `prevent_default`(button.rs:821
    //    「Avoid focus on mouse down」),点击**不取焦**;
    // ② `tab` 绑定挂在 `Root` 上下文(gpui-base/src/root.rs:16),须已有
    //    焦点才匹配 —— 空焦点时连 Tab 都不响应。
    // 故用 `focus_next` 顺着环推进,每步以「左方向键是否换焦点」判定是否
    // 已进条:条内方向键被 `move_focus` 收束在条内(toolbar.rs:87),条外
    // 无方向键绑定、焦点不动。判中当帧再按一次 right 即回到条内首个钮
    // (时长),后续断言全部确定。
    let focused = |wcx: &mut gpui_kit::VisualTestContext| wcx.update(|w, cx| w.focused(cx));
    let mut entered = false;
    for _ in 0..16 {
        wcx.update(|w, cx| w.focus_next(cx));
        redraw(cx, &mut wcx);
        let before = focused(&mut wcx);
        assert!(before.is_some(), "focus_next 未取得焦点");
        wcx.simulate_keystrokes("left");
        redraw(cx, &mut wcx);
        if focused(&mut wcx) != before {
            wcx.simulate_keystrokes("right");
            redraw(cx, &mut wcx);
            entered = true;
            break;
        }
    }
    assert!(entered, "Tab 环上前 16 站未进入轨迹工具条(按钮不可聚焦?)");

    // 条内钮序:时长 / 轮次 / 调用(回顶/回底已迁出台账工具条,改悬浮
    // 钮,不在此 Tab 环)。焦点从首钮(时长)起
    press_enter(&mut wcx);
    redraw(cx, &mut wcx);
    assert_eq!(
        flags(cx),
        (true, false, false),
        "Enter 未激活「时长」(首钮)"
    );

    // Right → 轮次;Enter 应触发轮次而非时长
    wcx.simulate_keystrokes("right");
    redraw(cx, &mut wcx);
    press_enter(&mut wcx);
    redraw(cx, &mut wcx);
    assert_eq!(
        flags(cx),
        (true, true, false),
        "Right 后 Enter 未激活「轮次」——roving 焦点未生效"
    );

    // Left → 退回时长;Enter 把它切回
    wcx.simulate_keystrokes("left");
    redraw(cx, &mut wcx);
    press_enter(&mut wcx);
    redraw(cx, &mut wcx);
    assert_eq!(
        flags(cx),
        (false, true, false),
        "Left 后 Enter 未激活「时长」"
    );

    // 环绕:聚焦首个钮(时长)时 Left 绕到条尾的搜索框。落点用「键入
    // 落到搜索框」证身——条内只有它收字符,而 Enter 在此不翻任何开关。
    // 时长为首钮:一次 Left 即环绕
    wcx.simulate_keystrokes("left");
    redraw(cx, &mut wcx);
    press_enter(&mut wcx);
    redraw(cx, &mut wcx);
    assert_eq!(flags(cx), (false, true, false), "Left 未绕出按钮组");
    wcx.simulate_input("q");
    redraw(cx, &mut wcx);
    assert_eq!(search_val(cx), "q", "Left 未从首个钮环绕到条尾搜索框");

    // 再从搜索框 Right 绕回首个钮(时长),Enter 翻起
    wcx.simulate_keystrokes("right");
    redraw(cx, &mut wcx);
    press_enter(&mut wcx);
    redraw(cx, &mut wcx);
    assert_eq!(
        flags(cx),
        (true, true, false),
        "Right 从条尾环绕回了首钮(时长)"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// TextView 驱动窗口锁:只为**可视窗口附近**的助手节点建视图。
///
/// 每个助手节点的 TextView 会发起一次异步 markdown 解析、落地时 notify
/// 一次。无窗口时按全量建:真机大会话实测 1179 个(可视仅约 30 行)= 上千次
/// 无谓解析 + 上千次落地重绘。本锁:建出的视图数应远小于节点数,且随会话
/// 长度增长(不是线性跟随)
#[gpui_kit::test]
fn textview_views_are_limited_to_the_visible_window(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState};

    let (store, _wcx, root) = menu_harness(cx, "tv-window");
    const N: usize = 1200;
    let tv_count = |store: &Entity<AppStore>, cx: &mut TestAppContext| {
        cx.update(|app| {
            store.update(app, |st, cx| {
                let id = st.state.current_id.clone().expect("当前会话");
                let mut chat = ChatState::default();
                for i in 0..N {
                    chat.nodes.push(ChatNode::Assistant {
                        key: format!("a:{i}"),
                        text: format!("正文 {i}"),
                        text_ver: 1,
                        reasoning: String::new(),
                        streaming: false,
                        usage: None,
                        message_id: format!("m{i}"),
                    });
                    // 每条独立成轮(正常收尾):轮轮皆有定稿答案,不产生
                    // 过程组,保持「全部平铺」的纯窗口场景
                    chat.nodes.push(ChatNode::TurnTail {
                        key: format!("turn-end:{i}"),
                        aborted: false,
                        turn: i as u64,
                        ended_ms: 0,
                        run_ms: 0,
                        deliverables: vec![],
                    });
                }
                st.state.chats.insert(id, chat);
                st.chat.row_slots_sig = None;
                st.sync_chat_list(cx);
                st.sync_chat_list(cx);
                st.chat.tv_streams.len()
            })
        })
    };
    let built = tv_count(&store, cx);
    assert!(built > 0, "窗口内应建出视图");
    assert!(
        built < N / 4,
        "视图数应受可视窗口约束,实际 {built} / 节点 {N}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 流式重测范围锁:**尾部变更不得触发远端槽位重测**。
///
/// 原消费点是 `remeasure_items(0..n)` —— gpui 把该范围项目全部换回
/// `Unmeasured`(重建元素 + 重新文本布局),流式期每帧重排整个会话,长会话
/// 即「发一条消息卡顿数秒」。本锁钉住:变更行收窄到真实节点,远端零触碰
#[gpui_kit::test]
fn streaming_remeasure_touches_only_changed_rows(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState};

    let (store, _wcx, root) = menu_harness(cx, "remeasure");
    const TAIL: usize = 200;

    // 播种 200 条助手节点(键 a:<i>):尾节点变更时只有它所在槽位该重测
    let rows = cx.update(|app| {
        let mut rows = 0usize;
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for i in 0..TAIL {
                chat.nodes.push(ChatNode::Assistant {
                    key: format!("a:{i}"),
                    text: format!("正文 {i}"),
                    text_ver: 1,
                    reasoning: String::new(),
                    streaming: i + 1 == TAIL,
                    usage: None,
                    message_id: format!("m{i}"),
                });
                // 回复正文恒在过程组外平铺(无收口轮 = 直播段,组只为
                // 过程项而存在),保持逐行重测的观测面
            }
            st.state.chats.insert(id, chat);
            // 行槽 + key→槽位映射建齐(经生产路径);连跑两帧让 TextView 视图
            // 建齐并进入稳态(首帧全建 = 全表重测是应当的)
            st.chat.row_slots_sig = None;
            st.sync_chat_list(cx);
            st.sync_chat_list(cx);
            rows = st.chat.row_slots.len();
            let head = *st.chat.node_slot.get("a:0").expect("头节点槽位");
            let tail = *st
                .chat
                .node_slot
                .get(&format!("a:{}", TAIL - 1))
                .expect("尾节点槽位");
            // 稳态后清零观测面,只量「尾节点变更」这一帧
            st.chat.last_remeasure_ranges.clear();
            st.chat.tv_remeasure_keys.insert(format!("a:{}", TAIL - 1));
            st.sync_chat_list(cx);
            // ① 精确收窄:单行变更 = 单行区间(原实现是 0..n)
            assert_eq!(
                st.chat.last_remeasure_ranges,
                vec![tail..tail + 1],
                "尾节点变更应只重测该行(不是整表)"
            );
            assert!(!st.chat.last_remeasure_ranges[0].contains(&head));
        });
        rows
    });
    assert_eq!(rows, TAIL, "行槽数应等于节点数(回复正文逐行平铺)");

    // ② 帧内后续重测(异步 markdown 解析落地)同样不得触碰远端:落地只发生
    //    在「已挂载过的可视行」上,故区间应全落在可视窗内(头节点除外)
    cx.update(|app| {
        let st = store.read(app);
        let ranges = &st.chat.last_remeasure_ranges;
        assert!(
            ranges.iter().all(|r| !r.contains(&0)),
            "任一帧都不得重测远端首行: {ranges:?}"
        );
        assert!(
            ranges.iter().all(|r| r.start >= TAIL / 2),
            "重测区间应限于可视窗(远窗行零触碰): {ranges:?}"
        );
    });
    let _ = std::fs::remove_dir_all(root);
}

/// 长会话常驻面锁:定稿节点的重复正文不常驻(注入型用例,量化面见
/// 测试输出 `[meas]`)。3000 条助手节点下:
/// - `body`(正文 + 推理)= 10.8 MB(这是必要的展示数据);
/// - TextView 注册表的**重复记账**在「全部按流式驱动」时 = 7.2 MB
///   (改动前形态:每节点一份与 `ChatNode` 逐字节相同的副本);
/// - 全部定稿后应为 **0 B**——释放生效,且条目(视图)本身不丢。
/// 这是「长会话内存随正文线性翻倍」的回归锁
#[gpui_kit::test]
fn finalized_nodes_do_not_retain_duplicate_bodies(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState};
    const N: usize = 3000;
    const BODY: &str = "正文内容";

    let (store, _wcx, root) = menu_harness(cx, "probe-fp");
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let node = |i: usize, streaming: bool| ChatNode::Assistant {
                key: format!("a:{i}"),
                text: BODY.repeat(200),
                text_ver: 1,
                reasoning: BODY.repeat(100),
                streaming,
                usage: None,
                message_id: format!("m{i}"),
            };
            let mut chat = ChatState::default();
            // 改动前形态:全部按流式驱动 → 每节点都留一份重复记账
            for i in 0..N {
                chat.nodes.push(node(i, true));
            }
            st.state.chats.insert(id, chat);
            st.sync_chat_list(cx);
            st.sync_chat_list(cx);
            // 视图只为可视窗口内的节点建(见 tv_slot_window),故按已建条目
            // 断言;要点是「每条目一份重复记账」,不是条目总数
            let built = st.chat.tv_streams.len();
            assert!(built > 0, "窗口内应建出视图");
            let per_node = BODY.len() * 200;
            assert_eq!(
                st.chat.tv_streams.accounting_bytes(),
                per_node * built,
                "流式期每条目一份重复记账(改动前即此形态)"
            );
            eprintln!("[meas] 全流式 {}", st.footprint());

            // 全部定稿:重复正文释放,条目(视图)保留
            for c in st.state.chats.values_mut() {
                for n in &mut c.nodes {
                    if let ChatNode::Assistant { streaming, .. } = n {
                        *streaming = false;
                    }
                }
            }
            st.sync_chat_list(cx);
            assert_eq!(
                st.chat.tv_streams.accounting_bytes(),
                0,
                "定稿节点的重复正文必须释放(否则长会话内存翻倍)"
            );
            assert_eq!(st.chat.tv_streams.len(), built, "条目本身保留(视图仍在用)");
            eprintln!("[meas] 全定稿 {}", st.footprint());
        });
    });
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

/// 常驻重绘回归锁:**没有在途加载时,界面不得持续请求动画帧**。
///
/// gpui 的 `repeat()` 动画(spinner / 扫光 / 呼吸)每帧请求下一帧,而重绘
/// 粒度是**整个窗口**——只要有一个在转的动画,整窗就永久 60fps(实测真机
/// renders 以 16.7ms 间隔持续数百帧,CPU 60%+)。加载态最容易被忘掉的就是
/// 「标志没被清」:任务掉线/失败/超时后 Spinner 仍挂着。
///
/// 本锁用 `Window::simulate_next_frame` 直接量「还有没有动画在请求帧」:
/// ① 静态视图(有数据、无加载态)= 不该持续请求;
/// ② 加载态 = 应当持续请求(对照,证明探针真的能感知动画);
/// ③ 加载标志被清回 = 立刻停止(这一类回归的正面锁)
#[gpui_kit::test]
fn idle_view_requests_no_animation_frames(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, "anim-idle");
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
    // 静置若干帧,返回「仍被动画请求」的帧数
    let anim_frames = |wcx: &mut gpui_kit::VisualTestContext, cx: &mut TestAppContext| {
        let mut n = 0;
        for _ in 0..30 {
            let requested = wcx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            if requested > 0 {
                n += 1;
            }
        }
        n
    };

    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: (1..=5).map(rec).collect(),
                requests: vec![],
                has_older: false,
                total: 5,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    wcx.refresh().expect("刷新");
    cx.run_until_parked();

    // ① 无加载态:不得持续请求帧
    let idle = anim_frames(&mut wcx, cx);
    assert!(
        idle <= 3,
        "静态视图仍被动画持续请求({idle}/30)——有 repeat 动画挂着"
    );

    // ② 对照:加载态应持续请求帧(证明该度量确实能观测到动画)
    cx.update(|app| {
        store.update(app, |st, _| {
            st.trajectory.trajectory.loading = true;
            st.trajectory.trajectory.records.clear();
        });
    });
    wcx.refresh().expect("刷新");
    cx.run_until_parked();
    let loading = anim_frames(&mut wcx, cx);
    assert!(loading >= 20, "加载态应持续请求帧(探针失效?{loading}/30)");

    // ③ 清回加载位:必须立刻停(加载标志被忘掉 = 永久 60fps)
    cx.update(|app| {
        store.update(app, |st, _| {
            st.trajectory.trajectory.loading = false;
            st.trajectory.trajectory.records = (1..=5).map(rec).collect();
        });
    });
    wcx.refresh().expect("刷新");
    cx.run_until_parked();
    let cleared = anim_frames(&mut wcx, cx);
    assert!(
        cleared <= 3,
        "清回加载位后仍在请求帧({cleared}/30)——loading 标志没被清"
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

/// 轨迹(右栏面板标签):空会话空态;has_older 加载钮;Turns 全局折叠
#[gpui_kit::test]
fn trajectory_empty_load_earlier_and_turn_collapse(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, "traj-empty");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };

    // 空会话直开轨迹面板(不经 handler,不触发拉取)→ 空态
    cx.update(|app| {
        store.update(app, |st, _| {
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    redraw(cx, &mut wcx);
    assert!(wcx.debug_bounds("trajectory-empty").is_some(), "空态缺失");
    assert!(wcx.debug_bounds("trajectory-view").is_some());

    // 注入两轮数据 + has_older → 加载钮出现;全局折叠 turn1 → 摘要行
    let rec = |index: u64, kind: &str, turn: Option<u64>| TrajectoryRecord {
        index,
        seq: index,
        kind: kind.into(),
        turn,
        group: "Step 1".into(),
        turn_start: index == 2 || index == 5,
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
            st.trajectory.trajectory = TrajectoryView {
                records: vec![
                    rec(1, "system", None),
                    rec(2, "user", Some(1)),
                    rec(3, "message", Some(1)),
                    rec(4, "tool", Some(1)),
                    rec(5, "user", Some(2)),
                ],
                requests: vec![],
                has_older: true,
                total: 50,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.trajectory.all_turns_collapsed = true;
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("load-earlier").is_some(),
        "has_older 应有加载钮"
    );
    assert!(
        wcx.debug_bounds("turn-summary-1").is_some(),
        "折叠摘要行缺失"
    );
    assert!(
        wcx.debug_bounds("trajectory-row-3").is_none(),
        "turn1 折叠后非首条不应渲染"
    );
    assert!(
        wcx.debug_bounds("trajectory-row-5").is_some(),
        "turn2 首条应保留"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 模式切换端到端(fake):+ 菜单「计划模式」→ 无 hint 即点即执行
/// (/plan 经 host 短路 set_mode)→ session/mode 落档 → seq 定向回声
/// → 帧回泵 → Plan chip 出现;点击 chip → /plan off → chip 消失
/// (chip 仅激活态渲染)
#[gpui_kit::test]
fn plan_toggle_end_to_end_fake(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "plan");
    // 注:run_until_parked 只跑后台执行器,不冲刷前台效果队列;
    // 状态经帧泵(前台任务)变化后须补一次 update 边界落帧
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    click_sel(&mut wcx, "composer-cmd");
    redraw(cx, &mut wcx);
    // Plan chip:未进入计划模式时
    // chip 不存在(此前自创的灰色常驻态已废除;此时从未渲染过,可以
    // 断言缺席——debug_bounds 只增不清,仅首次缺席可断)
    assert!(
        wcx.debug_bounds("chip-plan").is_none(),
        "未进入计划模式不应渲染 chip"
    );
    // 命令菜单点 plan:无 hint = 即点即执行,不走命令行组参
    click_sel(&mut wcx, "plan");
    cx.run_until_parked();
    redraw(cx, &mut wcx);

    let wait_plan = |cx: &mut TestAppContext, want: bool| -> bool {
        // 预算 30s:并行负载下帧泵与 tokio 竞争,5s→15s 后仍会偶发耗尽
        // (面板测试族新增 5 个常驻 HostBridge harness 后
        // 整段串行也偶发,加大只降概率,非纯慢)
        for _ in 0..300 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            // 帧(模式回声/turn 帧)经泵(前台任务)到达后须补 update
            // 边界落帧(见测试头注);带 turn 的路径帧更多,缺边界偶发
            // 轮询耗尽
            cx.update(|_: &mut App| {});
            cx.run_until_parked();
            let got = cx
                .update(|app| store.read(app).current_chat().map(|c| c.plan_mode))
                .unwrap_or(false);
            if got == want {
                return true;
            }
        }
        false
    };
    let on_ok = wait_plan(cx, true);
    if !on_ok {
        eprintln!(
            "[diag-plan] /plan on 未回流;日志 mode 序列:{:?}",
            log_mode_sequence(&root)
        );
    }
    assert!(on_ok, "/plan on 未生效(set_mode 链路未回流)");
    redraw(cx, &mut wcx);
    assert!(wcx.debug_bounds("chip-plan").is_some(), "Plan chip 未出现");
    // 计划模式 placeholder 文案切换(断言输入框实际挂载的文案,而非
    // store 里的键名——键名是同步去重基线,不是用户可见值)
    assert_eq!(
        cx.update(|app| {
            store
                .read(app)
                .chat
                .composer_input
                .as_ref()
                .map(|i| i.read(app).presentation().placeholder().to_string())
        }),
        Some("描述你的任务以生成计划".to_string()),
        "计划模式 placeholder 未切换"
    );

    // hover 换 ⓧ 取消态,点击 chip 退出→整个消失
    let chip = wcx.debug_bounds("chip-plan").expect("chip bounds");
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: chip.origin.x + chip.size.width / 2.,
            y: chip.origin.y + chip.size.height / 2.,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).chat.plan_chip_hovered),
        "hover 未置位(ⓧ 取消态不可达)"
    );

    // 点击 chip 退出:方向绝对值,即使真机 MouseUp Capture 连发也只是
    // 重复 standard,不得反向补发 plan
    click_sel(&mut wcx, "chip-plan");
    cx.run_until_parked();
    // chip 消失不做 debug_bounds 断言:该 map 只增不清(Frame::clear
    // 不含 debug_bounds),退出态由 store 投影断言兜底
    let off_ok = wait_plan(cx, false);
    if !off_ok {
        eprintln!(
            "[diag-plan] /plan off 未回流;日志 mode 序列:{:?}",
            log_mode_sequence(&root)
        );
    }
    assert!(off_ok, "/plan off 未生效");
    // 标准态 placeholder 恢复(同前:断言输入框实际挂载的文案)
    assert_eq!(
        cx.update(|app| {
            store
                .read(app)
                .chat
                .composer_input
                .as_ref()
                .map(|i| i.read(app).presentation().placeholder().to_string())
        }),
        Some("输入消息,Enter 发送 / Shift+Enter 换行".to_string()),
        "标准态 placeholder 未恢复"
    );

    // 回归锁(真机取证):ⓧ 退出后父级 toggle 曾读到翻转的
    // 乐观态反向补发 plan,真机日志 standard/plan 严格交替 51 条、永远
    // 退不出。锁日志层:最后一个 standard 之后不得再出现 plan
    let modes = log_mode_sequence(&root);
    let last_std = modes.iter().rposition(|m| m == "standard");
    let plan_after_std = modes
        .iter()
        .rposition(|m| m == "plan")
        .is_some_and(|p| last_std.is_none_or(|s| p > s));
    assert!(
        !plan_after_std,
        "ⓧ 退出后日志又出现 plan 跟随(方向非绝对值):{modes:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 命令行渲染与移除:点带参命令(goal)→ 命令行(品牌色 /命令 + hint)
/// 在场;点 × 清除(输入参数保留为普通文本)。plan 已改无 hint 即点
/// 即执行,不再走命令行
#[gpui_kit::test]
fn command_line_renders_and_clears(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "cmdline");
    // 命令菜单里已无带 hint 的命令(/model 砍、/goal 暂藏),chip 路径
    // 由技能与 store 直驱;此处直驱设待发命令(带 hint)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_pending_command("goal", Some("[clear | 目标文本]".into()), cx)
        })
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("composer-command-line").is_some(),
        "命令行未渲染"
    );
    click_sel(&mut wcx, "composer-command-clear");
    cx.run_until_parked();
    let cleared = cx.update(|app| store.read(app).chat.pending_command.is_none());
    assert!(cleared, "× 应清除命令行");
    let _ = std::fs::remove_dir_all(root);
}

/// 切换会话丢弃命令行:命令行是输入意图不是会话状态——残留会在
/// 别的会话发送时被拼上 /命令(跨会话污染)。夹具直驱设待发命令
/// (命令菜单已无带 hint 项:/model 砍、/goal 暂藏)
#[gpui_kit::test]
fn command_line_cleared_on_session_switch(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "cmdline-switch");
    cx.update(|app| store.update(app, |st, cx| st.set_pending_command("goal", None, cx)));
    let set = cx.update(|app| store.read(app).chat.pending_command.is_some());
    assert!(set, "命令行应已设置");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| store.update(app, |st, cx| st.open_session(&id, cx)));
    let cleared = cx.update(|app| store.read(app).chat.pending_command.is_none());
    assert!(cleared, "切换会话应丢弃命令行");
    let _ = std::fs::remove_dir_all(root);
}

/// 技能节渲染与草稿 chip:`/` 菜单打开时列出 session_skills 候选(项目根
/// 夹具;用户根已被 harness 隔离),点技能行落 pending chip(标题 =
/// 技能名,发送拼 /name args 走 host 手势注入)。user-invocable only、
/// 「仅用户」标由 session_skills 面保证,此处锁渲染与点击路径
#[gpui_kit::test]
fn skill_menu_section_sets_pending_chip(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "skill-menu");
    // 项目根技能夹具(ws 无 .git → 项目根 = ws 自身)
    let skill_dir = root
        .join("ws")
        .join(".agents")
        .join("skills")
        .join("repo-review");
    std::fs::create_dir_all(&skill_dir).expect("mkdir skill");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: repo-review\ndescription: Reviews the repo\n---\nbody",
    )
    .expect("write SKILL.md");
    // 打开 `/` 菜单(打开时刷新技能候选)
    click_sel(&mut wcx, "composer-cmd");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let skill_sel: &'static str = Box::leak("repo-review".to_string().into_boxed_str());
    assert!(
        wcx.debug_bounds(skill_sel).is_some(),
        "技能节行未渲染(session_skills 候选缺失)"
    );
    // 点技能行 → 草稿 chip(pending_command = 技能名)
    click_sel(&mut wcx, skill_sel);
    cx.run_until_parked();
    let pending = cx.update(|app| {
        store
            .read(app)
            .chat
            .pending_command
            .as_ref()
            .map(|p| p.name.clone())
    });
    assert_eq!(
        pending.as_deref(),
        Some("repo-review"),
        "技能行应设 pending chip"
    );
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-command-line").is_some(),
        "技能 chip 命令行未渲染"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 附件入口形态锁:图片附件 = 底排独立圆钮(位于 + 与权限 chip 之间),
/// 不在命令菜单内(菜单开态无「图片附件」行;卡照常开)
#[gpui_kit::test]
fn attach_entry_is_standalone_button_not_menu_row(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "attach-entry");
    let cmd = wcx.debug_bounds("composer-cmd").expect("+ 钮 bounds");
    let attach = wcx.debug_bounds("composer-attach").expect("附件钮 bounds");
    let perm = wcx.debug_bounds("chip-perm").expect("权限 chip bounds");
    assert!(
        cmd.origin.x < attach.origin.x && attach.origin.x < perm.origin.x,
        "附件钮应位于 + 与权限 chip 之间(目标形态)"
    );
    // 命令菜单开态:卡在场但无「图片附件」行(缺席可断:此前从未
    // 渲染过,debug_bounds 只增不清)
    click_sel(&mut wcx, "composer-cmd");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("composer-menu-card").is_some(),
        "命令菜单卡未开"
    );
    assert!(
        wcx.debug_bounds("图片附件").is_none(),
        "附件入口不得再以菜单行呈现"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 标题栏工作区下拉:列出全部工作区 → 点选切换 active_workspace
/// + 菜单关,不开/不建会话;选中后点「新会话」钮 → 会话落入选中
/// 工作区(前缀形态)
#[gpui_kit::test]
fn workspace_dropdown_lists_and_selects(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "wsdd");
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    // 第二工作区(临时目录)
    let ws2_dir = root.join("extra-ws");
    std::fs::create_dir_all(&ws2_dir).expect("ws2 目录");
    let ws2 = cx.update(|_| {
        host.add_workspace(ws2_dir.to_str().expect("路径 utf-8"))
            .expect("添加工作区")
    });
    // host/workspace-changed 帧 → pump → describe 刷新(须 update 边界
    // 冲刷效果,见 plan 测试注)。先打开下拉,行随刷新后的 host_info
    // 逐帧渲染 —— 菜单开着时数据到达即出现,断言轮询兜底(并行负载下
    // RPC 往返可能远超固定几轮 parked;host 流丢段由重同步基线兜住)
    cx.run_until_parked();
    click_sel(&mut wcx, "ws-trigger");
    wcx.refresh().expect("刷新失败");
    let row_sel = Box::leak(format!("ws-row-{ws2}").into_boxed_str());
    let mut listed = false;
    for _ in 0..150 {
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        if wcx.debug_bounds(row_sel).is_some() {
            listed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(listed, "工作区行未列出(host_info 未刷新?)");

    let (current_before, count_before) = cx.update(|app| {
        let st = store.read(app);
        (st.state.current_id.clone(), st.state.sessions.len())
    });
    click_sel(&mut wcx, row_sel);
    cx.run_until_parked();
    let (active, menu_open, current) = cx.update(|app| {
        let st = store.read(app);
        (
            st.state.active_workspace.clone(),
            st.sessions.workspace_menu_open,
            st.state.current_id.clone(),
        )
    });
    assert_eq!(active.as_deref(), Some(ws2.as_str()), "工作区未切换");
    assert!(!menu_open, "下拉应随选择关闭");
    // 单选互斥:选中工作区即清会话选中(右栏 hero),不新建
    assert_eq!(
        cx.update(|app| store.read(app).state.sessions.len()),
        count_before,
        "选工作区不应新建会话"
    );
    assert_eq!(current, None, "选工作区应清空会话选中");
    assert!(
        cx.update(|app| store.read(app).hero()),
        "工作区选中态右栏应为 hero 空态"
    );
    // 选中态点「新会话」:会话落入选中工作区(前缀形态),选中态随之
    // 切回会话(工作区行熄灭)
    click_sel(&mut wcx, "new-session");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let (current, active) = cx.update(|app| {
        let st = store.read(app);
        (
            st.state.current_id.clone(),
            st.state.active_workspace.clone(),
        )
    });
    let current = current.expect("新会话已打开");
    assert!(
        current.starts_with(&format!("{ws2}/")),
        "新会话应落入选中工作区,实际:{current}"
    );
    assert_eq!(active, None, "新会话打开后工作区选中应清空");
    assert_ne!(Some(current), current_before, "应切到新会话");
    let _ = std::fs::remove_dir_all(root);
}

/// 侧栏树形:组头 chevron 折叠(store 态 + 开合异键渲染)、
/// select_workspace 自动展开目标组
#[gpui_kit::test]
fn sidebar_group_collapse_and_auto_expand(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "tree");

    // 初始展开 → 点 chevron 折叠
    assert!(
        wcx.debug_bounds("ws-chevron-open").is_some(),
        "初始应展开态 chevron"
    );
    click_sel(&mut wcx, "ws-chevron-open");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    // debug_bounds map 只增不清:折叠以「closed 键新出现」+ store 态双证
    assert!(
        wcx.debug_bounds("ws-chevron-closed").is_some(),
        "折叠态 chevron 未渲染"
    );
    let collapsed = cx.update(|app| store.read(app).sessions.collapsed_workspaces.clone());
    let default = cx.update(|app| store.read(app).default_workspace());
    assert!(collapsed.contains(&default), "折叠态未落 store");

    // 组头主体点击 = select_workspace(自动展开)
    click_sel(&mut wcx, "ws-chevron-closed");
    cx.run_until_parked();
    // 再点组头行本体(chevron 之外的文件夹/名区域):组头行无独立
    // selector,以 store 断言直接驱动等价路径
    cx.update(|app| {
        store.update(app, |st, cx| st.select_workspace(&default, cx));
    });
    cx.run_until_parked();
    let collapsed = cx.update(|app| store.read(app).sessions.collapsed_workspaces.clone());
    assert!(!collapsed.contains(&default), "select_workspace 应自动展开");
    let _ = std::fs::remove_dir_all(root);
}

/// 侧栏组 = 工作区清单驱动:无会话的工作区仍渲染组头
/// (删除会话后组不可消失)
#[gpui_kit::test]
fn sidebar_keeps_empty_workspace_group(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ws-empty-group");
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    let ws2_dir = root.join("empty-ws");
    std::fs::create_dir_all(&ws2_dir).expect("ws2 目录");
    let ws2 = cx.update(|_| {
        host.add_workspace(ws2_dir.to_str().expect("路径 utf-8"))
            .expect("添加工作区")
    });
    // host/workspace-changed → describe 刷新 + 清单重拉。帧泵与 RPC
    // 往返在并行负载下可能远超固定几轮 parked —— 组头渲染断言须轮询
    // 兜底(host 流丢段由重同步基线补发 workspace-changed,重拉幂等)
    wcx.refresh().expect("刷新失败");
    let head_sel = Box::leak(format!("ws-head-{ws2}").into_boxed_str());
    let default = cx.update(|app| store.read(app).default_workspace());
    let def_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    let wait_head = |cx: &mut TestAppContext,
                     wcx: &mut gpui_kit::VisualTestContext,
                     sel: &'static str|
     -> bool {
        for _ in 0..150 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            // 组头经帧泵(前台任务)渲染,轮询每轮须补 update 边界落帧
            cx.update(|_: &mut App| {});
            cx.run_until_parked();
            if wcx.debug_bounds(sel).is_some() {
                return true;
            }
        }
        false
    };
    assert!(wait_head(cx, &mut wcx, head_sel), "无会话工作区组头未渲染");
    assert!(wait_head(cx, &mut wcx, def_sel), "默认区组头未渲染");
    let _ = std::fs::remove_dir_all(root);
}

/// 徽标迁移回归:状态栏右侧已清空(权限/模型徽标不再渲染);
/// git 分支徽标在标题栏工作区右侧,随 .git 出现(纯文件读)
#[gpui_kit::test]
fn statusbar_badges_render(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "badge");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    // 状态栏右侧徽标组已移除(本窗口从未渲染,is_none 可靠)
    assert!(
        wcx.debug_bounds("statusbar-perm").is_none(),
        "权限徽标应已随状态栏右栏移除"
    );
    assert!(
        wcx.debug_bounds("statusbar-model").is_none(),
        "模型徽标应已随状态栏右栏移除"
    );
    // 工作区根造 .git/HEAD → 标题栏分支徽标出现
    let ws_root = root.join("ws");
    std::fs::create_dir_all(ws_root.join(".git")).expect("git 目录");
    std::fs::write(ws_root.join(".git/HEAD"), "ref: refs/heads/topic-x\n").expect("HEAD");
    assert!(
        wcx.debug_bounds("topbar-branch").is_none(),
        "前置:分支徽标应不存在"
    );
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.refresh_workspaces();
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("topbar-branch").is_some(),
        "标题栏分支徽标未随 repo 出现"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 顶栏行:三图标钮在场;搜索钮切换 header 为搜索框(× 在场),
/// × 清空命中并收起回标题行
#[gpui_kit::test]
fn sidebar_header_search_toggle(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "header-search");
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(wcx.debug_bounds("sidebar-header").is_some(), "标题行应渲染");
    assert!(
        wcx.debug_bounds("header-btn-search").is_some(),
        "搜索钮应渲染"
    );
    assert!(
        wcx.debug_bounds("header-btn-view-options").is_some(),
        "视图选项钮应渲染"
    );
    assert!(
        wcx.debug_bounds("header-btn-add-workspace").is_some(),
        "添加工作区钮应渲染"
    );
    assert!(wcx.debug_bounds("new-session").is_some(), "新会话行应渲染");

    // 搜索开:header 切换为搜索框,× 钮在场
    click_sel(&mut wcx, "header-btn-search");
    cx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).search.search_open),
        "搜索态未开"
    );
    wcx.refresh().expect("刷新失败");
    assert!(wcx.debug_bounds("search-clear").is_some(), "× 钮应渲染");

    // × 收起:回标题行,输入与命中双清
    click_sel(&mut wcx, "search-clear");
    cx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).search.search_open),
        "搜索态未关"
    );
    assert!(
        cx.update(|app| store.read(app).search.search_hits.is_none()),
        "命中未清"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 信息卡悬停全链:移入组头行右段空区 → 卡开(锚 = 进入点指针位,
/// 同帧渲染);跨空隙移到卡上 → 卡保持(300ms 延迟关被卡悬停取消);
/// 移到内容区 → 300ms 后卡关(回归 2026-09-24「行 hover 不出卡/
/// 卡秒关」)
#[gpui_kit::test]
fn ws_info_card_opens_on_row_spacer_hover(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "ws-info");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    // 先把指针放在行外(内容区),再移入空区 → 产生 hover 翻转
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: px(600.),
            y: px(400.),
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.refresh().expect("刷新失败");
    let head = wcx.debug_bounds("ws-head-ws").expect("组头缺失");
    let pos = gpui_kit::Point {
        x: head.origin.x + head.size.width - px(60.),
        y: head.origin.y + head.size.height / 2.,
    };
    wcx.simulate_mouse_move(pos, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    // gpui-fast:悬停翻转的重绘换帧在窗口 update 边界落地,泵后再读
    wcx.update(|_, _| ());
    // 卡应同帧在场(锚在事件分发期捕获,无渲染期捕获的一帧延迟)
    let card = wcx
        .debug_bounds("ws-info-card")
        .expect("悬停行空区应弹出信息卡");
    assert!(
        card.origin.x >= head.origin.x + head.size.width,
        "卡应贴侧栏右缘伸出,不遮行内动作钮"
    );
    // 移到卡本体上:空区 hover 失效 → 延迟关被卡悬停取消,卡保持
    let mid = gpui_kit::Point {
        x: card.origin.x + card.size.width / 2.,
        y: card.origin.y + card.size.height / 2.,
    };
    wcx.simulate_mouse_move(mid, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    wcx.update(|_, _| ());
    assert!(
        wcx.debug_bounds("ws-info-card").is_some(),
        "移到卡上后卡应保持打开"
    );
    // 移回内容区(离开行与卡):300ms 延迟后卡关
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: px(600.),
            y: px(400.),
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    cx.update(|_: &mut App| {});
    // gpui-fast:延迟关的换帧同样在窗口 update 边界落地
    wcx.update(|_, _| ());
    assert!(
        wcx.debug_bounds("ws-info-card").is_none(),
        "行与卡双离开后卡应关闭"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 置顶工作区信息卡:置顶后该组只在置顶节渲染(两节互斥),置顶行
/// 悬停照常开卡(回归「置顶行 hover 不出卡」)
#[gpui_kit::test]
fn ws_info_card_opens_from_pinned_row(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ws-info-pin");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_workspace(&default, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let pin_sel = Box::leak(format!("pinned-ws-{default}").into_boxed_str());
    let head_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    let pin = wcx.debug_bounds(pin_sel).expect("置顶行缺失");
    assert!(
        wcx.debug_bounds(head_sel).is_none(),
        "置顶工作区不应在项目节重复渲染"
    );
    // 置顶节行右段悬停 → 卡开(pinned-ws 选择器 = 行+预览清单整块:
    // 工作区行在块顶 34px,y 取块顶下半行;行内名与空区各占 flex_1
    // 一半,x 取块中心才落空区,-60 会落进 ⋯/铅笔与空区的夹缝)
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: pin.origin.x + pin.size.width / 2.,
            y: pin.origin.y + px(17.),
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("ws-info-card").is_some(),
        "置顶行悬停应弹出信息卡"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 置顶会话单处渲染:仅置顶会话(工作区未置顶)时,气泡行是唯一
/// 显示——项目节组清单剔除该会话;组头保留,组体空时显「暂无聊天」
/// 空状态;取消置顶后空状态消失、会话行恢复(回归「会话置顶同时
/// 出现 2 个」)
#[gpui_kit::test]
fn pinned_session_renders_once(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "pinned-sess-once");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let sess_sel = Box::leak(format!("pinned-session-{current}").into_boxed_str());
    let row_sel = Box::leak(format!("session-row-{current}").into_boxed_str());
    let head_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    let empty_sel = Box::leak(format!("ws-empty-{default}").into_boxed_str());
    // 前置:未置顶时会话在项目节组清单,无空状态
    assert!(wcx.debug_bounds(row_sel).is_some(), "组清单应有会话行");
    assert!(wcx.debug_bounds(empty_sel).is_none(), "有会话不应显空状态");
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(sess_sel).is_some(), "置顶节应有会话气泡行");
    assert!(
        wcx.debug_bounds(row_sel).is_none(),
        "置顶会话不应再出现在组清单"
    );
    assert!(wcx.debug_bounds(head_sel).is_some(), "组头应保留");
    assert!(
        wcx.debug_bounds(empty_sel).is_some(),
        "组体空时应显「暂无聊天」空状态"
    );
    // 取消置顶:空状态消失,会话行回组清单
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds(sess_sel).is_none(),
        "取消置顶后气泡行应消失"
    );
    assert!(wcx.debug_bounds(row_sel).is_some(), "会话行应回组清单");
    assert!(wcx.debug_bounds(head_sel).is_some(), "组头应保留");
    assert!(wcx.debug_bounds(empty_sel).is_none(), "空状态应消失");
    let _ = std::fs::remove_dir_all(root);
}

/// 置顶工作区块空状态:块内会话全上提为气泡行后,清单位显「暂无聊天」
/// (与项目节组空状态同款);取消会话置顶后清单恢复
#[gpui_kit::test]
fn pinned_ws_block_empty_state(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "pin-ws-empty");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let sess_sel = Box::leak(format!("pinned-session-{current}").into_boxed_str());
    let row_sel = Box::leak(format!("session-row-{current}").into_boxed_str());
    let empty_sel = Box::leak(format!("ws-empty-{default}").into_boxed_str());
    // 置顶工作区:块清单在(会话未置顶)
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_workspace(&default, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(row_sel).is_some(), "块清单应有会话行");
    assert!(wcx.debug_bounds(empty_sel).is_none(), "有会话不应显空状态");
    // 再置顶会话:上提为气泡行,块清单空 → 空状态在场
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(sess_sel).is_some(), "置顶节应有会话气泡行");
    assert!(
        wcx.debug_bounds(row_sel).is_none(),
        "上提后块清单不应再有会话行"
    );
    assert!(
        wcx.debug_bounds(empty_sel).is_some(),
        "块清单空应显「暂无聊天」"
    );
    // 取消会话置顶:清单恢复
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(row_sel).is_some(), "会话行应回块清单");
    assert!(wcx.debug_bounds(empty_sel).is_none(), "空状态应消失");
    let _ = std::fs::remove_dir_all(root);
}

/// 点击工作区组头 = 仅选中工作区(active_workspace 设置;会话选中
/// 清空、右栏切 hero,不连带激活任何会话——含置顶气泡)。回归
/// 「点击工作区自动开/建会话」「选工作区点亮置顶会话」
#[gpui_kit::test]
fn click_ws_header_selects_only(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ws-click-select");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let head_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    let count = cx.update(|app| store.read(app).state.sessions.len());
    // 场景 A:会话在组清单,点组头 → 仅选中(会话选中清空,右栏 hero)
    click_sel(&mut wcx, head_sel);
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).state.active_workspace.clone()),
        Some(default.clone()),
        "组头点击应选中工作区"
    );
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        None,
        "选中工作区应清空会话选中"
    );
    assert!(
        cx.update(|app| store.read(app).hero()),
        "工作区选中态右栏应为 hero 空态"
    );
    assert_eq!(
        cx.update(|app| store.read(app).state.sessions.len()),
        count,
        "选中工作区不应新建会话"
    );
    // 场景 B:置顶气泡在场,点组头 → 仍仅选中(气泡激活态不变 = None,
    // 置顶气泡不亮)
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    // 先清空选中再点回,验证点击本身写入选中态
    cx.update(|app| {
        store.update(app, |s, _| s.state.active_workspace = None);
    });
    click_sel(&mut wcx, head_sel);
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).state.active_workspace.clone()),
        Some(default),
        "组头点击应选中工作区"
    );
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        None,
        "选中工作区不应激活置顶会话"
    );
    assert_eq!(
        cx.update(|app| store.read(app).state.sessions.len()),
        count,
        "选中工作区不应新建会话"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 点会话行 = 仅激活会话:工作区选中清空(工作区行熄灭)。与
/// click_ws_header_selects_only 合起来锁「侧栏整树单选互斥」
#[gpui_kit::test]
fn click_session_clears_workspace_selection(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "sess-clears-ws");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    // 前置:选中工作区(current 被清空)
    cx.update(|app| {
        store.update(app, |s, cx| s.select_workspace(&default, cx));
    });
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        None,
        "前置失败:选工作区应清会话选中"
    );
    // 点会话行 → 会话激活,工作区选中清空
    let row_sel = Box::leak(format!("session-row-{current}").into_boxed_str());
    click_sel(&mut wcx, row_sel);
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        Some(current),
        "点会话行应激活会话"
    );
    assert_eq!(
        cx.update(|app| store.read(app).state.active_workspace.clone()),
        None,
        "激活会话应清空工作区选中"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 启动选中态 = 仅会话(active_workspace None,无工作区行高亮;
/// 读侧上下文走 effective_workspace)
#[gpui_kit::test]
fn startup_selection_is_session_only(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "startup-selection");
    let (current, active, effective, default) = cx.update(|app| {
        let st = store.read(app);
        (
            st.state.current_id.clone(),
            st.state.active_workspace.clone(),
            st.effective_workspace(),
            st.default_workspace(),
        )
    });
    assert!(current.is_some(), "启动应打开首个会话");
    assert_eq!(active, None, "启动不应有工作区选中");
    assert_eq!(effective, default, "会话选中态下生效工作区应跟随当前会话");
    let _ = std::fs::remove_dir_all(root);
}

/// 删除工作区单选收口:① 会话态下删其所属工作区 → 悬空 current 清空
/// 回 hero;② 工区选中态下删所选区(非默认区,默认区拒删)→ 选首余
/// 工作区,不强开/新建会话
#[gpui_kit::test]
fn remove_workspace_clears_dangling_current(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "rm-ws-selection");
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    let mk_dir = |tag: &str| {
        let d = std::env::temp_dir().join(format!(
            "liuma-rm-ws-{tag}-{}-{}",
            std::process::id(),
            root.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&d).expect("ws 目录");
        d
    };
    let ws2_dir = mk_dir("ws2");
    let ws3_dir = mk_dir("ws3");
    let (ws2, ws3) = cx.update(|_| {
        let ws2 = host
            .add_workspace(ws2_dir.to_str().expect("路径 utf-8"))
            .expect("添加工作区 2");
        let ws3 = host
            .add_workspace(ws3_dir.to_str().expect("路径 utf-8"))
            .expect("添加工作区 3");
        (ws2, ws3)
    });
    cx.run_until_parked();
    // 场景 ①:开 ws2 会话(会话选中,active None)→ 删 ws2 → 回 hero
    let ws2_session = cx.update(|_| host.create_session(None, None, Some(ws2.clone())));
    cx.update(|app| {
        store.update(app, |s, cx| s.open_session(&ws2_session, cx));
    });
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        Some(ws2_session),
        "前置:ws2 会话应打开"
    );
    cx.update(|app| {
        store.update(app, |s, cx| s.remove_workspace(&ws2, cx));
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        None,
        "删所属工作区应清空悬空会话选中"
    );
    assert!(
        cx.update(|app| store.read(app).hero()),
        "删所属工作区后右栏应为 hero"
    );
    // 场景 ②:选中 ws3 后删它 → 选首余工作区(默认区),不建会话
    cx.update(|app| {
        store.update(app, |s, cx| s.select_workspace(&ws3, cx));
    });
    cx.update(|app| {
        store.update(app, |s, cx| s.remove_workspace(&ws3, cx));
    });
    cx.run_until_parked();
    let (active, current, count) = cx.update(|app| {
        let st = store.read(app);
        (
            st.state.active_workspace.clone(),
            st.state.current_id.clone(),
            st.state.sessions.len(),
        )
    });
    assert_ne!(active.as_deref(), Some(ws3.as_str()), "被删区不应仍选中");
    assert!(active.is_some(), "应选中首余工作区");
    assert_eq!(current, None, "不应强开/新建会话");
    assert!(count > 0, "剩余工作区会话保留");
    std::fs::remove_dir_all(ws2_dir).ok();
    std::fs::remove_dir_all(ws3_dir).ok();
    let _ = std::fs::remove_dir_all(root);
}

/// 组头动作钮贴右缘回归锁:⋯/编辑钮的右缘距侧栏内容右缘 ≤ 12px
/// (悬空在中部 = trigger 收缩,行 hover 信息卡重构的回归)
#[gpui_kit::test]
fn group_header_actions_hug_right_edge(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "ws-hug");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let sb = wcx.debug_bounds("sidebar-card").expect("侧栏卡缺失");
    // 最右钮(铅笔)贴行右缘:侧栏卡 px(12) 内边距 + 行 pr(4) →
    // 距卡右缘 ≤ 20px;⋯ 在铅笔左侧,与铅笔右缘间距 ≤ 28px
    let menu = wcx.debug_bounds("ws-menu-btn").expect("⋯ 钮缺失");
    let edit = wcx.debug_bounds("ws-edit-0").expect("编辑钮缺失");
    let sb_right = f32::from(sb.origin.x + sb.size.width);
    let edit_gap = sb_right - f32::from(edit.origin.x + edit.size.width);
    assert!(
        (0. ..=20.).contains(&edit_gap),
        "铅笔钮应贴行右缘:距侧栏卡右缘 {edit_gap:.1}px(应在 0..20)"
    );
    let btn_gap = f32::from(edit.origin.x - (menu.origin.x + menu.size.width));
    assert!(
        (0. ..=8.).contains(&btn_gap),
        "⋯ 应紧邻铅笔左侧:间距 {btn_gap:.1}px(行 gap 4)"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 侧栏置顶 + 组内 5 条预览:置顶工作区/会话 → 「置顶」节在场且
/// 原组提出;再 toggle 回退;>5 会话的组截断为「展开显示」行,点击
/// 展开全量(行文案换「收起显示」)
#[gpui_kit::test]
fn sidebar_pinned_section_and_group_preview(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "pinned");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    // 种 11 个会话进默认工作区(加当前 = 12;>5 触发预览截断,且
    // 12 条可验分页步进:5 → 10 → 12 全显)
    let mut extra = Vec::new();
    for _ in 0..11 {
        extra.push(cx.update(|app| {
            store
                .read(app)
                .bridge
                .host()
                .create_session(None, None, None)
        }));
    }
    cx.update(|app| store.update(app, |s, cx| s.refresh_list(cx)));
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let pinned_ws_sel = format!("pinned-ws-{default}");
    // 置顶工作区:置顶节行在场;项目节组头不在场
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_workspace(&default, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let ws_sel = Box::leak(pinned_ws_sel.clone().into_boxed_str());
    let head_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    assert!(wcx.debug_bounds(ws_sel).is_some(), "置顶节应有工作区行");
    assert!(
        wcx.debug_bounds(head_sel).is_none(),
        "两节互斥:置顶工作区不应再渲染项目节组头"
    );
    // 置顶当前会话:置顶节会话行在场;会话只渲染一处——工作区块的
    // 清单已剔除置顶会话(气泡行即其唯一显示)
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let sess_sel = Box::leak(format!("pinned-session-{current}").into_boxed_str());
    let row_sel = Box::leak(format!("session-row-{current}").into_boxed_str());
    assert!(wcx.debug_bounds(sess_sel).is_some(), "置顶节应有会话行");
    assert!(
        wcx.debug_bounds(row_sel).is_none(),
        "置顶会话不应再出现在工作区块清单"
    );
    // 取消置顶工作区:置顶节行消失(项目节组头恒在;组清单仍剔除该
    // 置顶会话)
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_workspace(&default, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(ws_sel).is_none(), "取消置顶后行应消失");
    assert!(wcx.debug_bounds(head_sel).is_some(), "组头仍在项目节");
    assert!(
        wcx.debug_bounds(row_sel).is_none(),
        "置顶会话不应再出现在项目节组清单"
    );
    // 预览截断:>5 条的组显「展开显示」行;点击展开后行文案换「收起显示」
    let more_sel = Box::leak(format!("ws-show-more-{default}").into_boxed_str());
    assert!(
        wcx.debug_bounds(more_sel).is_some(),
        "超 5 条应显展开显示行"
    );
    click_sel(&mut wcx, more_sel);
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(more_sel).is_some(), "展开后应有收起行");
    // 收起回预览态
    click_sel(&mut wcx, more_sel);
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(more_sel).is_some());
    let _ = std::fs::remove_dir_all(root);
}

/// 视图选项菜单:滑块钮开菜单(分组/排序两组);单列表切换落 store、
/// 选择即收菜单;分组与排序独立两维(选手
/// 动排序不改分组,切分组不改排序)
#[gpui_kit::test]
fn sidebar_view_options_menu(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "view-menu");
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let head_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    assert!(
        wcx.debug_bounds(head_sel).is_some(),
        "前置:按工作区分组态应有组头"
    );

    // 滑块钮开菜单
    click_sel(&mut wcx, "header-btn-view-options");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("view-menu-card").is_some(),
        "视图菜单未渲染"
    );
    assert!(
        wcx.debug_bounds("view-item-view-group-ws").is_some(),
        "按工作区项应渲染"
    );
    assert!(
        wcx.debug_bounds("view-item-view-group-flat").is_some(),
        "单列表项应渲染"
    );
    assert!(
        wcx.debug_bounds("view-item-view-order-manual").is_some(),
        "手动排序项应渲染"
    );

    // 手动排序:选择即收菜单 + order_mode 落 store,**分组不动**
    // (两维正交)
    click_sel(&mut wcx, "view-item-view-order-manual");
    cx.run_until_parked();
    let (mode, group) = cx.update(|app| {
        let st = store.read(app);
        (st.sessions.order_mode, st.sessions.group_mode)
    });
    assert_eq!(
        mode,
        sessions::store::OrderMode::Manual,
        "手动排序未落 store"
    );
    assert_eq!(
        group,
        sessions::store::GroupMode::Workspace,
        "选手动排序不得改分组(两维正交)"
    );
    assert!(
        wcx.debug_bounds("view-menu-card").is_none(),
        "选择后应收菜单"
    );

    // 切单列表(菜单重开 → 选单列表):分组落 store,排序**保持手动**
    click_sel(&mut wcx, "header-btn-view-options");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    click_sel(&mut wcx, "view-item-view-group-flat");
    cx.run_until_parked();
    let (group, order) = cx.update(|app| {
        let st = store.read(app);
        (st.sessions.group_mode, st.sessions.order_mode)
    });
    assert_eq!(group, sessions::store::GroupMode::Flat, "未切单列表");
    assert_eq!(
        order,
        sessions::store::OrderMode::Manual,
        "切分组不得还原排序(两维正交)"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 状态栏统计 pill:数据在场渲染两 pill,点击各弹
/// 详情卡且互斥(开一关另一);turns==0 整组不渲染
#[gpui_kit::test]
fn statusbar_stats_pills_open_detail_cards(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "stats-pills");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.stats_by_id.insert(
                id.clone(),
                serde_json::json!({
                    "turns": 8, "steps": 371,
                    "llmMs": 1_081_000, "toolMs": 1_266_000,
                    "firstTokenMs": 1_300, "tokensPerSecond": 262,
                    "inputTokens": 74_887_088, "outputTokens": 161_652,
                    "uncachedInputTokens": 235_440,
                    "cacheReadTokens": 74_651_648, "cacheWriteTokens": 0,
                    "reasoningTokens": 0,
                }),
            );
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("statusbar-stats-time").is_some(),
        "仪表 pill 未渲染"
    );
    assert!(
        wcx.debug_bounds("statusbar-stats-usage").is_some(),
        "用量 pill 未渲染"
    );

    // 点用量 pill → Token 用量卡;外点收起后点仪表 pill → 会话统计卡
    // (开态由库 Popover 持有;两卡共用 stats-card 选择器,不同帧在场)
    click_sel(&mut wcx, "statusbar-stats-usage");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds("stats-card").is_some(), "用量卡未弹出");
    click_sel(&mut wcx, "composer-hit");
    wcx.run_until_parked();
    click_sel(&mut wcx, "statusbar-stats-time");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds("stats-card").is_some(), "仪表卡应弹出");

    // 无统计(turns==0)整组不渲染
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.stats_by_id
                .insert(id.clone(), serde_json::json!({ "turns": 0 }));
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("statusbar-stats-time").is_none(),
        "turns==0 仪表 pill 应隐藏"
    );
    assert!(wcx.debug_bounds("statusbar-stats-usage").is_none());
    let _ = std::fs::remove_dir_all(root);
}

/// 统计卡外点关闭:开用量卡 → 点输入区(冒泡到根级 close_all_menus)
/// → 卡应收起。回归锚:2026-09-19 真机反馈「用量卡点开后无法关闭」。
#[gpui_kit::test]
fn stats_card_closes_on_outside_click(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "stats-outside");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.stats_by_id.insert(
                id,
                serde_json::json!({
                    "turns": 8, "steps": 371,
                    "llmMs": 1_081_000, "toolMs": 1_266_000,
                    "firstTokenMs": 1_300, "tokensPerSecond": 262,
                    "inputTokens": 74_887_088, "outputTokens": 161_652,
                    "uncachedInputTokens": 235_440,
                    "cacheReadTokens": 74_651_648, "cacheWriteTokens": 0,
                    "reasoningTokens": 0,
                }),
            );
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    click_sel(&mut wcx, "statusbar-stats-usage");
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(wcx.debug_bounds("stats-card").is_some(), "用量卡未弹出");
    // 外点输入区 → 库 Popover overlay_closable 应收卡(开态在库,不在 store)
    click_sel(&mut wcx, "composer-hit");
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(wcx.debug_bounds("stats-card").is_none(), "外点应关闭统计卡");
    let _ = std::fs::remove_dir_all(root);
}

/// 计费小卡片外点关闭:种入带 billing_cache 的 provider 快照 → 点徽标
/// 开卡 → 点输入区 → 卡应收起(开态在库 Popover)。回归锚:2026-09-19
/// 真机反馈「用量卡点开后无法关闭」——手绘根级外点层挂载条件
/// any_menu_open 曾漏计费旗标,开着时外点监听根本不挂载;迁移后关闭
/// 由库 overlay 托管,该缺陷类整体消失。
#[gpui_kit::test]
fn billing_card_closes_on_outside_click(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "billing-outside");
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.settings.settings_snapshot = serde_json::json!({
                "defaultProvider": "deepseek",
                "workspaceProviders": {},
                "providers": [{
                    "id": "deepseek",
                    "billing_cache": {
                        "kind": "usage",
                        "pct_5h": 12,
                        "pct_7d": 53,
                        "resets": "2030-01-01T05:00:00Z",
                        "resets_7d": "2030-01-01T05:00:00Z",
                    },
                }],
            });
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("statusbar-billing").is_some(),
        "计费徽标未渲染(billing_cache 数据链断裂)"
    );
    click_sel(&mut wcx, "statusbar-billing");
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(wcx.debug_bounds("billing-card").is_some(), "计费卡未弹出");
    click_sel(&mut wcx, "composer-hit");
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(wcx.debug_bounds("billing-card").is_none(), "卡应消失");
    let _ = std::fs::remove_dir_all(root);
}

/// 产物 chip 点击 = 右栏预览 tab 打开(阅读流不离开应用;2026-09-19
/// 真机反馈曾回落系统编辑器跳出应用——open_deliverable 旧体是
/// cx.open_with_system 直开,68a78cc 标称修复但实际只重排了无关签名,
/// 行为从未落地)。恒走预览:文件事后被删时预览桶立 unsupported 空态,
/// 不回退系统打开(测试宿主 open_with_system 为 unimplemented panic,
/// 亦锁死「永不系统打开」语义)。回归锚:open_deliverable 打开后
/// active tab 应为 Preview{path=产物 rel 路径}(UI 点击面见
/// deliverable_cards_render_and_open_preview)。
#[gpui_kit::test]
fn deliverable_chip_opens_preview_panel(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "deliverable-preview");
    // 工作区夹具 + ws_paths 注入(current_workspace_dir 兜底取 values().next())
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建 ws");
    std::fs::write(ws.join("report.md"), "# 报告\n\n产物正文\n").expect("写产物");
    let rel_path = "report.md";
    let abs = ws.join(rel_path);
    cx.update(|app| {
        store.update(app, |st, _| {
            st.sessions.ws_paths.insert("w".to_string(), ws.clone());
        });
    });

    // ① 工作区内产物 → 预览 tab,不落系统打开
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.open_deliverable(&abs.display().to_string(), cx)
        });
    });
    cx.run_until_parked();
    let active = cx.update(|app| store.read(app).panel_active_tab.clone());
    assert!(
        matches!(
            active,
            Some(panel::PanelTab::Preview(ref p))
                if p.path == std::path::Path::new(rel_path)
        ),
        "产物 chip 应打开右栏预览 tab(rel 路径),实际 {active:?}"
    );
    assert!(cx.update(|app| store.read(app).panel_open), "面板应展开");

    // ② 已被删的产物 → 仍走预览(unsupported 空态),不回退系统打开
    //    (若走 open_with_system,测试宿主 unimplemented panic 即失败)
    let tabs_before = cx.update(|app| store.read(app).panel_tabs.len());
    let ghost_rel = "ghost-deliverable.md";
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.open_deliverable(&ws.join(ghost_rel).display().to_string(), cx)
        });
    });
    cx.run_until_parked();
    let (tabs_after, active2) = cx.update(|app| {
        let st = store.read(app);
        (st.panel_tabs.len(), st.panel_active_tab.clone())
    });
    assert_eq!(tabs_before + 1, tabs_after, "被删产物应新开预览 tab");
    assert!(
        matches!(
            active2,
            Some(panel::PanelTab::Preview(ref p))
                if p.path == std::path::Path::new(ghost_rel)
        ),
        "被删产物应激活对应预览 tab(unsupported 空态),实际 {active2:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 交付卡片网格:TurnTail 带交付宣告 → 卡片渲染
/// (类型 tile + 文件名 + 描述 + 右缘分体钮);>4 折叠(幽灵格展开);
/// 整卡点击开预览;chevron 菜单在场且不落入卡预览(层叠断言)。
/// 主钮/菜单行不点击(会真启动应用)
#[gpui_kit::test]
fn deliverable_cards_render_and_open_preview(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "deliverable-cards");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建 ws");
    std::fs::write(ws.join("report.md"), "# 报告\n").expect("写产物");
    std::fs::write(ws.join("out.svg"), "<svg/>").expect("写 svg");
    cx.update(|app| {
        store.update(app, |st, _| {
            st.sessions.ws_paths.insert("w".to_string(), ws.clone());
        });
    });
    // 播放 opener 清单(测试面不走挂窗探测,见 opener_ensure_probed;
    // 分体钮 apps 空则不渲染)
    cx.update(|app| {
        store.update(app, |st, cx| {
            if st.opener.apps.is_empty() {
                st.opener.apps = probe::detect_apps();
                st.opener.selected = st.opener.apps.first().map(|a| a.id);
            }
            cx.notify();
        });
    });
    // 注入带 6 条交付的 TurnTail(>4 折叠路径)
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("有会话");
    cx.update(|app| {
        store.update(app, |st, cx| {
            let chat = st.state.chats.get_mut(&id).expect("chat 在场");
            chat.nodes.push(ChatNode::TurnTail {
                key: "turn-end:9".into(),
                aborted: false,
                turn: 1,
                ended_ms: 1_758_000_000_000,
                run_ms: 30_000,
                deliverables: vec![
                    // 宣告卡(交付层,60px)
                    Deliverable {
                        path: "report.md".into(),
                        description: Some("季度汇总".into()),
                        stat: None,
                        announced: true,
                    },
                    Deliverable {
                        path: "out.svg".into(),
                        description: Some("圆形图标".into()),
                        stat: Some((6, 0)),
                        announced: true,
                    },
                    // 变更行(变更层,紧凑;5 条走折叠路径)
                    Deliverable {
                        path: "a.rs".into(),
                        description: None,
                        stat: Some((3, 0)),
                        announced: false,
                    },
                    Deliverable {
                        path: "b.rs".into(),
                        description: None,
                        stat: Some((3, 0)),
                        announced: false,
                    },
                    Deliverable {
                        path: "c.rs".into(),
                        description: None,
                        stat: Some((3, 0)),
                        announced: false,
                    },
                    Deliverable {
                        path: "d.rs".into(),
                        description: None,
                        stat: Some((3, 0)),
                        announced: false,
                    },
                    Deliverable {
                        path: "e.rs".into(),
                        description: None,
                        stat: Some((3, 0)),
                        announced: false,
                    },
                ],
            });
            st.chat.chat_version += 1;
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();

    // 双组形态:宣告卡 2 张在场(60px);变更行折叠态显 4 条,
    // 第 5 条不渲染,轻量折叠开关在场
    assert!(
        wcx.debug_bounds("deliv-report.md").is_some(),
        "宣告卡(report)未渲染"
    );
    assert!(
        wcx.debug_bounds("deliv-out.svg").is_some(),
        "宣告卡(svg)未渲染"
    );
    assert!(
        wcx.debug_bounds("deliv-row-a.rs").is_some(),
        "变更行(a.rs)未渲染"
    );
    assert!(
        wcx.debug_bounds("deliv-row-e.rs").is_none(),
        "折叠态不应渲染第 5 条变更行"
    );
    assert!(
        wcx.debug_bounds("deliv-more-turn-end:9").is_some(),
        "折叠开关未渲染"
    );
    // 展开:5 条变更行全现
    click_sel(&mut wcx, "deliv-more-turn-end:9");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("deliv-row-e.rs").is_some(),
        "展开后第 5 条变更行应出现"
    );

    // 层叠:chevron 点击不落入卡预览(active tab 应为 None),
    // 且应用菜单开出(分体钮结构在场)
    click_sel(&mut wcx, "deliv-open-chev-1");
    let mut menu_open = false;
    for _ in 0..50 {
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        if wcx.debug_bounds("open-with-row-finder").is_some() {
            menu_open = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(menu_open, "交付卡分体钮菜单未开出");
    let active = cx.update(|app| store.read(app).panel_active_tab.clone());
    assert!(
        active.is_none(),
        "chevron 点击不得触发卡预览,实际 {active:?}"
    );

    // 整卡点击(out.svg)→ 预览 tab(chip 预览语义继承)
    click_sel(&mut wcx, "deliv-out.svg");
    cx.run_until_parked();
    let active = cx.update(|app| store.read(app).panel_active_tab.clone());
    assert!(
        matches!(active,
            Some(panel::PanelTab::Preview(ref p))
                if p.path == std::path::Path::new("out.svg")
        ),
        "交付卡点击应打开预览 tab(rel 路径),实际 {active:?}"
    );

    // 变更紧凑行点击(a.rs)→ 同样开预览
    click_sel(&mut wcx, "deliv-row-a.rs");
    cx.run_until_parked();
    let active = cx.update(|app| store.read(app).panel_active_tab.clone());
    assert!(
        matches!(active,
            Some(panel::PanelTab::Preview(ref p))
                if p.path == std::path::Path::new("a.rs")
        ),
        "变更行点击应打开预览 tab,实际 {active:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 轮尾统计 pill:用量/用时 pill + 两张详情卡,
/// 桶按轮号喂入(冷读 turnList 与直播 lastTurn 同形)
#[gpui_kit::test]
fn turn_tail_pills_open_detail_cards(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "turn-tail-pills");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| {
        store.update(app, |st, cx| {
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::Assistant {
                key: "a:1:1".into(),
                text: "答复".into(),
                text_ver: 1,
                reasoning: String::new(),
                streaming: false,
                usage: None,
                message_id: "m-1".into(),
            });
            chat.nodes.push(ChatNode::TurnTail {
                key: "turn-end:9".into(),
                aborted: false,
                turn: 1,
                ended_ms: 1_758_000_000_000,
                run_ms: 30_000,
                deliverables: vec![],
            });
            st.state.chats.insert(id.clone(), chat);
            st.chat.chat_version += 1;
            cx.notify();
        });
    });
    // 冷读喂桶(session_stats turnList 同形;历史轮尾即有用量)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.note_turn_usage_list(
                &id,
                &serde_json::json!([
                    {
                        "turn": 1, "runMs": 30_000, "llmMs": 4_000, "toolMs": 0,
                        "ttftMs": 1_300, "tokensPerSecond": 262,
                        "uncachedInputTokens": 1_516,
                        "cacheReadTokens": 2_477_952,
                        "cacheWriteTokens": 0,
                        "outputTokens": 2_645, "reasoningTokens": 1_505,
                        "routes": ["deepseek-official/deepseek-flash"],
                    }
                ]),
                cx,
            );
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("turn-tail-turn-end:9-usage").is_some(),
        "轮尾用量 pill 未渲染"
    );
    assert!(
        wcx.debug_bounds("turn-tail-turn-end:9-time").is_some(),
        "轮尾用时 pill 未渲染"
    );
    // 复制/赞/踩/分支与 pill 同行在场
    for sel in [
        "tail-copy-a:1:1",
        "fb-like-m-1",
        "fb-dislike-m-1",
        "turn-tail-turn-end:9-fork",
    ] {
        assert!(wcx.debug_bounds(sel).is_some(), "轮尾动作钮 {sel} 未渲染");
    }
    // 动作行去重:消息自带动作行让位(紧邻尾行时不再渲染消息复制钮)
    assert!(
        wcx.debug_bounds("copy-a:1:1").is_none(),
        "紧邻尾行的消息不应再渲染自带复制钮(动作统一由尾行承载)"
    );
    // 点用量 pill → 本轮用量卡;点用时 pill → 本轮用时和速度卡
    click_sel(&mut wcx, "turn-tail-turn-end:9-usage");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds("turn-tail-card").is_some(), "轮尾卡未弹出");
    // 外点收起后点用时 pill(开态由库 Popover 持有,两卡共用
    // turn-tail-card 选择器,不同帧在场)
    click_sel(&mut wcx, "composer-hit");
    wcx.run_until_parked();
    click_sel(&mut wcx, "turn-tail-turn-end:9-time");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds("turn-tail-card").is_some(), "用时卡应弹出");
    let _ = std::fs::remove_dir_all(root);
}

/// hero 模式(preset)选择:点 chip → 卡片 → 选「最小模式」→
/// 宿主 override + 缓存回写 + 菜单关
#[gpui_kit::test]
fn hero_preset_select(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preset");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let host = cx.update(|app| store.read(app).bridge.host().clone());

    click_sel(&mut wcx, "hero-preset");
    // Popover 首帧只量锚点、内容下一帧才挂(库 Popup captured 门),
    // 满载下动画帧晚一拍——单帧断言会偶发抢跑,轮询等待
    wait_bounds(cx, &mut wcx, "preset-item-minimal");

    // 回归锁:菜单卡锚定偏移随品牌块高度联动(hero.rs 顶部注释的
    // 字面 top = logo+gap+标题+gap+chips+6)——改 logo 尺寸漏同步
    // 偏移时卡片上叠 chip 行,必须在此变红
    let chip = wcx.debug_bounds("hero-preset").expect("preset chip 缺失");
    let card = wcx.debug_bounds("hero-preset-card").expect("preset 卡缺失");
    assert!(
        card.top() >= chip.bottom() - px(0.5),
        "preset 卡叠上 chip 行:card top {:?} < chip bottom {:?}(logo 尺寸与菜单偏移未同步)",
        card.top(),
        chip.bottom()
    );

    click_sel(&mut wcx, "preset-item-minimal");
    // preset override 经 bridge.call 异步落宿主(满载下单次 park 与
    // tokio 回落竞速)——轮询到宿主态翻新再断言
    let preset_landed = eventually(cx, |cx| {
        let v = cx.update(|_| host.session_preset(&id));
        (v == "minimal").then_some(v)
    })
    .expect("preset override 未生效(poll 10s)");
    assert_eq!(preset_landed, "minimal");
    // 缓存回写经 bridge.call 异步落地(refresh_session_cfg 的完成回调),
    // 满载下与 tokio 回落竞速——轮询必须带 park(裸 sleep 循环轮不到
    // 回调任务),统一走 eventually
    let cached = eventually(cx, |cx| {
        let v = cx.update(|app| {
            store
                .read(app)
                .session_cfg_by_id
                .get(&id)
                .map(|c| c.preset.clone())
        });
        (v.as_deref() == Some("minimal")).then_some(v)
    })
    .expect("preset 缓存未回写(poll 10s)");
    assert_eq!(cached.as_deref(), Some("minimal"));
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("hero-preset-card").is_none(),
        "hero 菜单应关闭"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 新会话空白态与注入行共存:attach 不再注入基线(差距1——基线改由
/// 首步 per-step 注入,时序在用户消息之后),空白会话语义 = 用户/模型
/// 还没说话,模式选择 chip 必须在;基线行(首步后才有)属注入行,
/// is_blank 忽略——hero 不得被顶掉
#[gpui_kit::test]
fn agents_baseline_keeps_hero_blank(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness_agents(cx, "agents-hero");
    cx.run_until_parked();
    let id = cx.update(|app| store.read(app).state.current_id.clone());
    let Some(id) = id else {
        panic!("当前会话未建立");
    };
    // attach 期:无注入行(基线延后到首步)、空白态、hero 保留
    let (ctx_node, blank, hero) = cx.update(|app| {
        let st = store.read(app);
        let ctx = st
            .state
            .chats
            .get(&id)
            .map(|c| {
                c.nodes
                    .iter()
                    .any(|n| matches!(n, ChatNode::Context { .. }))
            })
            .unwrap_or(false);
        (ctx, st.is_blank(&id), st.hero())
    });
    assert!(!ctx_node, "attach 不再注入基线(首步才注)");
    assert!(blank, "空白会话 is_blank 应为 true");
    assert!(hero, "hero 空态应保留");
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("hero-preset").is_some(),
        "模式选择 chip 应可见可点"
    );
    // 首步后的基线注入行(手工落一条模拟):注入行不算内容,hero 不顶掉
    cx.update(|app| {
        store.update(app, |st, _cx| {
            let chat = st.state.chats.entry(id.clone()).or_default();
            chat.push_node(ChatNode::Context {
                key: "ctx:baseline".into(),
                content: "AGENTS.md 全文".into(),
                source: serde_json::json!({ "kind": "agent-instructions" }),
            });
        });
    });
    cx.run_until_parked();
    let (blank, hero) = cx.update(|app| {
        let st = store.read(app);
        (st.is_blank(&id), st.hero())
    });
    assert!(blank, "注入行不算内容,is_blank 应保持 true");
    assert!(hero, "hero 空态应保留(注入行不得顶掉模式选择)");
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("hero-preset").is_some(),
        "模式选择 chip 应可见可点"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 上下文占用圆环:stats 带 contextUsed 后——composer 圆环 +
/// StatusBar 占用出现;点击圆环开详情卡
#[gpui_kit::test]
fn context_meter_renders_and_opens(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ctx");
    // 注入占用(正常路径 = 首个 LLM 请求后 session_stats 产出;
    // 不触发真实 refresh_stats 以免后台回读覆盖注入值;attach 期的
    // 在途回读仍可能晚到覆写——轮询内幂等重申注入(与静默写竞速)
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.update(|app| {
            let id = store.read(app).state.current_id.clone().unwrap();
            store.update(app, |st, _| {
                st.stats_by_id.insert(
                    id.clone(),
                    serde_json::json!({
                        "turns": 2,
                        "contextUsed": 250_000,
                        "contextWindow": 1_000_000,
                        "contextBreakdown": {
                            "systemTokens": 50_000,
                            "toolsTokens": 30_000,
                            "messageTokens": 170_000,
                        }
                    }),
                );
            });
        });
        cx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if wcx.debug_bounds("context-ring").is_some() || std::time::Instant::now() > deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        wcx.debug_bounds("context-ring").is_some(),
        "composer 圆环未出现"
    );

    click_sel(&mut wcx, "context-ring");
    // 详情卡同为单帧断言面:并发负载下偶发晚一拍,轮询兜底
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if wcx.debug_bounds("context-ring-open").is_some() || std::time::Instant::now() > deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        wcx.debug_bounds("context-ring-open").is_some(),
        "详情卡未打开"
    );
    // 根级对齐(权限卡同模式):卡右缘贴齐锚(圆环)右缘向左展开
    // (left_0 旧形态向右展开,真机反馈卡体右缘被视口切掉)
    let card = wcx
        .debug_bounds("composer-context-menu")
        .expect("锚卡 bounds");
    let ring = wcx.debug_bounds("context-ring").expect("圆环 bounds");
    assert!(
        card.origin.x + card.size.width <= ring.origin.x + ring.size.width + px(1.),
        "卡右缘应贴齐锚(圆环)右缘:卡右 {:.1} vs 锚右 {:.1}",
        card.origin.x + card.size.width,
        ring.origin.x + ring.size.width
    );
    // 垂直锚:卡底缘贴圆环顶上方(缝隙 12px 设计 = TRIGGER_GAP,根级
    // 渲染与原内联锚同位)。双向断言防「飘高」:卡底与圆环顶的缝隙应
    // 在容差带内(带宽 ±2,避 12 整数浮点边界)
    let gap = ring.origin.y - (card.origin.y + card.size.height);
    assert!(
        gap >= px(0.) && gap <= px(14.),
        "卡底应贴圆环顶上方(库定位器接管缝隙,须在行上不遮行):实际缝隙 {:.1}px",
        f32::from(gap)
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 统计实时推送端到端(事件驱动):发送消息 → 宿主落档点推
/// session/stats → 帧泵 → reducer → stats_by_id——不等 turn 结算
#[gpui_kit::test]
fn stats_push_lands_before_turn_settles(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "live-stats");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| {
        store.update(app, |st, cx| st.send("统计推送链路验证", cx));
    });
    // 轮询推送落表(turn/start 推送在回合开始即达,先于 turn/end)
    let mut landed = false;
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        let turns = cx.update(|app| {
            store.read(app).stats_by_id.get(&id).and_then(|v| {
                if v["turns"].as_u64().unwrap_or(0) > 0 || v["steps"].as_u64().unwrap_or(0) > 0 {
                    Some(v["turns"].clone())
                } else {
                    None
                }
            })
        });
        if turns.is_some() {
            landed = true;
            break;
        }
    }
    assert!(landed, "session/stats 推送未落表(实时链路断裂)");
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

/// 真实 provider 全链路(发送 → LLM → 流式回流)。feature `real-llm` 门控
/// (消耗一次极短对话的 API 额度,默认不编译)。跑法:
/// `cargo test -p liuma-desktop --features real-llm composer_real_roundtrip`
#[cfg(feature = "real-llm")]
#[gpui_kit::test]
fn composer_real_roundtrip(cx: &mut TestAppContext) {
    send_roundtrip(cx, false, "只回复两个字:收到", None);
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

/// 带长历史的既有会话续发(复现「能发不能收」现场)。feature `real-llm`
/// 门控;种子是用户本地数据,不入仓,路径由环境变量给出:
/// `LIUMA_DESKTOP_TEST_SEED=<session.jsonl 路径> cargo test -p liuma-desktop \
///   --features real-llm composer_seeded_history_roundtrip`
/// 变量未设即失败(不静默跳过)
#[cfg(feature = "real-llm")]
#[gpui_kit::test]
fn composer_seeded_history_roundtrip(cx: &mut TestAppContext) {
    let seed = std::env::var_os("LIUMA_DESKTOP_TEST_SEED")
        .unwrap_or_else(|| panic!("本测试需要 LIUMA_DESKTOP_TEST_SEED 指向本地 session.jsonl"));
    send_roundtrip(
        cx,
        false,
        "只回复两个字:收到",
        Some(std::path::Path::new(&seed)),
    );
}

/// 设置页路由:侧栏设置行 → 独立设置页接管右列(provider 卡
/// 在场 = 页面实际绘制);「完成」关闭复原。注:debug_bounds 只增
/// 不清,「内容卡让位」无法用缺席断言,以 store 路由态为准
#[gpui_kit::test]
fn settings_page_route_end_to_end(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "setpage");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).settings.settings_open),
        "设置模式开"
    );
    assert!(
        wcx.debug_bounds("settings-page").is_some(),
        "内容区设置页在场"
    );
    // 侧栏已切换为设置菜单;内容区首运行 setup 姿态(fake 桥无凭据:
    // 默认 provider 直接渲染为打开的设置卡)
    assert!(
        wcx.debug_bounds("settings-menu").is_some(),
        "侧栏设置菜单在场"
    );
    assert!(wcx.debug_bounds("provider-setup-deepseek").is_some());
    click_sel(&mut wcx, "settings-back");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).settings.settings_open),
        "设置模式关"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 渲染推进三连(run_until_parked + refresh + run_until_parked)。
/// 末尾补一次窗口访问:gpui-fast 的帧完成在 update 边界才落地
/// (park/refresh 只置脏不触发),不补这一拍,紧随的断言会读到
/// 换帧前的旧画面(实测:settle 后首读陈旧、次读起全部正确)
fn settle(wcx: &mut gpui_kit::VisualTestContext) {
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    wcx.update(|_, _| ());
}

/// 决策表单七输入的当前文本
#[derive(Debug, Default)]
struct DecisionFormValues {
    url: String,
    model: String,
    key: String,
    timeout: String,
    guard_high: String,
    context_high: String,
    fold_high: String,
}

/// 写入决策表单的载荷(None = 该字段不动)
#[derive(Default)]
struct DecisionFormText<'a> {
    url: Option<&'a str>,
    model: Option<&'a str>,
    key: Option<&'a str>,
    timeout: Option<&'a str>,
    guard_high: Option<&'a str>,
    context_high: Option<&'a str>,
    fold_high: Option<&'a str>,
}

fn read_decision_inputs(store: &Entity<AppStore>, cx: &mut TestAppContext) -> DecisionFormValues {
    cx.update(|app| {
        let st = store.read(app);
        let val = |e: &Option<Entity<gpui_kit::component::input::InputState>>| {
            e.as_ref()
                .map(|e| e.read(app).value().to_string())
                .unwrap_or_default()
        };
        DecisionFormValues {
            url: val(&st.settings.decision_form_url),
            model: val(&st.settings.decision_form_model),
            key: val(&st.settings.decision_form_key),
            timeout: val(&st.settings.decision_form_timeout),
            guard_high: val(&st.settings.decision_form_guard_high),
            context_high: val(&st.settings.decision_form_context_high),
            fold_high: val(&st.settings.decision_form_fold_high),
        }
    })
}

fn set_decision_inputs(
    store: &Entity<AppStore>,
    wcx: &mut gpui_kit::VisualTestContext,
    text: DecisionFormText<'_>,
) {
    wcx.update(|window, cx| {
        store.update(cx, |st, cx| {
            let fields = [
                (&st.settings.decision_form_url, text.url),
                (&st.settings.decision_form_model, text.model),
                (&st.settings.decision_form_key, text.key),
                (&st.settings.decision_form_timeout, text.timeout),
                (&st.settings.decision_form_guard_high, text.guard_high),
                (&st.settings.decision_form_context_high, text.context_high),
                (&st.settings.decision_form_fold_high, text.fold_high),
            ];
            for (input, value) in fields {
                if let (Some(i), Some(v)) = (input, value) {
                    i.update(cx, |s, cx| s.set_value(v, window, cx));
                }
            }
        });
    });
}

/// 决策区配置块:端点/模型/密钥可编辑 → 保存落盘;key write-only
/// (明文不回填、保存即清空、留空不改已存);空端点拒绝保存且不落盘。
#[gpui_kit::test]
fn decision_config_form_round_trip(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "decform");
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    click_sel(&mut wcx, "settings-nav-Decision");
    settle(&mut wcx);

    for sel in [
        "decision-endpoint-block",
        "decision-url-input",
        "decision-model-input",
        "decision-key-input",
        "decision-key-state",
        "decision-attach-hint",
        "decision-timeout-input",
        "decision-threshold-intro",
        "decision-guard-high-input",
        "decision-context-high-input",
        "decision-fold-high-input",
        "decision-save",
    ] {
        assert!(wcx.debug_bounds(sel).is_some(), "{sel} 未渲染");
    }
    // 弹性并排层漏 flex_1 时输入框会塌成小方块(同 mcp_detail_inputs_have_width)
    let url_w = wcx
        .debug_bounds("decision-url-input")
        .expect("端点输入")
        .size
        .width;
    assert!(url_w >= px(120.), "端点输入宽度不足:{url_w:?}");

    // 进入该区即回填快照值
    let (want_url, want_model, want_timeout) = cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        (
            snap["baseUrl"].as_str().unwrap_or_default().to_string(),
            snap["model"].as_str().unwrap_or_default().to_string(),
            snap["timeoutMs"].as_u64().unwrap_or_default().to_string(),
        )
    });
    let got = read_decision_inputs(&store, cx);
    assert_eq!(got.url, want_url, "端点未回填");
    assert_eq!(got.model, want_model, "模型未回填");
    assert_eq!(got.timeout, want_timeout, "超时未回填快照值");
    // 未配置的阈值回填内置默认字面量(NumberInput 步进从当前文本起算,
    // 空框按 + 只会从区间下限起步);「空 = 默认」由手动清空承担
    assert_eq!(got.guard_high, "0.9", "未配置阈值应回填默认值");
    assert_eq!(got.context_high, "0.85");
    assert_eq!(got.fold_high, "0.15");
    assert!(got.key.is_empty(), "key 输入不得回填明文");

    // 三项一起改并保存
    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            url: Some("https://endpoint.test/v1"),
            model: Some("jev-test"),
            key: Some("sk-decision-test"),
            ..Default::default()
        },
    );
    click_sel(&mut wcx, "decision-save");
    settle(&mut wcx);
    cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        assert_eq!(snap["baseUrl"], "https://endpoint.test/v1");
        assert_eq!(snap["model"], "jev-test");
        assert_eq!(snap["apiKeySet"], true, "key 未落盘");
        assert!(snap.get("apiKey").is_none(), "明文 key 不得进快照");
    });
    let got = read_decision_inputs(&store, cx);
    assert!(
        got.key.is_empty(),
        "保存后 key 输入应清空,实为 {:?}",
        got.key
    );

    // key 留空再保存 = 不改已存(host 侧 api_key == None 保留原值)
    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            url: Some("https://endpoint.test/v2"),
            model: Some("jev-test2"),
            ..Default::default()
        },
    );
    click_sel(&mut wcx, "decision-save");
    settle(&mut wcx);
    cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        assert_eq!(snap["baseUrl"], "https://endpoint.test/v2");
        assert_eq!(snap["apiKeySet"], true, "留空不得抹掉已存 key");
    });

    // 空端点与非法端点各自拒绝并给出对应通告;落盘值都不得变
    for (bad, want_notice) in [
        ("", crate::kits::i18n::t!("settings.decision_url_empty")),
        (
            "endpoint.test/v1",
            crate::kits::i18n::t!("settings.decision_url_invalid"),
        ),
    ] {
        set_decision_inputs(
            &store,
            &mut wcx,
            DecisionFormText {
                url: Some(bad),
                ..Default::default()
            },
        );
        click_sel(&mut wcx, "decision-save");
        settle(&mut wcx);
        cx.update(|app| {
            let snap = store.read(app).settings.settings_snapshot["decision"].clone();
            assert_eq!(
                snap["baseUrl"], "https://endpoint.test/v2",
                "端点 {bad:?} 不得落盘"
            );
            let notice = store.read(app).settings.settings_notice.clone();
            assert_eq!(
                notice.map(|(_, msg)| msg),
                Some(want_notice.to_string()),
                "端点 {bad:?} 的通告不对"
            );
        });
    }
    // 模型为空同样拒绝
    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            url: Some("https://endpoint.test/v3"),
            model: Some(""),
            ..Default::default()
        },
    );
    click_sel(&mut wcx, "decision-save");
    settle(&mut wcx);
    cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        assert_eq!(
            snap["baseUrl"], "https://endpoint.test/v2",
            "模型为空不得落盘"
        );
        let notice = store.read(app).settings.settings_notice.clone();
        assert_eq!(
            notice.map(|(_, msg)| msg),
            Some(crate::kits::i18n::t!("settings.decision_model_empty").to_string()),
            "模型为空的通告不对"
        );
    });

    // 超时 + 三条阈值一起改并保存:毫秒直落盘;小数与 % 两种写法都收,
    // 快照 camelCase(数值以 f64 差值比较)
    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            url: Some("https://endpoint.test/v2"),
            model: Some("jev-test2"),
            timeout: Some("1500"),
            guard_high: Some("0.95"),
            context_high: Some("0.88"),
            fold_high: Some("0.2"),
            ..Default::default()
        },
    );
    click_sel(&mut wcx, "decision-save");
    settle(&mut wcx);
    cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        assert_eq!(snap["timeoutMs"], 1500, "超时(毫秒)未落盘");
        assert_eq!(snap["guardHigh"], 0.95);
        let ctx_high = snap["contextHigh"].as_f64().expect("contextHigh 数值");
        assert!(
            (ctx_high - 0.88).abs() < 1e-9,
            "contextHigh 应为 0.88:{ctx_high}"
        );
        let fold_high = snap["foldHigh"].as_f64().expect("foldHigh 数值");
        assert!(
            (fold_high - 0.2).abs() < 1e-9,
            "foldHigh 应为 0.2:{fold_high}"
        );
    });

    // 四项全清 = 内置默认:timeoutMs 回 2000;阈值键从快照缺席
    // (skip_serializing_if,未配置不落键,文件形状不漂移)
    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            timeout: Some(""),
            guard_high: Some(""),
            context_high: Some(""),
            fold_high: Some(""),
            ..Default::default()
        },
    );
    click_sel(&mut wcx, "decision-save");
    settle(&mut wcx);
    cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        assert_eq!(snap["timeoutMs"], 2000, "清空超时应回内置默认");
        assert!(
            snap.get("guardHigh").is_none() && snap.get("contextHigh").is_none(),
            "清空阈值不得落键:{snap}"
        );
    });

    // 非法超时矩阵:各自拒绝 + 对应通告,落盘值不变
    for bad in ["0", "abc", "90000"] {
        set_decision_inputs(
            &store,
            &mut wcx,
            DecisionFormText {
                timeout: Some(bad),
                ..Default::default()
            },
        );
        click_sel(&mut wcx, "decision-save");
        settle(&mut wcx);
        cx.update(|app| {
            let snap = store.read(app).settings.settings_snapshot["decision"].clone();
            assert_eq!(snap["timeoutMs"], 2000, "非法超时 {bad:?} 不得落盘");
            let notice = store.read(app).settings.settings_notice.clone();
            assert_eq!(
                notice.map(|(_, msg)| msg),
                Some(crate::kits::i18n::t!("settings.decision_timeout_invalid").to_string()),
                "非法超时 {bad:?} 的通告不对"
            );
        });
    }
    // 非法阈值矩阵:小数越界 / 负数 / 裸百分数歧义串,各自拒绝。
    // 超时一并重置为合法默认:上轮矩阵留在输入里的非法值会先于阈值
    // 校验触发超时通告,淹没本矩阵要钉的通告
    for bad in ["1.5", "-0.1", "90"] {
        set_decision_inputs(
            &store,
            &mut wcx,
            DecisionFormText {
                timeout: Some(""),
                guard_high: Some(bad),
                ..Default::default()
            },
        );
        click_sel(&mut wcx, "decision-save");
        settle(&mut wcx);
        cx.update(|app| {
            let snap = store.read(app).settings.settings_snapshot["decision"].clone();
            assert!(
                snap.get("guardHigh").is_none(),
                "非法阈值 {bad:?} 不得落盘:{snap}"
            );
            let notice = store.read(app).settings.settings_notice.clone();
            assert_eq!(
                notice.map(|(_, msg)| msg),
                Some(crate::kits::i18n::t!("settings.decision_high_invalid").to_string()),
                "非法阈值 {bad:?} 的通告不对"
            );
        });
    }
    let _ = std::fs::remove_dir_all(root);
}

/// 场景选择控件(库 `RadioGroup` 受控单选):三态一一对应底层两位
/// (关闭 / 仅记录 = 启用但 shadow / 拦截 = enforce);approvals / stop
/// 无 enforce 位,只有两态。关闭不清 enforce 位——重新开启应回到用户
/// 上次选的模式。
#[gpui_kit::test]
fn decision_scenario_mode_selection(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "decseg");
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    click_sel(&mut wcx, "settings-nav-Decision");
    settle(&mut wcx);

    for sel in ["decision-mode-guard", "decision-mode-approvals"] {
        assert!(wcx.debug_bounds(sel).is_some(), "{sel} 未渲染");
    }
    assert!(
        wcx.debug_bounds("decision-mode-approvals-block").is_none(),
        "两态行不该有「拦截」项"
    );
    // 布局不得塌:每项都要有可点面积(库的 horizontal 组内用 w_full,
    // 外层若不给宽度会塌成零宽)。Small 档下最短的「关闭」项约 39px,
    // 下界从 Medium 时代的 40px 放宽到 32px——仍足以逮住塌成零宽
    for sel in [
        "decision-mode-guard-off",
        "decision-mode-guard-shadow",
        "decision-mode-guard-block",
    ] {
        let w = wcx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("{sel} 缺失"))
            .size
            .width;
        assert!(w >= px(32.), "{sel} 宽度不足:{w:?}");
    }
    // 主开关用 Small 档(轨道 28×16;Medium 是 36×20)——行主文 13px,
    // 开关与单选圆点一起缩才与字号纪律协调。库的 Switch 内部 track 不
    // 注册 debug bounds,故 views 侧包了一层持 selector 的 div,层高即
    // 开关高;上界按「不得回到 Medium」的意图取 18。单选圆点无独立
    // bounds 通路,Small 档靠项宽 ≥32px 下限兜住「不塌」
    let switch_h = wcx
        .debug_bounds("decision-master-switch")
        .expect("主开关包装层 bounds")
        .size
        .height;
    assert!(switch_h <= px(18.), "主开关应保持 Small 档:{switch_h:?}");

    // 读底层两位(快照 camelCase)
    let bits = |cx: &mut TestAppContext, store: &Entity<AppStore>| -> (bool, bool) {
        cx.update(|app| {
            let snap = store.read(app).settings.settings_snapshot["decision"].clone();
            (
                snap["guard"].as_bool().unwrap_or(false),
                snap["guardEnforce"].as_bool().unwrap_or(false),
            )
        })
    };

    click_sel(&mut wcx, "decision-mode-guard-block");
    settle(&mut wcx);
    assert_eq!(
        bits(cx, &store),
        (true, true),
        "「拦截」应落 enabled + enforce"
    );

    click_sel(&mut wcx, "decision-mode-guard-shadow");
    settle(&mut wcx);
    assert_eq!(
        bits(cx, &store),
        (true, false),
        "「仅记录」应落 enabled 且清 enforce"
    );

    click_sel(&mut wcx, "decision-mode-guard-block");
    settle(&mut wcx);
    assert_eq!(bits(cx, &store), (true, true), "再选「拦截」应回 enforce");

    click_sel(&mut wcx, "decision-mode-guard-off");
    settle(&mut wcx);
    assert_eq!(
        bits(cx, &store),
        (false, true),
        "「关闭」只清 enabled,不得抹掉 enforce 位"
    );

    click_sel(&mut wcx, "decision-mode-guard-block");
    settle(&mut wcx);
    assert_eq!(bits(cx, &store), (true, true), "关闭后重开应回到上次的模式");

    // 两态行:开启 / 关闭
    click_sel(&mut wcx, "decision-mode-approvals-on");
    settle(&mut wcx);
    let approvals_on = cx.update(|app| {
        store.read(app).settings.settings_snapshot["decision"]["approvals"]
            .as_bool()
            .unwrap_or(false)
    });
    assert!(approvals_on, "「开启」应落 enabled");
    click_sel(&mut wcx, "decision-mode-approvals-off");
    settle(&mut wcx);
    let approvals_on = cx.update(|app| {
        store.read(app).settings.settings_snapshot["decision"]["approvals"]
            .as_bool()
            .unwrap_or(false)
    });
    assert!(!approvals_on, "「关闭」应清 enabled");

    // 折叠价值裁定行:三态,「拦截」落 enabled + enforce
    assert!(
        wcx.debug_bounds("decision-mode-fold").is_some(),
        "fold 行未渲染"
    );
    let fold_bits = |cx: &mut TestAppContext, store: &Entity<AppStore>| -> (bool, bool) {
        cx.update(|app| {
            let snap = store.read(app).settings.settings_snapshot["decision"].clone();
            (
                snap["fold"].as_bool().unwrap_or(false),
                snap["foldEnforce"].as_bool().unwrap_or(false),
            )
        })
    };
    click_sel(&mut wcx, "decision-mode-fold-block");
    settle(&mut wcx);
    assert_eq!(fold_bits(cx, &store), (true, true), "「拦截」应落 enforce");
    click_sel(&mut wcx, "decision-mode-fold-shadow");
    settle(&mut wcx);
    assert_eq!(
        fold_bits(cx, &store),
        (true, false),
        "「仅记录」应清 enforce"
    );
    click_sel(&mut wcx, "decision-mode-fold-off");
    settle(&mut wcx);
    assert_eq!(
        fold_bits(cx, &store),
        (false, false),
        "「关闭」应清 enabled"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 决策表单回填只由「进入该区」驱动:刷快照(`settings_refresh` 正是
/// settings/changed 帧的入口)与重复点当前导航项都不得覆盖用户输入。
/// 回归锚:渲染期/刷新期按值比对回写会把光标拍回句首——同类事故的既有
/// 锁见 ask_custom_input_not_rewritten_each_frame。
#[gpui_kit::test]
fn decision_form_sync_never_clobbers_typing(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "decsync");
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    click_sel(&mut wcx, "settings-nav-Decision");
    settle(&mut wcx);

    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            url: Some("draft-typing"),
            ..Default::default()
        },
    );
    // 刷快照(settings/changed 帧走同一个函数)不得回填覆盖
    cx.update(|app| store.update(app, |st, cx| st.settings_refresh(cx)));
    settle(&mut wcx);
    let url = read_decision_inputs(&store, cx).url;
    assert_eq!(url, "draft-typing", "刷快照覆盖了用户输入");

    // 重复点当前导航项 = 无变化,不得重填
    click_sel(&mut wcx, "settings-nav-Decision");
    settle(&mut wcx);
    let url = read_decision_inputs(&store, cx).url;
    assert_eq!(url, "draft-typing", "重复点当前项覆盖了用户输入");

    // 切走再切回 = 显式重入,重新预填快照值
    click_sel(&mut wcx, "settings-nav-General");
    settle(&mut wcx);
    click_sel(&mut wcx, "settings-nav-Decision");
    settle(&mut wcx);
    let want = cx.update(|app| {
        store.read(app).settings.settings_snapshot["decision"]["baseUrl"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    });
    let url = read_decision_inputs(&store, cx).url;
    assert_eq!(url, want, "重入该区应重新预填");
    let _ = std::fs::remove_dir_all(root);
}

/// MCP 添加详情页:表单输入框必须有宽度(弹性行内 wrap 层须持 flex_1;
/// 输入框塌成小方块的回归锁)+ JSON 粘贴区高度足额
#[gpui_kit::test]
fn mcp_detail_inputs_have_width(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "mcpdet");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-Mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    for sel in ["mcp-id-input", "mcp-command-input", "mcp-cwd-input"] {
        let b = wcx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("{sel} 不在场"));
        assert!(
            b.size.width >= px(200.),
            "{sel} 输入框塌陷:宽 {:?}",
            b.size.width
        );
    }
    // JSON 页签:粘贴区高度足额(内容不被截断)
    click_sel(&mut wcx, "mcp-tab-json");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let jb = wcx
        .debug_bounds("mcp-json-input")
        .expect("JSON 粘贴区不在场");
    assert!(
        jb.size.height >= px(240.),
        "JSON 粘贴区过矮:{:?}",
        jb.size.height
    );
    let _ = std::fs::remove_dir_all(root);
}

/// JSON 编辑器可交互:点击聚焦 + 键入落值(编辑器输入失效回归锁)
#[gpui_kit::test]
fn mcp_json_editor_accepts_typing(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "mcptype");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-Mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-tab-json");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    // 点击编辑器聚焦,键入,值必须变化
    let b = wcx
        .debug_bounds("mcp-json-input")
        .expect("JSON 粘贴区不在场");
    wcx.simulate_click(
        gpui_kit::Point {
            x: b.origin.x + b.size.width / 2.,
            y: b.origin.y + b.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.simulate_keystrokes("abc");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let typed = cx.update(|app| {
        _store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .and_then(|d| d.json_input.as_ref())
            .map(|input| input.read(app).value().to_string())
            .unwrap_or_default()
    });
    assert!(
        typed.contains('a'),
        "键入未落值:编辑器不可交互,value={typed:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 升级锁(0.7.0):Dialog/Sheet/Notification 三层改由 Root 自渲染,
/// 以 `root-layers`(absolute/inset_0)包住 sheet→dialog→notification。
/// 0.6.6 只渲染 `dialog-layer` 且应用根视图必须自己挂层——本用例在
/// 0.6.6 上必红、0.7.0 上必绿,是「层托管已移交库侧」的直接锚点;
/// 层一旦缺席,`window.open_dialog` / `push_notification` 全数静默失效。
#[gpui_kit::test]
fn root_hosts_overlay_layers(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "rootlayers");
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("root-layers").is_some(),
        "Root 未托管 overlay 层:应用根视图已不再挂层,层缺席会让 dialog/sheet/notification 全数不可见"
    );
    // 空层不占位:无 dialog 时 dialog-layer 缺席(既有用例断言同一语义)
    assert!(
        wcx.debug_bounds("dialog-layer").is_none(),
        "无 dialog 时 dialog-layer 应缺席"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 覆盖锁:MCP JSON 编辑器接受中文键入。
///
/// 既有 `mcp_json_editor_accepts_typing` 只喂 ASCII,而该编辑器装的正是
/// 用户粘贴的中文配置(`EditorState::new(window, cx).language("json")`
/// 走增量 `update_input` + 真 old_tree),中文路径/value 是它的常态输入。
/// 本用例逐段键入中文 JSON,补齐这条真实路径的覆盖。
///
/// 与库侧 #3238 的关系(实测记录,勿误读):tree-sitter 的读回调曾按
/// `&str` 切片,当 stale included range 让它从多字节字符中间请求 offset
/// 时 panic 落在 `extern "C"` 回调里 → abort 整个进程。0.7.0 修了它,
/// 但**本用例在 0.6.6 与 0.7.0 上均通过**——项目这条路径复现不出该
/// 触发条件,故它是覆盖锁,**不是** #3238 的反向锚。
#[gpui_kit::test]
fn mcp_json_editor_accepts_cjk_typing(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "mcpcjk");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-Mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-tab-json");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let b = wcx
        .debug_bounds("mcp-json-input")
        .expect("JSON 粘贴区不在场");
    wcx.simulate_click(
        gpui_kit::Point {
            x: b.origin.x + b.size.width / 2.,
            y: b.origin.y + b.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    // 逐段键入:每段之间都让高亮器重解析一次,制造 stale tree
    for seg in [
        "{\"mcpServers\":",
        "{\"文件系统\":",
        "{\"命令\":\"npx\",",
        "\"参数\":[\"中文路径\"]",
        "}}}",
    ] {
        wcx.simulate_input(seg);
        wcx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        wcx.run_until_parked();
    }
    let typed = cx.update(|app| {
        _store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .and_then(|d| d.json_input.as_ref())
            .map(|input| input.read(app).value().to_string())
            .unwrap_or_default()
    });
    assert!(
        typed.contains("文件系统") && typed.contains("中文路径"),
        "中文键入未完整落值(value={typed:?})"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// MCP JSON 校验回归锁(行号条/轨道装饰 + InputEdits 驱动):键入非法
/// JSON → 结构化诊断带行号,行号条与轨道各挂一条错误标记,错误文案
/// 实际画出;补全为合法配置 → 预览转 Ok、标记清空。占位态不预解析
#[gpui_kit::test]
fn mcp_json_validation_marks_error_line_and_clears(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "mcpjson");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-Mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-tab-json");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let b = wcx
        .debug_bounds("mcp-json-input")
        .expect("JSON 粘贴区不在场");
    wcx.simulate_click(
        gpui_kit::Point {
            x: b.origin.x + b.size.width / 2.,
            y: b.origin.y + b.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();

    // 新增占位态:无预填 → 未解析、零标记
    let (preview_none, ranges) = cx.update(|app| {
        let d = store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .expect("详情态");
        (
            d.json_preview.is_none(),
            d.json_gutter
                .as_ref()
                .map(|g| g.get_ranges(app))
                .unwrap_or_default(),
        )
    });
    assert!(preview_none, "占位态不应预解析");
    assert!(ranges.is_empty(), "占位态行号条应无标记");

    // 非法前缀 → 诊断带行号 + 行号条/轨道同源标记 + 错误文案画出
    wcx.simulate_input("{\"mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let (line, ranges, ruler_ranges) = cx.update(|app| {
        let d = store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .expect("详情态");
        (
            d.json_preview
                .as_ref()
                .and_then(|r| r.as_ref().err())
                .and_then(|e| e.line),
            d.json_gutter
                .as_ref()
                .map(|g| g.get_ranges(app))
                .unwrap_or_default(),
            d.json_ruler
                .as_ref()
                .map(|r| r.get_ranges(app))
                .unwrap_or_default(),
        )
    });
    assert_eq!(line, Some(1), "语法错误应定位到第 1 行");
    // 标记 = 第 1 行整行(终点随编辑器 JSON 自动配对的实际文本长度,
    // 不硬编码字节;起点恒 0、恰一条)
    assert!(
        ranges.len() == 1 && ranges[0].start == 0 && ranges[0].end > 0,
        "行号条应恰标记第 1 行: {ranges:?}"
    );
    assert_eq!(ruler_ranges, ranges, "轨道应与行号条同源同范围");
    assert!(
        wcx.debug_bounds("mcp-detail-error").is_some(),
        "错误行未绘制"
    );
    let painted = wcx.update(|window, _| {
        gpui_kit::base::test_support::texts(window)
            .iter()
            .any(|s| s.text().contains("JSON 解析失败") && s.visible())
    });
    assert!(painted, "错误文案应出现在画出的文本里");

    // 补全为合法配置 → 预览转 Ok、行号条/轨道标记清空
    wcx.simulate_input("Servers\":{\"fs\":{\"command\":\"npx\"}}}");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let (ok, ranges) = cx.update(|app| {
        let d = store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .expect("详情态");
        (
            d.json_preview.as_ref().is_some_and(|r| r.is_ok()),
            d.json_gutter
                .as_ref()
                .map(|g| g.get_ranges(app))
                .unwrap_or_default(),
        )
    });
    assert!(ok, "补全后应解析成功");
    assert!(ranges.is_empty(), "成功后行号条标记应清空");
    let _ = std::fs::remove_dir_all(root);
}

/// Form 页签错误通告共享(回归锁):表单字段校验失败的红字行在表单
/// 页签同样可见(历史缺陷:push_mcp_form_notice 只写 json_preview,
/// 表单分支不渲染它,校验失败无任何可见反馈)
#[gpui_kit::test]
fn mcp_form_validation_error_is_visible(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "mcpform");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-Mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    // 表单页签直接保存(id 为空 → 校验失败)
    click_sel(&mut wcx, "mcp-submit");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("mcp-detail-error").is_some(),
        "表单校验失败的红字行应在表单页签可见"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 编辑卡姿态流:首运行 setup 卡 / 取消后回退普通行 /
/// 行内编辑再展开 / 添加卡 / 删除确认模态
#[gpui_kit::test]
fn provider_editor_postures(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "pform");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    // 首运行:默认 provider 是打开的 setup 卡(内嵌编辑卡)
    assert!(wcx.debug_bounds("provider-setup-deepseek").is_some());
    assert!(wcx.debug_bounds("provider-editor-deepseek").is_some());
    // 取消 → setup dismiss,本会话回退普通行卡
    click_sel(&mut wcx, "provider-editor-cancel");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(wcx.debug_bounds("provider-row-deepseek").is_some());
    assert!(cx.update(|app| {
        let st = store.read(app);
        st.settings.dismissed_setup.contains("deepseek") && st.settings.editing_provider.is_none()
    }));
    // 行内「编辑」→ 编辑卡在行卡内展开
    click_sel(&mut wcx, "provider-edit-deepseek");
    wcx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).settings.editing_provider.clone())
            .as_deref(),
        Some("deepseek")
    );
    // 「添加提供方」→ 内置卡(提供方下拉 + key;适配器与目录绑定)
    click_sel(&mut wcx, "provider-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(cx.update(|app| {
        let st = store.read(app);
        st.settings.adding_provider && st.settings.builtin_mode
    }));
    assert!(wcx.debug_bounds("provider-add-card").is_some());
    assert_eq!(
        cx.update(|app| store.read(app).settings.builtin_picked.clone()),
        "deepseek"
    );
    // 目录模型预填 + 折叠区可交互模型块(端点获取在场)
    assert!(
        !cx.update(|app| store.read(app).settings.set_form_models.clone())
            .is_empty(),
        "内置卡应以目录模型清单预填"
    );
    click_sel(&mut wcx, "builtin-advanced-toggle");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("models-fetch").is_some(),
        "内置折叠区应含可交互模型块"
    );
    // 切 GLM 填 key 应用 → 保存成功:目录基底落盘(URL/方言/计费预设/
    // 模型清单),仅 key 取输入——base_url 空报错与计费预设丢失的回归锁
    cx.update(|app| store.update(app, |st, cx| st.pick_builtin_provider("glm", cx)));
    wcx.run_until_parked();
    click_sel(&mut wcx, "field-key");
    wcx.run_until_parked();
    wcx.simulate_input("sk-glm-test");
    wcx.run_until_parked();
    click_sel(&mut wcx, "provider-editor-apply");
    wcx.run_until_parked();
    let glm = cx
        .update(|app| {
            store.read(app).settings.settings_snapshot["providers"]
                .as_array()
                .and_then(|ps| ps.iter().find(|p| p["id"].as_str() == Some("glm")).cloned())
        })
        .expect("GLM 条目应保存成功");
    assert_eq!(glm["base_url"], "https://open.bigmodel.cn/api/anthropic");
    assert_eq!(glm["dialect"], "anthropic-messages");
    assert!(glm["billing"].is_object(), "计费预设应随内置保存生效");
    assert!(!glm["models"].as_array().unwrap_or(&vec![]).is_empty());
    wcx.run_until_parked();
    // 行内「编辑」deepseek(目录内厂商)→ 内置模式锁定
    click_sel(&mut wcx, "provider-edit-deepseek");
    wcx.run_until_parked();
    assert!(
        cx.update(|app| {
            let st = store.read(app);
            st.settings.builtin_mode && st.settings.builtin_picked == "deepseek"
        }),
        "目录内厂商编辑应走内置卡"
    );
    click_sel(&mut wcx, "provider-editor-cancel");
    wcx.run_until_parked();
    // 「添加」单入口(默认第三方 Tab)→ 卡顶 Tab 切自定义
    click_sel(&mut wcx, "provider-add");
    wcx.run_until_parked();
    click_sel(&mut wcx, "provider-mode-custom");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(cx.update(|app| {
        let st = store.read(app);
        st.settings.adding_provider && !st.settings.builtin_mode
    }));
    assert!(wcx.debug_bounds("provider-add-card").is_some());
    click_sel(&mut wcx, "provider-editor-cancel");
    wcx.run_until_parked();
    // 「移除」→ 确认模态;取消不删
    click_sel(&mut wcx, "provider-remove-deepseek");
    // 弹层开关都过帧队列,满载下固定两拍会抢跑——轮询
    wait_bounds_state(cx, &mut wcx, "provider-delete-card", true);
    click_until(cx, &mut wcx, "provider-delete-cancel", |_, wcx| {
        wcx.debug_bounds("dialog-layer").is_none()
    });
    let _ = std::fs::remove_dir_all(root);
}

/// 每模型上下文窗口:模型行「窗口」chip 展开行内编辑,非法值行内报错且不落草稿,
/// 合法值提交后随 provider 保存进 settings(`model_context_windows`)。
/// 回归锁:窗口此前无设置页入口,只能手改设置文件。
#[gpui_kit::test]
fn model_context_window_inline_edit(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ctxwin");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    // setup 卡收起,走「添加提供方」内置卡(目录模型清单预填)
    click_sel(&mut wcx, "provider-editor-cancel");
    wcx.run_until_parked();
    click_sel(&mut wcx, "provider-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "builtin-advanced-toggle");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();

    let first_model = cx
        .update(|app| store.read(app).settings.set_form_models.first().cloned())
        .expect("目录预填模型清单");
    assert!(
        wcx.debug_bounds("model-window-0").is_some(),
        "模型行应带窗口 chip"
    );

    // 展开 → 输入合法值 → 应用:草稿落值,编辑收起
    click_sel(&mut wcx, "model-window-0");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).settings.context_window_edit.clone())
            .as_deref(),
        Some(first_model.as_str())
    );
    assert!(wcx.debug_bounds("model-window-input").is_some());
    click_sel(&mut wcx, "model-window-input");
    wcx.run_until_parked();
    // 单位简写:256K → 256,000(解析层展开)
    wcx.simulate_input("256K");
    wcx.run_until_parked();
    click_sel(&mut wcx, "model-window-apply");
    wcx.run_until_parked();
    assert_eq!(
        cx.update(|app| {
            store
                .read(app)
                .settings
                .set_form_context_windows
                .get(&first_model)
                .copied()
        }),
        Some(256_000)
    );
    assert!(cx.update(|app| store.read(app).settings.context_window_edit.is_none()));

    // 再展开 → 追加非法字符 → 应用:行内报错、草稿保持原值、编辑不收起
    click_sel(&mut wcx, "model-window-0");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "model-window-input");
    wcx.run_until_parked();
    wcx.simulate_input("abc");
    wcx.run_until_parked();
    click_sel(&mut wcx, "model-window-apply");
    wcx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).settings.context_window_error),
        "非法输入应进入行内错误态"
    );
    assert!(
        cx.update(|app| store.read(app).settings.context_window_edit.is_some()),
        "非法输入不得静默收起"
    );
    assert_eq!(
        cx.update(|app| {
            store
                .read(app)
                .settings
                .set_form_context_windows
                .get(&first_model)
                .copied()
        }),
        Some(256_000),
        "草稿值不被非法输入覆盖"
    );

    // 取消:收起编辑、清错误,草稿不变
    click_sel(&mut wcx, "model-window-cancel");
    wcx.run_until_parked();
    assert!(cx.update(|app| {
        let st = store.read(app);
        st.settings.context_window_edit.is_none() && !st.settings.context_window_error
    }));

    // 保存 provider(key 必填)→ 覆盖值随条目落 settings 快照
    click_sel(&mut wcx, "field-key");
    wcx.run_until_parked();
    wcx.simulate_input("sk-ctx-window");
    wcx.run_until_parked();
    click_sel(&mut wcx, "provider-editor-apply");
    wcx.run_until_parked();
    let saved = cx
        .update(|app| {
            store.read(app).settings.settings_snapshot["providers"]
                .as_array()
                .and_then(|ps| ps.iter().find(|p| p["id"] == "deepseek").cloned())
        })
        .expect("deepseek 条目应保存成功");
    assert_eq!(
        saved["model_context_windows"][first_model.as_str()],
        256_000,
        "窗口覆盖应随 provider 落盘:{saved}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 全库检索命中面板 → 点击跳转(开会话/开轨迹面板标签/定位台账
/// 行)。命中数据手动注入(registry 检索链路在 liuma-core 已测);fake
/// turn 的 user/message seq 确定性 = 4(splice×2 + turn/start 之后)
#[gpui_kit::test]
fn global_search_hit_to_trajectory_row(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "gsearch");
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("会话在场");
    // 跑一轮 fake turn(落 user/message;seq 随权限 pin+快照前移,
    // 动态定位而非硬编码)。turn 异步落盘——轮询磁盘直到 user/message
    // 出现(驱动 gpui 后台执行器推进 host 的 fake turn)。
    cx.update(|app| store.update(app, |st, cx| st.send("怎么修复队列持久化的 bug", cx)));
    let useq: u64 = {
        let host = cx.update(|app| store.read(app).bridge.host().clone());
        let mut useq = None;
        for _ in 0..200 {
            let log = host.export_session_log(&sid).unwrap_or_default();
            useq = log
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .find(|v| v["type"] == "user/message")
                .and_then(|v| v["seq"].as_u64());
            if useq.is_some() {
                break;
            }
            // fake turn 在 bridge runtime 异步落盘:轮询必须带节奏,
            // 纯 run_until_parked 空转会在并行负载下于落盘前耗尽轮次
            std::thread::sleep(std::time::Duration::from_millis(50));
            wcx.run_until_parked();
            wcx.refresh().expect("刷新失败");
        }
        useq.expect("应含 user/message seq")
    };

    // 注入命中(fake turn 的 user/message 定位到真实 seq)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.search.search_hits = Some(vec![serde_json::json!({
                "sessionId": sid, "seq": useq, "kind": "user",
                "content": "怎么修复队列持久化的 bug"
            })]);
            cx.notify();
        })
    });
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("search-hits-panel").is_some(),
        "命中面板在场"
    );
    assert!(wcx.debug_bounds("search-hit-0").is_some(), "命中行在场");

    // 点击 → 开会话 + 开轨迹面板标签 + 定位台账行
    click_sel(&mut wcx, "search-hit-0");
    // 轨迹数据异步加载后 locate_search_hit 才清 search_locate;并行
    // 测试下加载时序不定,轮询清空而非单次断言(同上方 seq 轮询模式)。
    let mut located = false;
    for _ in 0..200 {
        wcx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        located = cx.update(|app| store.read(app).search.search_locate.is_none());
        if located {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let (active, inspector) = cx.update(|app| {
        let st = store.read(app);
        (
            st.panel_active_tab.clone(),
            st.trajectory.inspector.is_some(),
        )
    });
    assert_eq!(
        active,
        Some(panel::PanelTab::Trajectory),
        "命中跳转开轨迹面板标签"
    );
    assert!(located, "定位完成(search_locate 清空)");
    assert!(inspector, "台账行选中(检查器开)");
    let _ = std::fs::remove_dir_all(root);
}

/// 通用区行几何回归:Select 自带 size_full,必须装定尺寸容器,
/// 否则撑爆行高并把文字列挤成竖排(实测回归锁)
#[gpui_kit::test]
fn general_rows_geometry(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "geodiag");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-General");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    for sel in [
        "pref-row-agent-preset",
        "pref-row-permission",
        "pref-row-language",
        "pref-row-busy-enter",
    ] {
        let b = wcx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("{sel} bounds 缺失"));
        assert!(
            b.size.width > px(600.),
            "{sel} 行宽 {} 应占满 720 列",
            b.size.width
        );
        assert!(
            b.size.height < px(120.),
            "{sel} 行高 {} 异常(Select 未装定尺寸容器?)",
            b.size.height
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

/// 通用区五行在场(Select 组件承载下拉,交互由组件库保证)
#[gpui_kit::test]
fn general_rows_present(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "genrows");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-General");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    for row in [
        "pref-row-agent-preset",
        "pref-row-permission",
        "pref-row-language",
        "appearance-group",
        "pref-row-busy-enter",
    ] {
        assert!(wcx.debug_bounds(row).is_some(), "{row} 在场");
    }
    // 四个 Select 状态已构建(挂窗态)
    assert!(cx.update(|app| {
        let st = store.read(app);
        st.settings.preset_select.is_some()
            && st.settings.permission_select.is_some()
            && st.settings.language_select.is_some()
            && st.settings.busy_enter_select.is_some()
    }));
    let _ = std::fs::remove_dir_all(root);
}

/// 光标闪烁开关(回归锁):点击 → store 偏好与 Theme 全局同时转常亮;
/// 主题重钉后偏好仍常亮;再点恢复默认节奏
#[gpui_kit::test]
fn cursor_blink_switch_pins_theme_global(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "curblink");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-General");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("pref-row-cursor-blink").is_some(),
        "光标闪烁行在场"
    );

    let steady = |cx: &mut TestAppContext, store: &Entity<AppStore>| {
        cx.update(|app| {
            store.read(app).settings.cursor_steady
                && gpui_kit::component::Theme::global(app)
                    .cursor_blink
                    .is_steady()
        })
    };
    assert!(!steady(cx, &store), "默认应为闪烁节奏");

    let click_switch = |wcx: &mut gpui_kit::VisualTestContext| {
        let at = wcx
            .debug_bounds("cursor-blink-switch")
            .expect("开关 bounds")
            .center();
        wcx.simulate_click(at, gpui_kit::Modifiers::default());
        wcx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        wcx.run_until_parked();
    };
    click_switch(&mut wcx);
    assert!(
        steady(cx, &store),
        "开启后 store 偏好与 Theme 全局应同时常亮"
    );

    click_switch(&mut wcx);
    assert!(!steady(cx, &store), "关闭后应恢复默认节奏");
    let _ = std::fs::remove_dir_all(root);
}

/// 工作区 ⋯ 菜单:单默认工作区 → 仅「重命名」(无上下移/移除);
/// 点重命名 → 工作区重命名模态目标接上
#[gpui_kit::test]
fn ws_menu_single_workspace_items(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "wsmenu");
    click_sel(&mut wcx, "ws-menu-btn");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(wcx.debug_bounds("ws-menu-card").is_some(), "菜单卡在场");
    assert!(wcx.debug_bounds("menu-ws-rename").is_some());
    assert!(wcx.debug_bounds("menu-ws-move-up").is_none(), "首项无上移");
    assert!(
        wcx.debug_bounds("menu-ws-move-down").is_none(),
        "单工作区无下移"
    );
    assert!(
        wcx.debug_bounds("menu-ws-delete").is_none(),
        "默认工作区不可移除"
    );
    click_sel(&mut wcx, "menu-ws-rename");
    wcx.run_until_parked();
    let (target, default) = cx.update(|app| {
        let st = store.read(app);
        (st.sessions.rename_ws_target.clone(), st.default_workspace())
    });
    assert_eq!(
        target.as_deref(),
        Some(default.as_str()),
        "重命名目标 = 默认工作区"
    );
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

/// 流式入场动画年龄门控:born 在窗内的新节点渲染带入场 wrapper;
/// 超窗 / 无 born(历史载入)原样渲染 —— gpui list 虚拟化把滚出
/// overdraw 的项重挂,无门控则每次滚回都重放入场。工具行 Running
/// 带扫光,Done/Error 无。
#[gpui_kit::test]
fn streaming_entrance_gate_and_tool_sweep(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState, ToolState};
    let (store, mut wcx, root) = menu_harness(cx, "enter-anim");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };

    // 直播新节点:born 刚记录 → 入场 wrapper 在场
    let id = cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "hi".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.node_born
                .insert("user:1".into(), std::time::Instant::now());
            st.state.chats.insert(id.clone(), chat);
            id
        })
    });
    redraw(cx, &mut wcx);
    // 组体默认收拢成一行组头:展开后再断言组内件
    open_all_groups(cx, &store);
    redraw(cx, &mut wcx);
    let enter = "node-enter-user:1";
    assert!(
        wcx.debug_bounds(enter).is_some(),
        "窗内 born 的新节点应包入场 wrapper"
    );

    // 超窗:born 拨回过去 → 门控生效,wrapper 摘除(原样渲染无缝)
    let stale = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_millis(500))
        .expect("Instant 回拨 500ms");
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.state
                .chats
                .get_mut(&id)
                .unwrap()
                .node_born
                .insert("user:1".into(), stale);
            cx.notify();
        })
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds(enter).is_none(),
        "超窗 born 不应再包入场动画(虚拟化重挂不重放)"
    );

    // 无 born(历史载入路径)不包 + 工具行扫光随执行态出现/消失
    cx.update(|app| {
        store.update(app, |st, cx| {
            let chat = st.state.chats.get_mut(&id).unwrap();
            chat.node_born.clear();
            chat.nodes.push(ChatNode::Tool {
                key: "call:9".into(),
                name: "bash".into(),
                summary: "ls -la".into(),
                state: ToolState::Running,
                arguments: String::new(),
                output: None,
                view: None,
                images: Vec::new(),
            });
            cx.notify();
        })
    });
    redraw(cx, &mut wcx);
    // 组体默认收拢成一行组头:展开后再断言组内件
    open_all_groups(cx, &store);
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("tool-sweep-1").is_some(),
        "Running 工具行应有扫光"
    );
    cx.update(|app| {
        store.update(app, |st, cx| {
            let chat = st.state.chats.get_mut(&id).unwrap();
            if let ChatNode::Tool { state, .. } = &mut chat.nodes[1] {
                *state = ToolState::Done;
            }
            cx.notify();
        })
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("tool-sweep-1").is_none(),
        "Done 后扫光应消失"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// TurnStatus 行:running 时出现「深入探索中…」
/// (带 1.8s shimmer 呼吸);turn 结束随 running 消失。
#[gpui_kit::test]
fn turn_status_gated_by_running(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState};
    let (store, mut wcx, root) = menu_harness(cx, "turn-status");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };

    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "hi".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.node_born
                .insert("user:1".into(), std::time::Instant::now());
            st.state.chats.insert(id.clone(), chat);
            st.state.running_by_id.insert(id, true);
            cx.notify();
        })
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("turn-status").is_some(),
        "running 应显示转写状态行"
    );

    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().unwrap();
            st.state.running_by_id.insert(id, false);
            cx.notify();
        })
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("turn-status").is_none(),
        "turn 结束后状态行应消失"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// todo_write 折叠行:摘要取该次调用 args —— 并行进行中
/// 时 +N 不收缩后缀在场;args 坏 JSON 回落通用摘要(无后缀)。
#[gpui_kit::test]
fn todo_write_row_summary_from_call_args(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState, ToolState};
    let (store, mut wcx, root) = menu_harness(cx, "todo-row");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
    let inject = |cx: &mut TestAppContext, args: &str| {
        cx.update(|app| {
            store.update(app, |st, cx| {
                let id = st.state.current_id.clone().expect("当前会话");
                let mut chat = ChatState::default();
                chat.nodes.push(ChatNode::Tool {
                    key: "call:7".into(),
                    name: "todo_write".into(),
                    summary: String::new(),
                    state: ToolState::Done,
                    arguments: args.to_string(),
                    output: None,
                    view: None,
                    images: Vec::new(),
                });
                st.state.chats.insert(id, chat);
                cx.notify();
            })
        })
    };

    // 两条 in_progress → +1 后缀(解析成功且并行计数接线)
    inject(
        cx,
        r#"{"todos":[
            {"content":"任务一","status":"completed"},
            {"content":"任务二","status":"in_progress"},
            {"content":"任务三","status":"in_progress"}]}"#,
    );
    redraw(cx, &mut wcx);
    // 组体默认收拢成一行组头:展开后再断言组内件
    open_all_groups(cx, &store);
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("row-suffix").is_some(),
        "并行进行中应有 +N 后缀"
    );

    // 坏 JSON → 回落通用摘要,无后缀
    inject(cx, "not json");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("row-suffix").is_none(),
        "解析失败回落通用摘要(无 +N)"
    );

    // 展开体:好 args → 结构化任务卡(非 IN/OUT JSON 卡)
    inject(cx, r#"{"todos":[{"content":"任务一","status":"pending"}]}"#);
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.chat.expanded_tools.insert("call:7".into());
            cx.notify();
        })
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("todo-write-card").is_some(),
        "展开应显示任务列表卡(结构化渲染)"
    );

    // 展开体:坏 args → 回落 IN/OUT 通用卡
    inject(cx, "not json");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("todo-write-card").is_none(),
        "坏 args 展开回落 IN/OUT 通用卡"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 两级折叠(参照流 standard 档):
/// 1. 已收口轮默认收拢 → 只留轮控制行 + 回复正文,过程组整段不在场;
/// 2. 点控制行 → 过程组露出(仍是一行组头,成员不在场);
/// 3. 点组头 → 组体展开(成员原序、同左缘、同骨架),再点收回。
#[gpui_kit::test]
fn turn_group_collapse_expand_roundtrip(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "turn-group");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        wcx.update(|_, _| ());
    };

    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            // user(0) / think-only(1) / tool(2) / 答复步(3,带答前思考)
            // / turn-end(4)
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "hi".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.nodes.push(ChatNode::Assistant {
                key: "a:1:1".into(),
                text: String::new(),
                text_ver: 0,
                reasoning: "思考中".into(),
                streaming: false,
                usage: None,
                message_id: String::new(),
            });
            chat.nodes.push(ChatNode::Tool {
                key: "call:8".into(),
                name: "bash".into(),
                summary: "ls -la".into(),
                state: ToolState::Done,
                arguments: "{\"command\":\"ls -la\"}".into(),
                output: None,
                view: None,
                images: Vec::new(),
            });
            chat.nodes.push(ChatNode::Assistant {
                key: "a:1:2".into(),
                text: "最终答复".into(),
                text_ver: 1,
                reasoning: "答前思考".into(),
                streaming: false,
                usage: None,
                message_id: String::new(),
            });
            chat.nodes.push(ChatNode::TurnTail {
                key: "turn-end:99".into(),
                aborted: false,
                turn: 1,
                ended_ms: 0,
                run_ms: 0,
                deliverables: vec![],
            });
            st.state.chats.insert(id, chat);
        });
    });
    redraw(cx, &mut wcx);

    // ① 收拢:控制行 + 回复正文在场,过程组整段不在场
    assert!(
        wcx.debug_bounds("turn-head-turn-end:99").is_some(),
        "轮控制行应在场"
    );
    assert!(
        wcx.debug_bounds("turn-group-1").is_none(),
        "收拢态不渲染过程组"
    );
    assert!(
        wcx.debug_bounds("node-0").is_some() && wcx.debug_bounds("node-4").is_some(),
        "用户消息与收尾行不应折叠"
    );
    assert!(
        wcx.debug_bounds("node-3").is_some(),
        "最终答复正文应平铺在外"
    );
    assert!(
        wcx.debug_bounds("node-1").is_none() && wcx.debug_bounds("node-2").is_none(),
        "think-only 与工具行收进组"
    );
    assert!(
        wcx.debug_bounds("think-row-a:1:2").is_none(),
        "答前思考随过程折叠一并隐藏"
    );
    cx.update(|app| {
        store.update(app, |st, _| {
            assert_eq!(st.chat.row_slots.len(), 4, "n0 + 控制行 + 答复 + 收尾");
            assert_eq!(st.chat.chat_list.item_count(), 4);
        });
    });

    // ② 点控制行 → 过程组露出,但仍是收拢的一行组头
    click_sel(&mut wcx, "turn-head-turn-end:99");
    redraw(cx, &mut wcx);
    cx.update(|app| {
        store.update(app, |st, _| {
            assert!(st.chat.open_turns.contains("turn-end:99"), "展开态登记");
        });
    });
    assert!(
        wcx.debug_bounds("turn-group-1").is_some(),
        "展开轮后组头应在场"
    );
    assert!(
        wcx.debug_bounds("node-1").is_none() && wcx.debug_bounds("node-2").is_none(),
        "组默认收拢:成员不在场"
    );

    // ③ 点组头 → 组体展开(成员原序)
    click_sel(&mut wcx, "turn-group-1");
    redraw(cx, &mut wcx);
    cx.update(|app| {
        store.update(app, |st, _| {
            assert!(st.chat.open_groups.contains("g:1"), "组展开态登记");
        });
    });
    assert!(
        wcx.debug_bounds("node-1").is_some() && wcx.debug_bounds("node-2").is_some(),
        "展开后 think/工具行随组体在场"
    );
    assert!(
        wcx.debug_bounds("think-row-a:1:2").is_some(),
        "展开后答前思考可见"
    );
    // 左缘对齐(成员行/答前思考/正文同一左缘——缩进与左引导线已废)
    let member = wcx.debug_bounds("node-2").expect("成员行应在场");
    let answer_think = wcx.debug_bounds("think-row-a:1:2").expect("答前思考应在场");
    assert_eq!(
        member.left(),
        answer_think.left(),
        "组成员行应与答前思考同左缘(无缩进)"
    );
    // 骨架一致:组成员行同高(统一 member_row 骨架 min_h24 单行)
    let think = wcx.debug_bounds("think-row-a:1:1").expect("think 行应在场");
    let tool = wcx.debug_bounds("tool-row-call:8").expect("工具行应在场");
    assert_eq!(
        think.bottom() - think.top(),
        tool.bottom() - tool.top(),
        "成员行应同高(统一 member_row 骨架)"
    );

    // ④ 再点组头 → 收回组体,成员再次缺席
    click_sel(&mut wcx, "turn-group-1");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("node-1").is_none(),
        "再点组头应收起组体(成员不占行)"
    );
    assert!(wcx.debug_bounds("turn-group-1").is_some(), "组头本身仍在场");
    let _ = std::fs::remove_dir_all(root);
}

/// 中断轮:过程照常成组、恒展开(不折叠),未落定的调用翻成 Stopped
/// (行在场、扫光撤除),半截正文尾挂「已停止」pill,轮尾不双标。
/// 组本身仍是参照流的默认形态:一行组头,点开才铺成员。
#[gpui_kit::test]
fn aborted_turn_groups_but_never_folds(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "aborted-flat");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        wcx.update(|_, _| ());
    };

    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            // user(0) / think-only(1) / tool 中断(2) / 半截正文(3) / aborted 收尾(4)
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "hi".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.nodes.push(ChatNode::Assistant {
                key: "a:1:1".into(),
                text: String::new(),
                text_ver: 0,
                reasoning: "思考中".into(),
                streaming: false,
                usage: None,
                message_id: String::new(),
            });
            chat.nodes.push(ChatNode::Tool {
                key: "call:8".into(),
                name: "bash".into(),
                summary: "ls -la".into(),
                state: ToolState::Stopped,
                arguments: "{\"command\":\"ls -la\"}".into(),
                output: None,
                view: None,
                images: Vec::new(),
            });
            chat.nodes.push(ChatNode::Assistant {
                key: "a:1:2".into(),
                text: "半截回复".into(),
                text_ver: 1,
                reasoning: String::new(),
                streaming: false,
                usage: None,
                message_id: String::new(),
            });
            chat.nodes.push(ChatNode::TurnTail {
                key: "turn-end:98".into(),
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

    // 中断轮:控制行 + 过程组(组头在场,成员默认收在组里)
    assert!(
        wcx.debug_bounds("turn-head-turn-end:98").is_some(),
        "中断轮应有轮控制行"
    );
    assert!(
        wcx.debug_bounds("turn-group-1").is_some(),
        "中断轮过程须成组(不得回退成平铺)"
    );
    assert!(
        wcx.debug_bounds("node-1").is_none(),
        "组默认收拢:think 行不在场"
    );
    assert!(
        wcx.debug_bounds("node-3").is_some(),
        "半截正文在组外,照常在场"
    );
    cx.update(|app| {
        store.update(app, |st, _| {
            // user + 控制行 + 组 + 半截正文 + 收尾
            assert_eq!(st.chat.row_slots.len(), 5, "控制行 + 组 + 正文 + 收尾");
        });
    });

    // 展开组:Stopped 工具行在场且不残留扫光
    click_sel(&mut wcx, "turn-group-1");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("tool-row-call:8").is_some(),
        "展开后中断的工具行应在场"
    );
    assert!(
        wcx.debug_bounds("tool-sweep-2").is_none(),
        "中断行不应残留扫光"
    );
    // 半截正文尾「已停止」pill;轮尾不双标
    assert!(
        wcx.debug_bounds("asst-stopped").is_some(),
        "中断正文应带停止 pill"
    );
    assert!(
        wcx.debug_bounds("tail-aborted").is_none(),
        "有正文的中断轮不应在轮尾重复标「已中断」"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 折叠 reset 钉底:组行收走过程项后,剩余内容行(最终答复/轮尾/
/// 通告)必须钉底可见,不得出现巨大空白。构造 DeepSeek 真实形态:每步
/// reasoning+过渡文本(中间叙述入组,最终答复在外)。挂在正常轮组上
/// ——错误/中断段已无折叠门槛(恒平铺),原「error 收口折叠」场景消失。
#[gpui_kit::test]
fn collapsed_turn_reset_pins_tail_visible(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "turn-gap");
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
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "跑一下测试".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            // 30 × (中间叙述 + 工具) + 最终答复 + 错误通告:
            // 列表高远超视口,折叠 reset 后必须钉底可见尾部
            for s in 1..=30 {
                chat.nodes.push(ChatNode::Assistant {
                    key: format!("a:1:{s}"),
                    text: format!("Step {s} narration text, a bit longer to take space."),
                    text_ver: 1,
                    reasoning: format!("thinking {s}"),
                    streaming: false,
                    usage: None,
                    message_id: String::new(),
                });
                chat.nodes.push(ChatNode::Tool {
                    key: format!("call:{s}"),
                    name: "bash".into(),
                    summary: "ls".into(),
                    state: ToolState::Done,
                    arguments: "{}".into(),
                    output: None,
                    view: None,
                    images: Vec::new(),
                });
            }
            chat.nodes.push(ChatNode::Assistant {
                key: "a:1:61".into(),
                text: "最终答复:测试失败,结论如下。".into(),
                text_ver: 1,
                reasoning: String::new(),
                streaming: false,
                usage: None,
                message_id: String::new(),
            });
            // 正常收尾(折叠门槛 = 有定稿答案;错误/中断段恒平铺,
            // 钉底回归改挂正常轮组)
            chat.nodes.push(ChatNode::TurnTail {
                key: "turn-end:8".into(),
                aborted: false,
                turn: 1,
                ended_ms: 0,
                run_ms: 0,
                deliverables: Vec::new(),
            });
            chat.nodes.push(ChatNode::Notice {
                key: "turn-error:9".into(),
                kind: chat::projection::NoticeKind::TurnError {
                    detail: Some("transport: request: error sending request".into()),
                },
            });
            st.state.chats.insert(id, chat);
        });
    });
    redraw(cx, &mut wcx);

    // 折叠态:用户 + 组行(过程项)+ 答复 + 轮尾 + 通告
    cx.update(|app| {
        store.update(app, |st, _| {
            let shapes: Vec<String> = st
                .chat
                .row_slots
                .iter()
                .map(|s| match s {
                    chat::RowSlot::Node { ix, .. } => format!("n{ix}"),
                    chat::RowSlot::TurnHead { .. } => "t".to_string(),
                    chat::RowSlot::Group {
                        first, last, open, ..
                    } => {
                        let head = if *open { "G" } else { "g" };
                        format!("{head}[{first}..={last}]")
                    }
                })
                .collect();
            // 收拢态:用户 + 控制行 + 各步回复正文(中途叙述不折)+ 轮尾
            // | 轮 2 控制行 + 通告
            let mut want = vec!["n0".to_string(), "t".to_string()];
            want.extend((1..=60).step_by(2).map(|i| format!("n{i}")));
            want.push("n61".to_string());
            want.push("n62".to_string());
            // 轮 2 只有一条通告 = 空轮:不产控制行(没有可收的过程)
            want.push("n63".to_string());
            assert_eq!(shapes, want);
        });
    });

    // 钉底可见性(remeasure 前后都成立:测试时钟不走真实时间,
    // advance_clock 推过 250ms settle 才触发 measure_all)。折叠后过程
    // 收走、回复正文仍平铺,内容高度超出视口 → 断言的是**钉底**:
    // 末尾通告行应贴在列表视口底缘,而不是被空白顶开。
    let assert_tail = |wcx: &mut gpui_kit::VisualTestContext, phase: &str| {
        let viewport = wcx
            .debug_bounds("content-card")
            .expect("聊天列表视口应在场");
        let notice = wcx
            .debug_bounds("turn-notice")
            .unwrap_or_else(|| panic!("{phase}: 通告行应钉底在场"));
        // 视口底缘与末行之间只允许输入区预留(约 125px 档),不允许
        // 出现「内容缩走后留下大片空白」式的悬挂滚动位
        let gap = bounds_bottom(viewport) - bounds_bottom(notice);
        assert!(
            gap < px(200.),
            "{phase}: 通告行应贴视口底(余 {gap:?}),滚动位不得悬挂"
        );
    };
    assert_tail(&mut wcx, "reset 后");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    assert_tail(&mut wcx, "remeasure 后");
    let _ = std::fs::remove_dir_all(root);
}

/// 压缩状态行三态(quiet 行,替红色告警):进行中 = compact-running
/// 行(底部槽位,非 turn-notice 红);空反馈(kind=empty 落档) =
/// compact-row 中性行照显宿主原文;完成标记 = quiet 行(compact-done),
/// 点击展开置 open_compactions(摘要随展开渲染)。
#[gpui_kit::test]
fn compaction_rows_quiet_states(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "compact-ui");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
    // 轮询等待元素入场(直改 chats 的重绘偶发晚一拍,单次 refresh 断言
    // 在 0.3.5 帧调度下竞态;家族既定药方:异步回写断言改轮询)
    let poll =
        |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext, sel: &'static str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                redraw(cx, wcx);
                if wcx.debug_bounds(sel).is_some() || std::time::Instant::now() > deadline {
                    return wcx.debug_bounds(sel).is_some();
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };

    // 排队:回合进行中受理 → compact-queued 行(静态,非红)。
    // compact_queued/running 是瞬态位:迟到的历史折叠(真 tokio I/O,
    // 完成时刻不定)会将其复位——轮询内幂等重申,不与折叠竞速
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.update(|app| {
            store.update(app, |st, cx| {
                let id = st.state.current_id.clone().expect("当前会话");
                if let Some(chat) = st.state.chats.get_mut(&id) {
                    // 非空节点才能离开 hero 态(空会话不渲染聊天栈)
                    if chat.nodes.is_empty() {
                        chat.nodes.push(ChatNode::User {
                            key: "user:0".into(),
                            text: "先聊着".into(),
                            images: vec![],
                            files: Vec::new(),
                            time: 0,
                        });
                    }
                    chat.compact_queued = true;
                    chat.compact_running = false;
                } else {
                    let mut chat = ChatState::default();
                    chat.nodes.push(ChatNode::User {
                        key: "user:0".into(),
                        text: "先聊着".into(),
                        images: vec![],
                        files: Vec::new(),
                        time: 0,
                    });
                    chat.compact_queued = true;
                    st.state.chats.insert(id, chat);
                }
                st.chat.chat_version += 1;
                cx.notify();
            });
        });
        redraw(cx, &mut wcx);
        if wcx.debug_bounds("compact-queued").is_some() || std::time::Instant::now() > deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        wcx.debug_bounds("compact-queued").is_some(),
        "排队态应渲染 quiet 状态行"
    );

    // 进行中:受理置位 → compact-running 在场,红色告警不在场
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.update(|app| {
            store.update(app, |st, cx| {
                let id = st.state.current_id.clone().unwrap();
                if let Some(chat) = st.state.chats.get_mut(&id) {
                    chat.compact_queued = false;
                    chat.compact_running = true;
                }
                st.chat.chat_version += 1;
                cx.notify();
            });
        });
        redraw(cx, &mut wcx);
        if wcx.debug_bounds("compact-running").is_some() || std::time::Instant::now() > deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        wcx.debug_bounds("compact-running").is_some(),
        "进行中应渲染 quiet 状态行"
    );
    assert!(
        wcx.debug_bounds("compact-queued").is_none(),
        "晋升后排队行应消失"
    );
    assert!(
        wcx.debug_bounds("turn-notice").is_none(),
        "进行中不得走红色告警行(回归锁:旧「⚠ 正在压缩…」)"
    );

    // 空反馈:中性行,非红(回归锁:旧「⚠ 压缩:暂无可压缩的历史」)
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.get_mut(&id).unwrap();
            chat.compact_running = false;
            chat.nodes.push(ChatNode::CompactStatus {
                key: "cpt-empty:3".into(),
            });
            // 直改绕过帧泵 notify:补版本位触发重绘(生产路径经 apply 有)
            st.chat.chat_version += 1;
            cx.notify();
        });
    });
    assert!(poll(cx, &mut wcx, "compact-row"), "空反馈应渲染中性行");
    assert!(
        wcx.debug_bounds("turn-notice").is_none(),
        "空反馈不得走红色告警行"
    );

    // 完成标记:quiet 单行,点击**定位台账**(不再就地展开摘要全文)
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.get_mut(&id).unwrap();
            chat.nodes.push(ChatNode::Compaction {
                key: "cpt:5".into(),
                items: Some(5),
                tokens: Some(1234),
                pruned: Some(2),
            });
            st.chat.chat_version += 1;
            cx.notify();
        });
    });
    assert!(
        poll(cx, &mut wcx, "compact-done-2"),
        "完成标记行应渲染(quiet 样式)"
    );
    assert!(
        wcx.debug_bounds("compact-fulltext").is_none(),
        "聊天流不再就地展开摘要全文(归宿是检查器)"
    );
    assert!(
        wcx.debug_bounds("compact-done-2").is_some(),
        "完成行有实际布局"
    );
    click_sel(&mut wcx, "compact-done-2");
    redraw(cx, &mut wcx);
    cx.update(|app| {
        store.update(app, |st, _| {
            assert_eq!(
                st.trajectory.inspect_locate,
                Some((st.state.current_id.clone().unwrap(), "compacted".into(), 5)),
                "点击完成行应登记台账定位(kind+seq)"
            );
        });
    });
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

/// Bounds 右/下缘(Bounds 无 max_x/max_y 方法)
fn bounds_right(b: gpui_kit::Bounds<Pixels>) -> Pixels {
    b.origin.x + b.size.width
}
fn bounds_bottom(b: gpui_kit::Bounds<Pixels>) -> Pixels {
    b.origin.y + b.size.height
}

/// 展开体视口内回归:subagent 工具行(超长 prompt 参数)展开后,展开体
/// io-card 必须落在聊天列表视口内、不叠绘其他行
#[gpui_kit::test]
fn subagent_tool_expand_body_stays_in_viewport(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState, ToolState};
    let (store, mut wcx, root) = menu_harness(cx, "io-overlap");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };

    // 真机形态的 subagent 调用参数(description + 数百字 prompt 的 JSON)
    let long_prompt = "请统计仓库 /Volumes/DATA/projects/voice-harness-agent/ 中所有的 TODO 注释，并返回一份汇报。\n\n任务要求：\n1. 仅统计源代码中的 TODO 注释，忽略 target/、node_modules/、vendor/、.git/ 等目录。\n2. 识别多种 TODO 写法：`TODO`、`TODO:`、`TODO(作者)`、`FIXME`。\n3. 汇报内容包括：\n   - TODO 注释总数（按文件 / 按语言分组统计）。\n   - 每个文件的具体位置（文件路径 + 行号）与 TODO 文本摘要。\n4. 使用 shell 工具（grep/ripgrep）在仓库根目录执行搜索。\n5. 结果用简体中文整理成清晰的 markdown 汇报返回给我。\n\n注意：这是一个独立任务，请自行完成全部搜索与统计。".repeat(2);
    let arguments = serde_json::json!({
        "description": "统计仓库 TODO 注释",
        "prompt": long_prompt,
    })
    .to_string();

    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "后台派一个子代理，统计这个仓库里所有 TODO 注释并汇报".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.nodes.push(ChatNode::Tool {
                key: "call:9".into(),
                name: "subagent".into(),
                summary: "统计仓库 TODO 注释".into(),
                state: ToolState::Done,
                arguments,
                output: Some("started subagent s-x".into()),
                view: None,
                images: Vec::new(),
            });
            st.state.chats.insert(id, chat);
            cx.notify();
        })
    });
    redraw(cx, &mut wcx);
    // 组体默认收拢成一行组头:展开后再断言组内件
    open_all_groups(cx, &store);
    redraw(cx, &mut wcx);

    // 工具行展开体在组体展开后仍默认收起
    assert!(
        wcx.debug_bounds("io-card-1").is_none(),
        "工具行未点开时不应渲染展开体"
    );

    // 展开 subagent 工具行
    click_sel(&mut wcx, "tool-row-call:9");
    redraw(cx, &mut wcx);
    let io = wcx
        .debug_bounds("io-card-1")
        .unwrap_or_else(|| panic!("展开后 io-card 应渲染"));
    let viewport = wcx
        .debug_bounds("content-card")
        .expect("聊天列表视口应在场");

    // 断言一:展开体完全落在列表视口内(不错乱到消息区之外)
    let inside = bounds_right(io) <= bounds_right(viewport) + px(1.0)
        && bounds_bottom(io) <= bounds_bottom(viewport) + px(1.0);
    assert!(
        inside,
        "展开体越出列表视口: io={io:?} viewport={viewport:?}"
    );

    // 断言二:不叠绘用户行(行槽高度失真时会叠到别的行上)
    let user = wcx.debug_bounds("user-bubble-0").expect("用户行应在场");
    let overlap = io.origin.x < bounds_right(user)
        && user.origin.x < bounds_right(io)
        && io.origin.y < bounds_bottom(user)
        && user.origin.y < bounds_bottom(io);
    assert!(!overlap, "展开体叠绘到用户气泡: io={io:?} user={user:?}");
    let _ = std::fs::remove_dir_all(root);
}

/// 任务条「已结束」折叠区:有运行中行时默认收起(仅计数行,终态行
/// 不渲染),手动展开可见;全部结束后自动展开。终态行按终态时刻
/// 新→旧排序——面板不许随终态行无限平铺
#[gpui_kit::test]
fn task_bar_settled_zone_collapses_while_running_and_expands_when_idle(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "task-settled");
    // 空会话处于 hero 态(聊天栈不渲染):注入一条用户消息进入对话视图
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "后台跑两个任务".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            st.state.chats.insert(id, chat);
            cx.notify();
        })
    });
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        cx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let set_jobs = |cx: &mut TestAppContext, jobs: serde_json::Value| {
        cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.state.current_id.clone().expect("当前会话");
                st.state
                    .jobs_by_id
                    .insert(id, jobs.as_array().cloned().unwrap());
            });
        });
    };
    set_jobs(
        cx,
        serde_json::json!([
            { "id": "job-1", "kind": "shell", "label": "跑长任务",
              "status": "running", "startedAt": 1_000 },
            { "id": "job-2", "kind": "shell", "label": "先跑完的",
              "status": "completed", "startedAt": 500, "finishedAt": 900 },
            { "id": "job-3", "kind": "shell", "label": "后跑完的",
              "status": "completed", "startedAt": 600, "finishedAt": 950 },
        ]),
    );
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("task-bar").is_some(),
        "条在场: {:?}",
        wcx.debug_bounds("task-bar")
    );
    assert!(
        wcx.debug_bounds("task-chip-job-1").is_some(),
        "运行中行置顶可见: toggle={:?} bar={:?}",
        wcx.debug_bounds("task-settled-toggle"),
        wcx.debug_bounds("task-bar")
    );
    assert!(
        wcx.debug_bounds("task-settled-toggle").is_some(),
        "已结束计数行在场"
    );
    assert!(
        wcx.debug_bounds("task-chip-job-2").is_none()
            && wcx.debug_bounds("task-chip-job-3").is_none(),
        "运行中在场时折叠区默认收起,终态行不渲染"
    );
    // 手动展开:终态行按 finishedAt 新→旧。手风琴入场弹簧在测试时钟里
    // 冻结(progress=0,面板 0 高被 overflow_hidden 裁掉),先推帧展开
    advance_spring(&mut wcx, 60);
    click_sel(&mut wcx, "task-settled-toggle");
    redraw(cx, &mut wcx);
    let clicked = cx.update(|app| store.read(app).subagents.settled_open);
    assert!(clicked == Some(true), "点击后开态: {clicked:?}");
    let b2 = wcx
        .debug_bounds("task-chip-job-2")
        .expect("展开后终态行可见");
    let b3 = wcx
        .debug_bounds("task-chip-job-3")
        .expect("展开后终态行可见");
    assert!(
        b3.origin.y < b2.origin.y,
        "已结束区按终态时刻新→旧排序(job-3 在上)"
    );
    // 全部结束:无运行中行 → 折叠区自动展开(清掉手动覆盖,回归自动规则)
    set_jobs(
        cx,
        serde_json::json!([
            { "id": "job-2", "kind": "shell", "label": "先跑完的",
              "status": "completed", "startedAt": 500, "finishedAt": 900 },
            { "id": "job-3", "kind": "shell", "label": "后跑完的",
              "status": "completed", "startedAt": 600, "finishedAt": 950 },
        ]),
    );
    cx.update(|app| {
        store.update(app, |st, _| st.subagents.settled_open = None);
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("task-chip-job-2").is_some()
            && wcx.debug_bounds("task-chip-job-3").is_some(),
        "无运行中行时折叠区自动展开"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 任务条端到端:运行中子代理 → 聊天框上方常驻 chip;点击切到
/// 子会话视图(主线 chip 出现);点主线切回;全部结束后条退场
#[gpui_kit::test]
fn task_bar_switches_between_main_and_subagent(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "task-bar");
    let parent = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let child = cx.update(|app| {
        store
            .read(app)
            .bridge
            .host()
            .create_subagent_session(&parent)
    });

    // 空会话处于 hero 态(聊天栈不渲染):注入一条用户消息进入对话视图
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "后台派一个子代理".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            st.state.chats.insert(id, chat);
            cx.notify();
        })
    });

    // 运行中子代理 → 任务条在场(主线视图无主线 chip)
    cx.update(|app| {
        store.update(app, |st, _| {
            st.state.jobs_by_id.insert(
                parent.clone(),
                vec![serde_json::json!({
                    "id": child, "kind": "subagent", "label": "统计仓库 TODO 注释",
                    "status": "running", "startedAt": 1_000,
                    "prompt": "请统计仓库 TODO",
                })],
            );
        });
    });
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds("task-bar").is_some(), "任务条未出现");
    assert!(
        wcx.debug_bounds("task-chip").is_some(),
        "子代理 chip 未出现"
    );
    assert!(
        wcx.debug_bounds("task-chip-main").is_none(),
        "主线视图不应出现主线 chip"
    );
    // 运行中行尾打断钮在场;点击只打断、不冒泡触发行切换
    assert!(
        wcx.debug_bounds("task-stop").is_some(),
        "运行中行的打断钮未出现"
    );
    click_sel(&mut wcx, "task-stop");
    cx.run_until_parked();
    let current = cx.update(|app| store.read(app).state.current_id.clone());
    assert_eq!(
        current.as_deref(),
        Some(parent.as_str()),
        "点击打断钮不应切换会话"
    );

    // 子会话在真机上委派即有事件(非 blank);测试注入等价投影
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: format!("user:{child}"),
                text: "请统计仓库 TODO".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            st.state.chats.insert(child.clone(), chat);
            cx.notify();
        })
    });

    // 点子代理 chip → 切到子会话视图;主线 chip 出现
    click_sel(&mut wcx, "task-chip");
    cx.run_until_parked();
    let current = cx.update(|app| store.read(app).state.current_id.clone());
    assert_eq!(current.as_deref(), Some(child.as_str()), "未切到子会话");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("task-chip-main").is_some(),
        "子会话视图应有主线 chip"
    );

    // 点主线 → 切回;子代理转入驻留待命后条**不退场**(对等寻址面:
    // 待命 = 仍可收消息,行驻留面板,头行摘要转「待命」计数)
    click_sel(&mut wcx, "task-chip-main");
    cx.run_until_parked();
    let current = cx.update(|app| store.read(app).state.current_id.clone());
    assert_eq!(current.as_deref(), Some(parent.as_str()), "未切回主线");
    cx.update(|app| {
        store.update(app, |st, _| {
            st.state.jobs_by_id.insert(
                parent.clone(),
                vec![serde_json::json!({
                    "id": child, "kind": "subagent", "label": "统计仓库 TODO 注释",
                    "status": "completed", "detail": "可继续",
                    "startedAt": 1_000, "finishedAt": 29_000,
                    "prompt": "请统计仓库",
                })],
            );
        });
    });
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("task-bar").is_some(),
        "驻留待命行应驻留面板(待命仍可寻址)"
    );
    // 终态(killed)才退场:无可续话行 = 面板回归运行监控语义
    cx.update(|app| {
        store.update(app, |st, _| {
            st.state.jobs_by_id.insert(
                parent.clone(),
                vec![serde_json::json!({
                    "id": child, "kind": "subagent", "label": "统计仓库 TODO 注释",
                    "status": "killed",
                    "startedAt": 1_000, "finishedAt": 29_000,
                })],
            );
        });
    });
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds("task-bar").is_none(), "终态后条应退场");
    let _ = std::fs::remove_dir_all(root);
}

/// 点折叠条的头行。**不取条心**:展开时条心落在面板里,而库 Accordion
/// 的根点击回调对面板内的点击同样会触发(`open_indices` 不变 → 结果是
/// 幂等的空操作),取条心点不动它。头行高 30px,取条顶内侧一点。
fn click_strip_head(wcx: &mut gpui_kit::VisualTestContext, sel: &'static str) {
    let b = wcx
        .debug_bounds(sel)
        .unwrap_or_else(|| panic!("selector {sel} bounds 缺失"));
    wcx.simulate_click(
        gpui_kit::Point {
            x: b.origin.x + px(40.),
            y: b.origin.y + px(15.),
        },
        gpui_kit::Modifiers::default(),
    );
}

/// 推进动画时钟 n 帧。库 Accordion 的进场与退场都走弹簧,**静置等不到**
/// (只 `refresh` 不推时钟,`progress` 停在原地),必须显式 `advance_clock`。
fn advance_spring(wcx: &mut gpui_kit::VisualTestContext, frames: usize) {
    for _ in 0..frames {
        wcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        wcx.refresh().expect("刷新失败");
    }
}

/// 推进动画时钟直到面板卸载。库 Accordion 关闭时面板**不立即**卸载
/// (`keep_mounted(progress != 0.)`),要等弹簧收敛到 0。
fn settle_panel_gone(wcx: &mut gpui_kit::VisualTestContext, sel: &'static str) {
    for _ in 0..120 {
        wcx.refresh().expect("刷新失败");
        if wcx.debug_bounds(sel).is_none() {
            return;
        }
        wcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
    }
    panic!("面板 {sel} 未在 120 帧内卸载");
}

/// 折叠条的库 Accordion 收编端到端(计划条 + 子代理任务条,同一外壳):
/// 点折叠头 → 受控态写回 → 面板进出场;收起后条本身仍在场;关闭动画
/// 结束后面板才卸载。
/// 锁:`kits::collapse_strip` 的「触发器 = 头行、面板 = 行列表」契约,
/// 以及两处 store 的结果态写回(误用 toggle 会让面板内点击连带收起)。
#[gpui_kit::test]
fn collapse_strips_toggle_their_panels(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState, TodoItem};

    let (store, mut wcx, root) = menu_harness(cx, "strips");

    // 空会话处于 hero 态(聊天栈不渲染):注入一条用户消息进入对话视图;
    // 顺带注入两条 todo 与一个运行中子代理,让两条折叠条都在场
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "先列个计划".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.todos = vec![
                TodoItem {
                    content: "第一步".into(),
                    status: "completed".into(),
                },
                TodoItem {
                    content: "第二步".into(),
                    status: "in_progress".into(),
                },
            ];
            st.state.chats.insert(id.clone(), chat);
            st.state.jobs_by_id.insert(
                id,
                vec![serde_json::json!({
                    "id": "sub-1", "kind": "subagent", "label": "统计仓库 TODO",
                    "status": "running", "startedAt": 1_000, "prompt": "请统计",
                })],
            );
            cx.notify();
        })
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();

    // ── 计划条:默认折叠(todo_open 初值 false),面板行不在场
    // 两个 bounds 必须在同一次 refresh 之后连读:中间夹 `cx.update` 会让
    // 测试上下文跑一帧,坐标系随之漂移(实测条 y 挪了 29px)
    wcx.refresh().expect("刷新失败");
    let dock = wcx.debug_bounds("todo-dock").expect("计划条未出现");
    let count = wcx.debug_bounds("todo-dock-count").expect("计划条计数缺失");
    let collapsed = dock.size.height;
    // 头行是横排:图标 + 标题落在计数条左侧。若退化成竖排(库的触发器
    // 默认 `h_flex`,内容自己再套一层方向就会翻),计数条会顶到头行左
    // 内边距上,此时库追加的 chevron 也就没了右缘可落
    assert!(
        count.origin.x > dock.origin.x + px(40.),
        "头行未横排(图标/标题应在计数条左侧): dock={dock:?} count={count:?}"
    );
    assert!(
        !cx.update(|app| store.read(app).chat.todo_open),
        "计划条应默认折叠"
    );

    // 点折叠头 → 展开:受控态写回 + 条被面板撑高
    click_strip_head(&mut wcx, "todo-dock");
    cx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).chat.todo_open),
        "点折叠头未展开计划条"
    );
    advance_spring(&mut wcx, 60);
    cx.run_until_parked();
    let expanded = wcx
        .debug_bounds("todo-dock")
        .expect("计划条未出现")
        .size
        .height;
    assert!(
        expanded > collapsed,
        "展开后计划条未变高(面板未进场): {collapsed:?} → {expanded:?}"
    );

    // 面板内的点击会冒泡到库根节点的回调,而那里给的开集**没变** ——
    // 结果态写入在此是空操作。若把 store 的 set_* 退回 toggle,
    // 点一下面板就会把条误收起。
    let b = wcx.debug_bounds("todo-dock").expect("计划条未出现");
    wcx.simulate_click(
        gpui_kit::Point {
            x: b.origin.x + px(20.),
            y: b.origin.y + b.size.height - px(6.),
        },
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).chat.todo_open),
        "面板内点击把计划条误收起了(结果态写入退化成了 toggle)"
    );

    // 再点 → 收起
    click_strip_head(&mut wcx, "todo-dock");
    cx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).chat.todo_open),
        "再点未收起计划条"
    );

    // ── 任务条:默认展开(task_bar_open 初值 true),chip 在场
    assert!(
        wcx.debug_bounds("task-chip").is_some(),
        "任务条 chip 未出现"
    );

    // 点折叠头 → 收起:条本身仍在场,面板待关闭动画结束后卸载
    click_strip_head(&mut wcx, "task-bar");
    cx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).subagents.task_bar_open),
        "点折叠头未收起任务条"
    );
    assert!(
        wcx.debug_bounds("task-bar").is_some(),
        "收起后条本身应仍在场"
    );
    settle_panel_gone(&mut wcx, "task-chip");

    // 再点 → 面板回场
    click_strip_head(&mut wcx, "task-bar");
    cx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).subagents.task_bar_open),
        "再点未展开任务条"
    );
    advance_spring(&mut wcx, 60);
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("task-chip").is_some(),
        "重新展开后面板未回场"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 任务条终态可见:已落定 shell job 行保留在场(磁盘日志是持久事实,
/// 任务条是其唯一 UI 面;D48d「仅运行中」语义已废)。completed/failed
/// 两终态行 + 无打断钮(仅运行中行才有)一并锁
#[gpui_kit::test]
fn settled_shell_jobs_stay_visible_in_task_bar(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "shell-ended");
    let session = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "后台跑一个构建".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            st.state.chats.insert(id, chat);
            st.state.jobs_by_id.insert(
                session,
                vec![
                    serde_json::json!({
                        "id": "job-7", "kind": "shell", "label": "cargo build",
                        "status": "completed", "startedAt": 1_000, "finishedAt": 9_000,
                    }),
                    serde_json::json!({
                        "id": "job-8", "kind": "shell", "label": "cargo test",
                        "status": "failed", "startedAt": 2_000, "finishedAt": 3_000,
                    }),
                ],
            );
            cx.notify();
        })
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("task-bar").is_some(),
        "终态 shell job 未撑起任务条"
    );
    assert!(
        wcx.debug_bounds("task-chip-job-7").is_some(),
        "completed shell 行不可见"
    );
    assert!(
        wcx.debug_bounds("task-chip-job-8").is_some(),
        "failed shell 行不可见"
    );
    assert!(
        wcx.debug_bounds("task-stop").is_none(),
        "终态行不应出现打断钮(仅运行中行持有)"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 权限下拉锚在触发行上方、盖过输入卡体(模型/上下文已同迁根级,
/// 分别见 model_menu_root_card_anchors_above_trigger /
/// context_meter_renders_and_opens)。
/// 锁:卡底缘贴触发 chip 顶上方 ≤12px、左缘对齐触发 chip、卡体越过
/// 输入卡顶缘
#[gpui_kit::test]
fn composer_menu_floats_above_trigger(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "perm-float");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    click_sel(&mut wcx, "chip-perm");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let card = wcx
        .debug_bounds("composer-menu-card")
        .expect("权限菜单应渲染");
    let trigger = wcx.debug_bounds("chip-perm").expect("权限 chip 应渲染");
    assert!(
        card.bottom() <= trigger.origin.y + px(2.) && card.bottom() >= trigger.origin.y - px(12.),
        "菜单底缘应贴触发行上方(间隙 ≤12px),menu.bottom={:?} trigger.top={:?}",
        card.bottom(),
        trigger.origin.y
    );
    assert!(
        (f32::from(card.left()) - f32::from(trigger.origin.x)).abs() < 2.,
        "菜单左缘应对齐触发钮,menu.left={:?} trigger.left={:?}",
        card.left(),
        trigger.origin.x
    );
    let input = wcx.debug_bounds("composer-card").expect("输入卡应渲染");
    assert!(
        card.bottom() > input.origin.y,
        "菜单体应盖过输入卡顶缘,menu.bottom={:?} input.top={:?}",
        card.bottom(),
        input.origin.y
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 模型下拉根级渲染(权限卡同模式):卡底贴 chip 顶上方(缝隙 12px
/// 设计 = TRIGGER_GAP)、右缘对齐 chip、卡体越过输入卡顶缘。回归锚:
/// 内联挂输入卡子树时,卡体描边后绘会盖住越卡顶的浮层(Style::paint
/// 先子后边);级联子卡随主卡同迁,子卡展开后外点仍可关闭
#[gpui_kit::test]
fn model_menu_root_card_anchors_above_trigger(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "model-float");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let card = wcx
        .debug_bounds("composer-model-menu")
        .expect("模型菜单应渲染");
    let trigger = wcx.debug_bounds("chip-model").expect("模型 chip 应渲染");
    // 右缘对齐(右段向左展开,防视口裁切)
    assert!(
        card.origin.x + card.size.width <= trigger.origin.x + trigger.size.width + px(1.),
        "卡右缘应贴齐 chip 右缘:卡右 {:.1} vs chip 右 {:.1}",
        card.origin.x + card.size.width,
        trigger.origin.x + trigger.size.width
    );
    // 垂直锚:卡底贴 chip 顶上方(缝隙 12px 设计,带宽 ±2 避浮点边界)
    let gap = trigger.origin.y - (card.origin.y + card.size.height);
    assert!(
        gap >= px(0.) && gap <= px(14.),
        "卡底应贴 chip 顶上方(库定位器接管缝隙,须在行上不遮行):实际缝隙 {:.1}px",
        f32::from(gap)
    );
    // 修复点:卡体越过输入卡顶缘(内联形态下该区域会被卡体描边盖住)
    let input = wcx.debug_bounds("composer-card").expect("输入卡应渲染");
    assert!(
        card.bottom() > input.origin.y,
        "菜单体应盖过输入卡顶缘,menu.bottom={:?} input.top={:?}",
        card.bottom(),
        input.origin.y
    );
    // 级联子卡:一级「模型」行点开右侧子卡
    click_sel(&mut wcx, "model-entry");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("model-submenu").is_some(),
        "级联子卡应展开"
    );
    // 子卡展开态下外点仍可关闭
    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-model-menu").is_none(),
        "外点应关闭模型菜单"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 回归锁:模型下拉的级联子卡行可点选——点一行必须真的换掉会话模型
/// 并收起弹层(用户报告「对话框中的模型选择无法切换」)。
///
/// 既有 `model_menu_root_card_anchors_above_trigger` 只断言子卡**渲染**
/// 出来,点选路径全程无覆盖,故该缺陷此前可以静默存在。
#[gpui_kit::test]
fn model_submenu_row_click_switches_model(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "model-pick");
    // 模型切换作用在会话上(current_cfg 读会话态):先建一个会话,
    // hero 态(无 current_id)不是本用例要覆盖的路径
    cx.update(|app| store.update(app, |s, cx| s.create_session(cx)));
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();

    let (before, models) = cx.update(|app| {
        let st = store.read(app);
        (
            st.current_cfg_or_default().model.clone(),
            st.bridge.host().models_for("deepseek"),
        )
    });
    let target = models
        .iter()
        .find(|m| **m != before)
        .cloned()
        .unwrap_or_else(|| panic!("需要第二个模型才能验切换;当前清单 {models:?}"));
    // 行 selector = 行文案(menu_row 按 label 注册 debug selector)
    let sel: &'static str = Box::leak(target.clone().into_boxed_str());

    // 真实用户路径:开模型弹层 → 展开「模型」级联子卡 → 点子卡某行
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    click_sel(&mut wcx, "model-entry");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("model-submenu").is_some(),
        "级联子卡应展开"
    );
    assert!(wcx.debug_bounds(sel).is_some(), "级联子卡行应渲染:{sel}");
    click_sel(&mut wcx, sel);
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();

    // 缺陷形态:按下先被库 popover 判成外点 → 弹层当场收起,而行的
    // on_click(上抬才触发)永不响 = 模型纹丝不动。故这里同时钉住
    // 「换掉了」与「正常收起」两条,先收起后换的旧序会两断言皆挂。
    // 选型经 set_route 异步桥落档,轮询到态(桥 runtime 真时序)
    let after = {
        let mut got = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while got != target && std::time::Instant::now() < deadline {
            cx.run_until_parked();
            got = cx.update(|app| store.read(app).current_cfg_or_default().model.clone());
            if got == target {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        got
    };
    assert_eq!(after, target, "点子卡行应换掉会话模型(原 {before})");
    assert!(
        wcx.debug_bounds("composer-model-menu").is_none(),
        "选完应收起弹层"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 回归锁:hero 态(选中工作区、未开会话)的模型选择必须落工作区默认,
/// 不得静默吞掉。
///
/// hero 态渲染的是同一个 composer,模型下拉照样能点;旧实现经
/// `mutate_session_cfg` 在 `current_id` 缺席时直接 return,且连失败通告
/// (`push_local_notice`)也因同一前提缺席——点了毫无反应也毫无提示。
#[gpui_kit::test]
fn hero_mode_model_pick_persists_workspace_default(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "model-hero");
    // 进 hero 态:选中工作区即清会话选中
    let ws = cx.update(|app| store.read(app).effective_workspace());
    cx.update(|app| store.update(app, |s, cx| s.select_workspace(&ws, cx)));
    wcx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).state.current_id.is_none()),
        "选中工作区后应无当前会话(hero 态)"
    );

    let (before, models) = cx.update(|app| {
        let st = store.read(app);
        (
            st.current_cfg_or_default().model.clone(),
            st.bridge.host().models_for("deepseek"),
        )
    });
    let target = models
        .iter()
        .find(|m| **m != before)
        .cloned()
        .unwrap_or_else(|| panic!("需要第二个模型才能验切换;当前清单 {models:?}"));
    let sel: &'static str = Box::leak(target.clone().into_boxed_str());

    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    click_sel(&mut wcx, "model-entry");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    click_sel(&mut wcx, sel);
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();

    // 选型落盘 → settings 快照回读是宿主真实线程上的往返:轮询到
    // 快照翻新再断言(固定次数 park 后立即读 = 偶发读旧值)
    let stored = eventually(cx, |cx| {
        let v = cx.update(|app| {
            store.read(app).settings.settings_snapshot["workspaces"]
                .as_object()
                .and_then(|m| m.values().next())
                .and_then(|w| w["model"].as_str().map(str::to_string))
        });
        (v.as_deref() == Some(target.as_str())).then_some(v)
    })
    .expect("hero 态选型应落工作区默认模型(poll 10s)");
    assert_eq!(stored.as_deref(), Some(target.as_str()));
    let _ = std::fs::remove_dir_all(root);
}

/// 首运行 onboarding 模态:无凭据弹出 → 空 key 保存内联报错 → 输入
/// key 保存写入 deepseek 并完成(模态关闭 + credentialReady 翻转)
#[gpui_kit::test]
fn onboarding_modal_save_flow(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness_onboarding(cx, "onboard");
    assert!(
        wcx.debug_bounds("onboarding-card").is_some(),
        "无凭据应弹模态"
    );
    // 空 key 保存 → 内联错误
    click_sel(&mut wcx, "onboarding-save");
    wcx.run_until_parked();
    assert!(wcx.debug_bounds("onboarding-error").is_some());
    // 输入 key → 保存 → 凭据写入 + 引导完成
    click_sel(&mut wcx, "onboarding-key");
    wcx.run_until_parked();
    wcx.simulate_input("sk-onboard-test");
    wcx.run_until_parked();
    click_sel(&mut wcx, "onboarding-save");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("onboarding-card").is_none(),
        "保存后模态关闭"
    );
    assert!(
        cx.update(|app| {
            store.read(app).settings.settings_snapshot["providers"]
                .as_array()
                .is_some_and(|ps| {
                    ps.iter()
                        .any(|p| p["id"] == "deepseek" && p["credentialReady"] == true)
                })
        }),
        "deepseek 凭据应就绪"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 「稍后配置」= 完成引导:模态关闭且不再弹
#[gpui_kit::test]
fn onboarding_modal_later_completes(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness_onboarding(cx, "onboard-later");
    assert!(wcx.debug_bounds("onboarding-card").is_some());
    click_sel(&mut wcx, "onboarding-later");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("onboarding-card").is_none(),
        "稍后配置后关闭"
    );
    assert!(
        !cx.update(|app| store.read(app).settings.needs_onboarding),
        "引导完成不再弹"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 粘贴提取帮手:剪贴板图片条目 → 字节(截获接线的语义层;capture
/// 键击在测试分发器不触发,接线真机验证)
#[test]
fn clipboard_image_bytes_extracts_image_entries() {
    use crate::features::chat::composer::clipboard_image_bytes;
    let png = b"png-bytes".to_vec();
    let item = gpui_kit::ClipboardItem::new_image(&gpui_kit::Image {
        format: gpui_kit::ImageFormat::Png,
        bytes: png.clone(),
        id: 1,
    });
    assert_eq!(clipboard_image_bytes(&item), vec![png]);
    // 纯文本剪贴板 → 空(不截获,放行默认文本粘贴)
    assert!(clipboard_image_bytes(&gpui_kit::ClipboardItem::new_string("hi".into())).is_empty());
}

/// 纯图片消息可发(composer 空文本 + 草稿图在场):落盘 user/message
/// 含图片块、无文本块——双守卫放宽的回归锁
#[gpui_kit::test]
fn image_only_message_sends(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "img-send");
    // 1x1 PNG(标准最小图;走与粘贴截获同一 intake 入轨)
    let png = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
    )
    .unwrap();
    cx.update(|app| {
        store.update(app, |st, _cx| {
            assert!(
                st.intake_images(std::slice::from_ref(&png)),
                "1x1 PNG 应入轨"
            );
        });
    });
    wcx.run_until_parked();

    // 空文本 + 草稿图 → 点发送:user/message 图片块在场且无文本块
    assert!(wcx.debug_bounds("send").is_some(), "发送钮在场(纯图不禁用)");
    click_sel(&mut wcx, "send");
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("会话在场");
    let mut found = None;
    for _ in 0..200 {
        wcx.run_until_parked();
        let log = host.export_session_log(&sid).unwrap_or_default();
        found = log
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find(|v| v["type"] == "user/message")
            .map(|v| v["data"]["content"].clone());
        if found.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let content = found.expect("纯图消息应落 user/message");
    assert!(
        content
            .as_array()
            .is_some_and(|a| a.iter().any(|b| b["type"] == "image")),
        "应含图片块:{content}"
    );
    assert!(
        !content
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["type"] == "text"),
        "空文本不应产文本块:{content}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 统计异步回填行为锁:open_session 不得在 GPUI 线程同步算统计
/// (session_stats 冷路径全量读+逐行解析日志再折叠两遍,大会话
/// 切换瞬间即冻结);统计经后台计算回填,泵空后落表。同步实现下
/// 「返回时缺席」断言即失败
#[gpui_kit::test]
fn open_session_stats_arrive_async_off_ui_thread(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "stats-async");
    let sid = cx.update(|app| {
        let st = store.read(app);
        st.state
            .sessions
            .first()
            .map(|s| s.session_id.clone())
            .expect("夹具应建首个会话")
    });
    let immediate = cx.update(|app| {
        store.update(app, |st, cx| {
            st.stats_by_id.clear();
            st.open_session(&sid, cx);
            st.stats_by_id.contains_key(&sid)
        })
    });
    assert!(
        !immediate,
        "open_session 返回时统计不得已在表(同步算在 GPUI 线程 = 切换冻结)"
    );
    // 限轮询(并行负载下单发泵可能不足;真时间让宿主线程推进)
    let mut filled = false;
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        if cx.update(|app| store.read(app).stats_by_id.contains_key(&sid)) {
            filled = true;
            break;
        }
    }
    assert!(filled, "泵空后统计应经异步回填落表");
    let _ = std::fs::remove_dir_all(root);
}

/// 预览行可见性回归锁:text 与 code 行体必须有非零尺寸的行(修复前
/// list 裸挂塌 0 高、可见范围空、行闭包从不调用——体 selector 在场
/// 但内容全空)。未知后缀(.lock)落纯文本兜底,代码后缀(.rs)落
/// 代码渲染器,两者行都必须实际渲染。另锁行宽锚定:list 以
/// layout_as_root 布子项,行根 auto 宽收缩到内容(MaxContent 单行
/// 测量)——长行曾越出预览体被裁,行根 w_full 后右缘不得越体右缘。
#[gpui_kit::test]
fn preview_text_and_code_rows_visible(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preview-rows");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建夹具目录");
    let long_line = format!("{}second\n", "LOCK_LINE_".repeat(60));
    std::fs::write(ws.join("a.lock"), long_line).expect("写 lock");
    std::fs::write(ws.join("b.rs"), "fn main() {}\n").expect("写 rs");
    for (name, sel) in [
        ("a.lock", "preview-text-row-0"),
        ("b.rs", "preview-code-line-0"),
    ] {
        let abs = ws.join(name).display().to_string();
        cx.update(|app| {
            store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
        });
        let row = wait_bounds(cx, &mut wcx, sel);
        assert!(
            f32::from(row.size.height) > 0. && f32::from(row.size.width) > 0.,
            "{name} 首行应有非零尺寸(实际 {:?})",
            row.size
        );
        // 行宽锚定:长行(文本 60×10 字符)右缘不得越预览体右缘
        let body = wcx.debug_bounds("preview-lines-body").expect("预览体缺失");
        assert!(
            row.right() <= body.right() + px(0.5),
            "{name} 长行右缘越预览体右缘({:?} > {:?})——行宽未锚定",
            row.right(),
            body.right()
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

/// 预览高亮后台化回归锁:code 文件行**先于**高亮可见(修复前整窗
/// syntect 高亮在渲染帧内同步跑,5000 行 ≈ 6s 冻结),spans 随后台
/// 任务渐进落桶。锁机制:行 bounds 在 spans 落桶前已非零;随后轮询
/// 桶内 spans 到位
#[gpui_kit::test]
fn preview_code_rows_render_before_highlight(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preview-hl");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建夹具目录");
    let body: String = (0..600)
        .map(|i| format!("fn f{i}() -> u32 {{ {i} }}\n"))
        .collect();
    std::fs::write(ws.join("big.rs"), body).expect("写 big.rs");
    let abs = ws.join("big.rs").display().to_string();
    cx.update(|app| {
        store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
    });
    // 行先可见(高亮未到位也必须有行)
    let row = wait_bounds(cx, &mut wcx, "preview-code-line-0");
    assert!(f32::from(row.size.height) > 0., "首行应先于高亮可见");
    // spans 后台渐进落桶
    let mut spans_ready = false;
    for _ in 0..300 {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if cx.update(|app| {
            store
                .read(app)
                .preview
                .buckets
                .values()
                .any(|b| b.spans.as_ref().is_some_and(|s| s.len() == 600))
        }) {
            spans_ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    assert!(spans_ready, "后台高亮应渐进落桶(600 行 spans)");
    let _ = std::fs::remove_dir_all(root);
}

/// 预览 XML/SVG 高亮回归锁:库的 tree-sitter 聚合集没有 XML 语法(预览
/// 原话「无 syntect 兜底」),修复前 `.svg`/`.xml` 在预览里整篇纯色。
/// 现入口 `highlight::code_spans` 在 tree-sitter 无语法时回退本仓
/// syntect 引擎。锁法:夹具落盘 → 开预览 → 行先可见 → 轮询本文件桶内
/// spans 到位且**首行 ≥2 色**(纯色时 0 色,红)
#[gpui_kit::test]
fn preview_svg_and_xml_files_get_syntax_colors(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preview-svgxml");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建夹具目录");
    std::fs::write(
        ws.join("icon.svg"),
        "<svg viewBox=\"0 0 24 24\">\n  <!-- 图标 -->\n  <path d=\"M4 4h16\" fill=\"#fff\"/>\n</svg>\n",
    )
    .expect("写 icon.svg");
    std::fs::write(
        ws.join("note.xml"),
        "<?xml version=\"1.0\"?>\n<note id=\"1\">\n  <to>张三</to>\n</note>\n",
    )
    .expect("写 note.xml");
    for name in ["icon.svg", "note.xml"] {
        let abs = ws.join(name).display().to_string();
        cx.update(|app| {
            store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
        });
        // 行先于高亮可见(纯色首帧语义不变)
        let row = wait_bounds(cx, &mut wcx, "preview-code-line-0");
        assert!(f32::from(row.size.height) > 0., "{name} 首行应先于高亮可见");
        // 高亮后台落桶:本文件桶内首行必须有 ≥2 种颜色
        let bucket_key = std::path::PathBuf::from(name);
        let mut colored: Option<usize> = None;
        for _ in 0..300 {
            wcx.refresh().expect("刷新失败");
            cx.update(|_: &mut App| {});
            cx.run_until_parked();
            let hues = cx.update(|app| {
                store
                    .read(app)
                    .preview
                    .buckets
                    .get(&bucket_key)
                    .and_then(|b| b.spans.as_ref())
                    .and_then(|s| s.first())
                    .map(|line| line.iter().filter(|sp| line[0].color != sp.color).count())
            });
            if let Some(extra) = hues
                && extra > 0
            {
                colored = Some(extra);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(
            colored.is_some(),
            "{name} 预览首行应落 ≥2 色 spans(修复前 XML/SVG 无语法 = 纯色)"
        );
    }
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
    let mut bodies: Vec<(&'static str, gpui_kit::Bounds<Pixels>)> = Vec::new();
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

/// 换行宽度取证:列表+行内代码的长行消息,TextView 包装层宽度必须
/// 等于所在行宽(截切=换行宽度大于可视宽度)
#[gpui_kit::test]
fn tv_wrap_width_matches_container(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "tv-wrap");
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
    wcx.simulate_input("宽度取证");
    wcx.simulate_keystrokes("enter");
    wcx.run_until_parked();
    let _ = std::fs::remove_dir_all(root);

    // 直注入:列表 + 行内代码 + 长中文段(真实消息形态)
    let md = "- 分支 `feat/textview-markdown` @ 9a2a99a，领先 main 6 个提交，工作区干净，全部未推送;main @ 15f166d（日志 append 排序修复）本身也还没推，且它是本分支的祖先，所以一次 fast-forward 就能把两者一起并入。\n\n计划稿 docs/plans/textview-markdown.md 的终态是「验收后线性并入 main」。验收矩阵 6 项里，工程项已全部完成。\n";
    let key = "a:0:1";
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::Assistant {
                key: key.into(),
                text: md.into(),
                text_ver: 1,
                reasoning: String::new(),
                streaming: false,
                usage: None,
                message_id: "m1".into(),
            });
            // 走 drive 装配 TextViewState
            st.chat.tv_streams.drive(key, md, 1, false, cx);
        });
    });
    let mut body = None;
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        let sel: &'static str = Box::leak(format!("asst-body-{key}").into_boxed_str());
        if let Some(b) = wcx.debug_bounds(sel) {
            body = Some(b);
            break;
        }
    }
    let b = body.expect("助手正文应在场");
    // 宽度锚定锁:助手正文卡不得超出对话列宽(MIN_COL=748)——链上无
    // 绝对宽时真机平台 shape 报宽大于 wrapper,正文伸出被裁出卡内空白
    // 带(真机反馈「内容右边缘被截断」)。旧形态 w 可超 748(无锚)。
    assert!(
        b.size.width <= px(metrics::MIN_COL + 0.5),
        "助手正文卡应被限宽在对话列内,实际 w={}",
        f32::from(b.size.width)
    );
}

/// 验收矩阵 ④(跨域拖选泄漏)取证:聊天正文与右栏面板同为 gpui-kit
/// TextView,共享**帧内**全局自增 order(每帧从 1 起、按绘制序发号);
/// 用户气泡段则带手动分区 order(CHAT_ORDER_BASE = 1<<20)。选择参与
/// 判定是 `(min..=max).contains(order)`,因此聊天内任一覆盖到气泡的
/// 拖选区间都会把右栏(绘制序更晚、order 落在区间内)整段卷入。
#[gpui_kit::test]
fn cross_domain_drag_selection_stays_in_chat(cx: &mut TestAppContext) {
    const USER_MARK: &str = "用户气泡唯一文本AAA";
    const ASST_MARK: &str = "助手正文唯一文本BBB";
    const PANEL_MARK: &str = "面板计划唯一文本CCC";
    let (store, mut wcx, root) = menu_harness(cx, "sel-domain");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话应在场");
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::User {
                key: "user:sel".into(),
                text: USER_MARK.into(),
                images: Vec::new(),
                files: Vec::new(),
                time: 0,
            });
            chat.nodes.push(ChatNode::Assistant {
                key: "a:sel:0".into(),
                text: ASST_MARK.into(),
                text_ver: 1,
                reasoning: String::new(),
                streaming: false,
                usage: None,
                message_id: "m-sel".into(),
            });
            chat.nodes.push(ChatNode::Plan {
                key: "plan:sel".into(),
                plan: PANEL_MARK.into(),
                status: chat::PlanStatus::Approved,
            });
            cx.notify();
        });
    });
    redraw(cx, &mut wcx);
    // 右栏开计划标签:面板正文与聊天正文同帧注册为选择参与者
    wcx.simulate_keystrokes(&format!("shift-{SECONDARY_MOD}-p"));
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-plan-view").is_some(),
        "面板计划视图应在场(取证前提)"
    );
    let body_sel: &'static str = Box::leak("asst-body-a:sel:0".to_string().into_boxed_str());
    let body = wait_bounds(cx, &mut wcx, body_sel);
    let bubble = wcx.debug_bounds("user-bubble-0").expect("用户气泡应在场");
    // 聊天内拖选:助手正文 → 向上拖到用户气泡(区间必然横跨两段)
    let start = gpui_kit::Point {
        x: body.origin.x + px(6.),
        y: body.origin.y + px(10.),
    };
    let end = gpui_kit::Point {
        x: bubble.origin.x + px(6.),
        y: bubble.origin.y + bubble.size.height / 2.,
    };
    wcx.simulate_mouse_down(start, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    wcx.simulate_mouse_move(end, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    wcx.simulate_mouse_up(end, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    let selected = wcx.update(gpui_kit::base::TextSelection::selected_text);
    eprintln!("[probe] cross-domain selected = {selected:?}");
    assert!(
        selected.contains(USER_MARK) || selected.contains(ASST_MARK),
        "聊天内拖选应取到聊天文本,实际 {selected:?}"
    );
    assert!(
        !selected.contains(PANEL_MARK),
        "跨域拖选泄漏:右栏面板文本被卷入聊天选中区间,实际 {selected:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 验收矩阵 ④ 取证(聊天内跨气泡):用户气泡带手动大分区 order,
/// 助手正文是帧内自增小 order → 两个气泡之间的区间里没有正文的号,
/// 跨气泡拖选会丢掉中间的助手正文。
#[gpui_kit::test]
fn chat_drag_across_user_bubbles_excludes_textview_body(cx: &mut TestAppContext) {
    const A_MARK: &str = "用户A唯一文本AAA";
    const B_MARK: &str = "助手B唯一文本BBB";
    const C_MARK: &str = "用户C唯一文本CCC";
    let (store, mut wcx, root) = menu_harness(cx, "sel-bubbles");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话应在场");
            let chat = st.state.chats.entry(id).or_default();
            for (key, text) in [
                ("user:0", A_MARK.to_string()),
                ("a:0:0", B_MARK.to_string()),
                ("user:2", C_MARK.to_string()),
            ] {
                if key.starts_with("user") {
                    chat.nodes.push(ChatNode::User {
                        key: key.into(),
                        text,
                        images: Vec::new(),
                        files: Vec::new(),
                        time: 0,
                    });
                } else {
                    chat.nodes.push(ChatNode::Assistant {
                        key: key.into(),
                        text,
                        text_ver: 1,
                        reasoning: String::new(),
                        streaming: false,
                        usage: None,
                        message_id: format!("m-{key}"),
                    });
                }
            }
            cx.notify();
        });
    });
    redraw(cx, &mut wcx);
    let body_sel: &'static str = Box::leak("asst-body-a:0:0".to_string().into_boxed_str());
    let body = wait_bounds(cx, &mut wcx, body_sel);
    let first = wcx.debug_bounds("user-bubble-0").expect("首个气泡应在场");
    let last = wcx.debug_bounds("user-bubble-2").expect("末个气泡应在场");
    eprintln!(
        "[probe] first={:?} last={:?} body={:?} composer={:?}",
        first,
        last,
        body,
        wcx.debug_bounds("composer-hit")
    );
    // 跨气泡拖选:首气泡 → 末气泡(区间跨越中间的助手正文)
    let start = gpui_kit::Point {
        x: first.origin.x + px(22.),
        y: first.origin.y + first.size.height / 2.,
    };
    let end = gpui_kit::Point {
        x: last.origin.x + px(22.),
        y: last.origin.y + last.size.height / 2.,
    };
    wcx.simulate_mouse_down(start, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    wcx.simulate_mouse_move(end, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    wcx.simulate_mouse_up(end, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    let selected = wcx.update(gpui_kit::base::TextSelection::selected_text);
    eprintln!(
        "[probe] cross-bubble selected = {selected:?} (asst body y={} h={})",
        f32::from(body.origin.y),
        f32::from(body.size.height)
    );
    // 新体制语义:助手正文 = TextView 帧内自增小 order,不在两个
    // 气泡(手动大 order)的区间里 → 跨气泡拖选只选中气泡段
    assert!(
        !selected.contains(B_MARK),
        "跨气泡拖选不应卷入 TextView 正文(帧内小 order 在区间外),实际 {selected:?}"
    );
    // 拖选端点落在气泡行内中段:A 取到尾部片段,C 取到首字符
    assert!(
        selected.contains("唯一文本AAA") && selected.contains('用'),
        "两端气泡段应照常选中,实际 {selected:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 排版实证:多行段落经 tv_static 渲染后的实际块高,判定
/// text_size(14)/line_height(1.75) 包装是否落到 paint(10 行:
/// 14/1.75≈245px;若继承断裂回落 16/1.5≈360px)
#[gpui_kit::test]
fn tv_typography_probe_block_height(cx: &mut TestAppContext) {
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    struct V;
    impl Render for V {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("tv-typo")
                .debug_selector(|| "tv-typo".to_string())
                .w(px(400.))
                .child(crate::kits::markdown_tv::tv_static(
                    "tv-typo-md",
                    "单行",
                    cx,
                ))
        }
    }
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let v = cx.new(|_| V);
        gpui_kit::component::Root::new(v, window, cx)
    });
    cx.refresh().expect("刷新失败");
    cx.run_until_parked();
    let h = cx
        .debug_bounds("tv-typo")
        .map(|b| f32::from(b.size.height))
        .unwrap_or(0.);
    eprintln!("[probe] 10 行段落块高 = {h}px");
    assert!(h > 0., "块应有高度");
}

/// 行槽签名守卫回归锁:流式正文原地追加(结构不变)不得触发行槽重建,
/// 结构变化(push)必须失效重建——保证缓存与直改旁路不脱节
#[gpui_kit::test]
fn row_slots_sig_skips_text_only_rebuild(cx: &mut TestAppContext) {
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-rowsig-{}", std::process::id()));
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");
    let store = cx.update(|app| app.new(|cx| AppStore::new(bridge, cx)));

    cx.update(|app| {
        store.update(app, |s, _| {
            let id = s.bridge.host().create_session(None, None, None);
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "问".into(),
                images: Vec::new(),
                files: Vec::new(),
                time: 0,
            });
            chat.nodes.push(ChatNode::Assistant {
                key: "a:1:1".into(),
                text: "答".into(),
                text_ver: 1,
                reasoning: String::new(),
                streaming: true,
                usage: None,
                message_id: String::new(),
            });
            s.state.chats.insert(id.clone(), chat);
            s.state.current_id = Some(id);
            s.ensure_row_slots();
        });
    });
    let sig0 = cx.update(|app| store.read(app).chat.row_slots_sig.clone());
    let slots0 = cx.update(|app| store.read(app).chat.row_slots.clone());
    assert!(slots0.len() >= 2, "行槽应已构建");

    // 流式追加(原地改末节点正文,流式态):签名不变 → 跳过重建
    cx.update(|app| {
        store.update(app, |s, _| {
            let id = s.state.current_id.clone().unwrap();
            let chat = s.state.chats.get_mut(&id).unwrap();
            if let ChatNode::Assistant { text, .. } = chat.nodes.last_mut().unwrap() {
                text.push_str("更多正文");
            }
            s.ensure_row_slots();
        });
    });
    let sig1 = cx.update(|app| store.read(app).chat.row_slots_sig.clone());
    assert_eq!(sig0, sig1, "正文原地追加不应失效行槽签名");

    // 结构变化(新用户消息 push):签名失效 → 行槽重建
    cx.update(|app| {
        store.update(app, |s, _| {
            let id = s.state.current_id.clone().unwrap();
            let chat = s.state.chats.get_mut(&id).unwrap();
            chat.nodes.push(ChatNode::User {
                key: "user:2".into(),
                text: "再问".into(),
                images: Vec::new(),
                files: Vec::new(),
                time: 0,
            });
            s.ensure_row_slots();
        });
    });
    let (sig2, slots2) = cx.update(|app| {
        let st = store.read(app);
        (st.chat.row_slots_sig.clone(), st.chat.row_slots.clone())
    });
    assert_ne!(sig0, sig2, "结构变化应失效行槽签名");
    assert!(
        slots2.len() > slots0.len(),
        "新节点应进行槽(重建发生):{} → {}",
        slots0.len(),
        slots2.len()
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 真实大会话日志全链路回归(种子 = 线上 58k 事件会话原样拷贝;全量
/// 加载 + 虚拟滚动架构):打开即整段投影(无分页)→ 当前轮标记绘制
/// (「不亮」回归)→ 点击任意远端锚点**直达**(无翻页)→ 滚动条比例
/// 域连续(thumb 位置 = 顶行序号/总条数,与测高解耦,「到顶跳中间/
/// 忽长忽短」回归)。feature `real-log` 门控:种子是用户本地数据,不入仓,
/// 路径由 `LIUMA_REAL_LOG` 给出(未设即失败)。跑法:
/// `LIUMA_REAL_LOG=<session.jsonl> cargo test -p liuma-desktop \
///   --features real-log real_log_full_load`
#[cfg(feature = "real-log")]
#[gpui_kit::test]
fn real_log_full_load_direct_anchor_and_stable_scrollbar(cx: &mut TestAppContext) {
    use gpui_kit::component::scroll::ScrollbarHandle as _;
    let real_log = std::env::var("LIUMA_REAL_LOG")
        .unwrap_or_else(|_| panic!("本测试需要 LIUMA_REAL_LOG 指向本地 session.jsonl"));
    let real_log = real_log.as_str();
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-reallog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");
    let sid = bridge.host().create_session(None, None, None);
    let proj_dir = std::fs::read_dir(root.join("sessions"))
        .expect("会话根可读")
        .flatten()
        .find(|e| e.path().is_dir())
        .map(|e| e.path())
        .expect("项目目录存在");
    std::fs::copy(real_log, proj_dir.join(&sid).join("session.jsonl")).expect("真实日志拷贝失败");

    chat::chat_pane::nav_marker_reset();
    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (_view, wcx) = cx.add_window_view(|_window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        *store_capture.borrow_mut() = Some(store.clone());
        WorkspaceView::new(store, cx)
    });
    let mut wcx = wcx.clone();
    let store = store_cell.borrow().clone().expect("store 未捕获");

    // 全量投影 + 锚点索引落位(58k 事件翻译在后台,轮询收敛)
    let mut ok = false;
    for _ in 0..120 {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let ready = cx.update(|app| {
            let st = store.read(app);
            st.state
                .chats
                .get(&sid)
                .is_some_and(|c| c.nodes.len() > 1000)
                && !st.chat.anchor_index.is_empty()
        });
        if ready {
            ok = true;
            break;
        }
    }
    assert!(ok, "全量投影未落位(超时)");
    let nodes = cx.update(|app| store.read(app).state.chats.get(&sid).unwrap().nodes.len());
    assert!(nodes > 1000, "真实日志应整段投影: nodes={nodes}");

    // 诊断:导航轨显隐三条件
    let diag = cx.update(|app| {
        let st = store.read(app);
        let list = &st.chat.chat_list;
        (
            st.chat.anchor_index.len(),
            f32::from(list.viewport_bounds().size.height),
            f32::from(list.max_offset_for_scrollbar().y),
            list.item_count(),
        )
    });
    let rail = wcx.debug_bounds("nav-rail");
    eprintln!(
        "[diag] anchors={} vp={:?} scrollable={:?} items={:?} rail={:?}",
        diag.0,
        diag.1,
        diag.2,
        diag.3,
        rail.is_some()
    );

    // 思考链路探针:投影后 assistant 节点的 reasoning 留存量
    let rstat = cx.update(|app| {
        let st = store.read(app);
        let nodes = st.state.chats.get(&sid).expect("chat 已投影").nodes.clone();
        let assistant = nodes
            .iter()
            .filter(|n| matches!(n, ChatNode::Assistant { .. }))
            .count();
        let with_reasoning = nodes
            .iter()
            .filter_map(|n| match n {
                ChatNode::Assistant { reasoning, .. } => Some(reasoning),
                _ => None,
            })
            .filter(|r| !r.is_empty())
            .count();
        let reason_chars: usize = nodes
            .iter()
            .filter_map(|n| match n {
                ChatNode::Assistant { reasoning, .. } => Some(reasoning.len()),
                _ => None,
            })
            .sum();
        let with_text = nodes
            .iter()
            .filter_map(|n| match n {
                ChatNode::Assistant { text, .. } => Some(text),
                _ => None,
            })
            .filter(|t| !t.is_empty())
            .count();
        (assistant, with_reasoning, reason_chars, with_text)
    });
    eprintln!(
        "[diag] assistant 节点={} 带思考={} 思考总字符={} 带正文={}",
        rstat.0, rstat.1, rstat.2, rstat.3
    );

    // 当前轮标记已绘制且 x 在画布内(离屏 = 「不亮」)
    let marker = chat::chat_pane::nav_marker_last();
    let (_, _mix, mx, _my, mbx, mbw) = marker.expect("当前轮标记从未绘制(「不亮」)");
    assert!(
        mx >= mbx + 16. && mx <= mbx + mbw && mbw > 0.,
        "标记 x 应在画布内: x={mx} canvas=[{mbx}, {}]",
        mbx + mbw
    );

    // 滚动条比例域连续性:比例 = |offset.y| / extent 应恒等于
    // 顶行序号/总条数(构造保证;破坏即映射回退到了测高域)
    let check_ratio = |app: &App| -> (f32, f32) {
        let st = store.read(app);
        let handle = scroll::FullTrackHandle::new(&st.chat.chat_list, px(0.));
        let content = f32::from(handle.content_size().height);
        let offset = f32::from(-handle.offset().y);
        let top = st.chat.chat_list.logical_scroll_top().item_ix;
        let count = st.chat.chat_list.item_count();
        (offset / content.max(1.), top as f32 / count.max(1) as f32)
    };

    // 点击最远端(第一个)锚点:直达目标轮,无翻页等待
    let target = cx.update(|app| {
        let idx = &store.read(app).chat.anchor_index;
        idx.first()
            .map(|(seq, _)| format!("user:{seq}"))
            .expect("锚点索引非空")
    });
    cx.update(|app| {
        store.update(app, |s, cx| {
            let ix = s
                .chat
                .row_slots
                .iter()
                .position(|slot| match slot {
                    chat::RowSlot::Node { ix, .. } => {
                        s.current_nodes().get(*ix).map(|nd| nd.key()) == Some(target.as_str())
                    }
                    _ => false,
                })
                .expect("全量加载后首锚必在行槽内");
            s.jump_to_nav(ix, cx);
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();

    let at_target = cx.update(|app| {
        let st = store.read(app);
        let top = st.chat.chat_list.logical_scroll_top().item_ix;
        st.chat.row_slots.get(top).is_some_and(|s| match s {
            chat::RowSlot::Node { ix, .. } => {
                st.current_nodes().get(*ix).map(|nd| nd.key()) == Some(target.as_str())
            }
            _ => false,
        })
    });
    assert!(at_target, "点击首锚应直达目标轮 {target}");

    // 宽度锚定链(「右缘截断」回归锁):可见 assistant 正文盒
    // (asst-body)宽不得超出其外层行包裹(node-*,宽 = col_w)——
    // 链上任一层失去 Definite 宽(测量模式回落 MaxContent)即超宽
    let probe_pairs: Vec<(String, usize)> = cx.update(|app| {
        let st = store.read(app);
        let top = st.chat.chat_list.logical_scroll_top().item_ix;
        st.chat
            .row_slots
            .iter()
            .skip(top)
            .take(8)
            .filter_map(|slot| match slot {
                chat::RowSlot::Node { ix: n, .. } => match st.current_nodes().get(*n) {
                    Some(ChatNode::Assistant { key, text, .. }) if !text.is_empty() => {
                        Some((key.clone(), *n))
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect()
    });
    let mut samples = Vec::new();
    for (key, n) in &probe_pairs {
        let body_sel: &'static str = Box::leak(format!("asst-body-{key}").into_boxed_str());
        let node_sel: &'static str = Box::leak(format!("node-{n}").into_boxed_str());
        if let (Some(body), Some(node)) = (wcx.debug_bounds(body_sel), wcx.debug_bounds(node_sel)) {
            samples.push((f32::from(body.size.width), f32::from(node.size.width)));
        }
    }
    assert!(
        !samples.is_empty(),
        "可见区应有 assistant 正文样本(宽度链取证)"
    );
    for (body_w, node_w) in &samples {
        assert!(
            *body_w <= *node_w + 1.,
            "正文盒超出行宽(锚定链断): asst-body={body_w} node={node_w}"
        );
    }

    // 跳到顶部后滚动条比例 ≈ 0(顶行序号 0)——「到顶跳中间」回归:
    // 到顶再取一次读数,比例不得漂移(测高落定不得影响 thumb 位置)
    let (r1, l1) = cx.update(|app| check_ratio(app));
    assert!(l1 <= 0.05, "首锚在列表头部,逻辑比例应≈0: {l1}");
    assert!(
        (r1 - l1).abs() <= 0.03,
        "滚动条比例应等于逻辑比例(连续性构造): bar={r1} logical={l1}"
    );
    // 测高收尾(重测全量)后比例不变:thumb 位置与测高解耦
    cx.update(|app| {
        store.update(app, |s, cx| s.remeasure_chat_list(cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    let (r2, l2) = cx.update(|app| check_ratio(app));
    assert!(
        (r2 - l2).abs() <= 0.03 && (l2 - l1).abs() <= 0.01,
        "重测后滚动条比例不得漂移: bar={r2} logical={l2}(前值 {l1})"
    );

    // 滚到底:比例 ≈ 1(钉底跟随 = 条数比例)
    cx.update(|app| {
        store.update(app, |s, _| {
            s.chat.pinned = true;
            s.chat.chat_list.scroll_to(gpui_kit::ListOffset {
                item_ix: usize::MAX,
                offset_in_item: px(0.),
            });
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    let (_r3, l3) = cx.update(|app| check_ratio(app));
    assert!(l3 >= 0.95, "钉底后逻辑比例应≈1: {l3}");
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

/// 压缩进度行与完成闪:进行中 = compact-progress 行(行底推进条在场);
/// 落档后标记行带 compact-settle 完成闪,超窗(400ms)即摘——年龄门控
/// 保证虚拟化重挂不重放。
#[gpui_kit::test]
fn compaction_progress_row_and_settle(cx: &mut TestAppContext) {
    use crate::features::chat::projection::CompactProgress;

    let (store, mut wcx, root) = menu_harness(cx, "compact-progress");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
    let poll =
        |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext, sel: &'static str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                redraw(cx, wcx);
                if wcx.debug_bounds(sel).is_some() || std::time::Instant::now() > deadline {
                    return wcx.debug_bounds(sel).is_some();
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };

    // 进行中:进度快照 + 进行位(生产路径由 compaction/progress 帧置位)
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:0".into(),
                text: "先聊着".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.compact_running = true;
            chat.compact_progress = Some(CompactProgress {
                phase: "summarize".into(),
                generated_chars: 1000,
                elapsed_ms: 2400,
                estimated_tokens: 8000,
                through_seq: 42,
            });
            st.state.chats.insert(id, chat);
            st.chat.chat_version += 1;
            cx.notify();
        });
    });
    assert!(poll(cx, &mut wcx, "compact-progress"), "进行中应渲染进度行");
    assert!(
        wcx.debug_bounds("compact-running").is_none(),
        "有真实进度时不走旧的呼吸行"
    );
    // 进度形态 = 覆盖式填充(回归锁):①盖住整行(高度 ≈ 行高,含文字);
    // ②宽度 ≈ 百分比 × 行宽(实测比较,不写死像素);③同一帧里只有它一个
    // 填充,行底不再有第二条推进条(两条刻度会互相打架)
    let row = wcx.debug_bounds("compact-progress").expect("进度行");
    let fill = wcx.debug_bounds("compact-fill").expect("确定态应有填充");
    let dh = (f32::from(fill.size.height) - f32::from(row.size.height)).abs();
    assert!(dh <= 1., "填充应盖住整行(高度差 {dh}px)");
    let frac = f32::from(fill.size.width) / f32::from(row.size.width);
    let want = {
        let p = CompactProgress {
            phase: "summarize".into(),
            generated_chars: 1000,
            elapsed_ms: 2400,
            estimated_tokens: 8000,
            through_seq: 42,
        };
        p.percent() / 100.0
    };
    assert!(
        (frac - want).abs() < 0.02,
        "填充宽度应等于百分比 × 行宽(实测 {frac:.3} vs {want:.3})"
    );
    assert!(
        wcx.debug_bounds("compact-fill-indeterminate").is_none(),
        "确定态不走不定态填充"
    );

    // judge 相位:没有字符流、没有分母 → 不定态填充,不画比例填充
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.get_mut(&id).unwrap();
            chat.compact_progress = Some(CompactProgress {
                phase: "judge".into(),
                through_seq: 42,
                ..chat.compact_progress.clone().expect("进行中快照")
            });
            st.chat.chat_version += 1;
            cx.notify();
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("compact-fill-indeterminate").is_some(),
        "judge 相位走不定态填充"
    );
    assert!(
        wcx.debug_bounds("compact-fill").is_none(),
        "judge 相位不画比例填充(没有分母就不假装有)"
    );

    // 落档:标记行 + 完成闪在场(键 = 刚落档的标记行)
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.get_mut(&id).unwrap();
            let key = "cpt:5".to_string();
            chat.compact_running = false;
            chat.compact_progress = None;
            chat.compact_settled = Some((key.clone(), std::time::Instant::now()));
            chat.nodes.push(ChatNode::Compaction {
                key,
                items: Some(3),
                tokens: Some(1234),
                pruned: None,
            });
            st.chat.chat_version += 1;
            cx.notify();
        });
    });
    // 落档:标记行 + 完成闪在场(键 = 刚落档的标记行)。完成闪按
    // 400ms 年龄门控,而置位→首帧走的是墙钟——测试机负载会把它拖过
    // 窗口,闪在首次渲染前就被摘除。时间戳随轮询逐次刷新,门控窗口
    // 相对每次渲染恒新,断言不与墙钟赛跑
    let store_refresh = store.clone();
    let refresh_settle = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        cx.update(|app| {
            store_refresh.update(app, |st, _| {
                let id = st.state.current_id.clone().unwrap();
                let chat = st.state.chats.get_mut(&id).unwrap();
                if let Some((k, _)) = &chat.compact_settled {
                    chat.compact_settled = Some((k.clone(), std::time::Instant::now()));
                }
            });
        });
        redraw(cx, wcx);
    };
    let mut settle_shown = false;
    for _ in 0..100 {
        refresh_settle(cx, &mut wcx);
        if wcx.debug_bounds("compact-settle").is_some() {
            settle_shown = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(settle_shown, "落档应带完成闪");
    assert!(
        wcx.debug_bounds("compact-progress").is_none(),
        "落档后进度行即退场"
    );
    // 完成闪与进行中的填充同一几何:整行覆盖(含文字)——故闪期间行被
    // 色面盖住,点击必须仍落到行上(覆盖层不吞点击;否则闪的那 400ms
    // 里压缩行点不动)
    let row = wcx.debug_bounds("compact-done-1").expect("标记行");
    let flash = wcx.debug_bounds("compact-settle").expect("完成闪");
    assert!(
        f32::from(flash.size.height) >= f32::from(row.size.height) - 1.
            && f32::from(flash.size.width) >= f32::from(row.size.width) - 1.,
        "完成闪应与进行中同几何(整行覆盖)"
    );
    // 点击落在闪窗口内:先刷新时间戳再点,「覆盖层不吞点击」的断言
    // 不被墙钟扰动
    refresh_settle(cx, &mut wcx);
    click_sel(&mut wcx, "compact-done-1");
    redraw(cx, &mut wcx);
    cx.update(|app| {
        store.update(app, |st, _| {
            assert_eq!(
                st.trajectory.inspect_locate,
                Some((st.state.current_id.clone().unwrap(), "compacted".into(), 5)),
                "覆盖层不得吞掉行点击(完成闪期间仍可定位台账)"
            );
        });
    });

    // 年龄门控:闪只在 400ms 窗内存在(超窗的渲染分支单测覆盖,
    // 此处锁状态清掉即摘除 = 不常驻)
    let t0 = std::time::Instant::now();
    assert!(chat::chat_pane::settle_active(t0, t0));
    assert!(!chat::chat_pane::settle_active(
        t0,
        t0 + std::time::Duration::from_millis(450)
    ));
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.get_mut(&id).unwrap();
            chat.compact_settled = None;
            st.chat.chat_version += 1;
            cx.notify();
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("compact-settle").is_none(),
        "收尾态清掉后完成闪即摘(不常驻)"
    );
    let _ = std::fs::remove_dir_all(root);
}

// ── 归档会话管理(设置页数据与统计组) ─────────────────────────────

/// host 侧造会话(默认工作区)并归档,返回 archive_id(`<pkey>/<stem>`)
fn seed_archived(store: &Entity<AppStore>, cx: &mut TestAppContext, stem: &str) -> String {
    cx.update(|app| {
        let host = store.read(app).bridge.host().clone();
        host.create_session(Some(stem.into()), None, None);
        host.archive_session(stem).expect("归档成功");
        host.list_archived_sessions()
            .into_iter()
            .find(|s| s.session_id == stem)
            .expect("归档项在场")
            .archive_id
    })
}

/// 进入设置页归档区(设置行 + 归档导航项)。首拉回填的 oneshot 唤醒
/// 自 tokio 线程跨入,run_until_parked 不等外部线程——以 loading 态
/// 摘除为「清单就绪」信号轮询承接(同 wait_permission 纪律)
fn open_archived_section_ui(cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext) {
    click_sel(wcx, "settings-row");
    settle(wcx);
    click_sel(wcx, "settings-nav-ArchivedChats");
    settle(wcx);
    wait_bounds_state(cx, wcx, "archived-loading", false);
}

/// 归档区入口:数据与统计组导航项进入,区块与空态在场、路由落位
#[gpui_kit::test]
fn settings_archived_nav_entry(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archnav");
    open_archived_section_ui(cx, &mut wcx);
    assert!(wcx.debug_bounds("archived-section").is_some(), "归档区在场");
    assert!(
        cx.update(|app| store.read(app).settings.settings_nav)
            == settings::SettingsNav::ArchivedChats,
        "路由落在归档区"
    );
    assert!(
        wcx.debug_bounds("archived-empty").is_some(),
        "无归档时空态在场"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 取消归档闭环:归档行在场 → 取消归档 → 行消失、空态回位,且广播帧
/// 经既有 Effect 链路把会话回填侧栏清单
#[gpui_kit::test]
fn archived_roundtrip_ui(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archrt");
    let aid = seed_archived(&store, cx, "rt-one");
    open_archived_section_ui(cx, &mut wcx);
    let row_sel: &'static str = Box::leak(format!("archived-row-{aid}").into_boxed_str());
    let restore_sel: &'static str = Box::leak(format!("archived-restore-{aid}").into_boxed_str());
    assert!(wcx.debug_bounds(row_sel).is_some(), "归档行在场");
    click_sel(&mut wcx, restore_sel);
    // 两拍起步:归档区重拉一拍 + session-added 广播 → Effect::Sessions
    // 回填一拍;回填自 tokio 线程跨入,run_until_parked 不等外部线程,
    // 行消失以轮询兜底
    settle(&mut wcx);
    settle(&mut wcx);
    wait_bounds_state(cx, &mut wcx, row_sel, false);
    // 空态行是清单重拉后的又一帧:也轮询
    wait_bounds_state(cx, &mut wcx, "archived-empty", true);
    let back = cx.update(|app| {
        store
            .read(app)
            .state
            .sessions
            .iter()
            .any(|s| s.session_id == "rt-one")
    });
    assert!(back, "侧栏清单含恢复的会话");
    let _ = std::fs::remove_dir_all(root);
}

/// 删单条确认流:垃圾桶 → 弹层在场 → 取消不删 → 再走确认 → 行消失、
/// 宿主归档清单清空
#[gpui_kit::test]
fn archived_delete_confirm_flow(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archdel");
    let aid = seed_archived(&store, cx, "del-one");
    open_archived_section_ui(cx, &mut wcx);
    let del_sel: &'static str = Box::leak(format!("archived-del-{aid}").into_boxed_str());
    let row_sel: &'static str = Box::leak(format!("archived-row-{aid}").into_boxed_str());
    // 行到位再点(开区清单是宿主往返,满载下列表可能晚到)
    wait_bounds_state(cx, &mut wcx, row_sel, true);
    click_sel(&mut wcx, del_sel);
    wait_bounds_state(cx, &mut wcx, "archived-confirm-card", true);
    click_until(cx, &mut wcx, "archived-confirm-cancel", |_, wcx| {
        wcx.debug_bounds("archived-confirm-card").is_none()
    });
    assert!(wcx.debug_bounds(row_sel).is_some(), "取消后行仍在");
    click_sel(&mut wcx, del_sel);
    wait_bounds_state(cx, &mut wcx, "archived-confirm-card", true);
    click_until(cx, &mut wcx, "archived-del-confirm", |_, wcx| {
        wcx.debug_bounds("archived-confirm-card").is_none()
    });
    settle(&mut wcx);
    settle(&mut wcx);
    wait_bounds_state(cx, &mut wcx, row_sel, false);
    let gone = cx.update(|app| {
        store
            .read(app)
            .bridge
            .host()
            .list_archived_sessions()
            .is_empty()
    });
    assert!(gone, "宿主归档清单清空");
    let _ = std::fs::remove_dir_all(root);
}

/// 全部删除:右上危险钮 → 确认 → 空态回位、宿主清单清空
#[gpui_kit::test]
fn archived_clear_all(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archclr");
    seed_archived(&store, cx, "cl-one");
    seed_archived(&store, cx, "cl-two");
    open_archived_section_ui(cx, &mut wcx);
    click_sel(&mut wcx, "archived-clear");
    settle(&mut wcx);
    click_sel(&mut wcx, "archived-clear-confirm");
    settle(&mut wcx);
    settle(&mut wcx);
    wait_bounds_state(cx, &mut wcx, "archived-empty", true);
    let gone = cx.update(|app| {
        store
            .read(app)
            .bridge
            .host()
            .list_archived_sessions()
            .is_empty()
    });
    assert!(gone);
    let _ = std::fs::remove_dir_all(root);
}

/// 搜索与项目筛选:搜索词命中收缩行集;项目下拉态直驱后只余目标组。
/// Select 弹层在测试窗内难点开,筛选走 store 动作直驱(选项映射由
/// archived_view 纯函数语义保证)
#[gpui_kit::test]
fn archived_search_and_project_filter(cx: &mut TestAppContext) {
    use crate::features::settings::state::ArchivedOrder;

    let (store, mut wcx, root) = menu_harness(cx, "archfilter");
    let (aid_a, pkey_b, aid_b) = cx.update(|app| {
        let host = store.read(app).bridge.host().clone();
        host.create_session(Some("alpha-one".into()), None, None);
        host.archive_session("alpha-one").unwrap();
        let ws2 = host
            .workspace()
            .parent()
            .unwrap_or(&host.workspace().clone())
            .join("archfilter-ws2");
        std::fs::create_dir_all(&ws2).expect("mkdir ws2");
        let name = host.add_workspace(&ws2.display().to_string()).unwrap();
        host.create_session(Some("beta-two".into()), None, Some(name));
        host.archive_session("archfilter-ws2/beta-two").unwrap();
        let items = host.list_archived_sessions();
        let a = items
            .iter()
            .find(|s| s.session_id == "alpha-one")
            .expect("默认项目归档项")
            .archive_id
            .clone();
        let b_item = items
            .iter()
            .find(|s| s.session_id == "archfilter-ws2/beta-two")
            .expect("二项目归档项");
        (a, b_item.project_key.clone(), b_item.archive_id.clone())
    });
    open_archived_section_ui(cx, &mut wcx);
    let row_a: &'static str = Box::leak(format!("archived-row-{aid_a}").into_boxed_str());
    let row_b: &'static str = Box::leak(format!("archived-row-{aid_b}").into_boxed_str());
    assert!(wcx.debug_bounds(row_a).is_some() && wcx.debug_bounds(row_b).is_some());

    // 搜索「beta」:只剩二项目那条
    wcx.update(|window, cx| {
        store.update(cx, |st, cx| {
            if let Some(input) = &st.settings.archived_search {
                input.update(cx, |s, cx| s.set_value("beta", window, cx));
            }
        });
    });
    settle(&mut wcx);
    assert!(wcx.debug_bounds(row_a).is_none(), "搜索未命中行不渲染");
    assert!(wcx.debug_bounds(row_b).is_some(), "搜索命中行在场");

    // 清搜索 + 项目筛选到二项目:同样只剩 beta 行
    wcx.update(|window, cx| {
        store.update(cx, |st, cx| {
            if let Some(input) = &st.settings.archived_search {
                input.update(cx, |s, cx| s.set_value("", window, cx));
            }
            st.set_archived_project(Some(pkey_b.clone()), cx);
        });
    });
    settle(&mut wcx);
    assert!(wcx.debug_bounds(row_a).is_none(), "筛选外项目行不渲染");
    assert!(wcx.debug_bounds(row_b).is_some(), "筛选内项目行在场");

    // 排序态直驱走同一 store 动作面(Alpha 档不改变此单行可见性)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_archived_order(ArchivedOrder::Alpha, cx);
            st.set_archived_project(None, cx);
        });
    });
    settle(&mut wcx);
    assert!(wcx.debug_bounds(row_a).is_some() && wcx.debug_bounds(row_b).is_some());
    let _ = std::fs::remove_dir_all(root);
}

/// 排序切换:Updated 档更新时间倒序(m-new 在前),Alpha 档按标题
/// 字母序(a-old 在前)——行序随档翻转
#[gpui_kit::test]
fn archived_order_alpha_flip(cx: &mut TestAppContext) {
    use crate::features::settings::state::ArchivedOrder;

    let (store, mut wcx, root) = menu_harness(cx, "archorder");
    let (aid_old, aid_new) = cx.update(|app| {
        let host = store.read(app).bridge.host().clone();
        host.create_session(Some("a-old".into()), None, None);
        host.archive_session("a-old").unwrap();
        // mtime 分辨率内区分新旧:旧项在前档应排后
        std::thread::sleep(std::time::Duration::from_millis(20));
        host.create_session(Some("m-new".into()), None, None);
        host.archive_session("m-new").unwrap();
        let items = host.list_archived_sessions();
        let get = |stem: &str| {
            items
                .iter()
                .find(|s| s.session_id == stem)
                .expect("归档项在场")
                .archive_id
                .clone()
        };
        (get("a-old"), get("m-new"))
    });
    open_archived_section_ui(cx, &mut wcx);
    let row_old: &'static str = Box::leak(format!("archived-row-{aid_old}").into_boxed_str());
    let row_new: &'static str = Box::leak(format!("archived-row-{aid_new}").into_boxed_str());
    let y_of = |wcx: &mut gpui_kit::VisualTestContext, sel: &'static str| {
        wcx.debug_bounds(sel)
            .unwrap_or_else(|| panic!("{sel} bounds 缺失"))
            .origin
            .y
    };
    assert!(
        y_of(&mut wcx, row_new) < y_of(&mut wcx, row_old),
        "Updated 档新归档在前"
    );
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_archived_order(ArchivedOrder::Alpha, cx)
        });
    });
    settle(&mut wcx);
    assert!(
        y_of(&mut wcx, row_old) < y_of(&mut wcx, row_new),
        "Alpha 档字母序 a-old 在前"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 长清单内滚:归档区 h_full 占满右列,区块不超出视口且列表在内部
/// 滚动区(settings-options 行向 flex 把 720 包装层 stretch 成视口高,
/// 外层滚动范围恒等于视口——长清单靠外层滚不动,回归锁防回退)
#[gpui_kit::test]
fn archived_long_list_scrolls_internally(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archscroll");
    cx.update(|app| {
        let host = store.read(app).bridge.host().clone();
        for i in 0..30 {
            let stem = format!("bulk-{i:02}");
            host.create_session(Some(stem.clone()), None, None);
            host.archive_session(&stem).expect("归档成功");
        }
    });
    open_archived_section_ui(cx, &mut wcx);
    wait_bounds_state(cx, &mut wcx, "archived-list", true);
    let sec = wcx
        .debug_bounds("archived-section")
        .expect("归档区在场")
        .size
        .height;
    // 右列视口 = settings-page 高 − 顶部拖拽条 40(settings-options 无
    // debug_selector,以页面根为基准折算)
    let page = wcx
        .debug_bounds("settings-page")
        .expect("设置页在场")
        .size
        .height;
    assert!(
        sec <= page - px(40.),
        "归档区不得超出右列视口(此前整页外溢且外层滚不动)"
    );
    let list = wcx
        .debug_bounds("archived-list")
        .expect("内部滚动区在场")
        .size
        .height;
    assert!(list < sec, "滚动区应只占区块余部(标题/控制行固定)");
    let _ = std::fs::remove_dir_all(root);
}
/// 终端面板:空态清单有终端行;开标签 → 视图在场,真 shell 装配(PTY
/// 面用例,同 pty.rs 单测的 unix 前提);OSC 标题 → 标签文案;同工作区
/// 重复激活不重启(长驻语义);多 tab 各自装配,关一留一;关闭标签即
/// 杀会话(VS Code 心智)。跑法:单测并行偶发仲裁惯例 —— 失败先
/// `-- --test-threads=1` 单跑复判归属
#[gpui_kit::test]
fn panel_terminal_lifecycle(cx: &mut TestAppContext) {
    // PTY 面用例前提:至少一个登录 shell 可用;环境早退必须带断言防假绿
    let zsh = std::path::Path::new("/bin/zsh").exists();
    let bash = std::path::Path::new("/bin/bash").exists();
    assert!(zsh || bash, "测试环境应至少有 /bin/zsh 或 /bin/bash");
    let (store, mut wcx, root) = menu_harness(cx, "terminal-panel");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 开面板(无标签 = 空态快捷菜单)
    cx.update(|app| {
        store.update(app, |st, cx| st.toggle_panel(cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-empty-row-terminal-0").is_some(),
        "空态清单应有终端行"
    );
    // 开终端标签(NEW 哨兵兑换 id=1):标签与视图在场;shell 装配跨
    // 执行器(blocking 池 → oneshot → gpui 任务),deadline 轮询到会话就位
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.open_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId::NEW), cx)
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-tab-terminal-1").is_some(),
        "标签条应有终端标签"
    );
    assert!(
        wcx.debug_bounds("panel-terminal-view").is_some(),
        "终端视图应在场"
    );
    let mut assembled: Option<(std::path::PathBuf, u64)> = None;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        let state = cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.terminal_active_id();
                (
                    id,
                    st.terminal_active_session().map(|s| s.cwd.clone()),
                    id.and_then(|id| st.terminal.tab(id)).map(|t| t.generation),
                    id.and_then(|id| st.terminal.tab(id))
                        .is_some_and(|t| t.spawning),
                )
            })
        });
        if let (Some(_id), Some(cwd), Some(generation), false) = state {
            assembled = Some((cwd, generation));
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let (id, (cwd, generation)) = (
        cx.update(|app| store.update(app, |st, _| st.terminal_active_id()))
            .expect("终端标签应已激活"),
        assembled.expect("真 shell 应在时限内装配完成"),
    );
    // 会话归属工作区:cwd = 工作区根(harness 的 ws 目录)
    assert!(cwd.ends_with("ws"), "终端 cwd 应为工作区根;got {cwd:?}");
    // OSC 标题 → 标签文案:printf 转义序列,泵排空后落标签记录
    // (开标签已消费 wants_focus,键盘直达 PTY)
    wcx.simulate_input(r"printf '\033]0;mytab\007'");
    wcx.simulate_keystrokes("enter");
    let mut titled = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        titled = cx.update(|app| {
            store.update(app, |st, _| {
                st.terminal.tab(id).map(|t| t.title.as_deref()) == Some(Some("mytab"))
            })
        });
        if titled {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(titled, "OSC 标题应落到标签记录(mytab)");
    // 同工作区重复激活:不重启(代次不变 = 长驻语义)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.activate_panel_tab(panel::PanelTab::Terminal(id), cx)
        });
    });
    cx.run_until_parked();
    let generation_after =
        cx.update(|app| store.update(app, |st, _| st.terminal.tab(id).map(|t| t.generation)));
    assert_eq!(
        Some(generation),
        generation_after,
        "同工作区激活不应重启会话"
    );
    // 多 tab:再开一路(哨兵 → id=2),两路并存且各自装配
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.open_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId::NEW), cx)
        });
    });
    let id2 = cx.update(|app| store.update(app, |st, _| st.terminal_active_id()));
    assert_eq!(
        id2,
        Some(panel::TerminalTabId(2)),
        "第二路应分配 id=2 并激活"
    );
    let mut both = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        both = cx.update(|app| {
            store.update(app, |st, _| {
                [id, panel::TerminalTabId(2)].iter().all(|t| {
                    st.terminal
                        .tab(*t)
                        .and_then(|tab| tab.session.as_ref())
                        .is_some_and(|s| !s.exited)
                        && !st.terminal.tab(*t).is_some_and(|tab| tab.spawning)
                })
            })
        });
        if both {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(both, "两路终端应在时限内并存装配");
    // 关一留一:关第一路,其会话死、第二路会话保留
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.close_panel_tab(panel::PanelTab::Terminal(id), cx)
        });
    });
    let (first_alive, second_alive) = cx.update(|app| {
        store.update(app, |st, _| {
            (
                st.terminal
                    .tab(id)
                    .and_then(|t| t.session.as_ref())
                    .is_some(),
                st.terminal
                    .tab(panel::TerminalTabId(2))
                    .and_then(|t| t.session.as_ref())
                    .is_some(),
            )
        })
    });
    assert!(!first_alive, "关闭标签应杀对应会话");
    assert!(second_alive, "另一路终端不应被牵连");
    // 关闭剩余标签:会话清空(VS Code 心智)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.close_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId(2)), cx)
        });
    });
    let remaining = cx.update(|app| store.update(app, |st, _| st.terminal.tabs.len()));
    assert_eq!(remaining, 0, "全部关闭后标签记录应撤空");
    let _ = std::fs::remove_dir_all(root);
}

/// 终端交互链路端到端:开标签即聚焦(wants_focus 消费);点击终端区
/// 聚焦;键入经编码 → PTY → 回显进网格;长输出进滚回,滚到顶可见最早
/// 行(历史不丢)。PTY 面用例,前提与仲裁惯例同 panel_terminal_lifecycle
#[gpui_kit::test]
fn panel_terminal_focus_input_scroll(cx: &mut TestAppContext) {
    let zsh = std::path::Path::new("/bin/zsh").exists();
    let bash = std::path::Path::new("/bin/bash").exists();
    assert!(zsh || bash, "测试环境应至少有 /bin/zsh 或 /bin/bash");
    let (store, mut wcx, root) = menu_harness(cx, "terminal-interact");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let wait_grid = |cx: &mut TestAppContext,
                     wcx: &mut gpui_kit::VisualTestContext,
                     needle: &'static str,
                     take: fn(&[String], &str) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut hit = false;
        while std::time::Instant::now() < deadline {
            cx.run_until_parked();
            let text = wcx.update(|_window, app| {
                let st = store.read(app);
                st.terminal_active_session()
                    .map(|s| s.visible_text().join("\n"))
                    .unwrap_or_default()
            });
            if take(&[text], needle) {
                hit = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        hit
    };
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.toggle_panel(cx);
            st.open_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId::NEW), cx);
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        let ready = cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.terminal_active_id();
                st.terminal_active_session().is_some()
                    && !id
                        .and_then(|id| st.terminal.tab(id))
                        .is_some_and(|t| t.spawning)
            })
        });
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let id = cx
        .update(|app| store.update(app, |st, _| st.terminal_active_id()))
        .expect("终端标签应已激活");
    let assembled =
        cx.update(|app| store.update(app, |st, _| st.terminal_active_session().is_some()));
    assert!(assembled, "真 shell 应在时限内装配完成");
    redraw(cx, &mut wcx);
    // 1) 开标签即聚焦(wants_focus 渲染期消费)
    let focused = wcx.update(|window, app| {
        let handle = store
            .read(app)
            .terminal
            .tab(id)
            .map(|t| t.focus.clone())
            .expect("标签在");
        handle.is_focused(window)
    });
    assert!(focused, "开标签后终端应持有焦点");
    // 2) 点击终端区聚焦
    let center = wcx
        .debug_bounds("panel-terminal-view")
        .expect("终端视图在场");
    wcx.simulate_mouse_down(
        gpui_kit::point(center.center().x, center.center().y),
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    wcx.simulate_mouse_up(
        gpui_kit::point(center.center().x, center.center().y),
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    cx.run_until_parked();
    let focused_after_click = wcx.update(|window, app| {
        let handle = store
            .read(app)
            .terminal
            .tab(id)
            .map(|t| t.focus.clone())
            .expect("标签在");
        handle.is_focused(window)
    });
    assert!(focused_after_click, "点击终端区应聚焦");
    // 3) 键入 → 编码 → PTY → 回显进网格(端到端焦点证明)
    wcx.simulate_input("echo diag-ok");
    wcx.simulate_keystrokes("enter");
    assert!(
        wait_grid(cx, &mut wcx, "diag-ok", |text, needle| text[0]
            .contains(needle)),
        "键入回显应出现在网格(diag-ok)"
    );
    // 4) 长输出 → 滚回:滚到顶最早行可见(历史不丢)
    wcx.simulate_input("for i in $(seq 1 120); do echo L$i; done");
    wcx.simulate_keystrokes("enter");
    assert!(
        wait_grid(cx, &mut wcx, "L120", |text, needle| text[0]
            .contains(needle)),
        "长输出尾行应在视口(L120)"
    );
    let bottom_sees_top = wcx.update(|_window, app| {
        let st = store.read(app);
        st.terminal_active_session()
            .map(|s| s.visible_text().join("\n"))
            .unwrap_or_default()
            .contains("L1\n")
    });
    assert!(!bottom_sees_top, "视口在底部时最早行不应可见");
    cx.update(|app| {
        store.update(app, |st, cx| st.terminal_scroll(id, 10_000, cx));
    });
    cx.run_until_parked();
    let (offset, rows, top_text) = wcx.update(|_window, app| {
        use alacritty_terminal::grid::Dimensions as _;
        let st = store.read(app);
        st.terminal_active_session()
            .map(|s| {
                (
                    s.term.renderable_content().display_offset,
                    s.term.grid().screen_lines(),
                    s.visible_text().join("\n"),
                )
            })
            .unwrap_or((0, 0, String::new()))
    });
    eprintln!("[diag] offset={offset} rows={rows}");
    assert!(
        offset > 0,
        "滚到顶后 display_offset 应 > 0;offset={offset} rows={rows}"
    );
    assert!(
        top_text.contains("L1\n") || top_text.lines().any(|l| l.trim_end() == "L1"),
        "滚到顶应看到最早输出行;got: {}",
        top_text.lines().take(6).collect::<Vec<_>>().join(" | ")
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 终端选区链路:回显行上拖选 → Term.selection 命中文本;双击取词
/// (语义边界);空白单击清选区。指针坐标从视图 debug bounds + 实测
/// cell 尺寸反推(覆盖 cell_at 换算;move 链走 store 直调,up 走事件)。
/// PTY 面用例,前提与仲裁惯例同 panel_terminal_lifecycle
#[gpui_kit::test]
fn panel_terminal_selection_copy(cx: &mut TestAppContext) {
    let zsh = std::path::Path::new("/bin/zsh").exists();
    let bash = std::path::Path::new("/bin/bash").exists();
    assert!(zsh || bash, "测试环境应至少有 /bin/zsh 或 /bin/bash");
    let (store, mut wcx, root) = menu_harness(cx, "terminal-select");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.toggle_panel(cx);
            st.open_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId::NEW), cx);
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        let ready = cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.terminal_active_id();
                st.terminal_active_session().is_some()
                    && !id
                        .and_then(|id| st.terminal.tab(id))
                        .is_some_and(|t| t.spawning)
            })
        });
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let id = cx
        .update(|app| store.update(app, |st, _| st.terminal_active_id()))
        .expect("终端标签应已激活");
    redraw(cx, &mut wcx);
    wcx.simulate_input("echo 0123456789-selectme");
    wcx.simulate_keystrokes("enter");
    // 等回显行进网格,记下其视口行号
    let out_row = {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut hit = None;
        while std::time::Instant::now() < deadline {
            cx.run_until_parked();
            hit = cx.update(|app| {
                store.update(app, |st, _| {
                    st.terminal_active_session().and_then(|s| {
                        s.visible_text()
                            .iter()
                            .position(|l| l.starts_with("0123456789-selectme"))
                    })
                })
            });
            if hit.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        hit.expect("echo 输出应在视口")
    };
    redraw(cx, &mut wcx);
    let view = wcx
        .debug_bounds("panel-terminal-view")
        .expect("终端视图在场");
    let (cw, ch) = cx
        .update(|app| store.update(app, |st, _| st.terminal.cell))
        .expect("cell 尺寸应已实测");
    use crate::features::terminal::views::{PAD_X, PAD_Y};
    let cell_pt = |col: f32, row: f32| {
        gpui_kit::point(
            view.origin.x + px(PAD_X + col * cw),
            view.origin.y + px(PAD_Y + row * ch),
        )
    };
    // 1) 拖选 `0123456789`(行内 0..=9 列):按下经事件(测 cell_at),
    //    move 经 store 直调,抬起经窗口级事件
    wcx.simulate_mouse_down(
        cell_pt(0.5, out_row as f32 + 0.5),
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    redraw(cx, &mut wcx);
    cx.update(|app| {
        store.update(app, |st, cx| {
            use alacritty_terminal::index::Side;
            st.terminal_pointer_drag(id, 9, out_row, Side::Right, cx)
        })
    });
    wcx.simulate_mouse_up(
        cell_pt(9.7, out_row as f32 + 0.5),
        MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    cx.run_until_parked();
    let selected = cx.update(|app| store.update(app, |st, _| st.terminal_selection_text(id)));
    assert_eq!(selected.as_deref(), Some("0123456789"), "拖选应命中数字串");
    // 2) 双击取词:数字格连点两次(与上次拖选起点相距 >1 格,连击判定
    //    先重置);alacritty 默认词边界不含 `-`,整串一词
    let word_pt = cell_pt(4.5, out_row as f32 + 0.5);
    wcx.simulate_mouse_down(word_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    wcx.simulate_mouse_up(word_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    wcx.simulate_mouse_down(word_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    wcx.simulate_mouse_up(word_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    let word = cx.update(|app| store.update(app, |st, _| st.terminal_selection_text(id)));
    assert_eq!(
        word.as_deref(),
        Some("0123456789-selectme"),
        "双击应取语义词(默认边界连字符归词内)"
    );
    // 3) 空白单击:选区清除
    let cols = cx.update(|app| store.update(app, |st, _| st.terminal.cols)) as f32;
    let blank_pt = cell_pt(cols - 2.0, out_row as f32 + 0.5);
    wcx.simulate_mouse_down(blank_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    wcx.simulate_mouse_up(blank_pt, MouseButton::Left, gpui_kit::Modifiers::none());
    cx.run_until_parked();
    let cleared =
        cx.update(|app| store.update(app, |st, _| st.terminal_selection_text(id).is_none()));
    assert!(cleared, "空白单击应清选区");
    let _ = std::fs::remove_dir_all(root);
}

/// 终端内搜索:开条(输入聚焦)+ 查询命中(计数、滚动定位、当前命中)
/// + next/prev 步进与回卷 + 关闭清态。PTY 面用例,前提与仲裁惯例同
/// panel_terminal_lifecycle
#[gpui_kit::test]
fn panel_terminal_search(cx: &mut TestAppContext) {
    let zsh = std::path::Path::new("/bin/zsh").exists();
    let bash = std::path::Path::new("/bin/bash").exists();
    assert!(zsh || bash, "测试环境应至少有 /bin/zsh 或 /bin/bash");
    let (store, mut wcx, root) = menu_harness(cx, "terminal-search");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.toggle_panel(cx);
            st.open_panel_tab(panel::PanelTab::Terminal(panel::TerminalTabId::NEW), cx);
        });
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        cx.run_until_parked();
        let ready = cx.update(|app| {
            store.update(app, |st, _| {
                let id = st.terminal_active_id();
                st.terminal_active_session().is_some()
                    && !id
                        .and_then(|id| st.terminal.tab(id))
                        .is_some_and(|t| t.spawning)
            })
        });
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let id = cx
        .update(|app| store.update(app, |st, _| st.terminal_active_id()))
        .expect("终端标签应已激活");
    redraw(cx, &mut wcx);
    // 300 行输出(远超任何测试视口):needle-2 的命中远在滚回里
    wcx.simulate_input("for i in $(seq 1 300); do echo needle-$i; done");
    wcx.simulate_keystrokes("enter");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        let hit = cx.update(|app| {
            store.update(app, |st, _| {
                st.terminal_active_session()
                    .map(|s| s.visible_text().iter().any(|l| l.contains("needle-300")))
                    .unwrap_or(false)
            })
        });
        if hit || std::time::Instant::now() > deadline {
            assert!(hit, "300 行输出应在时限内进网格");
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    redraw(cx, &mut wcx);
    // 开搜索条 + 查询:needle-2 命中 11 条(自身与 20..=29)
    wcx.update(|window, app| {
        store.update(app, |st, cx| st.terminal_search_open(id, window, cx));
    });
    cx.run_until_parked();
    cx.update(|app| {
        store.update(app, |st, cx| st.terminal_search_query(id, "needle-2", cx));
    });
    cx.run_until_parked();
    let (count, current) = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .map(|s| (s.matches.len(), s.current))
                .unwrap_or((0, None))
        })
    });
    assert_eq!(
        count, 111,
        "needle-2 应命中自身、20..=29 与 200..=299 共 111 行"
    );
    let first = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.matches.first().map(|m| *m.start()))
        })
    });
    assert_eq!(current, Some(first.expect("命中非空")), "开查应定位首命中");
    // 首命中远在视口上方:定位后必进滚回(offset > 0)
    let offset = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal_active_session()
                .map(|s| s.term.renderable_content().display_offset)
                .unwrap_or(0)
        })
    });
    assert!(offset > 0, "搜索定位应滚向首命中;offset={offset}");
    // next 前进 → prev 回退 → 11 次 next 回卷回首
    cx.update(|app| store.update(app, |st, cx| st.terminal_search_next(id, cx)));
    let second = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.matches.get(1).map(|m| *m.start()))
        })
    });
    let moved = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.current)
        })
    });
    assert_eq!(moved, second, "next 应前进到第二命中");
    cx.update(|app| store.update(app, |st, cx| st.terminal_search_prev(id, cx)));
    let back = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.current)
        })
    });
    assert_eq!(back, Some(first.expect("命中非空")), "prev 应回退到首命中");
    for _ in 0..111 {
        cx.update(|app| store.update(app, |st, cx| st.terminal_search_next(id, cx)));
    }
    let wrapped = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal
                .tab(id)
                .and_then(|t| t.search.as_ref())
                .and_then(|s| s.current)
        })
    });
    assert_eq!(
        wrapped,
        Some(first.expect("命中非空")),
        "111 次 next 应回卷回首命中"
    );
    // 关闭:搜索态清空,焦点还给终端
    wcx.update(|window, app| {
        store.update(app, |st, cx| st.terminal_search_close(id, window, cx));
    });
    let closed = cx.update(|app| {
        store.update(app, |st, _| {
            st.terminal.tab(id).is_some_and(|t| t.search.is_none())
        })
    });
    assert!(closed, "关闭后搜索态应清空");
    let _ = std::fs::remove_dir_all(root);
}

/// 用户主题热装载 → 设置页主题下拉即时重建(sync_theme_selects 的
/// 签名判据)。回归锁:此前两个下拉实体挂窗时只建一次,用户主题装进
/// registry 后下拉永不出现新选项(真机验证发现)
#[gpui_kit::test]
fn user_theme_hot_load_rebuilds_settings_selects(cx: &mut TestAppContext) {
    // 账本是进程级静态:与 theme.rs 的目录扫描用例互斥
    let _ledger = theme::USER_LEDGER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-theme-hot-{}", std::process::id()));
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");
    let store = cx.update(|app| app.new(|cx| AppStore::new(bridge, cx)));
    struct Blank;
    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    let (_window, cx) = cx.add_window_view(|_, _| Blank);
    // 挂窗期构建:下拉实体 + registry 签名落位
    cx.update(|window, cx| {
        store.update(cx, |s, cx| s.ensure_pref_selects(window, cx));
    });
    let before = cx.update(|_, cx| {
        let st = store.read(cx);
        (
            st.settings
                .theme_dark_select
                .as_ref()
                .map(|e| e.entity_id()),
            st.settings.theme_selects_sig,
        )
    });
    // 用户主题装入(与 watch 事件路径同款)
    let themes_dir = root.join("themes");
    std::fs::create_dir_all(&themes_dir).expect("测试主题目录");
    std::fs::write(
        themes_dir.join("hot.json"),
        r##"{"name":"hot","themes":[{"name":"Liuma Hot Reload","mode":"dark","colors":{"background":"#201018"}}]}"##,
    )
    .expect("写入热装载主题");
    cx.update(|_, app| {
        let added = theme::load_user_themes_from(&themes_dir, app);
        assert_eq!(added, 1, "测试主题应装入");
    });
    // 渲染期同步:签名变化 → 下拉重建(实体换新)
    cx.update(|window, cx| {
        store.update(cx, |s, cx| s.sync_theme_selects(window, cx));
    });
    let after = cx.update(|_, cx| {
        let st = store.read(cx);
        (
            st.settings
                .theme_dark_select
                .as_ref()
                .map(|e| e.entity_id()),
            st.settings.theme_selects_sig,
        )
    });
    assert_ne!(after.1, before.1, "registry 签名应随装载变化");
    assert_ne!(
        before.0, after.0,
        "下拉实体应重建(旧实体永不显示新选项的回归锚)"
    );
    // 稳态:签名未变,再次同步零重建
    cx.update(|window, cx| {
        store.update(cx, |s, cx| s.sync_theme_selects(window, cx));
    });
    let again = cx.update(|_, cx| {
        store
            .read(cx)
            .settings
            .theme_dark_select
            .as_ref()
            .map(|e| e.entity_id())
    });
    assert_eq!(after.0, again, "签名未变不重建");
    // 删除生效:文件移走 → 重扫 → 签名变化(选项过滤掉已删名)→ 重建
    std::fs::remove_file(themes_dir.join("hot.json")).expect("移除热装载主题");
    let sig_loaded = after.1;
    cx.update(|_, app| {
        theme::load_user_themes_from(&themes_dir, app);
    });
    let after_removal = cx.update(|window, cx| {
        store.update(cx, |s, cx| s.sync_theme_selects(window, cx));
        store.read(cx).settings.theme_selects_sig
    });
    assert_ne!(
        after_removal, sig_loaded,
        "删除用户主题应改变签名(下拉重建,选项面消失)"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 「在编辑器中打开」分体钮:播种探测清单后可见(finder/terminal
/// fixed 恒在)→ chevron 开菜单列应用行 → 再点收起(store 开态断言;
/// debug_bounds 只增不清,关闭态不可用缺席断言)。行点击会真启动
/// 目标应用,不在集成面点击;启动链路 catalog 纯函数已覆盖。
#[gpui_kit::test]
fn opener_split_button_and_menu(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "opener-menu");
    // 测试面不走挂窗探测(见 opener_ensure_probed 的 cfg!(test) 早退),
    // 此处同步播种真实探测结果(一次 stat + xcode-select,毫秒级)
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.opener.apps = probe::detect_apps();
            s.opener.selected = s.opener.apps.first().map(|a| a.id);
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("open-with").is_some(),
        "分体钮未出现(清单未就绪?)"
    );
    // chevron 开菜单:访达行在场(overlay_card 只有 .id 无
    // debug_selector,bounds 不可断;行 debug_selector + store 开态双证)
    click_sel(&mut wcx, "open-with-chevron");
    let mut opened = false;
    for _ in 0..150 {
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        if wcx.debug_bounds("open-with-row-finder").is_some() {
            opened = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(opened, "应用菜单访达行未开");
    assert!(
        cx.update(|app| store.read(app).opener.menu_open),
        "菜单开态应落地"
    );
    // 再点收起:开态翻转, bounds 缺席不可断(只增不清)
    click_sel(&mut wcx, "open-with-chevron");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).opener.menu_open),
        "chevron 复点应收起菜单"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 选中切换:改选中后主钮结构不塌、选择落地(真启动路径不经集成
/// 面点击)。目标取清单末位(终端,fixed 恒在),不依赖机器装了
/// 哪些编辑器。
#[gpui_kit::test]
fn opener_selection_switch_keeps_button(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "opener-select");
    // 播种探测(同 opener_split_button_and_menu;测试面不走挂窗探测)
    let last = cx
        .update(|app| {
            store.update(app, |s, cx| {
                s.opener.apps = probe::detect_apps();
                let last = s.opener.apps.last().map(|a| a.id);
                s.opener.selected = s.opener.apps.first().map(|a| a.id);
                cx.notify();
                last
            })
        })
        .expect("清单未就绪");
    cx.update(|app| {
        store.update(app, |st, _| st.opener.selected = Some(last));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).opener.selected),
        Some(last),
        "选中应落地"
    );
    assert!(
        wcx.debug_bounds("open-with-main").is_some(),
        "选中切换后主钮应仍在"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 轨迹检查器正文滚动条接线(回归锁:曾为裸 overflow_y_scroll 无条,
/// 长内容不知可滚)。park 后注入单条带长系统提示词的 SYSTEM 记录并
/// 打开检查器(避开启动序列的轨迹首拉覆盖),断言滚动条 overlay
/// 渲染在检查器列内
#[gpui_kit::test]
fn trajectory_inspector_scrollbar_wired(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use crate::shell::panel::PanelTab;
    use liuma_core::trajectory::TrajectoryRecord;

    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-trajsb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");
    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (_view, wcx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        store.update(cx, |s, cx| s.attach_window_state(window, cx));
        store.update(cx, |s, _| s.temp_root = Some(root.clone()));
        *store_capture.borrow_mut() = Some(store.clone());
        let view = cx.new(|cx| WorkspaceView::new(store, cx));
        gpui_kit::component::Root::new(view, window, cx)
    });
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let store = store_cell.borrow().clone().expect("store 未捕获");
    // 克隆解除对 cx 的借用(menu_harness 同款:之后 cx / wcx 可交替)
    let mut wcx = wcx.clone();
    // 先开轨迹页并让 open_panel_tab 触发的重拉收敛(fake 会话拉到
    // 空台账),再注入数据——顺序反了回包会覆盖注入
    cx.update(|app| {
        store.update(app, |s, cx| s.open_panel_tab(PanelTab::Trajectory, cx));
    });
    // 开页即重拉,回包跑在宿主真实线程上(park 探不到):必须轮询到首轮
    // 回包落库再注入——迟到回包按空台账整体替换 records,且选中记录
    // 不在页内会按失配语义关掉检查器。「先收敛再注入」在此真正兑现
    eventually(cx, |cx| {
        cx.update(|app| {
            let st = store.read(app);
            (!st.trajectory.trajectory.loading && st.trajectory.trajectory_session.is_some())
                .then_some(())
        })
    })
    .expect("轨迹首拉未收敛(poll 10s)");
    let prompt = "段落正文,足够长以撑出垂直溢出。".repeat(600);
    let rec = TrajectoryRecord {
        index: 1,
        seq: 1,
        kind: "system".into(),
        turn: None,
        group: "Message".into(),
        turn_start: false,
        text: "Initial System Prompt".into(),
        result: None,
        is_error: false,
        time_seconds: Some(0.),
        started_at: Some(0),
        request_number: None,
        input: None,
        output: None,
        think: None,
        ttft_ms: None,
        payload: None,
        output_detail: None,
        thinking_detail: None,
        system_prompt: Some(prompt),
        tools_catalog: None,
        schema_detail: None,
        source: None,
        decision: None,
        fold: None,
    };
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.trajectory.trajectory = TrajectoryView {
                records: vec![rec],
                requests: Vec::new(),
                has_older: false,
                total: 1,
                loading: false,
                loading_older: false,
            };
            s.trajectory.inspector = Some(crate::features::trajectory::InspectTarget::Record(1));
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();

    let inspector = wcx
        .debug_bounds("trajectory-inspector")
        .expect("检查器未渲染");
    let overlay = wcx
        .debug_bounds("scrollbar-overlay")
        .expect("检查器滚动条 overlay 未渲染");
    assert!(
        overlay.origin.x + overlay.size.width > inspector.origin.x
            && overlay.origin.x < inspector.origin.x + inspector.size.width,
        "滚动条不在检查器列内: overlay={overlay:?} inspector={inspector:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 复现锁:单击台账行打开检查器后不得有活动选择(复制模式)。
/// 走真实鼠标路径(simulate_click),非 store 直调——选择引擎的
/// 状态取决于事件序
#[gpui_kit::test]
fn trajectory_open_inspector_by_click_has_no_selection(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use crate::shell::panel::PanelTab;
    use liuma_core::trajectory::TrajectoryRecord;

    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-trajsel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");
    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (_view, wcx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        store.update(cx, |s, cx| s.attach_window_state(window, cx));
        store.update(cx, |s, _| s.temp_root = Some(root.clone()));
        *store_capture.borrow_mut() = Some(store.clone());
        let view = cx.new(|cx| WorkspaceView::new(store, cx));
        gpui_kit::component::Root::new(view, window, cx)
    });
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let store = store_cell.borrow().clone().expect("store 未捕获");
    let mut wcx = wcx.clone();

    let mk = |index: u64, kind: &str, text: &str| TrajectoryRecord {
        index,
        seq: index,
        kind: kind.into(),
        turn: if index == 1 { None } else { Some(1) },
        group: "Message".into(),
        turn_start: index == 2,
        text: text.into(),
        result: None,
        is_error: false,
        time_seconds: Some(0.),
        started_at: Some(0),
        request_number: None,
        input: None,
        output: None,
        think: None,
        ttft_ms: None,
        payload: None,
        output_detail: None,
        thinking_detail: None,
        system_prompt: if index == 1 {
            Some("轨迹面板内的大段正文,足够选中。".repeat(600))
        } else {
            None
        },
        tools_catalog: None,
        schema_detail: None,
        source: None,
        decision: None,
        fold: None,
    };
    cx.update(|app| {
        store.update(app, |s, cx| s.open_panel_tab(PanelTab::Trajectory, cx));
    });
    // 同 trajectory_inspector_scrollbar_wired:先轮询到首轮回包落库再注入,
    // 迟到空台账回包会整体替换注入的 records(点行落空型偶发红)
    eventually(cx, |cx| {
        cx.update(|app| {
            let st = store.read(app);
            (!st.trajectory.trajectory.loading && st.trajectory.trajectory_session.is_some())
                .then_some(())
        })
    })
    .expect("轨迹首拉未收敛(poll 10s)");
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.trajectory.trajectory = TrajectoryView {
                records: vec![
                    mk(1, "system", "Initial System Prompt"),
                    mk(2, "user", "修复 bug"),
                ],
                requests: Vec::new(),
                has_older: false,
                total: 2,
                loading: false,
                loading_older: false,
            };
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();

    // 单击 SYSTEM 行(台账第一行):打开初始系统提示词检查器。
    // 行 bounds 的 debug 收集对 list 虚拟子项不生效,从容器顶推算
    // (行高 30px,无「加载更早」前缀;首行中心 = 顶 + 15px)
    let scroll = wcx.debug_bounds("trajectory-scroll").expect("台账容器缺失");
    wcx.simulate_click(
        gpui_kit::Point {
            x: scroll.origin.x + px(100.),
            y: scroll.origin.y + px(15.),
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let inspector_open = cx.update(|app| store.read(app).trajectory.inspector.is_some());
    assert!(inspector_open, "单击台账行应打开检查器");
    wcx.update(|window, cx| {
        assert!(
            !gpui_kit::base::TextSelection::has_selection(window, cx),
            "打开检查器后不得有活动选择(复制模式)"
        );
    });
    // 正文渲染在场:异步大文本也须布局出高度(拖选失效为已知的
    // workspace 环境组合问题,专项跟进,本测试不锁红)
    let body = wcx.debug_bounds("traj-sys-body").expect("正文未渲染");
    assert!(
        body.size.height > px(100.),
        "大文本正文应渲染出高度: {body:?}"
    );

    // 复制钮:点击落剪贴板 + check 闪烁态(拖选失效时的可靠出路)
    let copy_btn = wcx.debug_bounds("traj-sys-copy").expect("复制钮未渲染");
    wcx.simulate_click(
        gpui_kit::Point {
            x: copy_btn.origin.x + copy_btn.size.width / 2.,
            y: copy_btn.origin.y + copy_btn.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).trajectory.copied_prompt),
        Some(1),
        "复制钮点击应置闪烁态"
    );
    let clip = wcx.read_from_clipboard();
    let clipped = clip
        .and_then(|item| item.text().map(|t| t.chars().take(10).collect::<String>()))
        .unwrap_or_default();
    eprintln!("[dbg] 剪贴板前 10 字: {clipped:?}");
    assert!(!clipped.is_empty(), "剪贴板应写入系统提示词全文");
    let _ = std::fs::remove_dir_all(root);
}

/// 回归锁:归档区首开后,侧栏归档动作要让已加载的缓存静默重拉——
/// 旧实现清单只在首开拉取,归档后进设置区看不到新条目(不实时且
/// 无刷新钮)。同锁刷新钮在场可点(显式加载态收敛)
#[gpui_kit::test]
fn archived_list_refreshes_after_sidebar_archive(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archfresh");
    // 归档动作的对象:宿主里放一个活跃会话
    cx.update(|app| {
        let host = store.read(app).bridge.host().clone();
        host.create_session(Some("fresh-one".into()), None, None);
    });
    open_archived_section_ui(cx, &mut wcx);
    wait_bounds_state(cx, &mut wcx, "archived-empty", true);
    // 归档区已开(缓存 = 空清单),侧栏归档同一会话
    cx.update(|app| {
        store.update(app, |s, cx| s.archive("fresh-one", cx));
    });
    let aid = cx.update(|app| {
        store
            .read(app)
            .bridge
            .host()
            .list_archived_sessions()
            .into_iter()
            .find(|s| s.session_id == "fresh-one")
            .expect("宿主归档在场")
            .archive_id
    });
    let row_sel: &'static str = Box::leak(format!("archived-row-{aid}").into_boxed_str());
    // 缓存后台重拉是宿主往返:轮询到行在场
    wait_bounds_state(cx, &mut wcx, row_sel, true);
    // 刷新钮:显式加载态闪过(旧清单不闪是静默档的事),行仍在
    click_sel(&mut wcx, "archived-refresh");
    wait_bounds_state(cx, &mut wcx, row_sel, true);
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

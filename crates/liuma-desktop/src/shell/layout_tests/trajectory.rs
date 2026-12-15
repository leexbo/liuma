//! 轨迹台账与检查器:行几何、检查器与标签页、增量帧、工具条

use super::support::*;
use super::*;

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
    let center_of = |b: Bounds<Pixels>| f32::from(b.origin.x + b.size.width / 2.);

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
    let put = |st: &mut AppStore, records: Vec<TrajectoryRecord>, total: u64| {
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

/// 时间线滚轮缩放的整页步进(gpui-fast 0.1.23 起 `ScrollDelta::Pages`):
/// 一页按轨道高折算成像素当量,与等量的 Pixels 增量缩放到同一视口
/// (上游口径 `pixel_delta_for_viewport`:竖向页按视口高折算)。目前
/// 尚无平台后端发出 Pages,本锁守住的是折算语义本身
#[gpui_kit::test]
fn timeline_page_step_zooms_like_a_viewport_sized_pixel_delta(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, "tlpages");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: (1..=8)
                    .map(|index| TrajectoryRecord {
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
                    })
                    .collect(),
                requests: vec![],
                has_older: false,
                total: 8,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    // 轨道 bounds 经 canvas 在绘制期写入,晚一帧才有
    redraw(cx, &mut wcx);
    redraw(cx, &mut wcx);
    let track = wcx.debug_bounds("timeline-track").expect("时间线缺失");
    let at = gpui_kit::point(
        track.origin.x + track.size.width / 2.,
        track.origin.y + track.size.height / 2.,
    );
    // 每次都从同一个非全览视口起步,只比较这一次增量带来的结果
    let zoom_from = |wcx: &mut gpui_kit::VisualTestContext,
                     delta: gpui_kit::ScrollDelta|
     -> (f64, f64) {
        cx.update(|app| store.update(app, |st, cx| st.set_timeline_viewport(Some((0.3, 0.9)), cx)));
        wcx.simulate_event(gpui_kit::ScrollEvent {
            position: at,
            delta,
            ..Default::default()
        });
        wcx.run_until_parked();
        cx.update(|app| {
            store
                .read(app)
                .trajectory
                .timeline_viewport
                .expect("滚轮缩放后应有视口")
        })
    };
    let by_page = zoom_from(
        &mut wcx,
        gpui_kit::ScrollDelta::Pages(gpui_kit::point(0., -0.25)),
    );
    let by_pixels = zoom_from(
        &mut wcx,
        gpui_kit::ScrollDelta::Pixels(gpui_kit::point(
            px(0.),
            px(-0.25 * f32::from(track.size.height)),
        )),
    );
    // 起始跨度 0.6:折算成 0(例如轨道高取到 0)时视口只会被原地重写,
    // 端点带浮点噪声,不能拿端点字面量判「变没变」
    assert!(
        ((by_page.1 - by_page.0) - 0.6).abs() > 1e-6,
        "整页步进应改变视口跨度:{by_page:?}"
    );
    assert!(
        (by_page.0 - by_pixels.0).abs() < 1e-9 && (by_page.1 - by_pixels.1).abs() < 1e-9,
        "一页应按轨道高折算:Pages {by_page:?} vs 等量 Pixels {by_pixels:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

// ── 时间线缩放锁的共用件(只服务本主题)────────────────────────────

/// 刷一帧:refresh + 推进 effects(gpui-fast 换帧在 update 边界落地)
fn pump(cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext) {
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
}

/// n 条带计时的消息记录 + 打开轨迹面板。sequence 模式下 index = i 的
/// 记录占域 [(i−1)/n, i/n]。轨道 bounds 经 canvas 在绘制期写入,晚一帧
/// 才有,故出厂前已刷过两帧
fn timeline_with_records(
    cx: &mut TestAppContext,
    tag: &str,
    n: u64,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, tag);
    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: (1..=n)
                    .map(|index| TrajectoryRecord {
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
                    })
                    .collect(),
                requests: vec![],
                has_older: false,
                total: n,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    pump(cx, &mut wcx);
    pump(cx, &mut wcx);
    (store, wcx, root)
}

/// 轨道竖向中线上的 track 分数处(0 = 左缘,1 = 右缘)
fn on_track(track: Bounds<Pixels>, frac: f32) -> gpui_kit::Point<Pixels> {
    gpui_kit::point(
        track.origin.x + track.size.width * frac,
        track.origin.y + track.size.height / 2.,
    )
}

/// 在 at 处发一档滚轮:竖向像素增量 dy,> 0 = 上滚(平台口径:正 = 朝前文)
fn wheel(wcx: &mut gpui_kit::VisualTestContext, at: gpui_kit::Point<Pixels>, dy: f32) {
    wcx.simulate_event(gpui_kit::ScrollEvent {
        position: at,
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(dy))),
        ..Default::default()
    });
    wcx.run_until_parked();
}

fn timeline_viewport(cx: &mut TestAppContext, store: &Entity<AppStore>) -> Option<(f64, f64)> {
    cx.update(|app| store.read(app).trajectory.timeline_viewport)
}

/// 视口跨度;None(全览)= 1
fn span(vp: Option<(f64, f64)>) -> f64 {
    vp.map_or(1., |(a, b)| b - a)
}

fn close(actual: f64, expected: f64, what: &str) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "{what}:{actual} vs {expected}"
    );
}

/// 时间线滚轮缩放(工具条文案承诺「滚轮缩放」)。视口只有滚轮这一条写入
/// 路径,而全览态下原先只有「跨度 × exp(+ΔY×0.0015)」一个方向走得到:
/// 下滚被一个方向写反的守卫直接返回,上滚又被上限钳回全览——缩放在
/// 生产路径上从未生效。口径:上滚(ΔY > 0)放大且光标下的域分数缩放
/// 前后不动;下滚缩小;缩回全览时视口归位为 None;全览态再缩小无操作
#[gpui_kit::test]
fn timeline_wheel_zooms_in_from_the_full_view_under_the_cursor(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = timeline_with_records(cx, "tlwheel", 40);
    let track = wcx.debug_bounds("timeline-track").expect("时间线缺失");

    assert_eq!(timeline_viewport(cx, &store), None, "起始应为全览");
    // 全览态下滚(缩小):无操作
    wheel(&mut wcx, on_track(track, 0.75), -40.);
    assert_eq!(
        timeline_viewport(cx, &store),
        None,
        "全览态下滚不应改动视口"
    );

    // 轨道 3/4 处上滚一档:跨度收窄,光标下的域分数(0.75)不动
    wheel(&mut wcx, on_track(track, 0.75), 40.);
    let zoomed = timeline_viewport(cx, &store).expect("全览态上滚应放大出视口");
    assert!(span(Some(zoomed)) < 1. - 1e-9, "上滚应放大:{zoomed:?}");
    close(zoomed.0 + 0.75 * span(Some(zoomed)), 0.75, "光标锚点应保持");

    // 原地下滚同一档:缩回全览(往返的浮点末位不计)
    wheel(&mut wcx, on_track(track, 0.75), -40.);
    close(span(timeline_viewport(cx, &store)), 1., "下滚应缩小回全览");

    // 再放大一档后大幅下滚:越过全览 → 视口归位为 None(None = 全览)
    wheel(&mut wcx, on_track(track, 0.75), 40.);
    assert!(span(timeline_viewport(cx, &store)) < 1., "应先放大");
    wheel(&mut wcx, on_track(track, 0.75), -200.);
    assert_eq!(timeline_viewport(cx, &store), None, "缩回全览应归位为 None");

    let _ = std::fs::remove_dir_all(root);
}

/// 缩放下限 = 4 个操作宽(4 / 条数),且在域内钳制:左缘连续上滚,域左端
/// 钉在 0、跨度收到下限即停,再滚不改动;随后在轨道中线处下滚一档,
/// 越过域左端时钳回 0
#[gpui_kit::test]
fn timeline_wheel_zoom_stops_at_four_operations(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = timeline_with_records(cx, "tlmin", 40);
    let track = wcx.debug_bounds("timeline-track").expect("时间线缺失");

    for _ in 0..12 {
        wheel(&mut wcx, on_track(track, 0.), 200.);
    }
    let bottom = timeline_viewport(cx, &store).expect("左缘上滚应有视口");
    assert_eq!(bottom.0, 0., "左缘上滚应把域左端钉在 0:{bottom:?}");
    close(bottom.1, 0.1, "40 条时下限 = 4 个操作宽 = 0.1");

    // 已到下限再上滚:视口不动
    wheel(&mut wcx, on_track(track, 0.), 200.);
    assert_eq!(
        timeline_viewport(cx, &store),
        Some(bottom),
        "到下限再上滚不应改动视口"
    );

    // 中线下滚一档:跨度 × exp(ΔY×0.0015);左端越过域起点,钳回 0
    wheel(&mut wcx, on_track(track, 0.5), -200.);
    let wider = timeline_viewport(cx, &store).expect("缩小后仍应有视口");
    assert_eq!(wider.0, 0., "越过域左端应钳在 0:{wider:?}");
    close(wider.1, 0.1 * (200_f64 * 0.0015).exp(), "下滚一档的跨度");

    let _ = std::fs::remove_dir_all(root);
}

/// 条数 ≤ 4 时「4 个操作宽」≥ 全览,滚轮无从缩放,两个方向都该是无
/// 操作。回归锁:原先 `clamp(min_span, 1.)` 在 min > max 时 panic——
/// 短会话(1..=3 条带计时记录)的时间线上滚一下就崩
#[gpui_kit::test]
fn timeline_wheel_spares_a_track_with_fewer_than_four_spans(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = timeline_with_records(cx, "tlfew", 3);
    let track = wcx.debug_bounds("timeline-track").expect("时间线缺失");

    wheel(&mut wcx, on_track(track, 0.5), 40.);
    assert_eq!(timeline_viewport(cx, &store), None, "≤ 4 条时上滚应无操作");
    wheel(&mut wcx, on_track(track, 0.5), -40.);
    assert_eq!(timeline_viewport(cx, &store), None, "≤ 4 条时下滚应无操作");

    let _ = std::fs::remove_dir_all(root);
}

/// 滚轮方向的一致性:同一个手势(上滚)在本仓两张可缩放面上都放大。
/// 时间线存跨度(上滚 = 收窄),Mermaid 查看器存倍数(上滚 = 增大),步长
/// 同为 exp(ΔY×0.0015)——原先时间线是跨度 × exp(+ΔY×0.0015),同一
/// 手势在两张面上方向相反
#[gpui_kit::test]
fn wheel_up_zooms_in_on_both_the_timeline_and_the_mermaid_viewer(cx: &mut TestAppContext) {
    let _slot_guard = crate::kits::mermaid::VIEWER_SLOT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (store, mut wcx, root) = timeline_with_records(cx, "tl-parity", 40);
    let track = wcx.debug_bounds("timeline-track").expect("时间线缺失");
    wheel(&mut wcx, on_track(track, 0.5), 40.);
    let timeline_step = span(timeline_viewport(cx, &store));
    assert!(timeline_step < 1., "时间线上滚应放大:{timeline_step}");

    // 查看器盖在整窗之上(画布滚轮回调 stop_propagation):画布中点上滚同一档
    let source: std::sync::Arc<str> =
        "flowchart LR\n    N0[0] --> N1[1] --> N2[2] --> N3[3] --> N4[4] --> N5[5] --> N6[6] --> N7[7]\n"
            .into();
    cx.update(|app| {
        store.update(app, |s, cx| s.open_mermaid_viewer(source, None, cx));
    });
    pump(cx, &mut wcx);
    let canvas = wcx.debug_bounds("mv-canvas").expect("查看器画布应渲染");
    // 倍数基线落定:开图是哨兵 0.0(首帧 fit 回写前),步长 1.0 把它归到 1
    cx.update(|app| {
        store.update(app, |s, cx| s.set_mermaid_zoom(1.0, None, cx));
    });
    let zoom = |cx: &mut TestAppContext| {
        cx.update(|app| {
            store
                .read(app)
                .chat
                .mermaid_viewer
                .as_ref()
                .map_or(0., |v| v.zoom as f64)
        })
    };
    let before = zoom(cx);
    assert!(
        before > 0. && before < 7.,
        "基线倍数应落在上下限之内:{before}"
    );
    wheel(&mut wcx, on_track(canvas, 0.5), 40.);
    let after = zoom(cx);
    assert!(after > before, "查看器上滚应放大:{before} -> {after}");
    // 查看器按 f32、时间线按 f64 运算,末位有出入(实测 2e-8)
    let parity = after / before * timeline_step;
    assert!(
        (parity - 1.).abs() < 1e-5,
        "同一手势在两面上的相对步长应一致:{parity}"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// 缩放态下的拖选:鼠标事件拿到的都是 track 原始分数,而选区与草稿按域
/// 分数存、按域分数渲染和过滤——视口只占域的一段时二者不同。按下/
/// 移动/抬起三处都须按当前视口换算;此前缩放不可达,按下与移动两处
/// 的换算一直缺失。顺带锁住缩放态的渲染映射(域 → track)与单击选记录
#[gpui_kit::test]
fn timeline_drag_selection_follows_the_zoomed_viewport(cx: &mut TestAppContext) {
    use crate::features::trajectory::InspectTarget;

    let (store, mut wcx, root) = timeline_with_records(cx, "tl-drag", 8);
    // 视口缩到域的 0.4..0.6:第 4 条 [0.375, 0.5]、第 5 条 [0.5, 0.625]
    // 各露一半,正好铺满轨道;两侧的条在视野外
    cx.update(|app| {
        store.update(app, |st, cx| st.set_timeline_viewport(Some((0.4, 0.6)), cx));
    });
    pump(cx, &mut wcx);
    let track = wcx.debug_bounds("timeline-track").expect("时间线缺失");
    let near_px = |a: Pixels, b: Pixels, what: &str| {
        assert!(
            (f32::from(a) - f32::from(b)).abs() <= 1.,
            "{what}:{} vs {}",
            f32::from(a),
            f32::from(b)
        );
    };
    let (left, mid, right) = (
        track.origin.x,
        on_track(track, 0.5).x,
        track.origin.x + track.size.width,
    );
    let s4 = wcx.debug_bounds("tl-span-4").expect("第 4 条应在视野内");
    let s5 = wcx.debug_bounds("tl-span-5").expect("第 5 条应在视野内");
    near_px(s4.origin.x, left, "第 4 条左缘应被视口裁到轨道左缘");
    near_px(s4.right(), mid, "第 4 条右缘应在轨道中线");
    near_px(s5.origin.x, mid, "第 5 条左缘应在轨道中线");
    near_px(s5.right(), right, "第 5 条右缘应被视口裁到轨道右缘");
    assert!(
        wcx.debug_bounds("tl-span-3").is_none() && wcx.debug_bounds("tl-span-6").is_none(),
        "视野外的条不应渲染"
    );

    // 位置是 f32 像素,换算回域分数带 1e-7 量级的舍入
    let near = |actual: f64, expected: f64, what: &str| {
        assert!(
            (actual - expected).abs() < 1e-5,
            "{what}:{actual} vs {expected}"
        );
    };
    // 真机顺序:按下 →(窗口级 move/up 监听在拖拽态的下一帧才注册)→ 拖 → 抬起。
    // track 的 25% → 75% = 域的 0.45 → 0.55
    let mods = gpui_kit::Modifiers::default();
    let (down, up) = (on_track(track, 0.25), on_track(track, 0.75));
    wcx.simulate_mouse_down(down, MouseButton::Left, mods);
    cx.run_until_parked();
    pump(cx, &mut wcx);
    wcx.simulate_mouse_move(up, MouseButton::Left, mods);
    cx.run_until_parked();
    let (drag, draft) = cx.update(|app| {
        let t = &store.read(app).trajectory;
        (t.timeline_drag, t.timeline_draft)
    });
    near(
        drag.expect("按下应开启拖拽"),
        0.45,
        "拖拽锚点应换算成域分数",
    );
    let draft = draft.expect("拖动应产生草稿");
    near(draft.0, 0.45, "草稿左端应换算成域分数");
    near(draft.1, 0.55, "草稿右端应换算成域分数");
    // 草稿即时过滤台账:只有第 4、5 条与域 (0.45, 0.55) 相交
    pump(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("trajectory-row-4").is_some()
            && wcx.debug_bounds("trajectory-row-5").is_some(),
        "草稿区间内的行应可见"
    );
    assert!(
        wcx.debug_bounds("trajectory-row-3").is_none()
            && wcx.debug_bounds("trajectory-row-6").is_none(),
        "草稿区间外的行应被过滤"
    );

    wcx.simulate_mouse_up(up, MouseButton::Left, mods);
    cx.run_until_parked();
    let (selection, drag) = cx.update(|app| {
        let t = &store.read(app).trajectory;
        (t.timeline_selection, t.timeline_drag)
    });
    assert!(drag.is_none(), "松手应结束拖拽");
    let selection = selection.expect("松手应提交选区");
    near(selection.0, 0.45, "选区左端应是域分数");
    near(selection.1, 0.55, "选区右端应是域分数");

    // 同一视口下单击 track 75%(域 0.55,落在第 5 条上):选中该记录。条形由
    // 自己的 on_click 选,窗口级抬起监听不再选第二次——两处都选会把这个
    // 开关切回去(原先按下与抬起之间过一帧的点击,检查器打不开)
    wcx.simulate_mouse_down(up, MouseButton::Left, mods);
    cx.run_until_parked();
    pump(cx, &mut wcx);
    wcx.simulate_mouse_up(up, MouseButton::Left, mods);
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).trajectory.inspector),
        Some(InspectTarget::Record(5)),
        "缩放态下单击应选中光标下的记录"
    );

    // 抖动 1px 的点击仍按点击算(位移按 track 像素计):不提交细条选区,只选
    // 中记录。抬起时若不把光标折算回域分数,这次点击会被当成拖拽
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_timeline_selection(None, cx);
            st.close_inspector(cx);
        });
    });
    let jit = on_track(track, 0.6);
    let jit1 = gpui_kit::point(jit.x + px(1.), jit.y);
    wcx.simulate_mouse_down(jit, MouseButton::Left, mods);
    cx.run_until_parked();
    pump(cx, &mut wcx);
    wcx.simulate_mouse_move(jit1, MouseButton::Left, mods);
    cx.run_until_parked();
    wcx.simulate_mouse_up(jit1, MouseButton::Left, mods);
    cx.run_until_parked();
    let (selection, inspector) = cx.update(|app| {
        let t = &store.read(app).trajectory;
        (t.timeline_selection, t.inspector)
    });
    assert!(
        selection.is_none(),
        "抖动 1px 的点击不应提交选区:{selection:?}"
    );
    assert_eq!(
        inspector,
        Some(InspectTarget::Record(5)),
        "抖动 1px 的点击仍应选中记录"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// 「切耗时」换的是域的定义(等宽序列 → 按耗时),同一组域分数在两种
/// 模式下指向不同记录——选区因而在切换时清空,缩放视口同理
#[gpui_kit::test]
fn timeline_duration_toggle_resets_the_zoom(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = timeline_with_records(cx, "tl-mode", 40);
    let track = wcx.debug_bounds("timeline-track").expect("时间线缺失");
    wheel(&mut wcx, on_track(track, 0.5), 40.);
    assert!(span(timeline_viewport(cx, &store)) < 1., "应先放大");

    click_sel(&mut wcx, "traj-toolbar-duration");
    pump(cx, &mut wcx);
    assert_eq!(
        timeline_viewport(cx, &store),
        None,
        "切换耗时模式应回到全览"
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

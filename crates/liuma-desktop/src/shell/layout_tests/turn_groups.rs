//! 轮内过程的两级折叠与状态行:折叠组、中断轮、todo / TurnStatus / 压缩行、入场动画

use super::support::*;
use super::*;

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

fn bounds_bottom(b: Bounds<Pixels>) -> Pixels {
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

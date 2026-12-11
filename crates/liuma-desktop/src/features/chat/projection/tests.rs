//! 会话投影单元测试(自父模块原样迁出,内容不变)。

use super::*;
use liuma_core::export::summarize_call;

/// 视口顶 → 当前轮锚:最近一个行槽 ≤ top 的已加载锚(未加载锚
/// slot_ix=None 永不命中;钉底跟随态 top=行槽数,命中最后一个)。
/// 导航轨 paint 相期位置标记的权威口径回归锁
#[test]
fn current_nav_ix_picks_nearest_loaded_anchor_at_or_above_top() {
    let slots = vec![Some(0), Some(5), None, Some(9)];
    assert_eq!(current_nav_ix(&slots, 0), Some(0), "视口在第 1 轮");
    assert_eq!(current_nav_ix(&slots, 4), Some(0), "未过下一锚维持第 1 轮");
    assert_eq!(current_nav_ix(&slots, 5), Some(1), "边界行本身上算跨入");
    assert_eq!(current_nav_ix(&slots, 8), Some(1));
    assert_eq!(current_nav_ix(&slots, 7), Some(1), "未加载锚不是位置");
    assert_eq!(current_nav_ix(&slots, 100), Some(3), "钉底 = 最后一个");
    assert_eq!(current_nav_ix(&[], 0), None, "无锚无位置");
    assert_eq!(current_nav_ix(&[None, None], 5), None, "全未加载无位置");
}

/// 标记渲染形态的回落:窗口边界之上(正在看更早轮的尾部、其锚
/// 未加载)落到已加载首锚的**前一个**锚,而非列表首锚——全量加载
/// 时代两者恰好同一,窗口化后回落首锚 = 标记瞬跳到未加载区顶部
#[test]
fn clamped_nav_ix_falls_back_to_anchor_before_loaded_window() {
    // 10 锚:前 6 未加载,后 4 已加载(行槽 50/60/70/80)
    let slots = vec![
        None,
        None,
        None,
        None,
        None,
        None,
        Some(50),
        Some(60),
        Some(70),
        Some(80),
    ];
    // 命中区:与 current_nav_ix 一致
    assert_eq!(current_nav_ix_clamped(&slots, 80), 9);
    assert_eq!(
        current_nav_ix_clamped(&slots, 55),
        6,
        "仍在锚 6 区间(锚 7 行号 60 未到)"
    );
    assert_eq!(current_nav_ix_clamped(&slots, 60), 7);
    assert_eq!(
        current_nav_ix_clamped(&slots, 50),
        6,
        "最老已加载锚命中自身"
    );
    // 边界区(50 之上):回落到已加载首锚(6)的前一个 = 5,
    // 而不是跳到列表首锚 0
    assert_eq!(current_nav_ix_clamped(&slots, 49), 5);
    assert_eq!(current_nav_ix_clamped(&slots, 0), 5);
    // 全量加载(无未加载锚):之上回落首锚 0(与旧行为一致)
    let full = vec![Some(0), Some(5), None, Some(9)];
    assert_eq!(current_nav_ix_clamped(&full, 0), 0);
    // 全未加载 / 空:兜底 0
    assert_eq!(current_nav_ix_clamped(&[None, None], 5), 0);
    assert_eq!(current_nav_ix_clamped(&[], 0), 0);
}

/// session/queue items 解析:queued/steering 分流、preview 拼接、
/// 非文本块置不可编辑
#[test]
fn parse_queue_items_splits_placement_and_preview() {
    let items = serde_json::json!([
        {
            "id": "q1",
            "placement": "queued",
            "message": { "role": "user", "content": [ { "type": "text", "text": "排队的问题" } ] }
        },
        {
            "id": "s1",
            "placement": "steering",
            "message": { "role": "user", "content": [
                { "type": "text", "text": "插队的" },
                { "type": "image", "url": "x" }
            ] }
        }
    ]);
    let entries = parse_queue_items(items.as_array().cloned().unwrap());
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].placement, QueuePlacement::Queued);
    assert_eq!(entries[0].preview, "排队的问题");
    assert_eq!(entries[0].text.as_deref(), Some("排队的问题"));
    assert_eq!(entries[1].placement, QueuePlacement::Steering);
    assert_eq!(entries[1].preview, "插队的");
    assert_eq!(entries[1].text, None, "含图片块 = 不可编辑");
}

/// 回归锁(queue dock 多行预览溢出):多行消息的 preview 必须单行化
/// (空白折叠 + 截断)——truncate 对硬换行失效,多行原文会溢出 36px
/// 行框被 composer 盖住;编辑面 text 保留原文不受归一化污染
#[test]
fn parse_queue_items_normalizes_preview_to_single_line() {
    let items = serde_json::json!([
        {
            "id": "q1",
            "placement": "queued",
            "message": { "role": "user", "content": [ { "type": "text",
                "text": "  第一行\n第二行\r\n\t第三行\u{3000}末行  " } ] }
        },
        {
            "id": "s1",
            "placement": "steering",
            "message": { "role": "user", "content": [
                { "type": "text", "text": "a\n\nb" },
                { "type": "image", "url": "x" }
            ] }
        }
    ]);
    let entries = parse_queue_items(items.as_array().cloned().unwrap());
    assert_eq!(entries.len(), 2);
    // 纯文本条目:preview 单行化,text 保留原文(编辑链路回填输入框)
    assert_eq!(entries[0].preview, "第一行 第二行 第三行 末行");
    assert_eq!(
        entries[0].text.as_deref(),
        Some("  第一行\n第二行\r\n\t第三行\u{3000}末行  ")
    );
    assert_eq!(entries[0].full_text(), entries[0].text.as_deref().unwrap());
    // 含非文本块条目:不可编辑,full_text 回落单行 preview
    assert_eq!(entries[1].preview, "a b");
    assert_eq!(entries[1].text, None);
    assert_eq!(entries[1].full_text(), "a b");
    // 任何条目的展示面都不再携带换行
    for e in &entries {
        assert!(!e.preview.contains('\n'), "preview 必须单行");
    }
}

use liuma_core::proto::SurfaceOp;
use serde_json::json;

fn ev(ty: &str, seq: u64, data: Value) -> SessionEvent {
    SessionEvent {
        ty: ty.into(),
        seq,
        time: 0,
        data,
        source_event_seqs: None,
        surface_op: Some(SurfaceOp::Append),
        ignorable: None,
    }
}

/// 回归锁(乐观替换):pending_user 在同 id 的 user/message 到达后
/// 原位消解(节点入列、气泡出列);不同 id 不误伤
#[test]
fn optimistic_pending_user_resolves_by_id() {
    let mut st = ChatState::default();
    st.pending_user.push(PendingUser {
        id: "m-1".into(),
        text: "hello".into(),
    });
    st.apply(&ev(
        "user/message",
        2,
        json!({
            "id": "m-1", "role": "user",
            "content": [ { "type": "text", "text": "hello" } ],
            "source": { "kind": "user" },
        }),
    ));
    assert!(
        st.nodes.iter().any(|n| n.key() == "user:2"),
        "user/message 节点应入列"
    );
    assert!(st.pending_user.is_empty(), "同 id pending 应消解");
    // 不同 id:不消解(下一轮再收)
    st.pending_user.push(PendingUser {
        id: "m-2".into(),
        text: "other".into(),
    });
    st.apply(&ev(
        "user/message",
        5,
        json!({
            "id": "m-9", "role": "user",
            "content": [ { "type": "text", "text": "x" } ],
            "source": { "kind": "user" },
        }),
    ));
    assert_eq!(st.pending_user.len(), 1, "不同 id 不误伤");
}

/// 回归锁(乐观回收):hook 拒绝路径 turn/start→turn/end(无
/// user/message)不残留永久 pending 气泡;正常收尾也复位认领标记
#[test]
fn optimistic_pending_user_cleared_on_unclaimed_turn_end() {
    let mut st = ChatState::default();
    st.pending_user.push(PendingUser {
        id: "m-1".into(),
        text: "hi".into(),
    });
    st.apply(&ev("turn/start", 1, json!({ "turn": 1 })));
    assert!(st.pending_user_claimed, "turn/start 应置认领标记");
    st.apply(&ev(
        "turn/end",
        3,
        json!({ "reason": { "kind": "blocked" } }),
    ));
    assert!(
        st.pending_user.is_empty(),
        "拒绝收尾的 turn 不得残留 pending"
    );
    assert!(!st.pending_user_claimed, "认领标记应复位");
}

/// 回归锁(通知 turn 夹层):驱动认领 steer(宿主通知)优先于
/// pending,空闲期通知 turn 会插在用户发送与认领之间——条目仍在
/// 队列快照(未被认领)时 turn/end 不得回收其乐观气泡;出队后仍
/// 无 user/message(hook 拒绝)才回收
#[test]
fn optimistic_pending_user_survives_intervening_notice_turn() {
    let mut st = ChatState::default();
    st.pending_user.push(PendingUser {
        id: "m-1".into(),
        text: "hi".into(),
    });
    // 队列快照仍含 m-1(queued 待认领)→ 通知 turn 的 start/end
    // 全程不得回收
    st.queue = vec![QueueEntry {
        id: "m-1".into(),
        placement: QueuePlacement::Queued,
        preview: "hi".into(),
        text: Some("hi".into()),
    }];
    st.apply(&ev("turn/start", 1, json!({ "turn": 2 })));
    st.apply(&ev(
        "turn/end",
        3,
        json!({ "reason": { "kind": "end_turn" } }),
    ));
    assert_eq!(st.pending_user.len(), 1, "未认领条目跨通知 turn 保留");

    // 驱动认领(出队帧先于其 turn)后被 hook 拒绝 → 回收
    st.queue.clear();
    st.apply(&ev("turn/start", 4, json!({ "turn": 3 })));
    st.apply(&ev(
        "turn/end",
        6,
        json!({ "reason": { "kind": "blocked" } }),
    ));
    assert!(
        st.pending_user.is_empty(),
        "出队后拒绝收尾的 turn 回收 pending"
    );
}

/// 全回合样本(对齐 translate.rs 测试序列)
fn full_turn() -> Vec<SessionEvent> {
    vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev(
            "user/message",
            2,
            json!({
                "id": "u1", "role": "user",
                "content": [ { "type": "text", "text": "hi" } ],
                "source": { "kind": "user" },
            }),
        ),
        ev("step/start", 3, json!({ "turn": 1, "step": 1 })),
        ev(
            "assistant/chunk",
            4,
            json!({ "turn": 1, "step": 1, "chunk": { "type": "text-delta", "index": 0, "text": "he" } }),
        ),
        ev(
            "assistant/chunk",
            5,
            json!({ "turn": 1, "step": 1, "chunk": { "type": "text-delta", "index": 0, "text": "llo" } }),
        ),
        ev(
            "assistant/reasoning",
            6,
            json!({ "turn": 1, "step": 1, "text": "思考中" }),
        ),
        ev(
            "assistant/message",
            7,
            json!({
                "turn": 1, "step": 1,
                "message": { "id": "m1", "role": "assistant",
                    "content": [ { "type": "text", "text": "hello" } ] },
                "usage": { "durationMs": 100, "ttftMs": 50, "outputTokens": 5 },
            }),
        ),
        ev(
            "tool/call",
            8,
            json!({ "turn": 1, "step": 2, "callId": "8", "name": "bash", "arguments": "{\"command\":\"ls -la\"}" }),
        ),
        ev(
            "tool/result",
            9,
            json!({
                "turn": 1, "step": 2,
                "message": { "id": "m2", "role": "user", "content": [ {
                    "type": "tool-result", "toolCallId": "8",
                    "content": [ { "type": "text", "text": "file-a" } ],
                    "isError": false } ] },
            }),
        ),
        ev(
            "assistant/message",
            10,
            json!({
                "turn": 1, "step": 3,
                "message": { "id": "m3", "role": "assistant",
                    "content": [ { "type": "text", "text": "done" } ] },
            }),
        ),
        ev(
            "turn/end",
            11,
            json!({ "turn": 1, "reason": { "kind": "completed" } }),
        ),
    ]
}

#[test]
fn full_turn_projection() {
    let mut st = ChatState::default();
    st.merge_history(full_turn());
    assert!(!st.running);
    let keys: Vec<&str> = st.nodes.iter().map(|n| n.key()).collect();
    assert_eq!(
        keys,
        vec!["user:2", "a:1:1", "call:8", "a:1:3", "turn-end:11"]
    );
    // 用户节点来自 user/message(seq 2)
    assert!(matches!(&st.nodes[0], ChatNode::User { text, .. } if text == "hi"));
    // 助手流式定稿:chunk 拼接被定稿文本覆盖,usage 附着
    match &st.nodes[1] {
        ChatNode::Assistant {
            text,
            reasoning,
            streaming,
            usage,
            ..
        } => {
            assert_eq!(text, "hello");
            assert_eq!(reasoning, "思考中");
            assert!(!streaming);
            assert_eq!(usage.as_ref().unwrap()["durationMs"], 100);
        }
        other => panic!("expected assistant, got {other:?}"),
    }
    // 工具配对:running → done,输出附着
    match &st.nodes[2] {
        ChatNode::Tool {
            name,
            summary,
            state,
            output,
            ..
        } => {
            assert_eq!(name, "bash");
            assert_eq!(summary, "ls -la");
            assert_eq!(*state, ToolState::Done);
            assert_eq!(output.as_deref(), Some("file-a"));
        }
        other => panic!("expected tool, got {other:?}"),
    }
    // 回合收尾:轮号/收尾时刻入节点(turn_usage 桶由 stats 帧另行喂入)
    match &st.nodes[4] {
        ChatNode::TurnTail {
            aborted,
            turn,
            ended_ms,
            run_ms,
            ..
        } => {
            assert!(!aborted);
            assert_eq!(*turn, 1);
            assert_eq!(*ended_ms, 0);
            assert_eq!(*run_ms, 0);
        }
        other => panic!("expected turn tail, got {other:?}"),
    }
}

/// 轮墙钟用时:turn/start 与 turn/end 信封时刻差
#[test]
fn turn_tail_tracks_run_ms() {
    let mut st = ChatState::default();
    let mut start = ev("turn/start", 1, json!({ "turn": 1 }));
    start.time = 1_000;
    st.apply(&start);
    let mut end = ev(
        "turn/end",
        9,
        json!({ "turn": 1, "reason": { "kind": "completed" } }),
    );
    end.time = 31_000;
    st.apply(&end);
    match &st.nodes[0] {
        ChatNode::TurnTail { turn, run_ms, .. } => {
            assert_eq!(*turn, 1);
            assert_eq!(*run_ms, 30_000);
        }
        other => panic!("expected turn tail, got {other:?}"),
    }
}

/// 压缩事件对:summary → Compaction 标记行(带统计);error →
/// Notice 通告(手动压缩失败/空反馈)
#[test]
fn compaction_events_project_marker_and_notice() {
    // 进行位由 /compact 受理置位(本地),终局事件清位
    let mut st = ChatState {
        compact_running: true,
        ..Default::default()
    };
    st.apply(&ev(
        "compaction/summary",
        2,
        json!({ "summary": "ckpt body", "items": 5, "shadowedTokens": 1234,
                    "prunedItems": 2 }),
    ));
    assert!(!st.compact_running, "summary 终局应清进行位");
    match &st.nodes[0] {
        ChatNode::Compaction {
            key,
            items,
            tokens,
            pruned,
        } => {
            assert_eq!(key, "cpt:2", "key 的 seq 就是台账定位锚");
            assert_eq!(*items, Some(5));
            assert_eq!(*tokens, Some(1234));
            assert_eq!(*pruned, Some(2), "已生效裁掉条数");
        }
        other => panic!("expected compaction marker, got {other:?}"),
    }
    // kind=empty → 中性状态行;节点只带 key,文案渲染期取词典
    // (宿主载荷里的英文 settlement 不落节点 = 结构上锁死中英混排
    // 的回归)
    st.compact_running = true;
    st.apply(&ev(
        "compaction/error",
        3,
        json!({ "kind": "empty", "message": "No compactable history yet." }),
    ));
    assert!(!st.compact_running, "empty 终局应清进行位");
    match &st.nodes[1] {
        ChatNode::CompactStatus { key } => assert_eq!(key, "cpt-empty:3"),
        other => panic!("expected compact status, got {other:?}"),
    }
    assert!(
        !format!("{:?}", st.nodes[1]).contains("No compactable history yet."),
        "空反馈节点不得携带宿主英文原文(渲染期走词典)"
    );
    // kind=error(真实失败)→ 红色通告,文本 = 消息原文(无「压缩:」前缀)
    st.apply(&ev(
        "compaction/error",
        4,
        json!({ "kind": "error", "message": "boom" }),
    ));
    match &st.nodes[2] {
        ChatNode::Notice {
            key,
            kind: NoticeKind::Compaction { text },
        } => {
            assert_eq!(key, "cpt-err:4");
            assert_eq!(text, "boom");
        }
        other => panic!("expected notice, got {other:?}"),
    }
    // 旧日志无 kind(向后兼容):视作真实失败走红色通告
    st.apply(&ev("compaction/error", 5, json!({ "message": "legacy" })));
    match &st.nodes[3] {
        ChatNode::Notice {
            kind: NoticeKind::Compaction { text },
            ..
        } => assert_eq!(text, "legacy"),
        other => panic!("expected notice, got {other:?}"),
    }
}

/// 排队中的压缩任务在回合结束后晋升为进行态(turn/end;驱动仅在
/// turn 间隙取压缩任务),终局事件清位
#[test]
fn compact_queued_promotes_on_turn_end() {
    let mut st = ChatState {
        compact_queued: true,
        ..Default::default()
    };
    st.apply(&ev("turn/end", 1, json!({ "reason": {} })));
    assert!(!st.compact_queued, "回合结束应清排队位");
    assert!(st.compact_running, "排队应晋升为进行态");
    st.apply(&ev(
        "compaction/error",
        2,
        json!({ "kind": "empty", "message": "No compactable history yet." }),
    ));
    assert!(!st.compact_running, "终局事件应清进行位");
}

/// 进度直播态:置进行位 + 快照入状态;终局 done 清进度、summary
/// 收尾时挂完成闪(有进度会话才闪);failed 留「压缩未完成」行,
/// 下一轮 turn/start 清掉
#[test]
fn compaction_progress_streams_and_settles() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "compaction/progress",
        1,
        json!({ "phase": "summarize", "generatedChars": 0, "elapsedMs": 0,
                    "estimatedTokens": 8000, "throughSeq": 42, "items": 9, "manual": false }),
    ));
    assert!(st.compact_running, "进度即进行态(自动路径此前没有开始信号)");
    let p = st.compact_progress.clone().expect("进度快照");
    assert_eq!(p.phase, "summarize");
    assert_eq!(p.percent(), 0.0);

    st.apply(&ev(
        "compaction/progress",
        2,
        json!({ "phase": "summarize", "generatedChars": 1000, "elapsedMs": 900,
                    "estimatedTokens": 8000, "throughSeq": 42, "items": 9, "manual": false }),
    ));
    let p = st.compact_progress.clone().expect("进度快照");
    assert_eq!(p.percent(), 50.0, "分母 = 8000×0.25 = 2000 字符");
    // 封顶 99:完成由 done 相位宣告,条不自己宣布完成
    assert_eq!(
        CompactProgress {
            generated_chars: u64::MAX,
            ..p.clone()
        }
        .percent(),
        99.0
    );
    assert_eq!(p.elapsed_ms, 900);

    // summary 先到:清进度 + 挂完成闪(键 = 该标记行)
    st.apply(&ev(
        "compaction/summary",
        3,
        json!({ "summary": "s", "throughSeq": 42, "items": 9, "shadowedTokens": 8000 }),
    ));
    assert!(st.compact_progress.is_none(), "落档即清进度");
    assert!(!st.compact_running);
    assert_eq!(
        st.compact_settled.as_ref().map(|(k, _)| k.as_str()),
        Some("cpt:3"),
        "完成闪挂在刚落档的标记行上"
    );
    // done 相位只清进度(不覆盖完成闪)
    st.apply(&ev(
        "compaction/progress",
        4,
        json!({ "phase": "done", "generatedChars": 1000, "elapsedMs": 1200,
                    "estimatedTokens": 8000, "throughSeq": 42, "items": 9, "manual": false }),
    ));
    assert!(st.compact_progress.is_none());
    assert!(st.compact_settled.is_some());
    // 下一轮开场清收尾态
    st.apply(&ev("turn/start", 5, json!({ "turn": 2 })));
    assert!(st.compact_settled.is_none(), "完成闪不跨轮滞留");
}

/// 失败终局:自动路径没有 compaction/error,这行是唯一信号;
/// 静态留行,下一轮清
#[test]
fn compaction_progress_failed_lingers_until_next_turn() {
    let mut st = ChatState {
        compact_running: true,
        ..Default::default()
    };
    st.apply(&ev(
        "compaction/progress",
        1,
        json!({ "phase": "failed", "generatedChars": 300, "elapsedMs": 1200,
                    "estimatedTokens": 8000, "throughSeq": 7, "items": 3, "manual": false }),
    ));
    assert!(!st.compact_running, "终局即收进行位(不再呼吸)");
    let p = st.compact_progress.as_ref().expect("失败行留驻");
    assert!(p.terminal() && p.phase == "failed");
    st.apply(&ev("turn/start", 2, json!({ "turn": 2 })));
    assert!(st.compact_progress.is_none(), "新回合清失败行");
}

/// 进度与完成闪纯属 UI 瞬态:只有它们不同的两个状态必须相等
/// (否则每 tick 都判不等 → 触发全量重绘)
#[test]
fn progress_fields_stay_out_of_equality() {
    let base = ChatState::default;
    let mut a = base();
    let mut b = base();
    // 逐字段都不同(含折叠身份);仍在相等性之外
    a.compact_progress = Some(CompactProgress {
        phase: "summarize".into(),
        generated_chars: 10,
        elapsed_ms: 5,
        estimated_tokens: 8000,
        through_seq: 42,
    });
    b.compact_progress = Some(CompactProgress {
        phase: "judge".into(),
        generated_chars: 9999,
        elapsed_ms: 900,
        estimated_tokens: 8001,
        through_seq: 43,
    });
    b.compact_settled = Some(("cpt:1".into(), std::time::Instant::now()));
    assert_eq!(a, b, "进度/完成闪不入相等性");
}

/// 错误终止的回合:Notice 通告替代收尾行,running 复位
/// (translate 把 durable turn/error 译为 turn/end{kind:"error"})
#[test]
fn error_turn_end_projects_notice() {
    let mut st = ChatState::default();
    st.apply(&ev("turn/start", 1, json!({ "turn": 1 })));
    st.apply(&ev("user/message", 2, json!({ "content": "hi" })));
    assert!(st.running);
    st.apply(&ev(
        "turn/end",
        3,
        json!({
            "turn": 1,
            "reason": {
                "kind": "error",
                "error": { "code": "TRANSPORT", "message": "读超时" },
            },
        }),
    ));
    assert!(!st.running);
    match st.nodes.last() {
        Some(ChatNode::Notice {
            kind: NoticeKind::TurnError { detail },
            ..
        }) => {
            let detail = detail.as_deref().unwrap_or_default();
            assert!(detail.contains("读超时"), "通告应含错误信息: {detail}");
        }
        other => panic!("expected notice, got {other:?}"),
    }
    assert!(
        !st.nodes
            .iter()
            .any(|n| matches!(n, ChatNode::TurnTail { .. })),
        "错误终止不应再出收尾行"
    );
}

/// 4a:user/message + source.kind≠user 折叠为注入行(渲染紧跟用户气泡)。
/// 事件序已由引擎保证「真实用户先、注入后」,注入行按 seq 直接追加,
/// 无需缓冲;注入行由 source.kind 分流识别。
#[test]
fn context_message_projects_after_user() {
    let mut st = ChatState::default();
    // 注入行(user/message + source.kind=agent-instructions)
    st.apply(&ev(
        "user/message",
        1,
        json!({
            "id": "ctx-1",
            "role": "user",
            "content": [ { "type": "text", "text": "AGENTS.md 全文" } ],
            "source": { "kind": "agent-instructions", "form": "instructions" },
        }),
    ));
    // 真实用户消息
    st.apply(&ev(
        "user/message",
        2,
        json!({ "content": [ { "type": "text", "text": "hi" } ] }),
    ));
    assert_eq!(st.nodes.len(), 2);
    match &st.nodes[0] {
        ChatNode::Context {
            content, source, ..
        } => {
            assert_eq!(content, "AGENTS.md 全文");
            assert_eq!(source["kind"], "agent-instructions");
        }
        other => panic!("第 0 节点应为注入行,实际 {other:?}"),
    }
    match &st.nodes[1] {
        ChatNode::User { text, .. } => assert_eq!(text, "hi"),
        other => panic!("第 1 节点应为用户消息,实际 {other:?}"),
    }
}

/// 结算/回发通知(user/message + 非用户 source.kind)是模型侧
/// turn 输入:投影不为其建任何节点——转录完全不渲染(与 Claude
/// Code 的 task-notification 同款形态:通知给模型,用户看任务面板);
/// 直播与历史同走本分支,无「先渲染后折叠」的闪现
#[test]
fn settlement_notices_project_to_nothing() {
    let mut st = ChatState::default();
    for kind in ["subagent-settled", "subagent-message", "shell-job-settled"] {
        st.apply(&ev(
            "user/message",
            1,
            json!({
                "id": "notice-1",
                "role": "user",
                "content": [ { "type": "text", "text": "Background job settled." } ],
                "source": {
                    "kind": kind,
                    "form": "notice",
                    "summary": "Background job settled.",
                    "senderSessionId": "s-1",
                },
            }),
        ));
    }
    // 真实用户消息不受影响
    st.apply(&ev(
        "user/message",
        2,
        json!({ "content": [ { "type": "text", "text": "hi" } ] }),
    ));
    assert_eq!(st.nodes.len(), 1, "通知零节点,仅剩用户消息");
    match &st.nodes[0] {
        ChatNode::User { text, .. } => assert_eq!(text, "hi"),
        other => panic!("唯一节点应为用户消息,实际 {other:?}"),
    }
}

/// ask 族事件折叠:requested 建行(deadline 派生)→ timed-out 转
/// Continued(清 deadline)→ answered 收 Answered + 答案批;无 callId
/// 的骑通道问询不建行。
#[test]
fn ask_events_fold_row_phases() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "ask/requested",
        10,
        json!({
            "id": "r1", "callId": "7", "timeoutSec": 30,
            "questions": [ { "id": "q1", "question": "继续?" } ],
        }),
    ));
    let row = st.asks.get("call:7").expect("requested 建行");
    assert_eq!(row.rpc_id, "r1");
    assert_eq!(row.phase, AskPhase::Open);
    // ev 夹具信封时间恒 0:deadline = 0 + timeoutSec
    assert_eq!(
        row.deadline_ms,
        Some(30_000),
        "deadline = 信封时间 + timeoutSec"
    );
    // 无 callId(骑通道)不建行
    st.apply(&ev(
        "ask/requested",
        11,
        json!({ "id": "r2", "timeoutSec": -1, "questions": [] }),
    ));
    assert_eq!(st.asks.len(), 1);
    // 超时 → Continued
    st.apply(&ev(
        "ask/timed-out",
        50,
        json!({ "id": "r1", "callId": "7" }),
    ));
    let row = st.asks.get("call:7").expect("行仍在");
    assert_eq!(row.phase, AskPhase::Continued);
    assert_eq!(row.deadline_ms, None, "转持续清倒计时");
    // 迟到应答 → Answered + 答案
    st.apply(&ev(
        "ask/answered",
        60,
        json!({
            "id": "r1", "callId": "7", "late": true,
            "answers": [ { "id": "q1", "selected": ["是"] } ],
        }),
    ));
    let row = st.asks.get("call:7").expect("行仍在");
    assert_eq!(row.phase, AskPhase::Answered);
    assert_eq!(
        row.answers
            .as_ref()
            .and_then(|a| a[0]["selected"][0].as_str()),
        Some("是")
    );
    // 取消相位(另一行)
    st.apply(&ev(
        "ask/requested",
        70,
        json!({ "id": "r3", "callId": "9", "timeoutSec": -1, "questions": [] }),
    ));
    st.apply(&ev(
        "ask/cancelled",
        80,
        json!({ "id": "r3", "callId": "9" }),
    ));
    assert_eq!(
        st.asks.get("call:9").map(|r| r.phase),
        Some(AskPhase::Cancelled)
    );
}

/// 迟到应答通知(ask-answer steer 的 user/message)不建节点:答案
/// 归宿是 ask 行摘要与只读回看,转录不重复渲染注入文本。
#[test]
fn late_answer_notice_not_rendered() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "user/message",
        1,
        json!({
            "id": "notice-late",
            "role": "user",
            "content": [ {
                "type": "text",
                "text": "{\"kind\":\"answer_to_pending_question\",\"callId\":\"7\"}"
            } ],
            "source": { "kind": "ask-answer", "callId": "7", "outcome": "answered" },
        }),
    ));
    assert!(st.nodes.is_empty(), "迟到应答通知零节点");
}

/// 被杀回合(日志无 `turn/end`)重放后,未落定的调用必须冻结为
/// `Stopped`。
///
/// 否则它永远停 `Running`,而渲染层为 Running 挂的是 `repeat()` 扫光
/// 动画——一个这样的节点就让整窗 60fps 永久重绘(实测 CPU 60%+、
/// 空闲不停)。真机取证:会话日志末尾 `tool/call` 之后直接是
/// `decision/answered`,既无 `tool/result` 也无 `turn/end`
#[test]
fn killed_turn_freezes_unfinished_calls() {
    let mut st = ChatState::default();
    st.merge_history(vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev("step/start", 2, json!({ "turn": 1, "step": 1 })),
        ev(
            "tool/call",
            3,
            json!({ "name": "bash", "arguments": {}, "callId": "c1" }),
        ),
        // 日志到此为止:没有 tool/result、没有 turn/end
    ]);
    let state_of = |st: &ChatState| {
        st.nodes.iter().find_map(|n| match n {
            ChatNode::Tool { state, .. } => Some(*state),
            _ => None,
        })
    };
    assert_eq!(
        state_of(&st),
        Some(ToolState::Running),
        "重放后本就应停在执行中(引擎未收尾)"
    );
    st.freeze_unfinished_calls();
    assert_eq!(
        state_of(&st),
        Some(ToolState::Stopped),
        "冻结后不得再留 Running(否则扫光动画永久烧 CPU)"
    );
    // 已有终局的调用不受影响
    let mut done = ChatState::default();
    done.merge_history(vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev(
            "tool/call",
            2,
            json!({ "turn": 1, "step": 1, "callId": "c9",
                        "name": "bash", "arguments": "{}" }),
        ),
        ev(
            "tool/result",
            3,
            json!({
                "turn": 1, "step": 1,
                "message": { "id": "m9", "role": "user", "content": [ {
                    "type": "tool-result", "toolCallId": "c9",
                    "content": [ { "type": "text", "text": "ok" } ],
                    "isError": false } ] },
            }),
        ),
    ]);
    let before = state_of(&done);
    done.freeze_unfinished_calls();
    assert_eq!(state_of(&done), before, "已落定的调用不应被改写");
}

#[test]
fn streaming_chunks_accumulate() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "assistant/chunk",
        1,
        json!({ "turn": 1, "step": 1, "chunk": { "text": "ab" } }),
    ));
    st.apply(&ev(
        "assistant/chunk",
        2,
        json!({ "turn": 1, "step": 1, "chunk": { "text": "cd" } }),
    ));
    assert_eq!(st.nodes.len(), 1);
    match &st.nodes[0] {
        ChatNode::Assistant {
            text, streaming, ..
        } => {
            assert_eq!(text, "abcd");
            assert!(streaming);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn tool_error_pairs() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "tool/call",
        1,
        json!({ "turn": 1, "step": 1, "callId": "1", "name": "bash", "arguments": "{}" }),
    ));
    st.apply(&ev(
        "tool/result",
        2,
        json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "1", "isError": true,
                "content": [ { "type": "text", "text": "boom" } ] } ] },
        }),
    ));
    match &st.nodes[0] {
        ChatNode::Tool { state, output, .. } => {
            assert_eq!(*state, ToolState::Error);
            assert_eq!(output.as_deref(), Some("boom"));
        }
        other => panic!("{other:?}"),
    }
}

/// present 宣告收集:成功 result 的 present 视图 → TurnTail 交付
#[test]
fn present_result_collects_deliverable() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "tool/call",
        1,
        json!({ "turn": 1, "step": 1, "callId": "c1", "name": "present", "arguments": "{}" }),
    ));
    st.apply(&ev(
        "tool/result",
        2,
        json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "c1", "isError": false,
                "content": [ { "type": "text", "text": "presented a.md" } ] } ] },
            "view": { "card": "present", "path": "a.md", "description": "季度汇总" },
        }),
    ));
    st.apply(&ev(
        "turn/end",
        3,
        json!({ "turn": 1, "reason": { "kind": "done" } }),
    ));
    match &st.nodes.last() {
        Some(ChatNode::TurnTail { deliverables, .. }) => {
            assert_eq!(
                deliverables,
                &vec![Deliverable {
                    path: "a.md".into(),
                    description: Some("季度汇总".into()),
                    stat: None,
                    announced: true,
                }]
            );
        }
        other => panic!("{other:?}"),
    }
}

/// 去重:同 path 重复宣告保留首见位置、description 后到覆盖
#[test]
fn present_dedup_keeps_first_position_last_description() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "tool/call",
        1,
        json!({ "turn": 1, "step": 1, "callId": "c1", "name": "present", "arguments": "{}" }),
    ));
    st.apply(&ev(
        "tool/result",
        2,
        json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "c1", "isError": false,
                "content": [ { "type": "text", "text": "ok" } ] } ] },
            "view": { "card": "present", "path": "a.md", "description": "v1" },
        }),
    ));
    st.apply(&ev(
        "tool/call",
        3,
        json!({ "turn": 1, "step": 2, "callId": "c2", "name": "present", "arguments": "{}" }),
    ));
    st.apply(&ev(
        "tool/result",
        4,
        json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "c2", "isError": false,
                "content": [ { "type": "text", "text": "ok" } ] } ] },
            "view": { "card": "present", "path": "b.md", "description": null },
        }),
    ));
    st.apply(&ev(
        "tool/call",
        5,
        json!({ "turn": 1, "step": 3, "callId": "c3", "name": "present", "arguments": "{}" }),
    ));
    st.apply(&ev(
        "tool/result",
        6,
        json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "c3", "isError": false,
                "content": [ { "type": "text", "text": "ok" } ] } ] },
            "view": { "card": "present", "path": "a.md", "description": "v2 定稿" },
        }),
    ));
    st.apply(&ev(
        "turn/end",
        7,
        json!({ "turn": 1, "reason": { "kind": "done" } }),
    ));
    match &st.nodes.last() {
        Some(ChatNode::TurnTail { deliverables, .. }) => {
            assert_eq!(
                deliverables,
                &vec![
                    Deliverable {
                        path: "a.md".into(),
                        description: Some("v2 定稿".into()),
                        stat: None,
                        announced: true,
                    },
                    Deliverable {
                        path: "b.md".into(),
                        description: None,
                        stat: None,
                        announced: true,
                    },
                ]
            );
        }
        other => panic!("{other:?}"),
    }
}

/// 失败宣告(文件不存在等)不进产物网格
#[test]
fn present_error_result_not_collected() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "tool/call",
        1,
        json!({ "turn": 1, "step": 1, "callId": "c1", "name": "present", "arguments": "{}" }),
    ));
    st.apply(&ev(
        "tool/result",
        2,
        json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "c1", "isError": true,
                "content": [ { "type": "text", "text": "not accessible" } ] } ] },
            "view": { "card": "present", "path": "gone.md" },
        }),
    ));
    st.apply(&ev(
        "turn/end",
        3,
        json!({ "turn": 1, "reason": { "kind": "done" } }),
    ));
    match &st.nodes.last() {
        Some(ChatNode::TurnTail { deliverables, .. }) => {
            assert!(deliverables.is_empty(), "{deliverables:?}");
        }
        other => panic!("{other:?}"),
    }
}

/// 产物单一来源 = present 宣告:diff 视图不再派生交付(旧分支移除
/// 的回归锁,防回潮)
#[test]
fn diff_falls_back_with_stat() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "tool/call",
        1,
        json!({ "turn": 1, "step": 1, "callId": "c1", "name": "file_edit", "arguments": "{}" }),
    ));
    st.apply(&ev("tool/result", 2, json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "c1", "isError": false,
                "content": [ { "type": "text", "text": "ok" } ] } ] },
            "view": { "card": "diff", "diffs": [ { "path": "a.md", "oldText": null, "newText": "x\ny\nz" } ] },
        })));
    st.apply(&ev(
        "turn/end",
        3,
        json!({ "turn": 1, "reason": { "kind": "done" } }),
    ));
    match &st.nodes.last() {
        Some(ChatNode::TurnTail { deliverables, .. }) => {
            assert_eq!(
                deliverables,
                &vec![Deliverable {
                    path: "a.md".into(),
                    description: None,
                    stat: Some((3, 0)),
                    announced: false,
                }]
            );
        }
        other => panic!("{other:?}"),
    }
}

/// 两层互补:present 宣告后再编辑同文件 → 描述保留、统计更新
#[test]
fn present_and_diff_merge_orthogonally() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "tool/call",
        1,
        json!({ "turn": 1, "step": 1, "callId": "c1", "name": "present", "arguments": "{}" }),
    ));
    st.apply(&ev(
        "tool/result",
        2,
        json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "c1", "isError": false,
                "content": [ { "type": "text", "text": "ok" } ] } ] },
            "view": { "card": "present", "path": "a.md", "description": "季度汇总" },
        }),
    ));
    st.apply(&ev(
        "tool/call",
        3,
        json!({ "turn": 1, "step": 2, "callId": "c2", "name": "file_edit", "arguments": "{}" }),
    ));
    st.apply(&ev("tool/result", 4, json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "c2", "isError": false,
                "content": [ { "type": "text", "text": "ok" } ] } ] },
            "view": { "card": "diff", "diffs": [ { "path": "a.md", "oldText": "old line", "newText": "n1\nn2" } ] },
        })));
    st.apply(&ev(
        "turn/end",
        5,
        json!({ "turn": 1, "reason": { "kind": "done" } }),
    ));
    match &st.nodes.last() {
        Some(ChatNode::TurnTail { deliverables, .. }) => {
            assert_eq!(
                deliverables,
                &vec![Deliverable {
                    path: "a.md".into(),
                    description: Some("季度汇总".into()),
                    stat: Some((2, 1)),
                    announced: true,
                }]
            );
        }
        other => panic!("{other:?}"),
    }
}

/// git 快照兜底:turn/end 载荷 changes → 变更层(path 已在集合
/// 则跳过,present/diff 优先)
#[test]
fn turn_end_changes_payload_merges() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "tool/call",
        1,
        json!({ "turn": 1, "step": 1, "callId": "c1", "name": "present", "arguments": "{}" }),
    ));
    st.apply(&ev(
        "tool/result",
        2,
        json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "c1", "isError": false,
                "content": [ { "type": "text", "text": "ok" } ] } ] },
            "view": { "card": "present", "path": "a.md", "description": "宣告的" },
        }),
    ));
    st.apply(&ev(
        "turn/end",
        3,
        json!({
            "turn": 1, "reason": { "kind": "done" },
            "changes": [
                { "path": "a.md" },
                { "path": "bash-made.txt", "added": 2, "removed": 0 },
            ],
        }),
    ));
    match &st.nodes.last() {
        Some(ChatNode::TurnTail { deliverables, .. }) => {
            // a.md 已被宣告(描述优先)不重复;bash-made.txt 兜底进
            assert_eq!(
                deliverables,
                &vec![
                    Deliverable {
                        path: "a.md".into(),
                        description: Some("宣告的".into()),
                        stat: None,
                        announced: true,
                    },
                    Deliverable {
                        path: "bash-made.txt".into(),
                        description: None,
                        stat: Some((2, 0)),
                        announced: false,
                    },
                ]
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn aborted_tail_and_idempotent_push() {
    let mut st = ChatState::default();
    st.apply(&ev("turn/start", 1, json!({ "turn": 1 })));
    assert!(st.running);
    st.apply(&ev(
        "turn/end",
        2,
        json!({ "turn": 1, "reason": { "kind": "aborted", "reason": { "kind": "legacy" } } }),
    ));
    assert!(matches!(
        &st.nodes[0],
        ChatNode::TurnTail { aborted: true, .. }
    ));
    // 重放同 key 幂等
    st.apply(&ev(
        "turn/end",
        2,
        json!({ "turn": 1, "reason": { "kind": "aborted" } }),
    ));
    assert_eq!(st.nodes.len(), 1);
}

/// todos 的 turn 生命周期:turn/start 清空、
/// turn/end 保留 —— 回合结束清单仍可见,新回合开始才重置
#[test]
fn todos_cleared_on_turn_start_kept_on_turn_end() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "todo/write",
        1,
        json!({ "todos": [ { "content": "a", "status": "pending" } ] }),
    ));
    st.apply(&ev(
        "turn/end",
        2,
        json!({ "turn": 1, "reason": { "kind": "done" } }),
    ));
    assert_eq!(st.todos.len(), 1, "turn/end 保留清单");
    st.apply(&ev("turn/start", 3, json!({ "turn": 2 })));
    assert!(st.todos.is_empty(), "turn/start 清空清单");
}

#[test]
fn spliced_inserted_and_todo_plan() {
    let mut st = ChatState::default();
    // splice 的 inserted 是队列簿记,不渲染为对话节点
    // (排队条目经 session/queue 帧呈现,认领后 user/message 渲染)
    st.apply(&ev(
        "agent/inbox/spliced",
        1,
        json!({
            "target": "next-turn", "start": 0, "removedCount": 0,
            "inserted": [ { "id": "q1", "content": "排队消息" } ],
        }),
    ));
    assert!(st.nodes.is_empty(), "splice inserted 不产生聊天节点");
    st.apply(&ev(
        "todo/write",
        2,
        json!({ "todos": [
            { "content": "a", "status": "completed" },
            { "content": "b", "status": "pending" },
        ] }),
    ));
    assert_eq!(st.todos.len(), 2);
    assert_eq!(st.todos[0].status, "completed");
    st.apply(&ev("plan/mode", 3, json!({ "active": true })));
    assert!(st.plan_mode);
}

/// 计划归档卡状态流转:submitted 落 Pending;declined → Declined
/// (拒绝留在 plan 模式,徽标「已拒绝」);再次提交 → 新 Pending
#[test]
fn plan_archive_status_flips_with_terminal_events() {
    let mut st = ChatState::default();
    st.apply(&ev("plan/submitted", 1, json!({ "plan": "# 方案" })));
    match st.nodes.last() {
        Some(ChatNode::Plan { status, .. }) => {
            assert_eq!(*status, PlanStatus::Pending);
        }
        other => panic!("应落计划卡:{other:?}"),
    }
    st.apply(&ev(
        "plan/declined",
        2,
        json!({ "plan": "# 方案", "feedback": "改用 OAuth" }),
    ));
    match st.nodes.last() {
        Some(ChatNode::Plan { status, .. }) => assert_eq!(*status, PlanStatus::Declined),
        other => panic!("计划卡应在场:{other:?}"),
    }
    // 拒绝后再提交 → 新的待批卡
    st.apply(&ev("plan/submitted", 3, json!({ "plan": "# 方案 v2" })));
    assert!(
        st.nodes
            .iter()
            .filter(|n| matches!(n, ChatNode::Plan { .. }))
            .count()
            == 2,
        "两次提交两张卡"
    );
    match st.nodes.last() {
        Some(ChatNode::Plan { status, .. }) => assert_eq!(*status, PlanStatus::Pending),
        other => panic!("新卡应为待批:{other:?}"),
    }
    st.apply(&ev("plan/approved", 4, json!({ "plan": "# 方案 v2" })));
    match st.nodes.last() {
        Some(ChatNode::Plan { status, .. }) => assert_eq!(*status, PlanStatus::Approved),
        other => panic!("终态应为已批准:{other:?}"),
    }
}

#[test]
fn summary_truncates_cjk() {
    let long = "很".repeat(100);
    assert_eq!(truncate_chars(&long, 80).chars().count(), 81); // 80 + 省略号
    assert_eq!(
        summarize_call(liuma_sandbox::shell::tool_name(), "{\"command\":\"ls\"}"),
        "ls"
    );
}

/// 调用派生计划卡:exit_plan_mode 的 tool/call 即出卡
/// (Draft);plan/submitted 就近转正不重复推卡,正文以事件为权威;
/// 错误结果把未见 submitted 的草稿卡收口 Failed(提交失败的正文
/// 仍可见);参数解析失败与非计划调用不出卡;旧日志兜底落新卡
#[test]
fn plan_card_derives_from_call_and_survives_failure() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "tool/call",
        1,
        json!({
            "callId": "c1", "name": "exit_plan_mode",
            "arguments": "{\"plan\": \"# 方案 步骤\"}",
        }),
    ));
    match st.nodes.last() {
        Some(ChatNode::Plan {
            key,
            plan,
            status: PlanStatus::Draft,
        }) => {
            assert_eq!(key, "plan-call:c1");
            assert_eq!(plan, "# 方案 步骤");
        }
        other => panic!("调用即出草稿卡:{other:?}"),
    }
    st.apply(&ev("plan/submitted", 2, json!({ "plan": "# 方案 v2" })));
    assert_eq!(
        st.nodes
            .iter()
            .filter(|n| matches!(n, ChatNode::Plan { .. }))
            .count(),
        1,
        "同一提交只一张卡"
    );
    match st.nodes.last() {
        Some(ChatNode::Plan {
            plan,
            status: PlanStatus::Pending,
            ..
        }) => assert_eq!(plan, "# 方案 v2", "正文以 submitted 为权威"),
        other => panic!("应转待批:{other:?}"),
    }
    st.apply(&ev("plan/approved", 3, json!({ "plan": "# 方案 v2" })));
    assert!(matches!(
        st.nodes.last(),
        Some(ChatNode::Plan {
            status: PlanStatus::Approved,
            ..
        })
    ));

    // 失败路径:调用出卡 → 错误结果收口 Failed(无 submitted)
    st.apply(&ev(
        "tool/call",
        4,
        json!({
            "callId": "c2", "name": "exit_plan_mode",
            "arguments": "{\"plan\": \"## 小标题\"}",
        }),
    ));
    assert!(matches!(
        st.nodes.last(),
        Some(ChatNode::Plan {
            status: PlanStatus::Draft,
            ..
        })
    ));
    st.apply(&ev(
        "tool/result",
        5,
        json!({
            "message": { "content": [ { "toolCallId": "c2", "isError": true,
                "content": [ { "type": "text", "text": "requires a # heading" } ] } ] },
        }),
    ));
    match st.nodes.last() {
        Some(ChatNode::Plan {
            plan,
            status: PlanStatus::Failed,
            ..
        }) => assert_eq!(plan, "## 小标题", "失败提交的正文保留可见"),
        other => panic!("错误结果应收口 Failed:{other:?}"),
    }

    // 参数解析失败不出卡;非 exit_plan_mode 不出卡
    st.apply(&ev(
        "tool/call",
        6,
        json!({
            "callId": "c3", "name": "exit_plan_mode", "arguments": "{broken",
        }),
    ));
    st.apply(&ev(
        "tool/call",
        7,
        json!({
            "callId": "c4", "name": "bash", "arguments": "{\"command\": \"ls\"}",
        }),
    ));
    assert_eq!(
        st.nodes
            .iter()
            .filter(|n| matches!(n, ChatNode::Plan { .. }))
            .count(),
        2,
        "解析失败与非计划调用不出卡"
    );
    // 旧日志兜底:无前置调用的 submitted 仍落新卡
    st.apply(&ev("plan/submitted", 8, json!({ "plan": "# 旧日志" })));
    let last = st.nodes.last().unwrap();
    assert!(
        matches!(last, ChatNode::Plan { key, status: PlanStatus::Pending, .. } if key.starts_with("plan:")),
        "无草稿卡退回落新卡:{last:?}"
    );
}

/// 折叠行摘要键序:file_edit 显 path(修 new_text 错显)、
/// file_search content 优先、workflow 取 steps 首元素;
/// bash 优先 description(必填意图说明),
/// 旧日志无 description 回退 command
#[test]
fn summary_key_order_per_tool() {
    assert_eq!(
        summarize_call(
            liuma_sandbox::shell::tool_name(),
            "{\"command\":\"git status\",\"description\":\"Show working tree status\"}"
        ),
        "Show working tree status"
    );
    assert_eq!(
        summarize_call(
            liuma_sandbox::shell::tool_name(),
            "{\"command\":\"git status\"}"
        ),
        "git status"
    );
    assert_eq!(
        summarize_call(
            "file_edit",
            "{\"new_text\":\"fn main() {}\",\"old_text\":\"…\",\"path\":\"src/main.rs\"}"
        ),
        "src/main.rs"
    );
    assert_eq!(
        summarize_call(
            "file_search",
            "{\"content\":\"needle\",\"glob\":\"**/*.rs\"}"
        ),
        "needle"
    );
    assert_eq!(
        summarize_call("file_search", "{\"glob\":\"**/*.rs\",\"path\":\"/w\"}"),
        "**/*.rs"
    );
    assert_eq!(
        summarize_call("workflow", "{\"steps\":[\"第一步 规划\",\"第二步 执行\"]}"),
        "第一步 规划"
    );
    assert_eq!(
        summarize_call("subagent", "{\"task\":\"调查布局\"}"),
        "调查布局"
    );
    assert_eq!(
        summarize_call("goal", "{\"action\":\"add\",\"task\":\"t\"}"),
        "add"
    );
    // todo_write 无通用键序:回落参数首串(行专属摘要另由 todo_row_summary)
    assert_eq!(
        summarize_call(
            "todo_write",
            "{\"todos\":[{\"content\":\"c\",\"status\":\"pending\"}]}"
        ),
        "c"
    );
    // 未列工具:回落参数首串
    assert_eq!(summarize_call("whatever", "{\"x\":\"首串\"}"), "首串");
}

/// 工具配对 + 渲染意图投影:call 侧意图在场、result 侧权威替换、
/// 失败清除(call 意图不残留)
#[test]
fn tool_pair_carries_view() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "tool/call",
        1,
        json!({ "turn": 1, "step": 1, "callId": "7", "name": "bash",
                    "arguments": "{\"command\":\"ls -la\"}" }),
    ));
    st.apply(&ev(
        "tool/result",
        2,
        json!({
            "turn": 1, "step": 1,
            "message": { "content": [ {
                "type": "tool-result", "toolCallId": "7",
                "content": [ { "type": "text", "text": "file-a" } ],
                "isError": false,
            } ] },
            "view": { "card": "terminal", "exitCode": 0, "signal": null, "cwd": "/w/proj" },
        }),
    ));
    match &st.nodes[0] {
        ChatNode::Tool {
            state,
            output,
            view,
            ..
        } => {
            assert!(matches!(state, ToolState::Done));
            assert_eq!(output.as_deref(), Some("file-a"));
            let v = view.as_ref().expect("result 侧视图在场");
            assert_eq!(v["card"], "terminal");
            assert_eq!(v["exitCode"], 0);
            assert_eq!(v["cwd"], "/w/proj");
        }
        other => panic!("工具节点缺失:{other:?}"),
    }

    // call 侧意图(file_edit 运行中)+ 失败清除
    st.apply(&ev(
        "tool/call",
        3,
        json!({ "turn": 1, "step": 2, "callId": "9", "name": "file_edit",
                    "arguments": "{\"path\":\"a.txt\",\"old_text\":\"o\",\"new_text\":\"n\"}",
                    "view": { "card": "diff", "diffs": [ { "path": "a.txt",
                        "oldText": "o", "newText": "n" } ] } }),
    ));
    match &st.nodes[1] {
        ChatNode::Tool { view, .. } => {
            assert_eq!(view.as_ref().unwrap()["card"], "diff", "call 侧意图在场");
        }
        other => panic!("{other:?}"),
    }
    st.apply(&ev(
        "tool/result",
        4,
        json!({
            "turn": 1, "step": 2,
            "message": { "content": [ {
                "type": "tool-result", "toolCallId": "9",
                "content": [ { "type": "text", "text": "old_text not found" } ],
                "isError": true,
            } ] },
        }),
    ));
    match &st.nodes[1] {
        ChatNode::Tool { state, view, .. } => {
            assert!(matches!(state, ToolState::Error));
            assert!(view.is_none(), "失败无视图 → 通用卡");
        }
        other => panic!("{other:?}"),
    }
}

/// 多行 bash 命令的折叠摘要恒单行(空白序列折一空格)
#[test]
fn summary_collapses_multiline_command() {
    let script =
        "for f in $(ls *.rs); do\n  rustfmt --edition 2024 \"$f\" && \\\n    echo ok \"$f\"\ndone";
    let summary = summarize_call(
        "bash",
        &format!("{{\"command\":{}}}", serde_json::json!(script)),
    );
    assert!(!summary.contains('\n'), "摘要应单行:{summary}");
    assert!(
        summary.starts_with("for f in $(ls *.rs); do rustfmt"),
        "空白应折一空格:{summary}"
    );
}

/// todo_write 行摘要:解析该次调用 args(计数 + 首个进行中 + 并行额外数;
/// 坏 JSON / 非数组 / 非对象项 → None)
#[test]
fn todo_row_summary_from_call_args() {
    let s = todo_row_summary(
        r#"{"todos": [
            {"content": "任务一", "status": "completed"},
            {"content": "任务二", "status": "in_progress"},
            {"content": "任务三", "status": "in_progress"}
        ]}"#,
    )
    .unwrap();
    assert_eq!(s.text, "1/3 已完成 · 任务二");
    assert_eq!(s.extra, 1, "并行额外数独立于可截断文本");

    // 无进行中:仅计数
    let s = todo_row_summary(
            r#"{"todos": [{"content": "a", "status": "completed"}, {"content": "b", "status": "pending"}]}"#,
        )
        .unwrap();
    assert_eq!(s.text, "1/2 已完成");
    assert_eq!(s.extra, 0);

    // 首个进行中内容空白:仅计数,不挂名不计数额外
    let s = todo_row_summary(r#"{"todos": [{"content": " ", "status": "in_progress"}]}"#).unwrap();
    assert_eq!(s.text, "0/1 已完成");
    assert_eq!(s.extra, 0);

    // 坏输入 → None(回落通用摘要)
    assert!(todo_row_summary("not json").is_none());
    assert!(todo_row_summary(r#"{"action": "add"}"#).is_none());
    assert!(todo_row_summary(r#"{"todos": [42]}"#).is_none());
}

/// 工作区根相对化:根内绝对路径剥前缀,其余原样
#[test]
fn relativize_strips_workspace_root() {
    assert_eq!(
        relativize(Some("/w/proj"), "/w/proj/src/main.rs"),
        "src/main.rs"
    );
    assert_eq!(relativize(Some("/w/proj/"), "/w/proj/a.txt"), "a.txt");
    assert_eq!(relativize(Some("/w/proj"), "/other/a.txt"), "/other/a.txt");
    assert_eq!(relativize(None, "/w/proj/a.txt"), "/w/proj/a.txt");
    assert_eq!(relativize(Some("/w/proj"), "相对路径.rs"), "相对路径.rs");
}

/// node_born(入场动画年龄门控素材):直播帧记录;历史合并载入不记
/// (载入行不做入场动画);合并收尾清孤儿键(防跨会话累积)。
#[test]
fn node_born_live_only_and_orphan_prune() {
    let mut st = ChatState::default();
    st.apply(&ev(
        "user/message",
        2,
        json!({
            "id": "u1", "role": "user",
            "content": [ { "type": "text", "text": "hi" } ],
            "source": { "kind": "user" },
        }),
    ));
    st.apply(&ev(
            "assistant/chunk",
            3,
            json!({ "turn": 1, "step": 1, "chunk": { "type": "text-delta", "index": 0, "text": "he" } }),
        ));
    assert!(st.node_born.contains_key("user:2"), "直播 user 应记 born");
    assert!(st.node_born.contains_key("a:1:1"), "流式首建应记 born");

    // 纯历史载入:全程 merging → 不记
    let mut hist = ChatState::default();
    hist.merge_history(full_turn());
    assert!(hist.node_born.is_empty(), "历史载入不应记 born");

    // 折叠合并到已有直播态:既有 born 保留,历史新增节点不记
    st.merge_history(full_turn());
    assert!(st.node_born.contains_key("user:2"));
    assert!(!st.node_born.contains_key("call:8"), "历史补入不记 born");
    assert!(!st.node_born.contains_key("turn-end:11"));

    // 孤儿清理:折叠掉(或手工塞入)的键不残留
    st.node_born
        .insert("call:ghost".into(), std::time::Instant::now());
    st.merge_history(vec![]);
    assert!(!st.node_born.contains_key("call:ghost"));
}

// ---- 行槽派生层(build_row_slots)----

use std::collections::HashSet as SlotSet;

/// 简写断言:槽序列 → 可读形(t = 轮控制行,u = 放开限高的组)
fn slot_shapes(slots: &[RowSlot]) -> Vec<String> {
    slots
        .iter()
        .map(|s| match s {
            RowSlot::Node { ix, part } => match part {
                NodePart::Full => format!("n{ix}"),
                NodePart::Reasoning => format!("r{ix}"),
                NodePart::Body => format!("b{ix}"),
            },
            RowSlot::TurnHead { turn_key, .. } => format!("t[{turn_key}]"),
            RowSlot::Group {
                turn_key,
                first,
                last,
                open,
                ..
            } => {
                // 大写 = 展开态(组体可见),小写 = 收拢成一行组头
                let head = if *open { "G" } else { "g" };
                let key = if turn_key == LIVE_TURN_KEY {
                    "live"
                } else {
                    turn_key.as_str()
                };
                format!("{head}[{first}..={last}]{key}")
            }
        })
        .collect()
}

/// 全收(无放开组)的行槽
fn slots_all_folded(nodes: &[ChatNode], open_turns: &SlotSet<String>) -> Vec<RowSlot> {
    build_row_slots(nodes, open_turns, &SlotSet::new())
}

/// 事件序列 → 投影节点
fn project(events: Vec<SessionEvent>) -> Vec<ChatNode> {
    let mut st = ChatState::default();
    for e in &events {
        st.apply(e);
    }
    st.nodes
}

/// 通知不产节点后的轮次形状:通知+答案的轮(轮 1)按普通轮折叠;
/// 通知-only 段(轮 2)只剩答案——平铺可见,不产「已思考」空组头
#[test]
fn settlement_notice_turns_collapse_like_plain_turns() {
    let none = SlotSet::new();
    let evs = vec![
        // 轮 1:工具 + 中途通知(shell job 结算)+ 答案
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev(
            "user/message",
            2,
            json!({ "content": [ { "type": "text", "text": "run it" } ] }),
        ),
        ev(
            "assistant/message",
            3,
            json!({
                "turn": 1, "step": 1,
                "message": { "id": "m1", "role": "assistant",
                    "content": [ { "type": "text", "text": "starting" } ] },
            }),
        ),
        ev(
            "tool/call",
            4,
            json!({ "turn": 1, "step": 2, "callId": "8", "name": "bash", "arguments": "{}" }),
        ),
        ev(
            "user/message",
            5,
            json!({
                "content": [ { "type": "text", "text": "Background job 1 (x) finished successfully." } ],
                "source": { "kind": "shell-job-settled", "form": "notice" },
            }),
        ),
        ev(
            "assistant/message",
            6,
            json!({
                "turn": 1, "step": 2,
                "message": { "id": "m2", "role": "assistant",
                    "content": [ { "type": "text", "text": "job settled, all good" } ] },
            }),
        ),
        ev(
            "turn/end",
            7,
            json!({ "turn": 1, "reason": { "kind": "done" } }),
        ),
        // 轮 2:通知-only 段(通知唤醒的续答轮)
        ev(
            "user/message",
            8,
            json!({
                "content": [ { "type": "text", "text": "Background subagent s-1 finished." } ],
                "source": { "kind": "subagent-settled", "form": "notice" },
            }),
        ),
        ev(
            "assistant/message",
            9,
            json!({
                "turn": 2, "step": 1,
                "message": { "id": "m3", "role": "assistant",
                    "content": [ { "type": "text", "text": "noted" } ] },
            }),
        ),
        ev(
            "turn/end",
            10,
            json!({ "turn": 2, "reason": { "kind": "done" } }),
        ),
    ];
    let nodes = project(evs);
    // 通知零节点:流里只剩用户消息/助手/工具/收尾
    assert!(
        !nodes.iter().any(|n| matches!(n, ChatNode::Context { .. })),
        "通知不得产出 Context 节点"
    );

    let slots = slots_all_folded(&nodes, &none);
    let shapes = slot_shapes(&slots);
    // 节点序(通知剔除后):user0 a1(starting) tool2 a3(答案)
    // tail4 | a5(noted) tail6。两轮都收口 → 各一行轮控制行;
    // 收拢态只收过程组,回复正文(中途叙述 + 最终答复)照旧平铺
    assert_eq!(
        shapes,
        vec![
            "n0",             // 用户消息
            "t[turn-end:7]",  // 轮 1 控制行
            "b1",             // 轮 1 中途叙述
            "b3",             // 轮 1 最终答复
            "n4",             // 轮 1 收尾行
            "t[turn-end:10]", // 轮 2 控制行(纯答案轮同样有)
            "b5",             // 轮 2 答复
            "n6",             // 轮 2 收尾行
        ],
        "通知剔除后的槽形状: {shapes:?}"
    );
}

/// 一轮多组回归锁:**每段回复正文切一个组**,所以一轮可以有多个组,
/// 不是「一轮一个组」——2 轮、第 1 轮两次回复 + steering(用户中途
/// 插话),共 3 个组。带正文的助手步即刻收口当前过程运行并自成一个
/// 平铺正文节点。
#[test]
fn reply_text_segments_split_groups() {
    let nodes = vec![
        ChatNode::User {
            key: "user:1".into(),
            text: "old question".into(),
            images: vec![],
            files: Vec::new(),
            time: 0,
        },
        ChatNode::Assistant {
            key: "a:1:1".into(),
            text: String::new(),
            text_ver: 0,
            reasoning: "old analysis".into(),
            streaming: false,
            usage: None,
            message_id: String::new(),
        },
        ChatNode::Assistant {
            key: "a:1:2".into(),
            text: "old progress".into(),
            text_ver: 1,
            reasoning: String::new(),
            streaming: false,
            usage: None,
            message_id: String::new(),
        },
        ChatNode::User {
            key: "user:4".into(),
            text: "old direction".into(),
            images: vec![],
            files: Vec::new(),
            time: 0,
        },
        ChatNode::Assistant {
            key: "a:1:3".into(),
            text: String::new(),
            text_ver: 0,
            reasoning: "old follow-up analysis".into(),
            streaming: false,
            usage: None,
            message_id: String::new(),
        },
        ChatNode::Assistant {
            key: "a:1:4".into(),
            text: "old answer".into(),
            text_ver: 1,
            reasoning: String::new(),
            streaming: false,
            usage: None,
            message_id: String::new(),
        },
        ChatNode::User {
            key: "user:8".into(),
            text: "current question".into(),
            images: vec![],
            files: Vec::new(),
            time: 0,
        },
        ChatNode::Assistant {
            key: "a:2:1".into(),
            text: String::new(),
            text_ver: 0,
            reasoning: "current analysis".into(),
            streaming: false,
            usage: None,
            message_id: String::new(),
        },
    ];
    let none = SlotSet::new();
    let shapes = slot_shapes(&slots_all_folded(&nodes, &none));
    let groups: Vec<&String> = shapes.iter().filter(|s| s.starts_with('g')).collect();
    assert_eq!(groups.len(), 3, "2 轮 → 3 个组,实得 {shapes:?}");
    assert_eq!(
        shapes,
        vec![
            "n0",
            "g[1..=1]live",
            "n2",
            "n3",
            "g[4..=4]live",
            "n5",
            "n6",
            "g[7..=7]live"
        ],
        "回复正文切开组,steering 点也切开;尾段组未收口"
    );
}

/// 组不许多切:纯 tool_calls 的助手步(正文与思考都空)是**过程**
/// 不是边界——一段「命令 + 空步 + 读文件」必须只产出一个组头。
/// 回归锁:此前把空助手步当边界,同一段被拆成「执行了命令」
/// 「已读取文件」两个组,整轮组数随空步数量漂移。
#[test]
fn empty_assistant_steps_never_split_a_group() {
    let evs = vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev("user/message", 2, json!({ "content": "接下来做什么" })),
        ev(
            "tool/call",
            3,
            json!({ "turn": 1, "step": 1, "callId": "a", "name": "bash", "arguments": "{}" }),
        ),
        // 纯 tool_calls 步(无正文、无思考)
        ev(
            "assistant/message",
            4,
            json!({
                "turn": 1, "step": 1,
                "message": { "id": "m1", "role": "assistant",
                    "content": [ { "type": "tool-call", "id": "b", "name": "read",
                        "arguments": "{}" } ] },
            }),
        ),
        ev(
            "tool/call",
            5,
            json!({ "turn": 1, "step": 2, "callId": "b", "name": "file_read", "arguments": "{}" }),
        ),
        ev(
            "assistant/message",
            6,
            json!({ "turn": 1, "step": 2,
                    "message": { "id": "m2", "role": "assistant",
                        "content": [ { "type": "text", "text": "" } ] } }),
        ),
        ev(
            "turn/end",
            7,
            json!({ "turn": 1, "reason": { "kind": "done" } }),
        ),
    ];
    let nodes = project(evs);
    // 0 user / 1 call:a / 2 空步 / 3 call:b / 4 空答案步 / 5 tail
    let none = SlotSet::new();
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &none)),
        vec!["n0", "t[turn-end:7]", "n5"],
        "无正文轮:控制行 + 收尾行;两个工具属同一组(折叠态不可见)"
    );
    let mut open = SlotSet::new();
    open.insert("turn-end:7".to_string());
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &open)),
        vec!["n0", "t[turn-end:7]", "g[1..=4]turn-end:7", "n5"],
        "命令 + 空步 + 读文件必须同属一个组"
    );
    // 组头分类:执行了命令 + 已读取文件 → 并词
    assert_eq!(
        group_categories(&nodes, 1, 4),
        vec![ProcessActivity::Commands, ProcessActivity::Read]
    );
}

/// 标准轮回放回归锁:一轮内「思考组 + 各类工具组」与 5 段回复正文
/// 交错,投影后的组序列与组头并词逐字锁定——
///
///   user / 轮控制行 / 已完成分析 / 正文 / 执行了命令，已调用工具，
///   已读取文件 / 正文 / 执行了命令并已调用工具 / 正文 / 执行了命令
///   ×2 与正文交错 / 收尾
///
/// 覆盖:纯思考组(组内无工具 → 「已完成分析」)、三类并词(逗号连
/// 接,计数降序、同数按首现序)、两类并词(「并」连接,首项不带
/// 「已」前缀时第二项保留前缀)。**不得**改成「一轮一组」或按空助
/// 手步切组——那会改变组数与组头文案。
#[test]
fn standard_turn_replay_locks_group_titles_and_rows() {
    // 带正文回复步(切组边界)
    fn reply_step(evs: &mut Vec<SessionEvent>, seq: &mut u64, step: u64, text: &str) {
        *seq += 1;
        evs.push(ev(
            "assistant/message",
            *seq,
            json!({
                "turn": 1, "step": step,
                "message": { "id": format!("m{step}"), "role": "assistant",
                    "content": [ { "type": "text", "text": text } ] },
            }),
        ));
    }
    // 过程步:空正文助手步 + 可选思考 + 工具调用(每调用独立 callId)
    fn process_step(
        evs: &mut Vec<SessionEvent>,
        seq: &mut u64,
        step: u64,
        think: &str,
        tools: &[&str],
    ) {
        *seq += 1;
        evs.push(ev(
            "assistant/message",
            *seq,
            json!({
                "turn": 1, "step": step,
                "message": { "id": format!("m{step}"), "role": "assistant",
                    "content": [ { "type": "text", "text": "" } ] },
            }),
        ));
        if !think.is_empty() {
            *seq += 1;
            evs.push(ev(
                "assistant/reasoning",
                *seq,
                json!({ "turn": 1, "step": step, "text": think }),
            ));
        }
        for &name in tools {
            *seq += 1;
            evs.push(ev(
                "tool/call",
                *seq,
                json!({
                    "turn": 1, "step": step, "callId": format!("c{}", *seq),
                    "name": name, "arguments": "{}"
                }),
            ));
        }
    }
    let mut evs = vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev(
            "user/message",
            2,
            json!({ "content": [ { "type": "text", "text": "把构建问题再查一遍" } ] }),
        ),
    ];
    let (mut seq, mut step) = (evs.len() as u64, 0u64);
    step += 1;
    process_step(&mut evs, &mut seq, step, "先梳理构建链路", &[]);
    step += 1;
    reply_step(&mut evs, &mut seq, step, "构建链路梳理完毕");
    // 命令×2 压序,未归类工具、读文件各一 → 三类并词按 计数,首现序
    step += 1;
    process_step(
        &mut evs,
        &mut seq,
        step,
        "",
        &["bash", "run_tests", "bash", "file_read"],
    );
    step += 1;
    reply_step(&mut evs, &mut seq, step, "第一段进展");
    step += 1;
    process_step(&mut evs, &mut seq, step, "", &["bash", "run_tests"]);
    step += 1;
    reply_step(&mut evs, &mut seq, step, "第二段进展");
    step += 1;
    process_step(&mut evs, &mut seq, step, "", &["bash", "bash"]);
    step += 1;
    reply_step(&mut evs, &mut seq, step, "第三段进展");
    step += 1;
    process_step(&mut evs, &mut seq, step, "", &["bash"]);
    step += 1;
    reply_step(&mut evs, &mut seq, step, "最终结论");
    seq += 1;
    evs.push(ev(
        "turn/end",
        seq,
        json!({ "turn": 1, "reason": { "kind": "done" } }),
    ));
    let nodes = project(evs);
    // 展开态(turn 点开):控制行 + 组与正文交错
    let mut open = SlotSet::new();
    for n in &nodes {
        if let ChatNode::TurnTail {
            key,
            aborted: false,
            ..
        } = n
        {
            open.insert(key.clone());
        }
    }
    let slots = build_row_slots(&nodes, &open, &SlotSet::new());
    let titles: Vec<String> = slots
        .iter()
        .filter_map(|s| match s {
            RowSlot::Group {
                first,
                last,
                closed,
                ..
            } => {
                assert!(*closed, "该轮已收口,组应为 closed");
                Some(process_title(&group_categories(&nodes, *first, *last)))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        titles,
        vec![
            "已完成分析",
            "执行了命令，已调用工具，已读取文件",
            "执行了命令并已调用工具",
            "执行了命令",
            "执行了命令",
        ],
        "组头并词文案逐字锁定"
    );
    let replies = slots
            .iter()
            .filter(|s| {
                matches!(
                    s,
                    RowSlot::Node { ix, .. } if matches!(nodes.get(*ix), Some(ChatNode::Assistant { text, .. }) if !text.is_empty())
                )
            })
            .count();
    assert_eq!(replies, 5, "5 段回复正文各自平铺在组外");
    // 收拢态:过程整段收起,只留控制行 + 回复正文 + 收尾
    let folded = build_row_slots(&nodes, &SlotSet::new(), &SlotSet::new());
    assert!(
        !folded.iter().any(|s| matches!(s, RowSlot::Group { .. })),
        "收拢态不得残留组座位"
    );
    assert!(folded.iter().any(|s| matches!(s, RowSlot::TurnHead { .. })));
    assert_eq!(folded.len(), 8, "user + 控制行 + 5 段回复 + 收尾");
}

/// 基本收拢:think-only + 工具收进组行;正文与收尾行在外;
/// 直播段(无收口)平铺;open_turns 展开 = 组头 + 成员全平铺
#[test]
fn row_slots_collapse_open_and_live() {
    let mut evs = vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev(
            "user/message",
            2,
            json!({ "content": [ { "type": "text", "text": "hi" } ] }),
        ),
    ];
    evs.push(ev(
        "assistant/message",
        3,
        json!({
            "turn": 1, "step": 1,
            "message": { "id": "m1", "role": "assistant",
                "content": [ { "type": "text", "text": "" } ] },
        }),
    ));
    evs.push(ev(
        "assistant/reasoning",
        4,
        json!({ "turn": 1, "step": 1, "text": "思考中" }),
    ));
    evs.push(ev(
        "tool/call",
        5,
        json!({ "turn": 1, "step": 2, "callId": "8", "name": "bash", "arguments": "{}" }),
    ));
    evs.push(ev(
        "turn/end",
        6,
        json!({ "turn": 1, "reason": { "kind": "done" } }),
    ));
    let nodes = project(evs);
    // 节点序:user:2, a:1:1(空正文+reasoning → 过程项), call:8, turn-end:6
    assert_eq!(nodes.len(), 4);
    assert!(is_process_node(&nodes[1]) && is_process_node(&nodes[2]));

    // open_turns 空 = 全收:控制行在场,过程项收进折叠;无定稿答复
    // (本段助手正文为空)故只余控制行与收尾行
    let none = SlotSet::new();
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &none)),
        vec!["n0", "t[turn-end:6]", "n3"]
    );

    // 展开:控制行 + 组座位(成员收进座位体,仅收尾行在外)
    let mut open = SlotSet::new();
    open.insert("turn-end:6".to_string());
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &open)),
        vec!["n0", "t[turn-end:6]", "g[1..=2]turn-end:6", "n3"]
    );

    // 直播段(截掉收尾事件):无控制行,过程直接成组
    let live = &nodes[..3];
    assert_eq!(
        slot_shapes(&slots_all_folded(live, &none)),
        vec!["n0", "g[1..=2]live"]
    );
    assert_eq!(
        slot_shapes(&build_row_slots(live, &none, &SlotSet::new())),
        vec!["n0", "g[1..=2]live"]
    );
}

/// 活动归类:shell 模型面名(随平台)+ 各工具族 + 兜底
#[test]
fn activity_of_maps_tool_families() {
    assert_eq!(
        activity_of(liuma_sandbox::shell::tool_name()),
        ProcessActivity::Commands
    );
    assert_eq!(activity_of("bash"), ProcessActivity::Commands);
    assert_eq!(activity_of("file_read"), ProcessActivity::Read);
    assert_eq!(activity_of("read"), ProcessActivity::Read);
    assert_eq!(activity_of("read_image"), ProcessActivity::ReadImage);
    assert_eq!(activity_of("grep"), ProcessActivity::Search);
    assert_eq!(activity_of("glob"), ProcessActivity::Search);
    assert_eq!(activity_of("file_search"), ProcessActivity::Search);
    assert_eq!(activity_of("write"), ProcessActivity::Write);
    assert_eq!(activity_of("file_edit"), ProcessActivity::Edit);
    assert_eq!(activity_of("code"), ProcessActivity::Code);
    assert_eq!(activity_of("web_search"), ProcessActivity::WebSearch);
    assert_eq!(activity_of("web_fetch"), ProcessActivity::WebFetch);
    assert_eq!(activity_of("subagent"), ProcessActivity::Subagents);
    assert_eq!(activity_of("subagent_list"), ProcessActivity::Subagents);
    assert_eq!(activity_of("todo_write"), ProcessActivity::Plan);
    assert_eq!(activity_of("goal"), ProcessActivity::Plan);
    assert_eq!(activity_of("ask"), ProcessActivity::Questions);
    assert_eq!(activity_of("ask_user_question"), ProcessActivity::Questions);
    assert_eq!(activity_of("present"), ProcessActivity::Tools);
    assert_eq!(activity_of("nonexistent"), ProcessActivity::Tools);
}

/// 组头详情:展示键序取首个非空值;字符串数组拼接;空白折叠;
/// 超长按字符截断加省略号(截断点去尾空白)
#[test]
fn live_detail_follows_key_priority_and_truncates() {
    assert_eq!(live_detail("{}"), None);
    assert_eq!(live_detail("not json"), None);
    assert_eq!(
        live_detail(r#"{"command":"ls -la","title":"Find jar"}"#),
        Some("Find jar".to_string()),
        "title 先于 command"
    );
    assert_eq!(
        live_detail(r#"{"command":"ls   -la\n"}"#),
        Some("ls -la".to_string()),
        "空白折叠去尾"
    );
    assert_eq!(
        live_detail(r#"{"queries":["a","b"]}"#),
        Some("a, b".to_string())
    );
    assert_eq!(
        live_detail(r#"{"title":"  "}"#),
        None,
        "纯空白值跳过,继续后键"
    );
    let long = "字".repeat(200);
    let got = live_detail(&format!(r#"{{"description":"{long}"}}"#)).unwrap();
    assert_eq!(got.chars().count(), 160);
    assert!(got.ends_with('…'));
    let spaced = format!("{}  ", "a".repeat(159));
    let got = live_detail(&format!(r#"{{"description":"{spaced}b"}}"#)).unwrap();
    assert!(got.ends_with('…'), "截断点尾空白应去除: {got:?}");
    assert!(!got.ends_with(" …"));
}

/// 组头分类计数:按调用数降序,同数按首现(决定文案里谁领起)
#[test]
fn group_categories_rank_by_count_then_first_seen() {
    let mk = |name: &str| ChatNode::Tool {
        key: format!("call:{name}"),
        name: name.into(),
        summary: String::new(),
        state: ToolState::Done,
        arguments: "{}".into(),
        output: None,
        view: None,
        images: Vec::new(),
    };
    let nodes = vec![
        mk("bash"),
        mk("grep"),
        mk("bash"),
        mk("file_read"),
        mk("bash"),
    ];
    assert_eq!(
        group_categories(&nodes, 0, 4),
        vec![
            ProcessActivity::Commands,
            ProcessActivity::Search,
            ProcessActivity::Read
        ]
    );
}

/// 收口组头文案:单类直出、两类并词(同前缀去重)、三类逗号、
/// 超过三类「等」;无工具 → 「已完成分析」
#[test]
fn process_title_composes_categories() {
    use ProcessActivity as A;
    assert_eq!(process_title(&[]), "已完成分析");
    assert_eq!(process_title(&[A::Commands]), "执行了命令");
    assert_eq!(
        process_title(&[A::Commands, A::Read]),
        "执行了命令并已读取文件",
        "首项不以「已」开头 → 第二项保留前缀"
    );
    assert_eq!(
        process_title(&[A::Read, A::Search]),
        "已读取文件并搜索代码",
        "同「已」前缀 → 第二项去前缀"
    );
    // 三类以上只把首字母小写(中文无变化),前缀一律保留
    assert_eq!(
        process_title(&[A::Read, A::Search, A::Commands]),
        "已读取文件，已搜索代码，执行了命令"
    );
    assert_eq!(
        process_title(&[A::Read, A::Search, A::Commands, A::Plan]),
        "已读取文件，已搜索代码，执行了命令，更新了计划等"
    );
}

/// 组默认收拢成一行;点开才产展开槽
#[test]
fn open_groups_expand_the_seat() {
    let nodes = vec![
        ChatNode::User {
            key: "user:1".into(),
            text: "hi".into(),
            images: vec![],
            files: Vec::new(),
            time: 0,
        },
        ChatNode::Tool {
            key: "call:a".into(),
            name: "bash".into(),
            summary: String::new(),
            state: ToolState::Done,
            arguments: "{}".into(),
            output: None,
            view: None,
            images: Vec::new(),
        },
    ];
    let mut groups = SlotSet::new();
    groups.insert("g:1".to_string());
    assert_eq!(
        slot_shapes(&build_row_slots(&nodes, &SlotSet::new(), &groups)),
        vec!["n0", "G[1..=1]live"],
        "展开态标记为 G"
    );
    assert_eq!(
        slot_shapes(&build_row_slots(&nodes, &SlotSet::new(), &SlotSet::new())),
        vec!["n0", "g[1..=1]live"],
        "默认收拢只占一行组头"
    );
}

/// 流式思考摘要:首行收行前为空;随段落收行逐段前进;`**` 去除
#[test]
fn streaming_think_summary_advances_per_paragraph() {
    assert_eq!(streaming_think_summary("还没写完的一行"), "");
    assert_eq!(streaming_think_summary("第一行\n第二行还在写"), "第一行");
    assert_eq!(streaming_think_summary("第一段\n\n第二段开头"), "第一段");
    assert_eq!(
        streaming_think_summary("第一段\n\n第二段首行\n第二段次行"),
        "第二段首行"
    );
    assert_eq!(
        streaming_think_summary("`code` 与 **加粗** 混排\n后续行"),
        "`code` 与 加粗 混排",
        "只去 `**`,反引号原样"
    );
    assert_eq!(streaming_think_summary(""), "");
    assert_eq!(
        streaming_think_summary("\n\n\n第二段"),
        "",
        "空段不参与,唯一行未收行为空"
    );
}

/// 定稿思考摘要:首个非空行(去 `**`)
#[test]
fn settled_think_summary_takes_first_nonempty_line() {
    assert_eq!(settled_think_summary("首行\n次行"), "首行");
    assert_eq!(settled_think_summary("\n \n次行"), "次行");
    assert_eq!(settled_think_summary("**结论** 是对的"), "结论 是对的");
    assert_eq!(settled_think_summary(""), "");
}

/// 直播组头:运行中工具 → 归类 + 参数详情;无运行工具 → thinking
/// + 最后一段已完成思考首行
#[test]
fn live_header_prefers_running_tool_then_reasoning() {
    let mk_tool = |name: &str, state: ToolState, args: &str| ChatNode::Tool {
        key: format!("call:{name}"),
        name: name.to_string(),
        summary: String::new(),
        state,
        arguments: args.to_string(),
        output: None,
        view: None,
        images: Vec::new(),
    };
    let mk_asst = |reasoning: &str| ChatNode::Assistant {
        key: "a:1:1".into(),
        text: String::new(),
        text_ver: 0,
        reasoning: reasoning.to_string(),
        streaming: true,
        usage: None,
        message_id: String::new(),
    };
    // 运行中工具优先(即使更早有思考)
    let nodes = vec![
        mk_asst("想想\n\n第二段"),
        mk_tool("bash", ToolState::Running, r#"{"description":"Find jar"}"#),
    ];
    assert_eq!(
        live_header(&nodes, 0, 1),
        (ProcessActivity::Commands, Some("Find jar".to_string()))
    );
    // 无运行工具 → thinking + 最后一段已完成思考首行(流式尾段
    // 未收行不参与)
    let nodes = vec![mk_asst("想想\n\n第二段开头还没完")];
    assert_eq!(
        live_header(&nodes, 0, 0),
        (ProcessActivity::Thinking, Some("想想".to_string()))
    );
    // 无运行工具且无已完成思考行 → 详情缺席(标题单独成立)
    let nodes = vec![mk_asst("还没收行")];
    assert_eq!(live_header(&nodes, 0, 0), (ProcessActivity::Thinking, None));
    // 运行中工具缺详情 → 不回退思考
    let nodes = vec![mk_asst("想想"), mk_tool("grep", ToolState::Running, "{}")];
    assert_eq!(live_header(&nodes, 0, 1), (ProcessActivity::Search, None));
    // 已落定工具不算运行中
    let nodes = vec![mk_tool(
        "bash",
        ToolState::Done,
        r#"{"description":"done cmd"}"#,
    )];
    assert_eq!(live_header(&nodes, 0, 0), (ProcessActivity::Thinking, None));
}

/// 直播段混入中断死段:中断收口(TurnTail aborted)界前恒平铺,
/// 界后过程项才归直播组——「中断不折叠」语义不被直播组吞掉
#[test]
fn live_group_starts_after_aborted_boundary() {
    let mut evs = vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev("user/message", 2, json!({ "content": "第一问" })),
        ev(
            "assistant/reasoning",
            3,
            json!({ "turn": 1, "step": 1, "text": "想想" }),
        ),
        ev(
            "tool/call",
            4,
            json!({ "turn": 1, "step": 1, "callId": "1", "name": "bash", "arguments": "{}" }),
        ),
        ev(
            "turn/end",
            5,
            json!({ "turn": 1, "reason": { "kind": "aborted" } }),
        ),
        ev("turn/start", 6, json!({ "turn": 2 })),
        ev("user/message", 7, json!({ "content": "第二问" })),
        ev(
            "assistant/reasoning",
            8,
            json!({ "turn": 2, "step": 1, "text": "再想" }),
        ),
        ev(
            "tool/call",
            9,
            json!({ "turn": 2, "step": 1, "callId": "2", "name": "grep", "arguments": "{}" }),
        ),
    ];
    let nodes = project(std::mem::take(&mut evs));
    // 0 user1, 1 think1, 2 tool1, 3 tail(aborted), 4 user2, 5 think2, 6 tool2
    let none = SlotSet::new();
    // 中断轮也成组(控制行「已停止」+ 组,恒展开);界后直播段
    // 无控制行,过程直接成组
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &none)),
        vec![
            "n0",
            "t[turn-end:5]",
            "g[1..=2]turn-end:5",
            "n3",
            "n4",
            "g[5..=6]live"
        ]
    );
}

/// 零高节点口径:空正文+无思考的定稿 Assistant(纯 tool_calls 步
/// 占位)= 不可见;有正文/有思考/流式中都可见
#[test]
fn invisible_node_only_for_empty_finalized_assistant() {
    let mk = |text: &str, reasoning: &str, streaming: bool| ChatNode::Assistant {
        key: "a:1:1".into(),
        text: text.into(),
        text_ver: 1,
        reasoning: reasoning.into(),
        streaming,
        usage: None,
        message_id: String::new(),
    };
    assert!(invisible_node(&mk("", "", false)));
    assert!(!invisible_node(&mk("先看一下", "", false)));
    assert!(!invisible_node(&mk("", "思考中", false)));
    assert!(!invisible_node(&mk("", "", true)));
    assert!(!invisible_node(&ChatNode::User {
        key: "user:1".into(),
        text: "hi".into(),
        images: vec![],
        files: Vec::new(),
        time: 0,
    }));
}

/// attach 基线注入先于轮次开始:注入行 + 用户消息平铺(用户消息
/// 不被组区间收掉),组只收用户消息之后的过程项。真实会话形态:
/// AGENTS.md 基线在 attach 时落档,首条用户消息晚于它——组区间
/// 跨越用户消息会把轮次开始折叠进「思考与工具」(实测回归)。
#[test]
fn row_slots_baseline_injection_before_first_user_stays_flat() {
    let evs = vec![
        // attach 基线注入(无 turn,先于首条用户消息)
        ev(
            "user/message",
            1,
            json!({
                "content": [ { "type": "text", "text": "AGENTS.md 基线" } ],
                "source": { "kind": "agent-instructions" },
            }),
        ),
        ev("turn/start", 2, json!({ "turn": 1 })),
        ev("user/message", 3, json!({ "content": "规划接下来的开发" })),
        // 轮内注入(runtime context,过程项)
        ev(
            "user/message",
            4,
            json!({
                "content": [ { "type": "text", "text": "runtime context" } ],
                "source": { "kind": "plugin" },
            }),
        ),
        ev(
            "tool/call",
            5,
            json!({ "turn": 1, "step": 1, "callId": "a", "name": "bash", "arguments": "{}" }),
        ),
        // 最终答复
        ev(
            "assistant/message",
            6,
            json!({
                "turn": 1, "step": 2,
                "message": { "id": "m1", "role": "assistant",
                    "content": [ { "type": "text", "text": "计划如下" } ] },
            }),
        ),
        ev(
            "turn/end",
            7,
            json!({ "turn": 1, "reason": { "kind": "done" } }),
        ),
    ];
    let nodes = project(evs);
    // 0 基线注入, 1 用户消息, 2 轮内注入, 3 call, 4 答复, 5 turn-end
    assert_eq!(nodes.len(), 6);
    let none = SlotSet::new();
    // 收拢:基线注入与用户消息在组外,控制行 + 最终答复
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &none)),
        vec!["n0", "n1", "t[turn-end:7]", "b4", "n5"]
    );
    // 展开态:成员收进座位体,基线注入与用户消息保持组外
    let mut open = SlotSet::new();
    open.insert("turn-end:7".to_string());
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &open)),
        vec![
            "n0",
            "n1",
            "t[turn-end:7]",
            "g[2..=3]turn-end:7",
            "n4",
            "n5"
        ]
    );
}

/// 错误收口轮:仍按过程运行成组(错误轮不折叠,过程行照常归组),
/// 正文切开相邻两组,归属由错误行交代。
/// **不得回退成平铺**:平铺会让行距从 6px 涨到 16px、并丢掉组头。
#[test]
fn row_slots_error_tail_turn_groups_like_plain_turns() {
    let mut evs = vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev("user/message", 2, json!({ "content": "hi" })),
        // 注入行(过程项)
        ev(
            "user/message",
            3,
            json!({
                "content": [ { "type": "text", "text": "AGENTS.md" } ],
                "source": { "kind": "agent-instructions" },
            }),
        ),
        // 中途正文(内容节点)
        ev(
            "assistant/message",
            4,
            json!({
                "turn": 1, "step": 1,
                "message": { "id": "m1", "role": "assistant",
                    "content": [ { "type": "text", "text": "先看一下" } ] },
            }),
        ),
        ev(
            "tool/call",
            5,
            json!({ "turn": 1, "step": 2, "callId": "a", "name": "bash", "arguments": "{}" }),
        ),
        // think-only(过程项)
        ev(
            "assistant/reasoning",
            6,
            json!({ "turn": 1, "step": 3, "text": "继续" }),
        ),
        ev(
            "assistant/message",
            7,
            json!({
                "turn": 1, "step": 3,
                "message": { "id": "m2", "role": "assistant",
                    "content": [ { "type": "text", "text": "" } ] },
            }),
        ),
        ev(
            "tool/call",
            8,
            json!({ "turn": 1, "step": 4, "callId": "b", "name": "goal", "arguments": "{}" }),
        ),
        // 错误收口:Notice 替代收尾行
        ev(
            "turn/end",
            9,
            json!({ "turn": 1, "reason": { "kind": "error", "error": { "message": "x" } } }),
        ),
    ];
    let nodes = project(std::mem::take(&mut evs));
    // 0 user, 1 ctx, 2 正文, 3 call:a, 4 think-only, 5 call:b, 6 notice
    let none = SlotSet::new();
    // 错误控制行 + 两个过程组(注入 / call+think+call),正文切开
    // 两组且留在组外
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &none)),
        vec![
            "n0",
            "t[turn-error:9]",
            "g[1..=1]turn-error:9",
            "n2",
            "g[3..=5]turn-error:9",
            "n6"
        ]
    );
}

/// 取消收尾(aborted TurnTail):过程照常成组且**不折叠**——
/// 中断轮的结局由「已停止」pill 与轮控制行交代,过程不藏。**不得
/// 回退成平铺**。
#[test]
fn row_slots_aborted_turn_groups_but_never_folds() {
    let mut evs = vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev("user/message", 2, json!({ "content": "接下来做什么" })),
    ];
    // 两个叙述步(reasoning + chunk 正文)
    for (seq, step, reasoning, text) in [
        (3, 1, "先看状态", "Let me understand the state."),
        (7, 2, "重新应用改动", "Let me re-apply the zip change."),
    ] {
        evs.push(ev(
            "assistant/reasoning",
            seq,
            json!({ "turn": 1, "step": step, "text": reasoning }),
        ));
        evs.push(ev(
            "assistant/chunk",
            seq + 1,
            json!({ "turn": 1, "step": step,
                    "chunk": { "type": "text-delta", "index": 0, "text": text } }),
        ));
        evs.push(ev(
                "tool/call",
                seq + 2,
                json!({ "turn": 1, "step": step, "callId": format!("{step}"), "name": "bash", "arguments": "{}" }),
            ));
    }
    // 软取消收尾(reason.kind=aborted → aborted TurnTail)
    evs.push(ev(
        "turn/end",
        10,
        json!({ "turn": 1, "reason": { "kind": "aborted" } }),
    ));
    let nodes = project(evs);
    // 0 user, 1 叙①, 2 tool1, 3 叙②, 4 tool2, 5 tail(aborted)
    // 正文切开过程组,思考行留组内;控制行恒在场且 open_turns
    // 为空也照样展开(中断轮不收)
    let none = SlotSet::new();
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &none)),
        vec![
            "n0",
            "t[turn-end:10]",
            "g[1..=1]turn-end:10",
            "b1",
            "g[2..=3]turn-end:10",
            "b3",
            "g[4..=4]turn-end:10",
            "n5"
        ]
    );
}

/// 中断/错误收口:未落定的调用显式翻成 Stopped(渲染层 amber
/// 状态点、撤扫光),已配对成功/失败的调用不受影响;残留流式位
/// 同步熄灭(半截正文冻结,pill/动作行定稿)
#[test]
fn aborted_flip_running_tools_to_stopped() {
    let mut st = ChatState::default();
    st.apply(&ev("turn/start", 1, json!({ "turn": 1 })));
    st.apply(&ev(
        "tool/call",
        2,
        json!({ "turn": 1, "step": 1, "callId": "a", "name": "bash", "arguments": "{}" }),
    ));
    st.apply(&ev(
        "tool/result",
        3,
        json!({
            "message": { "content": [ { "type": "tool-result", "toolCallId": "a",
                "content": [ { "type": "text", "text": "ok" } ] } ] },
        }),
    ));
    st.apply(&ev(
        "tool/call",
        4,
        json!({ "turn": 1, "step": 2, "callId": "b", "name": "bash", "arguments": "{}" }),
    ));
    st.apply(&ev(
        "assistant/chunk",
        5,
        json!({ "turn": 1, "step": 3, "chunk": { "text": "半截" } }),
    ));
    st.apply(&ev(
        "turn/end",
        6,
        json!({ "turn": 1, "reason": { "kind": "aborted" } }),
    ));
    assert_eq!(
        [st.nodes[0].clone(), st.nodes[1].clone()]
            .iter()
            .map(|n| match n {
                ChatNode::Tool { state, .. } => *state,
                other => panic!("{other:?}"),
            })
            .collect::<Vec<_>>(),
        [ToolState::Done, ToolState::Stopped]
    );
    assert!(
        matches!(&st.nodes[2], ChatNode::Assistant { streaming: false, text, .. } if text == "半截"),
        "中断应冻结残留流式位"
    );
}

/// DeepSeek 真实形态:每步 reasoning+过渡文本。段内**最后一个**正文
/// = 最终答复(留在外面),中间叙述连同思考一并收进组;
/// 收口重置答案标记(答案判定不跨段)
#[test]
fn row_slots_interim_narration_folds_final_answer_stays() {
    let evs = vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev("user/message", 2, json!({ "content": "hi" })),
        // 中间叙述步①(思考+文本)
        ev(
            "assistant/reasoning",
            3,
            json!({ "turn": 1, "step": 1, "text": "先看状态" }),
        ),
        ev(
            "assistant/message",
            4,
            json!({
                "turn": 1, "step": 1,
                "message": { "id": "m1", "role": "assistant",
                    "content": [ { "type": "text", "text": "Let me check the state." } ] },
            }),
        ),
        ev(
            "tool/call",
            5,
            json!({ "turn": 1, "step": 2, "callId": "a", "name": "bash", "arguments": "{}" }),
        ),
        // 中间叙述步②
        ev(
            "assistant/reasoning",
            6,
            json!({ "turn": 1, "step": 3, "text": "跑测试" }),
        ),
        ev(
            "assistant/message",
            7,
            json!({
                "turn": 1, "step": 3,
                "message": { "id": "m2", "role": "assistant",
                    "content": [ { "type": "text", "text": "Run the tests now." } ] },
            }),
        ),
        // 最终答复(段内最后正文)
        ev(
            "assistant/message",
            8,
            json!({
                "turn": 1, "step": 4,
                "message": { "id": "m3", "role": "assistant",
                    "content": [ { "type": "text", "text": "全部通过,结论如下。" } ] },
            }),
        ),
        ev(
            "turn/end",
            9,
            json!({ "turn": 1, "reason": { "kind": "done" } }),
        ),
    ];
    let nodes = project(evs);
    // 0 user, 1 叙①(reasoning+text), 2 tool, 3 叙②, 4 答案, 5 tail
    let none = SlotSet::new();
    // 收拢:控制行 + 回复正文(折叠只收过程组;中途叙述与最终答复
    // 都是回复正文,照旧平铺)
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &none)),
        vec!["n0", "t[turn-end:9]", "b1", "b3", "b4", "n5"]
    );
    // 展开:正文切开过程组——叙①/叙② 各自成组,其思考行留在组内,
    // 正文半边平铺在组外
    let mut open = SlotSet::new();
    open.insert("turn-end:9".to_string());
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &open)),
        vec![
            "n0",
            "t[turn-end:9]",
            "g[1..=1]turn-end:9",
            "b1",
            "g[2..=3]turn-end:9",
            "b3",
            "n4",
            "n5"
        ]
    );
}

/// LLM 重试行投影:llm/retry 落等待行(直播记退避截止),started
/// 翻转「已重试」,取消收尾翻转「已取消」;重放不记截止;过程项
/// 归组(收口后随轮折叠)
#[test]
fn retry_row_state_evolution() {
    let mut st = ChatState::default();
    st.apply(&ev("turn/start", 1, json!({ "turn": 1 })));
    st.apply(&ev(
        "llm/retry",
        2,
        json!({
            "turn": 1, "step": 1, "retry": 1, "maxRetries": 5,
            "delayMs": 1500, "code": "TRANSPORT", "message": "连接失败",
        }),
    ));
    assert!(st.nodes.last().is_some_and(|n| matches!(
        n,
        ChatNode::Retry {
            state: RetryState::Waiting,
            retry: 1,
            max_retries: 5,
            delay_ms: 1500,
            ..
        }
    )));
    assert!(
        st.retry_deadlines.contains_key("retry:2"),
        "直播帧应记退避截止时刻"
    );
    // started:最后一个等待行翻转
    st.apply(&ev(
        "llm/retry-started",
        3,
        json!({ "turn": 1, "step": 1, "retry": 1 }),
    ));
    assert!(st.nodes.iter().all(|n| matches!(
        n,
        ChatNode::Retry {
            state: RetryState::Started,
            ..
        }
    )));

    // 等待中被取消 → 「已取消」
    let mut st2 = ChatState::default();
    st2.apply(&ev(
        "llm/retry",
        1,
        json!({ "retry": 1, "maxRetries": 5, "delayMs": 8000 }),
    ));
    st2.apply(&ev(
        "turn/end",
        2,
        json!({ "turn": 1, "reason": { "kind": "aborted", "reason": { "kind": "legacy" } } }),
    ));
    assert!(
        st2.nodes.iter().any(|n| matches!(
            n,
            ChatNode::Retry {
                state: RetryState::Cancelled,
                ..
            }
        )),
        "取消后等待行应翻转「已取消」"
    );

    // 重放路径:merge 不记截止时刻(倒计时为静态排定值)
    let mut hist = ChatState::default();
    hist.merge_history(vec![ev(
        "llm/retry",
        1,
        json!({ "retry": 1, "maxRetries": 5, "delayMs": 8000 }),
    )]);
    assert!(hist.retry_deadlines.is_empty(), "历史载入不记倒计时截止");
}

/// stream-reset 清空该步流式缓冲(重试丢弃语义):已拼 chunk 清空、
/// 保持流式态,后续 chunk 从零续拼
#[test]
fn stream_reset_clears_streaming_buffer() {
    let mut st = ChatState::default();
    for text in ["残", "段"] {
        st.apply(&ev(
                "assistant/chunk",
                text.len() as u64,
                json!({ "turn": 1, "step": 1, "chunk": { "type": "text-delta", "index": 0, "text": text } }),
            ));
    }
    st.apply(&ev(
        "assistant/stream-reset",
        9,
        json!({ "turn": 1, "step": 1 }),
    ));
    match &st.nodes[0] {
        ChatNode::Assistant {
            text,
            reasoning: _,
            streaming,
            ..
        } => {
            assert!(text.is_empty(), "残段应被清空: {text}");
            assert!(*streaming, "清空后仍为流式态");
        }
        other => panic!("{other:?}"),
    }
    st.apply(&ev(
            "assistant/chunk",
            10,
            json!({ "turn": 1, "step": 1, "chunk": { "type": "text-delta", "index": 0, "text": "成功" } }),
        ));
    match &st.nodes[0] {
        ChatNode::Assistant { text, .. } => assert_eq!(text, "成功"),
        other => panic!("{other:?}"),
    }
}

/// 重试行 = 过程项:收口后随轮折叠进组(与 Think/工具同待遇)
#[test]
fn retry_row_folds_into_turn_group() {
    let evs = vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev("user/message", 2, json!({ "content": "hi" })),
        ev(
            "llm/retry",
            3,
            json!({
                "turn": 1, "step": 1, "retry": 1, "maxRetries": 5,
                "delayMs": 500, "code": "TIMEOUT", "message": "读超时",
            }),
        ),
        ev(
            "assistant/message",
            4,
            json!({
                "turn": 1, "step": 1,
                "message": { "id": "m1", "role": "assistant",
                    "content": [ { "type": "text", "text": "答案" } ] },
            }),
        ),
        ev(
            "turn/end",
            5,
            json!({ "turn": 1, "reason": { "kind": "completed" } }),
        ),
    ];
    let mut st = ChatState::default();
    for e in &evs {
        st.apply(e);
    }
    let nodes = st.nodes.clone();
    assert!(is_process_node(&nodes[1]), "重试行应为过程项");
    let none = SlotSet::new();
    // 0 user, 1 retry(过程), 2 答案, 3 tail → 收拢态:控制行 + 答复
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &none)),
        vec!["n0", "t[turn-end:5]", "b2", "n3"]
    );
    // 展开态:重试行随过程收进组
    let mut open = SlotSet::new();
    open.insert("turn-end:5".to_string());
    assert_eq!(
        slot_shapes(&slots_all_folded(&nodes, &open)),
        vec!["n0", "t[turn-end:5]", "g[1..=1]turn-end:5", "n2", "n3"]
    );
}

/// 导航锚点:**只有用户消息(轮次开始)**是锚点;答复/组行/收尾/
/// 通告一概不是(导航 = 轮次间跳转)
#[test]
fn nav_anchors_pick_user_turn_starts() {
    let mut evs = vec![
        ev("turn/start", 1, json!({ "turn": 1 })),
        ev(
            "user/message",
            2,
            json!({ "content": [ { "type": "text", "text": "第一问" } ] }),
        ),
        ev(
            "assistant/reasoning",
            3,
            json!({ "turn": 1, "step": 1, "text": "想想" }),
        ),
        ev(
            "tool/call",
            4,
            json!({ "turn": 1, "step": 1, "callId": "1", "name": "bash", "arguments": "{}" }),
        ),
        ev("turn/end", 5, json!({ "turn": 1, "cancelled": "token" })),
        ev("turn/start", 6, json!({ "turn": 2 })),
        ev(
            "user/message",
            7,
            json!({ "content": [ { "type": "text", "text": "第二问" } ] }),
        ),
        ev(
            "assistant/reasoning",
            8,
            json!({ "turn": 2, "step": 1, "text": "再想" }),
        ),
        ev(
            "assistant/chunk",
            9,
            // 客方形态:翻译层把引擎 delta 包进 chunk.text(勿用原始流字段)
            json!({ "turn": 2, "step": 1, "chunk": { "type": "text-delta", "index": 0, "text": "中间叙述" } }),
        ),
        ev(
            "tool/call",
            10,
            json!({ "turn": 2, "step": 2, "callId": "2", "name": "bash", "arguments": "{}" }),
        ),
        ev(
            "assistant/chunk",
            11,
            json!({ "turn": 2, "step": 3, "chunk": { "type": "text-delta", "index": 0, "text": "最终答复内容" } }),
        ),
        ev(
            "turn/end",
            12,
            json!({ "turn": 2, "reason": { "kind": "done" } }),
        ),
    ];
    let nodes = project(std::mem::take(&mut evs));
    let none = SlotSet::new();
    let slots = slots_all_folded(&nodes, &none);
    let anchors = nav_anchors(&slots, &nodes);
    // 两轮 → 恰好两个用户消息锚点;key 为用户节点稳定 key
    assert_eq!(anchors.len(), 2);
    assert_eq!(anchors[0].slot_ix, Some(0));
    assert_eq!(anchors[0].key, "user:2");
    // 单行消息:标题 = 全文,预览为空(卡只出标题行)
    assert_eq!(anchors[0].title, "第一问");
    assert_eq!(anchors[0].preview, "");
    assert_eq!(anchors[1].slot_ix, Some(3));
    assert_eq!(anchors[1].key, "user:7");
    assert_eq!(anchors[1].title, "第二问");
    // 轮2 展开:成员行不占点,用户锚点仍在(槽位按当时行槽计)
    let mut open = SlotSet::new();
    open.insert("turn-end:12".to_string());
    let anchors_open = nav_anchors(&slots_all_folded(&nodes, &open), &nodes);
    assert_eq!(anchors_open.len(), 2, "展开不减用户锚点");
}

/// hover 卡两级拆分:标题 = 首行单行化截 48,预览 = 次行起拼接截
/// 240;空行跳过,单行消息预览为空(截断带省略号)
#[test]
fn nav_anchor_title_preview_split() {
    let (t, p) = first_and_rest("第一行标题\n\n第二行正文\n第三行正文");
    assert_eq!(t, "第一行标题");
    assert_eq!(p, "第二行正文 第三行正文");
    let (t, p) = first_and_rest("只有一行");
    assert_eq!(t, "只有一行");
    assert_eq!(p, "");
    let (t, _) = first_and_rest(&"长".repeat(60));
    assert_eq!(t.chars().count(), 49, "超长首行截 48 + 省略号");
    let (_, p) = first_and_rest(&format!("标题\n{}", "正".repeat(300)));
    assert_eq!(p.chars().count(), 241, "预览截 240 + 省略号");
}

/// 节点 key 索引回归锁:多步交错流式的 chunk 各自命中正确节点,
/// 索引与线性扫描同答案,同日志双次 merge 幂等。原 `position`
/// 线性扫在万级节点 × 数万 chunk 下是 O(N²)(打开长会话主线程
/// 冻结的第二来源),索引化后答案不得漂移。
#[test]
fn node_index_agrees_with_linear_scan_and_merge_is_idempotent() {
    // 60 步 × 每步 3 chunk 交错(交错保证定位跨已存在节点)
    let mut evs: Vec<SessionEvent> = vec![ev("turn/start", 1, json!({ "turn": 1 }))];
    let mut seq = 1u64;
    let mut expect: Vec<(String, String)> = Vec::new();
    for step in 1..=60u64 {
        for part in ["一", "二", "三"] {
            seq += 1;
            evs.push(ev(
                "assistant/chunk",
                seq,
                json!({
                    "turn": 1, "step": step,
                    "chunk": { "type": "text-delta", "index": 0, "text": part },
                }),
            ));
        }
        expect.push((format!("a:1:{step}"), "一二三".to_string()));
    }
    let mut state = ChatState::default();
    for e in &evs {
        state.apply(e);
    }
    // 每 chunk 落在各自 step 节点,全文按步拼接
    for (key, text) in &expect {
        let node = state.nodes.iter().find(|n| n.key() == key);
        let ChatNode::Assistant { text: got, .. } = node.expect("节点存在") else {
            panic!("{key} 不是 Assistant 节点");
        };
        assert_eq!(got, text, "{key} 正文拼接");
    }
    // 索引与线性扫描逐 key 同答案(不变式直锁)
    for (ix, node) in state.nodes.iter().enumerate() {
        assert_eq!(
            state.node_index.get(node.key()),
            Some(&ix),
            "{} 索引下标漂移",
            node.key()
        );
    }
    // merge_history 与逐事件 apply 同结果(索引不改变回放语义;
    // chunk 是增量 delta,重复 merge 本就叠加,不在此断言)
    let mut merged = ChatState::default();
    merged.merge_history(evs);
    assert_eq!(merged.nodes, state.nodes, "merge 与 apply 等价");
}

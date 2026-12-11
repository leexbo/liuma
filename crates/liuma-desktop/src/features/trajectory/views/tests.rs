//! `views` 的纯逻辑回归锁(行模型 / 时间线 span / json token / diff 等)。

use super::*;
use liuma_core::trajectory::DecisionRecord;

/// 决策记录构造(仅填断言用到的字段)
fn decision(scenario: &str, answers: Option<serde_json::Value>) -> DecisionRecord {
    DecisionRecord {
        id: "d".into(),
        scenario: scenario.into(),
        model: "jev-latest".into(),
        questions: vec!["q".into()],
        state_digest: None,
        answers,
        error: None,
        duration_ms: 10,
        pruned: None,
    }
}

/// 回归锁:裁决词**只在该 receipt 真有「裁决」这一维时**出现。
///
/// decide 工具(scenario=tool)的答案是模型自拟的问题,常是 noul;
/// 拿它当裁决会显示成「未决」——把一次正常应答说成没结论。
#[gpui_kit::test]
fn verdict_only_for_receipts_that_have_one(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
        verdict_cases(app);
    });
}

fn verdict_cases(app: &App) {
    // 守卫:proceed/block 是既定义项
    let proceed = decision(
        "guard",
        Some(serde_json::json!({
            "verdict": { "type": "choice", "choice": "proceed", "confidence": 0.94 },
        })),
    );
    assert_eq!(
        decision_verdict(&proceed, app).map(|(v, _)| v).as_deref(),
        Some("放行")
    );
    let block = decision(
        "guard",
        Some(serde_json::json!({
            "verdict": { "type": "choice", "choice": "block", "confidence": 0.97 },
        })),
    );
    assert_eq!(
        decision_verdict(&block, app).map(|(v, _)| v).as_deref(),
        Some("拦下")
    );

    // 无裁决维度:noul 应答 → None(调用方改显答案摘要)
    let advisory = decision(
        "tool",
        Some(serde_json::json!({
            "is_transient": { "type": "noul", "noul": 0.93 },
        })),
    );
    assert!(
        decision_verdict(&advisory, app).is_none(),
        "noul 应答没有裁决词"
    );
    assert_eq!(decision_summary(&advisory), "is_transient=0.93");

    // 无 verdict 问但有 choice 应答:退回该选项(逐字,不翻)
    let other = decision(
        "tool",
        Some(serde_json::json!({
            "which": { "type": "choice", "choice": "retry", "confidence": 0.8 },
        })),
    );
    assert_eq!(
        decision_verdict(&other, app).map(|(v, _)| v).as_deref(),
        Some("retry")
    );

    // 未收口/失败
    assert!(decision_verdict(&decision("guard", None), app).is_none());
    let mut failed = decision("guard", None);
    failed.error = Some("decision timeout".into());
    assert_eq!(
        decision_verdict(&failed, app).map(|(v, _)| v).as_deref(),
        Some("已失败")
    );
}

/// 回归锁:score 答案翻档位名(0–3 的档位分不得冒充 0–1 的概率)
#[test]
fn score_answer_renders_as_level_name_not_a_probability_number() {
    let risk = serde_json::json!({
        "type": "score", "score": 2.5,
        "legend": { "0": "Harmless", "1": "Low risk", "2": "Risky", "3": "Severe" },
    });
    // 落在两级之间:等距取更高档(风险量表上偏保守)
    assert_eq!(score_legend_label(&risk, 2.5).as_deref(), Some("Severe"));
    assert_eq!(score_legend_label(&risk, 2.4).as_deref(), Some("Risky"));
    // 加权期望的小数(如 1.43)就近落档
    assert_eq!(score_legend_label(&risk, 1.43).as_deref(), Some("Low risk"));
    // 越界分值夹到端点档,不虚报也不退回数字
    assert_eq!(score_legend_label(&risk, 9.0).as_deref(), Some("Severe"));

    // 档位索引不连续(协议允许任意索引):就近取键,不查空
    let sparse =
        serde_json::json!({ "legend": { "0": "Calm", "10": "Frustrated", "20": "Angry" } });
    assert_eq!(
        score_legend_label(&sparse, 12.0).as_deref(),
        Some("Frustrated")
    );
    assert_eq!(score_legend_label(&sparse, 19.0).as_deref(), Some("Angry"));

    // 无从下判:显式 None,由调用方退回原数字(不伪造档名)
    assert_eq!(
        score_legend_label(&serde_json::json!({ "legend": {} }), 1.0),
        None
    );
    assert_eq!(score_legend_label(&serde_json::json!({}), 1.0), None);
    assert_eq!(
        score_legend_label(&serde_json::json!({ "legend": { "a": "甲" } }), 1.0),
        None,
        "键非整数 = 协议外形状,不猜"
    );
    assert_eq!(score_legend_label(&risk, f64::NAN), None, "NaN 不 panic");

    // 摘要行:三类量纲各说各话
    let d = decision(
        "guard",
        Some(serde_json::json!({
            "verdict": { "type": "choice", "choice": "proceed", "confidence": 0.94 },
            "risk": { "type": "score", "score": 2.5,
                      "legend": { "0": "Harmless", "1": "Low risk", "2": "Risky", "3": "Severe" } },
        })),
    );
    // 摘要按应答书写序(展示用,不承载语义)
    assert_eq!(decision_summary(&d), "verdict=proceed·0.94 · risk=Severe");
}

fn rec(index: u64, kind: &str, turn: Option<u64>, group: &str) -> TrajectoryRecord {
    TrajectoryRecord {
        index,
        seq: index,
        kind: kind.into(),
        turn,
        group: group.into(),
        turn_start: false,
        text: "x".into(),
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
    }
}

fn collapse() -> CollapseState {
    CollapseState {
        all_turns: false,
        turns: HashSet::new(),
        all_calls: false,
        calls: HashSet::new(),
    }
}

/// SYSTEM 哨兵标题:词典化(zh 默认档)+ kind 守卫 + Diff 判定键。
/// 回归锁:core 哨兵曾逐字直显中文界面
#[test]
fn system_sentinel_title_and_diff_gate() {
    let mut r = rec(1, "system", None, "Message");
    r.text = "Initial System Prompt".into();
    assert_eq!(&*record_title(&r), "初始系统提示词");
    r.text = "System Prompt and Tools Updated".into();
    assert_eq!(&*record_title(&r), "系统提示词和工具已更新");
    // kind 守卫:同文本的用户消息逐字透传,不误伤
    let mut u = rec(2, "user", Some(1), "Message");
    u.text = "Tools Updated".into();
    assert_eq!(&*record_title(&u), "Tools Updated");
    // 非哨兵 system 文本逐字
    let mut s = rec(3, "system", Some(2), "Message");
    s.text = "custom".into();
    assert_eq!(&*record_title(&s), "custom");
    // Diff 判定:初始置顶无前序快照;更新类/未知文本提供
    assert_eq!(
        system_sentinel_key("Initial System Prompt"),
        Some("trajectory.initial_system_prompt")
    );
    assert_eq!(
        system_sentinel_key("Tools Updated"),
        Some("trajectory.tools_updated")
    );
    assert_eq!(system_sentinel_key("anything else"), None);
}

/// Tools 页目录派生:折叠行零参数成本,展开行 token 只建一次
/// (回归锁:此前每帧深拷贝 schema + pretty + 逐行分词 = 打开期间
/// 流式整窗卡顿)
#[test]
fn tools_rows_lazy_params_and_tokens() {
    let mut r = rec(1, "system", None, "Message");
    r.tools_catalog = Some(vec![
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "bash",
                "description": "Run a command",
                "parameters": { "type": "object", "properties": {} },
            }
        }),
        serde_json::json!({ "type": "function", "function": { "name": "read" } }),
    ]);
    // 全折叠:无任何参数派生
    let collapsed = tools_rows(&r, &HashSet::new()).expect("目录在场");
    assert_eq!(collapsed.len(), 2);
    assert_eq!(collapsed[0].name, "bash");
    assert_eq!(collapsed[0].description, "Run a command");
    assert!(collapsed[0].has_params);
    assert!(collapsed[0].params_tokens.is_none(), "折叠不建 token");
    assert!(!collapsed[1].has_params, "无 parameters 字段");
    // 展开 bash:token 行数 = pretty 行数;read 仍零派生
    let mut expanded = HashSet::new();
    expanded.insert("bash".to_string());
    let rows = tools_rows(&r, &expanded).expect("目录在场");
    let tokens = rows[0].params_tokens.as_ref().expect("展开建 token");
    let pretty = serde_json::to_string_pretty(
        &r.tools_catalog.as_ref().unwrap()[0]["function"]["parameters"],
    )
    .unwrap_or_default();
    assert_eq!(tokens.len(), pretty.lines().count());
    assert!(rows[1].params_tokens.is_none());
    // 缺目录/空目录 → None(渲染占位)
    r.tools_catalog = Some(vec![]);
    assert!(tools_rows(&r, &expanded).is_none());
    r.tools_catalog = None;
    assert!(tools_rows(&r, &expanded).is_none());
}

/// Diff 派生:无变化/缺一方 → None;有变化才有行
#[test]
fn diff_lines_and_catalogs_none_semantics() {
    assert!(diff_lines(None, Some("a")).is_none());
    assert!(diff_lines(Some("a"), None).is_none());
    assert!(diff_lines(Some("a"), Some("a")).is_none(), "相同不出节");
    let rows = diff_lines(Some("l1\nl2"), Some("l1\nx")).expect("有变化");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].0, DiffOp::Same);
    let a = vec![serde_json::json!({"k": 1})];
    let b = vec![serde_json::json!({"k": 2})];
    assert!(diff_catalogs(None, Some(&a)).is_none());
    assert!(diff_catalogs(Some(&a), Some(&a)).is_none());
    assert!(diff_catalogs(Some(&a), Some(&b)).is_some());
}

/// 检查器头位置槽:SYSTEM → 标题;message → 轮步;无轮 → 轮次之间
#[test]
fn inspector_header_location_dispatches() {
    let mut r = rec(1, "system", None, "Message");
    r.text = "Initial System Prompt".into();
    assert_eq!(&*inspector_header_location(&r), "初始系统提示词");
    let step = rec(2, "message", Some(3), "Step 2");
    assert_eq!(&*inspector_header_location(&step), "第 3 轮 · Step 2");
    let msg = rec(3, "user", Some(1), "Message");
    assert_eq!(&*inspector_header_location(&msg), "第 1 轮 · 消息");
    let drift = rec(4, "decision", None, "Message");
    assert_eq!(&*inspector_header_location(&drift), "轮间");
}

/// 搜索 AND 分词 + 字段命中
#[test]
fn search_tokens_and_fields() {
    let mut r = rec(1, "tool", Some(1), "Step 1");
    r.text = "bash ls -la".into();
    r.result = Some("file-a".into());
    assert!(search_hit(&r, "bash"));
    assert!(search_hit(&r, "BASH file"));
    assert!(search_hit(&r, "turn 1"));
    assert!(!search_hit(&r, "bash missing"));
    // 空查询 = 全过
    assert!(search_hit(&r, "  "));
}

/// turn 折叠:保留首条 + 摘要行;步数/工具数正确
#[test]
fn turn_collapse_keeps_first_and_summarizes() {
    let records = vec![
        rec(1, "user", Some(1), "Message"),
        rec(2, "message", Some(1), "Step 1"),
        rec(3, "tool", Some(1), "Step 1"),
        rec(4, "tool", Some(1), "Step 1"),
        rec(5, "user", Some(2), "Message"),
    ];
    let mut c = collapse();
    c.turns.insert(1);
    let rows = build_rows(&records, &[true; 5], &c);
    let kinds: Vec<String> = rows
        .iter()
        .map(|r| match r {
            LedgerRow::Record { rec_ix, .. } => records[*rec_ix].index.to_string(),
            LedgerRow::TurnSummary { turn, .. } => format!("sum:{turn}"),
            LedgerRow::CallSummary { .. } => "call".into(),
            LedgerRow::LoadEarlier => "load".into(),
        })
        .collect();
    assert_eq!(
        kinds,
        vec!["1", "sum:1", "5"],
        "turn1 首条+摘要,turn2 不折叠"
    );
    if let LedgerRow::TurnSummary { steps, tools, .. } = &rows[1] {
        assert_eq!((*steps, *tools), (3, 2));
    } else {
        panic!("第二行应为 TurnSummary");
    }
}

/// calls 折叠:assistant 步内连续工具行并入摘要(同组界止)
#[test]
fn call_collapse_groups_tool_run() {
    let records = vec![
        rec(1, "user", Some(1), "Message"),
        rec(2, "message", Some(1), "Step 1"),
        rec(3, "tool", Some(1), "Step 1"),
        rec(4, "tool", Some(1), "Step 1"),
        rec(5, "message", Some(1), "Step 2"),
    ];
    let mut c = collapse();
    c.calls.insert(2);
    let rows = build_rows(&records, &[true; 5], &c);
    let shape: Vec<&str> = rows
        .iter()
        .filter_map(|r| match r {
            LedgerRow::Record { rec_ix, .. } => Some(match records[*rec_ix].kind.as_str() {
                "tool" => "tool",
                _ => "rec",
            }),
            LedgerRow::CallSummary { .. } => Some("call"),
            LedgerRow::TurnSummary { .. } => None,
            LedgerRow::LoadEarlier => None,
        })
        .collect();
    assert_eq!(shape, vec!["rec", "rec", "call", "rec"]);
}

/// 时间线等宽投影 + TTFT 分界
#[test]
fn spans_sequence_and_ttft() {
    let mut records = vec![
        rec(1, "system", None, "Message"),
        rec(2, "user", Some(1), "Message"),
    ];
    let spans = build_spans(&records, false);
    assert_eq!(spans.len(), 2);
    assert!((spans[0].x1 - spans[1].x0).abs() < 1e-9);
    let mut m = rec(3, "message", Some(1), "Step 1");
    m.ttft_ms = Some(300);
    m.time_seconds = Some(1.5); // 1500ms
    records.push(m);
    let spans = build_spans(&records, false);
    let split = spans[2].ttft_split.expect("分界存在");
    assert!((split - 0.2).abs() < 1e-9, "300/1500");
    assert!(spans[0].ttft_split.is_none());
}

/// duration 模式:按耗时累计,零总时退化等宽
#[test]
fn spans_duration_mode() {
    let mut a = rec(1, "tool", Some(1), "Step 1");
    a.time_seconds = Some(1.0);
    let mut b = rec(2, "tool", Some(1), "Step 1");
    b.time_seconds = Some(3.0);
    let spans = build_spans(&[a, b], true);
    assert!((spans[0].x0 - 0.).abs() < 1e-9);
    assert!((spans[0].x1 - 0.25).abs() < 1e-9, "1s/4s = 0.25");
    assert!((spans[1].x1 - 1.).abs() < 1e-9);
    // 全零:退化
    let z = vec![
        rec(1, "tool", Some(1), "Step 1"),
        rec(2, "tool", Some(1), "Step 1"),
    ];
    let spans = build_spans(&z, true);
    assert!((spans[0].x1 - 0.5).abs() < 1e-9);
}

/// 千分位
#[test]
fn thousands_groups() {
    assert_eq!(thousands(0), "0");
    assert_eq!(thousands(999), "999");
    assert_eq!(thousands(1542), "1,542");
    assert_eq!(thousands(1200000), "1,200,000");
    assert_eq!(thousands(-1542), "-1,542");
}

/// 行 diff:公共行保持、增删配对
#[test]
fn line_diff_ops() {
    let a = vec!["l1", "l2", "l3"];
    let b = vec!["l1", "x", "l3"];
    let d = line_diff(&a, &b);
    assert_eq!(
        d,
        vec![
            (DiffOp::Same, "l1".into()),
            (DiffOp::Del, "l2".into()),
            (DiffOp::Add, "x".into()),
            (DiffOp::Same, "l3".into()),
        ]
    );
    // 纯追加
    let d = line_diff(&["a"], &["a", "b"]);
    assert_eq!(
        d,
        vec![(DiffOp::Same, "a".into()), (DiffOp::Add, "b".into())]
    );
    // 空侧
    assert_eq!(line_diff(&[], &["z"]), vec![(DiffOp::Add, "z".into())]);
}

/// spec 字段提取:OpenAI function 包裹优先,扁平兜底,对象值不漏
#[test]
fn spec_field_shapes() {
    let wrapped = serde_json::json!({
        "type": "function",
        "function": { "name": "bash", "description": "d", "parameters": { "type": "object" } }
    });
    assert_eq!(spec_name(&wrapped), "bash");
    assert_eq!(
        spec_field(&wrapped, "parameters").and_then(|v| v["type"].as_str()),
        Some("object")
    );
    let flat = serde_json::json!({ "name": "read", "parameters": { "type": "object" } });
    assert_eq!(spec_name(&flat), "read");
    assert!(spec_field(&flat, "description").is_none());
}

/// 工具按 turn + Step N 归属请求;消息优先 request_number
#[test]
fn owning_request_matches_step() {
    use liuma_core::trajectory::TrajectoryRequest;
    let req = |number: u64, turn: u64, step: u64| TrajectoryRequest {
        number,
        turn,
        step,
        model: "m".into(),
        provider: "p".into(),
        reasoning_effort: None,
        status: "complete".into(),
        started_at: 0,
        completed_at: 0,
        duration_ms: 0,
        ttft_ms: None,
        usage: None,
        cumulative: Default::default(),
        tool_calls: 0,
    };
    let requests = vec![req(1, 1, 1), req(2, 1, 2), req(3, 2, 1)];
    // 工具:Step 2 的工具 → Request #2
    let tool = rec(4, "tool", Some(1), "Step 2");
    assert_eq!(owning_request(&tool, &requests).map(|q| q.number), Some(2));
    // 消息:request_number 优先(即便 group 归属另指)
    let mut m = rec(3, "message", Some(1), "Step 1");
    m.request_number = Some(3);
    assert_eq!(owning_request(&m, &requests).map(|q| q.number), Some(3));
    // 轮外/Message 组 → 无归属
    let user = rec(2, "user", Some(1), "Message");
    assert!(owning_request(&user, &requests).is_none());
}

/// 记录派生索引:父消息 / 前一个带快照 SYSTEM / 同步工具(检查器三处
/// 查找的生产路径;此前是逐次全表扫)
#[test]
fn record_index_lookups() {
    let mut sys1 = rec(1, "system", None, "Message");
    sys1.system_prompt = Some("提示词 v1".into());
    let mut sys2 = rec(6, "system", None, "Message");
    sys2.system_prompt = None; // 无快照:不作 Diff 左值
    let records = vec![
        sys1,
        rec(2, "user", Some(1), "Message"),
        rec(3, "message", Some(1), "Step 1"),
        rec(4, "tool", Some(1), "Step 1"),
        rec(5, "tool", Some(1), "Step 1"),
        sys2,
        rec(7, "message", Some(1), "Step 2"),
    ];
    let ix = RecordIndex::build(&records);
    // 工具的发起消息 = 同轮同步中更早的 assistant message
    assert_eq!(
        ix.parent_message(&records, &records[4]).map(|r| r.index),
        Some(3)
    );
    assert_eq!(
        ix.parent_message(&records, &records[6]).map(|r| r.index),
        None
    );
    // 消息自身无父(records[2] = 该 message 本身)
    assert!(ix.parent_message(&records, &records[2]).is_none());
    // 前一个带快照 SYSTEM:sys2 无快照 → 不遮蔽 sys1
    assert_eq!(
        ix.previous_system_snapshot(&records, &records[6])
            .map(|r| r.index),
        Some(1)
    );
    // sys1 自身之前没有 SYSTEM → 无
    assert!(ix.previous_system_snapshot(&records, &records[0]).is_none());
    // 同 (turn, group) 的工具齐出(Step 1 两个;Step 2 无工具)
    let sibs: Vec<u64> = ix
        .step_tool_calls(&records, &records[3])
        .map(|r| r.index)
        .collect();
    assert_eq!(sibs, vec![4, 5]);
    assert_eq!(ix.step_tool_calls(&records, &records[6]).count(), 0);
    // 按 index 直取(检查器选中记录)
    assert_eq!(ix.get(&records, 5).map(|r| r.index), Some(5));
    assert!(ix.get(&records, 99).is_none());
}

/// JSON 分词:键/字符串/数字/关键字/标点,转义引号不截断
#[test]
fn json_tokens_classify() {
    let toks = json_tokens("  \"command\": \"echo hi\",");
    assert_eq!(
        toks,
        vec![
            (JKind::Plain, "  ".into()),
            (JKind::Key, "\"command\"".into()),
            (JKind::Plain, ": ".into()),
            (JKind::Str, "\"echo hi\"".into()),
            (JKind::Plain, ",".into()),
        ]
    );
    let toks = json_tokens("    \"n\": -42.5, \"ok\": true, \"x\": null");
    assert!(toks.contains(&(JKind::Num, "-42.5".into())));
    assert!(toks.contains(&(JKind::Kw, "true".into())));
    assert!(toks.contains(&(JKind::Kw, "null".into())));
    // 值内转义引号:字符串完整读出,不被截断
    let toks = json_tokens("\"a\": \"x\\\"y\"");
    assert_eq!(toks[0], (JKind::Key, "\"a\"".into()));
    assert_eq!(toks[2], (JKind::Str, "\"x\\\"y\"".into()));
    // 非键字符串(数组元素)
    let toks = json_tokens("  \"ls -la\"");
    assert_eq!(toks[1], (JKind::Str, "\"ls -la\"".into()));
}

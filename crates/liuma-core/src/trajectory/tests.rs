//! 轨迹折叠单元测试(自父模块原样迁出,内容不变)。

use super::*;
use serde_json::json;

fn ev(r#type: &str, data: Value) -> EventEnvelope {
    EventEnvelope::new(r#type, 0, data)
}

fn ev_seq(r#type: &str, seq: u64, ts: i64, data: Value) -> EventEnvelope {
    let mut e = ev(r#type, data);
    e.seq = seq;
    e.time = ts;
    e
}

/// 回归锁:守卫裁决**贴在它裁决的那次调用上**,不另立行。
///
/// 引擎契约「pre_tool 在 tool/call 落档后、执行前」+ 工具调用顺序
/// 执行 ⇒ receipt 到达时 `pending_calls` 里正开着的那条就是它裁决的
/// 调用。顺序即绑定,不需要任何身份字段;绑定错了会表现为台账里
/// 凭空多出一行「决策」,且那次调用看不出被裁决过。
#[test]
fn guard_receipt_attaches_to_its_pending_call_not_a_new_row() {
    let mut f = TrajectoryFolder::new();
    for e in [
        ev_seq("turn/start", 1, 1000, json!({})),
        ev_seq(
            "user/message",
            2,
            1010,
            json!({ "content": "clean up", "source": { "kind": "user" } }),
        ),
        ev_seq(
            "tool/call",
            3,
            1020,
            json!({ "name": "bash", "arguments": { "command": "rm -rf /tmp/x" } }),
        ),
        // 守卫:ask 已落、答已落,都在 tool/result 之前(引擎时序)
        ev_seq(
            "decision/asked",
            4,
            1021,
            json!({ "id": "d1", "scenario": "guard", "model": "jev-latest",
                        "tool": "bash", "questions": [ { "id": "verdict", "kind": "choice" } ],
                        "stateDigest": "abc" }),
        ),
        ev_seq(
            "decision/answered",
            5,
            1022,
            json!({ "id": "d1", "ok": true, "durationMs": 232,
                        "answers": { "verdict": { "type": "choice", "choice": "proceed",
                                                  "probabilities": { "proceed": 0.94 },
                                                  "confidence": 0.94 } } }),
        ),
        ev_seq(
            "tool/result",
            6,
            1030,
            json!({ "call": 3, "output": "ok", "success": true }),
        ),
    ] {
        f.feed(&e);
    }
    let data = f.data();
    let decision_rows: Vec<_> = data
        .records
        .iter()
        .filter(|r| r.kind == "decision")
        .collect();
    assert!(
        decision_rows.is_empty(),
        "守卫裁决不独立成行:{decision_rows:?}"
    );
    let tool = data
        .records
        .iter()
        .find(|r| r.kind == "tool")
        .expect("工具记录在场");
    let d = tool.decision.as_ref().expect("裁决挂在它裁决的调用上");
    assert_eq!(d.scenario, "guard");
    assert_eq!(d.id, "d1");
    assert_eq!(d.duration_ms, 232, "answered 收口");
    assert_eq!(d.answers.as_ref().unwrap()["verdict"]["choice"], "proceed");
    assert_eq!(d.questions, vec!["verdict".to_string()]);
}

/// 裁判的实际效果:`decision/pruned` 补进刚才那条 context 裁决。
/// 单看 receipt 分不出 shadow 观察与 enforce 生效,修剪量是收尾量。
#[test]
fn prune_effect_lands_on_the_context_decision_row() {
    let mut f = TrajectoryFolder::new();
    for e in [
        ev_seq("turn/start", 1, 1000, json!({})),
        ev_seq(
            "decision/asked",
            2,
            1010,
            json!({ "id": "d3", "scenario": "context", "model": "jev-latest",
                        "questions": [ { "id": "no_value", "kind": "noul" } ] }),
        ),
        ev_seq(
            "decision/answered",
            3,
            1011,
            json!({ "id": "d3", "ok": true, "durationMs": 180,
                        "answers": { "no_value": { "type": "noul", "noul": 0.91 } } }),
        ),
        ev_seq(
            "decision/pruned",
            4,
            1012,
            json!({ "pruned": [ { "seq": 7, "score": 0.91 }, { "seq": 9, "score": 0.88 } ] }),
        ),
    ] {
        f.feed(&e);
    }
    let data = f.data();
    let row = data
        .records
        .iter()
        .find(|r| r.kind == "decision")
        .expect("裁判裁决独立成行");
    let d = row.decision.as_ref().unwrap();
    assert_eq!(d.scenario, "context");
    assert_eq!(d.pruned, Some(2), "修剪量补进本条裁决");
    // 收口后仍只有一行(pruned 是补记,不新开记录)
    assert_eq!(
        data.records.iter().filter(|r| r.kind == "decision").count(),
        1
    );
}

/// 折叠期裁定按 stage 分流:两场相邻的裁定各自收尾,不串记
/// (若只找 scenario=="context",折叠的修剪量会记到裁判行上——台账
/// 会声称是上下文裁判裁的)
#[test]
fn prune_effect_routes_by_stage_not_by_recency() {
    let mut f = TrajectoryFolder::new();
    for e in [
        ev_seq("turn/start", 1, 1000, json!({})),
        // 上下文裁判(带 stage 的旧载荷与不带 stage 的都走 context)
        ev_seq(
            "decision/asked",
            2,
            1010,
            json!({ "id": "c1", "scenario": "context", "model": "m", "questions": [] }),
        ),
        ev_seq(
            "decision/answered",
            3,
            1011,
            json!({ "id": "c1", "ok": true, "durationMs": 10 }),
        ),
        ev_seq(
            "decision/pruned",
            4,
            1012,
            json!({ "pruned": [{ "seq": 7, "score": 0.91 }] }),
        ),
        // 折叠价值裁定(同一次折叠里紧随其后)
        ev_seq(
            "decision/asked",
            5,
            1020,
            json!({ "id": "f1", "scenario": "fold", "model": "m", "questions": [] }),
        ),
        ev_seq(
            "decision/answered",
            6,
            1021,
            json!({ "id": "f1", "ok": true, "durationMs": 12 }),
        ),
        ev_seq(
            "decision/pruned",
            7,
            1022,
            json!({ "pruned": [
                    { "seq": 21, "score": 0.02, "stage": "fold" },
                    { "seq": 22, "score": 0.04, "stage": "fold" },
                ] }),
        ),
    ] {
        f.feed(&e);
    }
    let data = f.data();
    let of = |scenario: &str| {
        data.records
            .iter()
            .find(|r| r.decision.as_ref().is_some_and(|d| d.scenario == scenario))
            .and_then(|r| r.decision.as_ref())
            .and_then(|d| d.pruned)
    };
    assert_eq!(of("context"), Some(1), "裁判行记自己的 1 条");
    assert_eq!(of("fold"), Some(2), "折叠行记自己的 2 条");
    // 空清单不新开记录、不改任何行
    let before = data.records.len();
    f.feed(&ev_seq("decision/pruned", 8, 1030, json!({ "pruned": [] })));
    assert_eq!(f.data().records.len(), before);
}

/// `decide` 工具的真实时序:receipt 与别的工具**不同**——它不是
/// pre_tool 面产出的,而是工具自己缓冲、由引擎在**整个 step 的工具
/// 循环之后**经 `take_state_events` 统一落档(engine.rs 的
/// `for (state_type, state_data) in tools.take_state_events()`)。所以
/// receipt 到达时那条 `decide` 调用早已 `tool/result` 收口、
/// `pending_calls` 里没有它了——落在**独立咨询行**上,不回头挂已闭
/// 合的调用(挂上去等于让台账假装 receipt 是执行期的产物)。
#[test]
fn decide_tool_receipt_lands_after_the_call_closes_as_its_own_row() {
    let mut f = TrajectoryFolder::new();
    for e in [
        ev_seq("turn/start", 1, 1000, json!({})),
        ev_seq(
            "user/message",
            2,
            1010,
            json!({ "content": "这个报错是瞬时的吗", "source": { "kind": "user" } }),
        ),
        ev_seq(
            "tool/call",
            3,
            1020,
            json!({ "name": "decide", "arguments": { "context": "reset by peer",
                        "questions": [ { "id": "is_transient", "kind": "noul" } ] } }),
        ),
        ev_seq(
            "tool/result",
            4,
            1030,
            json!({ "call": 3, "output": "transient noul=0.63", "success": true }),
        ),
        // step 收尾时统一落档(引擎 take_state_events)
        ev_seq(
            "decision/asked",
            5,
            1400,
            json!({ "id": "d3", "scenario": "tool", "model": "jev-latest",
                        "questions": [ { "id": "is_transient", "kind": "noul" } ] }),
        ),
        ev_seq(
            "decision/answered",
            6,
            1401,
            json!({ "id": "d3", "ok": true, "durationMs": 240,
                        "answers": { "is_transient": { "type": "noul", "noul": 0.63 } } }),
        ),
    ] {
        f.feed(&e);
    }
    let data = f.data();
    // decide 调用行不被挂 receipt(它的 receipt 到得比它晚)
    let call = data
        .records
        .iter()
        .find(|r| r.kind == "tool")
        .expect("decide 调用成行");
    assert!(call.decision.is_none(), "已闭合的调用不回头挂 receipt");
    // 独立咨询行,落位取 asked 的 seq
    let row = data
        .records
        .iter()
        .find(|r| r.kind == "decision")
        .expect("咨询裁决独立成行");
    assert_eq!(row.seq, 5);
    let d = row.decision.as_ref().expect("行本体即裁决");
    assert_eq!(d.scenario, "tool");
    assert_eq!(d.duration_ms, 240, "answered 就地收口");
    // 无裁决维度的 receipt(noul 单问)不伪造裁决——渲染层据此
    // 退到摘要态(见 liuma-desktop 的 decision_verdict)
    assert!(
        d.answers
            .as_ref()
            .is_some_and(|a| a.get("verdict").is_none())
    );
}

/// 反向守护:没有调用可挂的裁决(stop/context)独立成行,且不带
/// Turn 标签——它是过程记录,不是轮次起点。
///
/// 若不独立成行,哨兵/裁判的裁决就没有任何落点(静默丢失)。
#[test]
fn round_level_receipt_becomes_its_own_row() {
    let mut f = TrajectoryFolder::new();
    for e in [
        ev_seq("turn/start", 1, 1000, json!({})),
        ev_seq(
            "user/message",
            2,
            1010,
            json!({ "content": "hi", "source": { "kind": "user" } }),
        ),
        ev_seq("assistant/message", 3, 1020, json!({ "content": "done" })),
        ev_seq(
            "decision/asked",
            4,
            1030,
            json!({ "id": "d2", "scenario": "stop", "model": "jev-latest",
                        "questions": [ { "id": "lacks_evidence", "kind": "noul" } ] }),
        ),
        ev_seq(
            "decision/answered",
            5,
            1031,
            json!({ "id": "d2", "ok": true, "durationMs": 107,
                        "answers": { "lacks_evidence": { "type": "noul", "noul": 0.02 } } }),
        ),
    ] {
        f.feed(&e);
    }
    let data = f.data();
    let row = data
        .records
        .iter()
        .find(|r| r.kind == "decision")
        .expect("无调用可挂的裁决独立成行");
    assert_eq!(row.seq, 4, "落位取 asked 的 seq");
    assert!(!row.turn_start, "裁决行不顶 Turn 标签");
    assert!(!row.is_error);
    let d = row.decision.as_ref().expect("行本体即裁决");
    assert_eq!(d.scenario, "stop");
    assert_eq!(d.duration_ms, 107, "answered 就地收口");
    assert!(
        data.records
            .iter()
            .find(|r| r.kind == "message")
            .is_some_and(|m| m.decision.is_none()),
        "裁决不得误挂到相邻的助手行上"
    );
}

fn audit_request(ts: i64, model: &str, system: u64, tools: u64) -> EventEnvelope {
    ev_seq(
        "audit/call",
        1,
        ts,
        json!({
            "boundary": "llm",
            "operation": "request",
            "detail": { "model": model, "systemChars": system, "toolsChars": tools },
        }),
    )
}

fn audit_done(ts: i64, usage: Value) -> EventEnvelope {
    ev_seq(
        "audit/call",
        2,
        ts,
        json!({
            "boundary": "llm",
            "operation": "request-done",
            "detail": { "durationMs": 3300, "usage": usage },
        }),
    )
}

#[test]
fn full_turn_with_tool_call_folds_to_request_ledger() {
    let log = vec![
        ev_seq("turn/start", 1, 1000, json!({})),
        ev_seq("user/message", 2, 1010, json!({ "content": "修复 bug" })),
        ev_seq("step/start", 3, 1020, json!({})),
        audit_request(1030, "deepseek-v4-flash", 500, 2000),
        ev_seq(
            "assistant/reasoning",
            4,
            1040,
            json!({ "text": "先看文件" }),
        ),
        audit_done(
            4300,
            json!({
                "input_tokens": 1000,
                "cached_tokens": 900,
                "output_tokens": 50,
                "reasoning_tokens": 20,
                "ttftMs": 500,
            }),
        ),
        ev_seq(
            "assistant/message",
            5,
            4310,
            json!({
                "content": "",
                "tool_calls": [{ "id": "c1", "name": "read", "arguments": { "path": "x.rs" } }],
            }),
        ),
        ev_seq(
            "tool/call",
            6,
            4320,
            json!({ "name": "read", "arguments": { "path": "x.rs" } }),
        ),
        ev_seq(
            "audit/call",
            7,
            4330,
            json!({ "boundary": "tool", "operation": "read", "detail": { "call": 6 } }),
        ),
        ev_seq(
            "audit/call",
            8,
            4350,
            json!({ "boundary": "tool", "operation": "read",
                        "detail": { "call": 6, "durationMs": 25 } }),
        ),
        ev_seq(
            "tool/result",
            9,
            4360,
            json!({ "call": 6, "output": "fn main() {}", "success": true }),
        ),
        ev_seq("step/end", 10, 4370, json!({})),
        ev_seq("turn/end", 11, 4380, json!({})),
    ];
    let data = fold_trajectory(&log);

    // 记录:SYSTEM + USER + MESSAGE + TOOL(Initial System Prompt 显示层
    // 置顶——事件
    // 时序上它本晚于 user/message,折叠后钉到台账首位并重编号)
    let kinds: Vec<&str> = data.records.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(kinds, vec!["system", "user", "message", "tool"]);

    let system = &data.records[0];
    assert_eq!(system.text, "Initial System Prompt");
    assert_eq!(system.index, 1, "置顶后重编号");
    assert!(!system.turn_start, "Turn 标签仍归属用户行");
    assert_eq!(system.turn, None, "置顶记录独立于轮(在第一轮之前)");
    let user = &data.records[1];
    assert_eq!(user.text, "修复 bug");
    assert!(user.turn_start, "user 是本轮首条(Turn 标签)");
    assert_eq!(user.turn, Some(1));

    let message = &data.records[2];
    assert_eq!(message.text, "(tool call only)");
    assert_eq!(message.group, "Step 1");
    assert_eq!(message.request_number, Some(1));
    assert_eq!(message.input, Some(1000));
    assert_eq!(message.output, Some(50));
    assert_eq!(message.think, Some(20));
    assert_eq!(message.time_seconds, Some(3.3));
    assert_eq!(message.thinking_detail.as_deref(), Some("先看文件"));

    let tool = &data.records[3];
    assert!(tool.text.starts_with("read {\"path\":\"x.rs\"}"));
    assert_eq!(tool.result.as_deref(), Some("fn main() {}"));
    assert_eq!(tool.time_seconds, Some(0.025));
    assert!(!tool.is_error);

    // 请求:#1 complete + usage 桶 + 工具数
    assert_eq!(data.requests.len(), 1);
    let req = &data.requests[0];
    assert_eq!(req.status, "complete");
    assert_eq!(req.turn, 1);
    assert_eq!(req.duration_ms, 3300);
    assert_eq!(req.ttft_ms, Some(500));
    assert_eq!(req.tool_calls, 1);
    let u = req.usage.unwrap();
    assert_eq!((u.input, u.cached, u.other), (1000, 900, 100));
    assert_eq!((u.output, u.reasoning, u.content()), (50, 20, 30));
    assert_eq!(req.cumulative.input, 1000);
}

/// 4a:user/message + source.kind≠user(注入上下文)折叠为独立 CONTEXT 记录。
/// 源事件以 `source.kind !== 'user'` 落 kind:'context',独立于用户行。
#[test]
fn context_message_folds_to_context_record() {
    let log = vec![
        ev_seq("turn/start", 1, 1000, json!({})),
        ev_seq(
            "user/message",
            2,
            1010,
            json!({
                "id": "ctx-1",
                "role": "user",
                "content": [ { "type": "text", "text": "AGENTS.md 全文" } ],
                "source": { "kind": "agent-instructions", "form": "instructions" },
            }),
        ),
        ev_seq("user/message", 3, 1020, json!({ "content": "修复 bug" })),
        ev_seq("turn/end", 4, 1030, json!({})),
    ];
    let data = fold_trajectory(&log);
    let kinds: Vec<&str> = data.records.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(kinds, vec!["context", "user"]);
    let ctx = &data.records[0];
    assert_eq!(ctx.kind, "context");
    assert_eq!(ctx.text, "AGENTS.md 全文");
    assert_eq!(ctx.group, "Message");
    assert!(!ctx.turn_start, "context 不应顶替 Turn 标签");
    let payload = ctx.payload.as_ref().expect("context 应有 payload");
    assert_eq!(payload, "AGENTS.md 全文");
    // 字符串 content 也应能折叠(AGENTS.md 走字符串源)
    let log2 = vec![ev_seq(
        "user/message",
        1,
        1010,
        json!({ "content": "@session 快照文本", "source": { "kind": "session-reference" } }),
    )];
    let data2 = fold_trajectory(&log2);
    assert_eq!(data2.records.len(), 1);
    assert_eq!(data2.records[0].kind, "context");
    assert_eq!(data2.records[0].text, "@session 快照文本");
}

/// 全量快照数据面:信封变更时 SYSTEM 记录携带 systemPrompt/tools;
/// 深比对(等长不同内容不再漏报);工具按名附着 schema
#[test]
fn full_snapshot_deep_compare_and_schema_attach() {
    let tools = json!([
        { "type": "function", "function": {
            "name": "bash", "description": "Run a command",
            "parameters": { "type": "object", "properties": {} } } },
    ]);
    let audit_full = |ts: i64, system: &str, tools: &Value| {
        ev_seq(
            "audit/call",
            1,
            ts,
            json!({
                "boundary": "llm",
                "operation": "request",
                "detail": {
                    "model": "m1",
                    "systemChars": system.chars().count(),
                    "toolsChars": serde_json::to_string(tools).unwrap().chars().count(),
                    "systemPrompt": system,
                    "tools": tools,
                },
            }),
        )
    };
    let log = vec![
        ev_seq("turn/start", 1, 1000, json!({})),
        ev_seq("user/message", 2, 1010, json!({ "content": "hi" })),
        audit_full(1020, "prompt-a", &tools),
        ev_seq(
            "audit/call",
            3,
            1030,
            json!({
                "boundary": "llm", "operation": "request-done",
                "detail": { "durationMs": 100, "usage": {} } }),
        ),
        ev_seq(
            "assistant/message",
            4,
            1040,
            json!({ "content": "", "tool_calls": [] }),
        ),
        // 等长不同内容的 system(字符数比对会漏;深比对必须报变更)
        ev_seq("turn/start", 5, 2000, json!({})),
        ev_seq("user/message", 6, 2010, json!({ "content": "again" })),
        audit_full(2020, "prompt-b", &tools),
        ev_seq(
            "audit/call",
            7,
            2030,
            json!({
                "boundary": "llm", "operation": "request-done",
                "detail": { "durationMs": 100, "usage": {} } }),
        ),
        ev_seq(
            "tool/call",
            8,
            2040,
            json!({ "name": "bash", "arguments": "{\"command\":\"ls\"}" }),
        ),
        ev_seq(
            "tool/result",
            9,
            2050,
            json!({ "call": 8, "output": "ok", "success": true }),
        ),
    ];
    let data = fold_trajectory(&log);
    let systems: Vec<&str> = data
        .records
        .iter()
        .filter(|r| r.kind == "system")
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(
        systems,
        vec!["Initial System Prompt", "System Prompt Updated"],
        "等长不同内容:深比对须报变更"
    );
    // 快照字段:两条 SYSTEM 各携带当时的全文
    assert_eq!(data.records[0].system_prompt.as_deref(), Some("prompt-a"));
    assert_eq!(data.records[0].turn, None, "置顶记录独立于轮");
    let updated = data
        .records
        .iter()
        .find(|r| r.text == "System Prompt Updated")
        .unwrap();
    assert_eq!(updated.system_prompt.as_deref(), Some("prompt-b"));
    assert_eq!(updated.turn, Some(2), "更新类记录归属发生轮");
    let catalog = data.records[0].tools_catalog.as_ref().unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0]["function"]["name"], json!("bash"));
    // 工具记录:按名附着 schema(pretty 全文含 parameters)
    let tool_rec = data.records.iter().find(|r| r.kind == "tool").unwrap();
    let schema = tool_rec.schema_detail.as_deref().unwrap();
    assert!(
        schema.contains("\"bash\"") && schema.contains("parameters"),
        "{schema}"
    );
}

/// 字符串形态 arguments(内部方言:流式增量累积的 JSON 字符串)→
/// 折叠前解析,台账/详情不再二次转义
#[test]
fn string_form_arguments_fold_without_escape() {
    let log = vec![
        ev_seq(
            "tool/call",
            6,
            4320,
            json!({
                "name": "bash",
                "arguments": "{\"command\":\"echo hi\",\"description\":\"演示\"}",
            }),
        ),
        ev_seq(
            "tool/result",
            9,
            4360,
            json!({ "call": 6, "output": "hi", "success": true }),
        ),
    ];
    let data = fold_trajectory(&log);
    let tool = &data.records[0];
    assert_eq!(
        tool.text, "bash {\"command\":\"echo hi\",\"description\":\"演示\"}",
        "台账单行不出现 \\\" 双重转义"
    );
    let payload = tool.payload.as_deref().unwrap();
    assert!(
        payload.contains("\n") && payload.contains("\"command\": \"echo hi\""),
        "payload 应为 pretty 对象,实为:{payload}"
    );
    assert!(!payload.contains("\\\""), "payload 不含转义引号");

    // 不可解析字符串:原文直用(不套引号)
    let log = vec![ev_seq(
        "tool/call",
        6,
        4320,
        json!({ "name": "bash", "arguments": "not-json" }),
    )];
    let data = fold_trajectory(&log);
    assert_eq!(data.records[0].text, "bash not-json");
    assert_eq!(data.records[0].payload.as_deref(), Some("not-json"));
}

#[test]
fn envelope_change_emits_system_update_records() {
    let log = vec![
        ev_seq("turn/start", 1, 0, json!({})),
        ev_seq("user/message", 2, 0, json!({ "content": "hi" })),
        ev_seq("step/start", 3, 0, json!({})),
        audit_request(0, "m1", 100, 100),
        audit_done(0, json!({})),
        ev_seq("assistant/message", 4, 0, json!({ "content": "ok" })),
        ev_seq("step/start", 5, 0, json!({})),
        audit_request(0, "m1", 100, 900),
        audit_done(0, json!({})),
        ev_seq("assistant/message", 6, 0, json!({ "content": "ok2" })),
    ];
    let data = fold_trajectory(&log);
    let systems: Vec<&str> = data
        .records
        .iter()
        .filter(|r| r.kind == "system")
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(
        systems,
        vec!["Initial System Prompt", "Tools Updated"],
        "工具目录变更 → Tools Updated;system/model 未变不重复"
    );
    assert_eq!(
        (
            data.records[0].turn,
            data.records
                .iter()
                .find(|r| r.text == "Tools Updated")
                .unwrap()
                .turn
        ),
        (None, Some(1)),
        "置顶无轮,更新类归属发生轮"
    );
    assert_eq!(data.requests.len(), 2);
    assert_eq!(data.requests[1].number, 2);
    assert_eq!(data.requests[1].step, 2);
}

#[test]
fn failed_tool_and_failed_request_marked() {
    let log = vec![
        ev_seq("turn/start", 1, 0, json!({})),
        ev_seq("step/start", 2, 0, json!({})),
        audit_request(0, "m", 0, 0),
        // 无 request-done:请求失败
    ];
    let data = fold_trajectory(&log);
    assert_eq!(data.requests.len(), 1);
    assert_eq!(data.requests[0].status, "error");
    assert_eq!(data.requests[0].usage, None);
}

#[test]
fn compaction_summary_folds_as_compacted() {
    let log = vec![
        ev_seq("turn/start", 1, 0, json!({})),
        ev_seq(
            "compaction/summary",
            2,
            0,
            json!({ "summary": "早期讨论了 A。\n后续做了 B。", "throughSeq": 50 }),
        ),
    ];
    let data = fold_trajectory(&log);
    let c = &data.records[0];
    assert_eq!(c.kind, "compacted");
    assert_eq!(c.text, "早期讨论了 A。");
    assert!(c.turn_start);
}

/// 折叠审计面 + 摘要面合成一条 `fold` 事实;价值裁定挂同一行,
/// **不独立成行**(一次折叠在台账里是一行,不是两行)
#[test]
fn fold_facts_compose_onto_the_compacted_row() {
    let log = vec![
        ev_seq("turn/start", 1, 1000, json!({})),
        ev_seq(
            "audit/call",
            2,
            1000,
            json!({
                "boundary": "llm", "operation": "compaction",
                "detail": {
                    "tokens": 812_000, "trigger": "auto", "threshold": 800_000,
                    "retain": 160_000, "items": 42, "through": 96, "manual": false,
                },
            }),
        ),
        ev_seq(
            "decision/asked",
            3,
            1050,
            json!({ "id": "f1", "scenario": "fold", "model": "jev-latest",
                        "questions": [ { "id": "s7", "kind": "noul" } ],
                        "stateDigest": "abc123" }),
        ),
        ev_seq(
            "decision/answered",
            4,
            1900,
            json!({ "id": "f1", "ok": true, "durationMs": 850,
                        "answers": { "s7": { "type": "noul", "noul": 0.03 } } }),
        ),
        ev_seq(
            "decision/pruned",
            5,
            1910,
            json!({ "pruned": [
                    { "seq": 7, "score": 0.03, "stage": "fold" },
                    { "seq": 9, "score": 0.05, "stage": "fold" },
                ] }),
        ),
        ev_seq(
            "compaction/summary",
            6,
            4000,
            json!({
                "summary": "folded", "throughSeq": 96,
                "shadowedRange": { "start": 12, "end": 96 },
                "items": 42, "shadowedTokens": 203_000,
                "prunedItems": 2, "prunedTokens": 1_500,
                "noValueCandidates": 3, "judgedCandidates": 2, "totalCandidates": 5,
            }),
        ),
    ];
    let data = fold_trajectory(&log);
    assert!(
        !data.records.iter().any(|r| r.kind == "decision"),
        "折叠裁决不独立成行:{:?}",
        data.records.iter().map(|r| &r.kind).collect::<Vec<_>>()
    );
    let c = data
        .records
        .iter()
        .find(|r| r.kind == "compacted")
        .expect("compacted 行");
    let f = c.fold.as_ref().expect("折叠事实");
    assert_eq!(f.trigger, "auto");
    assert_eq!(f.pressure_tokens, 812_000, "压力 = 审计的 tokens");
    assert_eq!(f.threshold_tokens, Some(800_000));
    assert_eq!(f.retain_tokens, 160_000);
    assert_eq!((f.shadowed_start, f.shadowed_end), (12, 96));
    assert_eq!(f.items, 42);
    assert_eq!(f.prefix_tokens, 203_000);
    assert_eq!(
        (f.pruned_items, f.pruned_tokens),
        (2, 1_500),
        "已生效裁掉量"
    );
    assert_eq!(f.no_value_candidates, 3, "裁定判无价值 3 条(含未评估)");
    assert_eq!(
        (f.judged_candidates, f.total_candidates),
        (2, 5),
        "诚实分母"
    );
    assert_eq!(c.time_seconds, Some(3.0), "耗时 = 审计到摘要");
    // 裁决 receipt 挂同一行(检查器「决策」页白拿)
    let d = c.decision.as_ref().expect("裁定 receipt 随行");
    assert_eq!(d.scenario, "fold");
    assert_eq!(d.id, "f1");
    assert_eq!(d.duration_ms, 850, "answered 已收口");
    assert_eq!(d.pruned, Some(2), "pruned 补进本条");
    assert_eq!(d.answers.as_ref().unwrap()["s7"]["noul"], 0.03);
}

/// 摘要先于审计(旧日志 / 异常序):只有载荷面的事实,触发来源留空
/// ——不假装知道为什么压
#[test]
fn fold_facts_survive_without_the_audit() {
    let log = vec![
        ev_seq("turn/start", 1, 0, json!({})),
        ev_seq(
            "compaction/summary",
            2,
            0,
            json!({ "summary": "s", "throughSeq": 9, "items": 3,
                        "shadowedTokens": 1000 }),
        ),
    ];
    let data = fold_trajectory(&log);
    let f = data.records[0].fold.as_ref().expect("折叠事实");
    assert_eq!(f.trigger, "", "审计缺席 → 未知");
    assert_eq!(f.threshold_tokens, None);
    assert_eq!(f.pressure_tokens, 0);
    assert_eq!(f.items, 3);
    assert_eq!(data.records[0].time_seconds, None, "无可算的耗时");
    assert!(data.records[0].decision.is_none());
}

/// 失败的折叠:摘要不会落,收据不能悬置——终局 failed 相位与
/// turn/end 两条兜底都要把它冲成独立裁决行
#[test]
fn failed_fold_flushes_its_receipt() {
    let receipt = |end: (u64, &str)| {
        let mut log = vec![
            ev_seq("turn/start", 1, 1000, json!({})),
            ev_seq(
                "audit/call",
                2,
                1000,
                json!({
                    "boundary": "llm", "operation": "compaction",
                    "detail": { "tokens": 900_000, "trigger": "overflow",
                                "threshold": 0, "retain": 160_000 },
                }),
            ),
            ev_seq(
                "decision/asked",
                3,
                1050,
                json!({ "id": "f9", "scenario": "fold", "model": "m", "questions": [] }),
            ),
            ev_seq(
                "decision/answered",
                4,
                1100,
                json!({ "id": "f9", "ok": false, "error": "decision timeout",
                            "durationMs": 2000 }),
            ),
        ];
        match end {
            (seq, "failed") => log.push(ev_seq(
                "compaction/progress",
                seq,
                1200,
                json!({ "phase": "failed", "throughSeq": 9 }),
            )),
            (seq, _) => log.push(ev_seq("turn/end", seq, 1200, json!({}))),
        }
        let data = fold_trajectory(&log);
        let rows: Vec<&TrajectoryRecord> = data
            .records
            .iter()
            .filter(|r| r.decision.is_some())
            .collect();
        assert_eq!(rows.len(), 1, "收据兜底成一行:{rows:?}");
        assert_eq!(rows[0].kind, "decision");
        assert_eq!(rows[0].text, "fold");
        assert!(rows[0].is_error, "ok=false → 失败态");
        assert_eq!(rows[0].seq, 3, "按收据自己的事件序归位");
        assert!(
            data.records.iter().all(|r| r.kind != "compacted"),
            "没有摘要就没有折叠行"
        );
    };
    receipt((5, "failed"));
    receipt((5, "turn/end"));
}

#[test]
fn empty_output_result_is_no_output() {
    let log = vec![
        ev_seq(
            "tool/call",
            1,
            0,
            json!({ "name": "bash", "arguments": {} }),
        ),
        ev_seq(
            "tool/result",
            2,
            0,
            json!({ "call": 1, "output": "", "success": true }),
        ),
    ];
    let data = fold_trajectory(&log);
    assert_eq!(data.records[0].result.as_deref(), Some("No output"));
}

#[test]
fn tool_duration_missing_when_no_audit_done() {
    let log = vec![
        ev_seq(
            "tool/call",
            1,
            0,
            json!({ "name": "bash", "arguments": {} }),
        ),
        ev_seq(
            "tool/result",
            2,
            0,
            json!({ "call": 1, "output": "x", "success": false }),
        ),
    ];
    let data = fold_trajectory(&log);
    let t = &data.records[0];
    assert_eq!(t.time_seconds, None);
    assert!(t.is_error, "success=false → 失败态");
}

// ----- 增量内核差分锁 -----

/// 跨回合富夹具:信封全量快照深比对、工具成败、字符串 arguments、
/// 上下文注入、压缩、取消轮(未配对调用 + 在途请求)
fn rich_fixture() -> Vec<EventEnvelope> {
    vec![
        ev_seq("turn/start", 1, 1000, json!({})),
        ev_seq(
            "user/message",
            2,
            1010,
            json!({
                "content": [{ "type": "text", "text": "AGENTS.md 注入" }],
                "source": { "kind": "agent-instructions" },
            }),
        ),
        ev_seq("user/message", 3, 1020, json!({ "content": "第一问" })),
        ev_seq("step/start", 4, 1030, json!({})),
        ev_seq(
            "audit/call",
            5,
            1040,
            json!({
                "boundary": "llm",
                "operation": "request",
                "detail": {
                    "model": "m1",
                    "systemChars": 10,
                    "toolsChars": 20,
                    "systemPrompt": "prompt-a",
                    "tools": [{ "name": "t1" }],
                },
            }),
        ),
        ev_seq("assistant/reasoning", 6, 1050, json!({ "text": "想一下" })),
        ev_seq(
            "audit/call",
            7,
            1060,
            json!({ "boundary": "llm", "operation": "request-done",
                        "detail": { "durationMs": 100,
                                    "usage": { "input_tokens": 5, "output_tokens": 2 } } }),
        ),
        ev_seq(
            "assistant/message",
            8,
            1070,
            json!({ "content": "答一", "tool_calls": [] }),
        ),
        // 第二轮:等长不同内容的 system(深比对路径)
        ev_seq("turn/start", 9, 2000, json!({})),
        ev_seq("user/message", 10, 2010, json!({ "content": "第二问" })),
        ev_seq("step/start", 11, 2020, json!({})),
        ev_seq(
            "audit/call",
            12,
            2030,
            json!({
                "boundary": "llm",
                "operation": "request",
                "detail": {
                    "model": "m1",
                    "systemChars": 10,
                    "toolsChars": 20,
                    "systemPrompt": "prompt-b",
                    "tools": [{ "name": "t1" }],
                },
            }),
        ),
        ev_seq(
            "audit/call",
            13,
            2040,
            json!({ "boundary": "llm", "operation": "request-done",
                        "detail": { "durationMs": 50, "usage": {} } }),
        ),
        ev_seq(
            "assistant/message",
            14,
            2050,
            json!({ "content": "", "tool_calls": [{ "id": "c1", "name": "t1" }] }),
        ),
        ev_seq(
            "tool/call",
            15,
            2060,
            json!({ "name": "t1", "arguments": { "p": 1 } }),
        ),
        ev_seq(
            "audit/call",
            16,
            2070,
            json!({ "boundary": "tool", "operation": "t1",
                        "detail": { "call": 15, "durationMs": 30 } }),
        ),
        ev_seq(
            "tool/result",
            17,
            2080,
            json!({ "call": 15, "output": "ok", "success": true }),
        ),
        ev_seq(
            "tool/call",
            18,
            2090,
            json!({ "name": "t2", "arguments": "not-json" }),
        ),
        ev_seq(
            "tool/result",
            19,
            2100,
            json!({ "call": 18, "output": "", "success": false }),
        ),
        ev_seq("step/start", 20, 2110, json!({})),
        ev_seq("turn/end", 21, 2200, json!({})),
        // 第三轮:取消——未配对调用 + 在途请求,turn/end 冲刷
        ev_seq("turn/start", 22, 3000, json!({})),
        ev_seq("user/message", 23, 3010, json!({ "content": "第三问" })),
        ev_seq("step/start", 24, 3020, json!({})),
        ev_seq(
            "audit/call",
            25,
            3030,
            json!({ "boundary": "llm", "operation": "request",
                        "detail": { "model": "m1", "systemChars": 10, "toolsChars": 20 } }),
        ),
        ev_seq(
            "tool/call",
            26,
            3040,
            json!({ "name": "t3", "arguments": {} }),
        ),
        ev_seq(
            "audit/call",
            27,
            3050,
            json!({ "boundary": "tool", "operation": "t3",
                        "detail": { "call": 26, "durationMs": 70 } }),
        ),
        ev_seq("turn/end", 28, 3100, json!({ "cancelled": "token" })),
        ev_seq(
            "compaction/summary",
            29,
            3200,
            json!({ "summary": "折叠摘要" }),
        ),
    ]
}

/// 驻留**不裁剪**:记录全量在场(「加载更早」深分页依赖),
/// 绝对 index 稳定、before_index 可一路分页到第 1 条;
/// 响应侧由 page_of 按请求参数开窗。批量折叠与增量直播逐字节一致
#[test]
fn retained_records_are_complete_and_deeply_pageable() {
    // 每条 cycle 产出一条 tool 记录,造出长日志
    let mut events = Vec::new();
    let mut seq = 1u64;
    let cycles = 2500;
    for _ in 0..cycles {
        let call_seq = seq + 2;
        events.push(ev_seq("turn/start", seq, 0, json!({})));
        seq += 1;
        events.push(ev_seq("step/start", seq, 0, json!({})));
        seq += 1;
        events.push(ev_seq(
            "tool/call",
            seq,
            0,
            json!({ "name": "bash", "arguments": {} }),
        ));
        seq += 1;
        events.push(ev_seq(
            "audit/call",
            seq,
            0,
            json!({ "boundary": "tool", "operation": "bash",
                        "detail": { "call": call_seq, "durationMs": 10 } }),
        ));
        seq += 1;
        events.push(ev_seq("turn/end", seq, 0, json!({})));
        seq += 1;
    }
    let batch = fold_trajectory(&events);
    assert_eq!(batch.records.len(), cycles, "记录应全量驻留,不裁剪");
    assert_eq!(batch.base_index, 0);
    // 不变式:records[i].index == base_index + i + 1
    for (i, r) in batch.records.iter().enumerate() {
        assert_eq!(r.index, batch.base_index + i as u64 + 1, "第 {i} 行 index");
    }
    // total = 基准 + 条数
    let page = page_of(batch.clone(), 10, None);
    assert_eq!(page.total, batch.base_index + batch.records.len() as u64);
    assert_eq!(page.records.len(), 10);
    assert!(page.has_older, "多于尾窗应有「更早」");
    // 深分页:before_index 一路向前可取到第 1 条(含)
    let mut before = page.records.first().expect("尾窗非空").index;
    let mut oldest_seen = u64::MAX;
    let mut hops = 0;
    loop {
        hops += 1;
        assert!(hops < 1000, "分页应收敛");
        let older = page_of(batch.clone(), 100, Some(before));
        let Some(first) = older.records.first() else {
            break;
        };
        oldest_seen = first.index;
        assert!(
            older.records.iter().all(|r| r.index < before),
            "before_index 应只取严格更早的行"
        );
        before = oldest_seen;
    }
    assert_eq!(oldest_seen, 1, "深分页应可达第 1 条记录");
    // 增量直播 == 批量折叠(data() 全量对比;snapshot 走 page_of 的
    // 每请求 wire 上界,另行断言)
    let mut folder = TrajectoryFolder::new();
    for ev in &events {
        folder.feed(ev);
    }
    let inc = folder.data();
    assert_eq!(inc.records, batch.records, "批量/增量应一致");
    assert_eq!(inc.base_index, batch.base_index);
    let wire = folder.snapshot(usize::MAX, None);
    assert!(
        wire.records.len() <= 2000,
        "响应窗口受 page_of 上界约束,实际 {}",
        wire.records.len()
    );
    assert_eq!(wire.total, page.total, "total 语义一致");
}

/// 差分基石:同一 folder 逐事件喂入后,任意前缀的快照必须与
/// 「新建 folder 批量折叠同一前缀」逐字段一致(增量应用无跨事件
/// 状态泄漏)
#[test]
fn incremental_feed_matches_batch_fold_on_every_prefix() {
    let events = rich_fixture();
    let mut folder = TrajectoryFolder::new();
    for (i, ev) in events.iter().enumerate() {
        folder.feed(ev);
        let page = folder.snapshot(usize::MAX, None);
        let batch = fold_trajectory(&events[..=i]);
        assert_eq!(page.records, batch.records, "前缀 {i} records");
        assert_eq!(page.requests, batch.requests, "前缀 {i} requests");
    }
}

/// 差分锁(打包常驻):同一逻辑流经 `EventLog` 打包行驻留(append
/// 触发 delta 连段合并)后展开喂入,与未打包镜像直接批量折叠,
/// 终态分页逐字节一致(读侧布局盲的轨迹面锁)
#[test]
fn packed_resident_log_folds_identically_to_unpacked() {
    let d_reasoning = |seq: u64, ts: i64, text: &str| {
        let mut e =
            EventEnvelope::new_ignorable("assistant/reasoning", ts, json!({ "text": text }));
        e.seq = seq;
        e
    };
    let events: Vec<EventEnvelope> = vec![
        ev_seq("turn/start", 1, 1000, json!({})),
        ev_seq("user/message", 2, 1010, json!({ "content": "修复 bug" })),
        ev_seq("step/start", 3, 1020, json!({})),
        ev_seq(
            "audit/call",
            4,
            1030,
            json!({ "boundary": "llm", "operation": "request",
                        "detail": { "model": "m", "systemChars": 500, "toolsChars": 2000 } }),
        ),
        // 4 连 reasoning delta:EventLog 内合并为打包行
        d_reasoning(5, 1040, "先"),
        d_reasoning(6, 1041, "看"),
        d_reasoning(7, 1042, "文"),
        d_reasoning(8, 1043, "件"),
        ev_seq(
            "assistant/message",
            9,
            1050,
            json!({ "content": "", "tool_calls": [
                    { "id": "c1", "name": "read", "arguments": { "path": "x.rs" } }
                ] }),
        ),
        ev_seq(
            "tool/call",
            10,
            1060,
            json!({ "name": "read", "arguments": { "path": "x.rs" } }),
        ),
        ev_seq(
            "tool/result",
            11,
            1070,
            json!({ "call": 10, "output": "fn main() {}", "success": true }),
        ),
        ev_seq("turn/end", 12, 1080, json!({})),
    ];
    // 打包常驻构造(append 校验 seq 连续)
    let mut log = liuma_session::EventLog::new();
    for ev in &events {
        log.append(ev.clone()).unwrap();
    }
    let expanded: Vec<EventEnvelope> = log.iter().collect();
    assert_eq!(expanded, events, "展开面 = 未打包镜像");
    // 终态分页逐字节一致
    let a = serde_json::to_string(&page_of(fold_trajectory(&expanded), 2000, None)).unwrap();
    let b = serde_json::to_string(&page_of(fold_trajectory(&events), 2000, None)).unwrap();
    assert_eq!(a, b, "打包/未打包折叠终态分页应逐字节一致");
}

/// turn/end 冲刷:取消轮的未配对调用照常落表(时长从审计表补读)、
/// 在途请求收口为 error——粒度从日志尽头缩到回合
#[test]
fn turn_end_flushes_pending_calls_and_open_request() {
    let events = vec![
        ev_seq("turn/start", 1, 0, json!({})),
        ev_seq("step/start", 2, 0, json!({})),
        ev_seq(
            "audit/call",
            3,
            0,
            json!({ "boundary": "llm", "operation": "request",
                        "detail": { "model": "m", "systemChars": 0, "toolsChars": 0 } }),
        ),
        ev_seq(
            "tool/call",
            4,
            0,
            json!({ "name": "bash", "arguments": {} }),
        ),
        ev_seq(
            "audit/call",
            5,
            0,
            json!({ "boundary": "tool", "operation": "bash",
                        "detail": { "call": 4, "durationMs": 40 } }),
        ),
        ev_seq("turn/end", 6, 0, json!({ "cancelled": "token" })),
    ];
    let data = fold_trajectory(&events);
    let kinds: Vec<&str> = data.records.iter().map(|r| r.kind.as_str()).collect();
    assert_eq!(kinds, vec!["system", "tool"]);
    let tool = &data.records[1];
    assert_eq!(tool.result, None, "取消调用无结果列");
    assert_eq!(tool.time_seconds, Some(0.04), "已到的审计时长补附着");
    assert_eq!(data.requests.len(), 1);
    assert_eq!(data.requests[0].status, "error", "在途请求收口");
    // 冲刷发生在 turn/end:之后的快照(data 路径)不得重复出占位
    let mut folder = TrajectoryFolder::new();
    for ev in &events {
        folder.feed(ev);
    }
    assert_eq!(folder.data().requests.len(), 1);
}

/// 裁窗语义与宿主旧实现一致:before_index 保留更早记录仍取尾窗;
/// total 恒为全会话记录数;max_records clamp 1..=2000
#[test]
fn snapshot_windowing_matches_registry_semantics() {
    let mut folder = TrajectoryFolder::new();
    for i in 0..30u64 {
        folder.feed(&ev_seq(
            "tool/call",
            i + 1,
            (i * 10) as i64,
            json!({ "name": "t", "arguments": {} }),
        ));
        folder.feed(&ev_seq(
            "tool/result",
            100 + i,
            (i * 10 + 5) as i64,
            json!({ "call": i + 1, "output": "x", "success": true }),
        ));
    }
    let page = folder.snapshot(10, None);
    assert_eq!(page.total, 30, "total 不受窗口影响");
    assert!(page.has_older);
    assert_eq!(page.records.len(), 10);
    assert_eq!(page.records[0].index, 21, "尾窗从更早一侧起");
    assert_eq!(page.records[9].index, 30);
    let page = folder.snapshot(10, Some(11));
    assert_eq!(page.records[0].index, 1, "before_index 保留更早记录");
    assert_eq!(page.records[9].index, 10);
    assert!(!page.has_older);
    assert_eq!(page.total, 30);
}

/// 增量流语义锁(桌面 apply 原型):records 按 index / requests 按
/// number upsert,从空台账重放全量变更流必须收敛到**驻留台账**——
/// 含置顶重编号/冲刷插入引发的 index 整段位移(全量重发覆盖)。
/// 快照的冷尾补全(无 turn/end 的未配对调用/在途请求占位)是
/// view-time 补全,不进变更流:崩溃会话无直播;有直播时 turn/end
/// 已把两者收口进流
#[test]
fn delta_stream_replays_to_full_state() {
    let events = rich_fixture();
    let mut folder = TrajectoryFolder::new();
    let mut recs: std::collections::BTreeMap<u64, TrajectoryRecord> = Default::default();
    let mut reqs: std::collections::BTreeMap<u64, TrajectoryRequest> = Default::default();
    for ev in &events {
        folder.feed(ev);
        let changes = folder.take_changes();
        for r in changes.records {
            recs.insert(r.index, r);
        }
        for q in changes.requests {
            reqs.insert(q.number, q);
        }
    }
    let replayed: Vec<TrajectoryRecord> = recs.into_values().collect();
    assert_eq!(replayed, folder.records, "增量流重放 ≡ 驻留 records");
    let replayed: Vec<TrajectoryRequest> = reqs.into_values().collect();
    assert_eq!(replayed, folder.requests, "增量流重放 ≡ 驻留 requests");
}

/// 确定性伪随机事件序列(xorshift64,不引 rand):增量喂入不 panic、
/// index 连续不变式成立、变更流重放收敛
#[test]
fn random_event_sequences_hold_invariants() {
    let mut s: u64 = 88172645463325252;
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for _case in 0..24 {
        let mut events = Vec::new();
        let mut seq = 0u64;
        let mut last_call = 1u64;
        for _ in 0..(rnd() % 80 + 20) {
            seq += 1;
            let ev = match rnd() % 12 {
                0 => ev_seq("turn/start", seq, 0, json!({})),
                1 => ev_seq("step/start", seq, 0, json!({})),
                2 => ev_seq(
                    "user/message",
                    seq,
                    0,
                    json!({ "content": format!("u{seq}") }),
                ),
                3 => ev_seq(
                    "audit/call",
                    seq,
                    0,
                    json!({ "boundary": "llm", "operation": "request",
                                "detail": { "model": "m", "systemChars": rnd() % 100,
                                            "toolsChars": rnd() % 100 } }),
                ),
                4 => ev_seq(
                    "audit/call",
                    seq,
                    0,
                    json!({ "boundary": "llm", "operation": "request",
                                "detail": { "model": "m", "systemChars": 7, "toolsChars": 9,
                                            "systemPrompt": "p", "tools": [{ "name": "t" }] } }),
                ),
                5 => ev_seq(
                    "audit/call",
                    seq,
                    0,
                    json!({ "boundary": "llm", "operation": "request-done",
                                "detail": { "durationMs": (rnd() % 1000) as i64,
                                            "usage": { "input_tokens": rnd() % 50,
                                                       "output_tokens": rnd() % 50 } } }),
                ),
                6 => ev_seq(
                    "assistant/message",
                    seq,
                    0,
                    json!({ "content": format!("a{seq}"), "tool_calls": [] }),
                ),
                7 => {
                    last_call = seq;
                    ev_seq(
                        "tool/call",
                        seq,
                        0,
                        json!({ "name": "t", "arguments": { "i": seq } }),
                    )
                }
                8 => ev_seq(
                    "tool/result",
                    seq,
                    0,
                    json!({ "call": last_call, "output": "o", "success": true }),
                ),
                9 => ev_seq(
                    "audit/call",
                    seq,
                    0,
                    json!({ "boundary": "tool", "operation": "t",
                                "detail": { "call": last_call,
                                            "durationMs": (rnd() % 500) as i64 } }),
                ),
                10 => ev_seq(
                    "compaction/summary",
                    seq,
                    0,
                    json!({ "summary": format!("s{seq}") }),
                ),
                _ => ev_seq("assistant/reasoning", seq, 0, json!({ "text": "r" })),
            };
            events.push(ev);
        }
        let mut folder = TrajectoryFolder::new();
        let mut recs: std::collections::BTreeMap<u64, TrajectoryRecord> = Default::default();
        let mut reqs: std::collections::BTreeMap<u64, TrajectoryRequest> = Default::default();
        for ev in &events {
            folder.feed(ev);
            let changes = folder.take_changes();
            for r in changes.records {
                recs.insert(r.index, r);
            }
            for q in changes.requests {
                reqs.insert(q.number, q);
            }
        }
        let page = folder.snapshot(usize::MAX, None);
        for (i, r) in page.records.iter().enumerate() {
            assert_eq!(r.index, i as u64 + 1, "case index 连续不变式");
        }
        let replayed: Vec<TrajectoryRecord> = recs.into_values().collect();
        assert_eq!(replayed, folder.records, "case 变更流重放 ≡ 驻留 records");
        let replayed: Vec<TrajectoryRequest> = reqs.into_values().collect();
        assert_eq!(replayed, folder.requests, "case 变更流重放 ≡ 驻留 requests");
    }
}
